//! Tauri コマンド群（旧 src/main/ipc-handlers.ts + index.ts の IPC 処理の移植）。
//! イベント名・進捗メッセージは Electron 版と互換に保ち、renderer は無改修で移行できる。

use crate::container::{self, ContainerKind};
use crate::db::ThumbnailGenerationRecord;
use crate::duplicates;
use crate::ffmpeg;
use crate::models::{
    BulkTagChange, BulkTagResult, CaptureFrameResult, CleanupThumbnailsResult,
    ContainerMismatchItem, ConvertItemResult, ConvertVideosResult, DeleteProgress,
    DeleteVideoRequest, DeleteVideosResult, DuplicateGroup,
    DuplicateSearchProgress, FileExportResult, IncompleteThumbnailsResult, Mp4ConversionEligibility,
    OperationProgress, ProgressEvent, ScanResult, ThumbnailResult, ThumbnailSettings,
};
use crate::playback;
use crate::remux;
use crate::scanner;
use crate::state::{AppState, Shared};
use crate::thumbnail;
use futures::future::join_all;
use serde_json::Value as JsonValue;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

// ---------- 進捗イベント送信ヘルパー ----------

fn emit_progress(handle: &AppHandle, channel: &str, payload: ProgressEvent) {
    let _ = handle.emit(channel, payload);
}

fn emit_operation(handle: &AppHandle, channel: &str, payload: OperationProgress) {
    let _ = handle.emit(channel, payload);
}

/// ディレクトリ走査フェーズの進捗コールバック（NAS では数分かかることがある）。
/// 分母には登録済み動画数の推定値を渡す（0 件なら UI 側で不確定進捗として表示される）。
fn walk_progress_callback(
    handle: AppHandle,
    channel: &'static str,
    label: &'static str,
) -> Arc<dyn Fn(usize, usize) + Send + Sync> {
    Arc::new(move |discovered, expected| {
        emit_progress(
            &handle,
            channel,
            ProgressEvent::silent_progress(discovered as i64, expected as i64, label),
        );
    })
}

fn error_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn rand_unit() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    ((nanos % 10_000) as f64) / 10_000.0
}

/// renderer の初回描画後にのみ必要な初期化（フォルダ監視の初回走査・バイナリ確認・
/// 一時ファイル掃除）。DB 読込や画像表示と I/O を奪い合わないよう遅延させる。
pub async fn start_deferred(shared: Arc<Shared>, watcher: Arc<crate::watcher::WatcherService>) {
    // バイナリ解決（結果はキャッシュされる）
    let _ = ffmpeg::get_ffmpeg_path(&shared);
    let _ = ffmpeg::get_ffprobe_path(&shared);
    thumbnail::ensure_thumbnails_directory(&shared);
    cleanup_stale_preview_thumbnails(&shared);
    watcher.start_watching_all().await;
}

pub fn kick_deferred(shared: Arc<Shared>, watcher: Arc<crate::watcher::WatcherService>) {
    if shared
        .deferred_started
        .swap(true, Ordering::SeqCst)
    {
        return;
    }
    tauri::async_runtime::spawn(async move {
        start_deferred(shared, watcher).await;
    });
}

fn cleanup_stale_preview_thumbnails(shared: &Shared) {
    let dirs = [std::env::temp_dir(), shared.preview_temp_dir.clone()];
    for dir in dirs {
        let _ = std::fs::create_dir_all(&dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_preview = name.starts_with("movie-library-preview-")
                && entry
                    .path()
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase() == "jpg")
                    .unwrap_or(false);
            if is_preview && entry.path().is_file() {
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    eprintln!("Failed to remove stale preview thumbnail: {e}");
                }
            }
        }
    }
}

async fn available_directory_paths(
    state: &AppState,
    unavailable_reason: &str,
) -> Result<Vec<PathBuf>, String> {
    let directories = state.shared.db.get_directories()?;
    let mut paths = Vec::new();
    for directory in directories {
        let path = Path::new(&directory.path);
        if state.watcher.is_directory_available(path).await {
            paths.push(path.to_path_buf());
        } else {
            state
                .watcher
                .handle_directory_unavailable(&directory.path, unavailable_reason)
                .await;
        }
    }
    Ok(paths)
}

// ---------- サムネイル一括生成 ----------

enum ThumbFetch {
    All,
    Missing,
}

fn scan_record_to_thumb(record: &crate::db::VideoScanRecord) -> ThumbnailGenerationRecord {
    ThumbnailGenerationRecord {
        id: record.id,
        path: record.path.clone(),
        filename: record.filename.clone(),
        duration: record.duration,
    }
}

async fn generate_thumbnails_batch(
    shared: &Arc<Shared>,
    handle: &AppHandle,
    mode: ThumbFetch,
    verb: &str,
    total_videos: i64,
) -> Vec<ThumbnailResult> {
    const BATCH_SIZE: i64 = 50;
    let mut results: Vec<ThumbnailResult> = Vec::new();
    let mut processed = 0i64;
    let mut after_id = 0i64;
    if total_videos <= 0 {
        return results;
    }
    let max_rounds = (total_videos / BATCH_SIZE) + 10;
    for _round in 0..max_rounds {
        let videos: Vec<ThumbnailGenerationRecord> = match mode {
            ThumbFetch::All => match shared.db.get_videos_for_scan_page(BATCH_SIZE, after_id) {
                Ok(page) => page.iter().map(scan_record_to_thumb).collect(),
                Err(_) => Vec::new(),
            },
            ThumbFetch::Missing => shared
                .db
                .get_videos_without_thumbnails_page(BATCH_SIZE, after_id)
                .unwrap_or_default(),
        };
        if videos.is_empty() {
            break;
        }
        for chunk in videos.chunks(3) {
            for video in chunk {
                emit_progress(
                    handle,
                    "thumbnail-progress",
                    ProgressEvent::progress_file(
                        processed,
                        total_videos,
                        format!("{verb}中: {}", video.filename),
                        video.filename.clone(),
                    ),
                );
            }
            let mut futures = Vec::new();
            for video in chunk {
                let shared_clone = shared.clone();
                let record = video.clone();
                futures.push(async move {
                    thumbnail::generate_thumbnails(&shared_clone, &record).await
                });
            }
            let chunk_results = join_all(futures).await;
            for (video, result) in chunk.iter().zip(chunk_results) {
                match result {
                    Ok(generated) => {
                        thumbnail::emit_thumbnail_updated(
                            handle,
                            video.id,
                            Some(&generated.main_thumbnail),
                            Some(&generated.chapter_thumbnails),
                        );
                        results.push(generated);
                        processed += 1;
                        emit_progress(
                            handle,
                            "thumbnail-progress",
                            ProgressEvent::progress_file(
                                processed,
                                total_videos,
                                format!("{verb}完了: {}", video.filename),
                                video.filename.clone(),
                            ),
                        );
                    }
                    Err(error) => {
                        eprintln!(
                            "Error generating thumbnails ({verb}): {}: {error}",
                            video.path
                        );
                        processed += 1;
                        emit_progress(
                            handle,
                            "thumbnail-progress",
                            ProgressEvent::progress_file(
                                processed,
                                total_videos,
                                format!("{verb}エラー: {}", video.filename),
                                video.filename.clone(),
                            ),
                        );
                    }
                }
            }
        }
        after_id = videos
            .last()
            .map(|v| v.id)
            .unwrap_or(after_id);
    }
    results
}

async fn regenerate_main_thumbnail_at(
    shared: &Arc<Shared>,
    video_id: i64,
    timestamp: f64,
) -> Result<Option<crate::models::Video>, String> {
    let video = shared
        .db
        .get_video(video_id)?
        .ok_or_else(|| "Video not found".to_string())?;
    let output_path = thumbnail::main_thumbnail_path(shared, video_id);
    // メインサムネイルは指定位置どおりのフレームを使う（キーフレームへの丸めはしない）
    thumbnail::generate_single_thumbnail(
        shared,
        Path::new(&video.path),
        &output_path,
        timestamp,
        false,
    )
    .await?;
    if !shared.db.update_thumbnail_fields(
        video_id,
        Some(&output_path.to_string_lossy()),
        None,
    ) {
        return Err(format!(
            "サムネイル情報をDBへ保存できませんでした (video_id: {video_id})"
        ));
    }
    shared.db.get_video(video_id)
}

// ---------- コマンド: 起動・情報 ----------

#[tauri::command]
pub async fn renderer_ready(state: State<'_, AppState>) -> Result<(), String> {
    kick_deferred(state.shared.clone(), state.watcher.clone());
    Ok(())
}

#[tauri::command]
pub fn get_thumbnails_dir(state: State<'_, AppState>) -> String {
    state.shared.thumbnails_dir.to_string_lossy().to_string()
}

#[tauri::command]
pub fn has_video_updates(state: State<'_, AppState>, last_check_time: i64) -> Result<bool, String> {
    state.shared.db.has_video_updates(last_check_time)
}

// ---------- コマンド: 動画 ----------

#[tauri::command]
pub fn get_videos(state: State<'_, AppState>) -> Result<Vec<crate::models::Video>, String> {
    state.shared.db.get_videos()
}

#[tauri::command]
pub fn update_video(state: State<'_, AppState>, id: i64, data: JsonValue) -> bool {
    state.shared.db.update_video(id, &data)
}

#[tauri::command]
pub fn open_video(file_path: String) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(&file_path)
        .spawn()
        .map_err(|e| format!("{program} を起動できません: {e}"))?;
    Ok(())
}

fn resolve_screenshot_dir(shared: &Shared, output_dir: &str) -> PathBuf {
    let trimmed = output_dir.trim();
    let home = shared
        .home_dir
        .clone()
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default());
    if trimmed.is_empty() || trimmed == "~/Pictures" || trimmed == "~\\Pictures" {
        return home.join("Pictures");
    }
    if trimmed == "~" {
        return home;
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

#[tauri::command]
pub async fn capture_frame(
    state: State<'_, AppState>,
    video_path: String,
    timestamp: f64,
    output_dir: String,
) -> Result<CaptureFrameResult, String> {
    let result: Result<PathBuf, String> = async {
        let ffmpeg_path = ffmpeg::get_ffmpeg_path(&state.shared)
            .ok_or_else(|| "FFmpeg binary not found".to_string())?;
        let resolved_dir = resolve_screenshot_dir(&state.shared, &output_dir);
        std::fs::create_dir_all(&resolved_dir)
            .map_err(|e| format!("保存先フォルダを作成できません: {e}"))?;
        let parsed = Path::new(&video_path);
        let stem = parsed
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let safe_base: String = stem
            .chars()
            .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        let ts_label = format!("{timestamp:.1}").replace('.', "_");
        let output_path = resolved_dir.join(format!("{safe_base}_{ts_label}.png"));
        let resolved_input = crate::path_resolver::resolve_path(std::path::Path::new(&video_path));
        let args: Vec<String> = vec![
            "-ss".to_string(),
            format!("{timestamp:.3}"),
            "-i".to_string(),
            resolved_input.to_string_lossy().to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
            "-f".to_string(),
            "image2".to_string(),
            "-y".to_string(),
            output_path.to_string_lossy().to_string(),
        ];
        ffmpeg::run_capture(&ffmpeg_path, &args).await?;
        Ok(output_path)
    }
    .await;
    Ok(match result {
        Ok(path) => CaptureFrameResult {
            success: true,
            output_path: Some(path.to_string_lossy().to_string()),
            error: None,
        },
        Err(error) => CaptureFrameResult {
            success: false,
            output_path: None,
            error: Some(error),
        },
    })
}

#[tauri::command]
pub fn backup_database_to(state: State<'_, AppState>, path: String) -> FileExportResult {
    match state.shared.db.backup_to(&path) {
        Ok(()) => FileExportResult::ok(path),
        Err(e) => FileExportResult::fail(e),
    }
}

fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[tauri::command]
pub fn export_tags_to(
    state: State<'_, AppState>,
    format: String,
    path: String,
) -> FileExportResult {
    if format != "json" && format != "csv" {
        return FileExportResult::fail("不正なエクスポート形式です");
    }
    let tags = match state.shared.db.get_tags() {
        Ok(tags) => tags,
        Err(e) => return FileExportResult::fail(e),
    };
    let contents = if format == "json" {
        serde_json::to_string_pretty(&tags).unwrap_or_default()
    } else {
        let mut out = String::from("name,count,color\n");
        for tag in &tags {
            out.push_str(&format!(
                "{},{},{}\n",
                csv_escape(&tag.name),
                tag.count.unwrap_or(0),
                csv_escape(tag.color.as_deref().unwrap_or(""))
            ));
        }
        out
    };
    let to_write = if format == "csv" {
        format!("\u{FEFF}{contents}")
    } else {
        contents
    };
    match std::fs::write(&path, to_write) {
        Ok(()) => FileExportResult::ok(path),
        Err(e) => FileExportResult::fail(e.to_string()),
    }
}

// ---------- コマンド: ディレクトリ ----------

#[tauri::command]
pub fn get_directories(state: State<'_, AppState>) -> Result<Vec<crate::models::Directory>, String> {
    state.shared.db.get_directories()
}

#[tauri::command]
pub async fn add_directory(state: State<'_, AppState>, path: String) -> Result<i64, String> {
    let id = state.shared.db.add_directory(&path)?;
    state.watcher.invalidate_registered_directories_cache();
    if state
        .watcher
        .is_directory_available(Path::new(&path))
        .await
    {
        state.watcher.set_availability(&path, "online");
        state.watcher.start_watching(&path);
        state.watcher.remember_network_mount(&path).await;
    } else {
        state
            .watcher
            .handle_directory_unavailable(&path, "added while unavailable")
            .await;
    }
    Ok(id)
}

#[tauri::command]
pub fn remove_directory(state: State<'_, AppState>, path: String) -> Result<bool, String> {
    let result = state.shared.db.remove_directory(&path)?;
    state.watcher.invalidate_registered_directories_cache();
    state.watcher.stop_watching(&path);
    state.watcher.forget_directory(&path);
    Ok(result)
}

#[tauri::command]
pub async fn get_directory_statuses(
    state: State<'_, AppState>,
) -> Result<HashMap<String, String>, String> {
    let directories = state.shared.db.get_directories()?;
    let snapshot = state.watcher.status_snapshot();
    let mut statuses: HashMap<String, String> = HashMap::new();
    let mut unknown_paths: Vec<String> = Vec::new();

    for directory in directories {
        match snapshot.get(&directory.path) {
            Some(status) => {
                statuses.insert(directory.path.clone(), status.clone());
            }
            None => {
                unknown_paths.push(directory.path.clone());
            }
        }
    }

    // 状態未確定のディレクトリは実際にアクセス可否を確認する。
    // （以前は無条件に online を返していたため、切断中の NAS も選択可能に見えていた）
    let checks = futures::future::join_all(unknown_paths.iter().map(|path| {
        let watcher = state.watcher.clone();
        let path = path.clone();
        async move {
            let available = watcher
                .is_directory_available(Path::new(&path))
                .await;
            (path, available)
        }
    }))
    .await;

    for (path, available) in checks {
        if available {
            state.watcher.set_availability(&path, "online");
            statuses.insert(path, "online".to_string());
        } else {
            state
                .watcher
                .handle_directory_unavailable(&path, "initial status check failed")
                .await;
            statuses.insert(path, "offline".to_string());
        }
    }

    Ok(statuses)
}

#[tauri::command]
pub async fn check_directory_exists(
    state: State<'_, AppState>,
    dir_path: String,
) -> Result<bool, String> {
    Ok(state
        .watcher
        .is_directory_accessible(Path::new(&dir_path))
        .await)
}

/// 差分プレビュー中にモーダル内へ進捗を届ける専用チャネル（他画面の進捗オーバーレイには出さない）
const SCAN_PREVIEW_PROGRESS_CHANNEL: &str = "scan-preview-progress";

#[tauri::command]
pub async fn preview_scan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<crate::models::ScanPreviewResult, String> {
    emit_progress(
        &app,
        SCAN_PREVIEW_PROGRESS_CHANNEL,
        ProgressEvent::silent_progress(0, 0, "現在のファイル状態を確認しています..."),
    );
    let directories =
        match available_directory_paths(&state, "skipped during scan preview").await {
            Ok(directories) => directories,
            Err(error) => {
                emit_progress(
                    &app,
                    SCAN_PREVIEW_PROGRESS_CHANNEL,
                    ProgressEvent::silent_done("差分の確認に失敗しました"),
                );
                return Err(error);
            }
        };
    let walk_progress = walk_progress_callback(
        app.clone(),
        SCAN_PREVIEW_PROGRESS_CHANNEL,
        "現在のファイル状態を確認しています...",
    );
    let result = scanner::preview_scan(&state.shared, &directories, Some(walk_progress)).await;
    emit_progress(
        &app,
        SCAN_PREVIEW_PROGRESS_CHANNEL,
        ProgressEvent::silent_done("差分の確認が完了しました"),
    );
    Ok(result)
}

#[tauri::command]
pub async fn scan_directories(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ScanResult, String> {
    emit_progress(
        &app,
        "scan-progress",
        ProgressEvent::indeterminate("フォルダの接続を確認中..."),
    );
    let directories = match available_directory_paths(&state, "skipped during scan").await {
        Ok(directories) => directories,
        Err(error) => {
            emit_progress(
                &app,
                "scan-progress",
                ProgressEvent::silent_done("スキャンに失敗しました"),
            );
            return Err(error);
        }
    };
    emit_progress(
        &app,
        "scan-progress",
        ProgressEvent::silent_progress(0, 0, "ディレクトリを走査中..."),
    );
    let walk_progress =
        walk_progress_callback(app.clone(), "scan-progress", "ディレクトリを走査中...");
    let handle = app.clone();
    let result = scanner::comprehensive_scan(
        &state.shared,
        &directories,
        Some(walk_progress),
        move |current, total, message| {
            emit_progress(
                &handle,
                "scan-progress",
                ProgressEvent::progress_message(current, total, message),
            );
        },
    )
    .await;
    for deleted_path in &result.deleted_videos {
        if !state.shared.db.remove_video_by_path(deleted_path) {
            eprintln!("Failed to remove deleted video: {deleted_path}");
        }
    }
    if !result.errors.is_empty() {
        let details = result
            .errors
            .iter()
            .map(|e| format!("ファイル: {}\nエラー: {}", e.file_path, e.error))
            .collect::<Vec<_>>()
            .join("\n\n");
        eprintln!("スキャンエラー ({}件):\n{details}", result.errors.len());
    }
    let mut details: Vec<String> = Vec::new();
    if !result.new_videos.is_empty() {
        details.push(format!("新規: {}件", result.new_videos.len()));
    }
    if !result.updated_videos.is_empty() {
        details.push(format!("更新: {}件", result.updated_videos.len()));
    }
    if !result.reprocessed_videos.is_empty() {
        details.push(format!("再処理: {}件", result.reprocessed_videos.len()));
    }
    if !result.deleted_videos.is_empty() {
        details.push(format!("削除: {}件", result.deleted_videos.len()));
    }
    if !result.errors.is_empty() {
        details.push(format!("エラー: {}件", result.errors.len()));
    }
    let message = if details.is_empty() {
        "スキャンが完了しました（変更はありませんでした）".to_string()
    } else {
        format!("スキャンが完了しました ({})", details.join(", "))
    };
    let toast_type = if !result.errors.is_empty() {
        "warning"
    } else if details.is_empty() {
        "info"
    } else {
        "success"
    };
    emit_progress(&app, "scan-progress", ProgressEvent::done(message, toast_type));
    Ok(ScanResult {
        total_new: result.new_videos.len() as i64,
        total_updated: result.updated_videos.len() as i64,
        total_reprocessed: result.reprocessed_videos.len() as i64,
        total_deleted: result.deleted_videos.len() as i64,
        total_processed: None,
        total_errors: Some(result.errors.len() as i64),
        errors: result.errors,
    })
}

#[tauri::command]
pub async fn rescan_all_videos(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ScanResult, String> {
    emit_progress(
        &app,
        "rescan-progress",
        ProgressEvent::indeterminate("フォルダの接続を確認中..."),
    );
    let directories = match available_directory_paths(&state, "skipped during rescan").await {
        Ok(directories) => directories,
        Err(error) => {
            emit_progress(
                &app,
                "rescan-progress",
                ProgressEvent::silent_done("再スキャンに失敗しました"),
            );
            return Err(error);
        }
    };
    emit_progress(
        &app,
        "rescan-progress",
        ProgressEvent::silent_progress(0, 0, "ディレクトリを走査中..."),
    );
    let walk_progress =
        walk_progress_callback(app.clone(), "rescan-progress", "ディレクトリを走査中...");
    let handle = app.clone();
    let result = scanner::force_rescan_all(
        &state.shared,
        &directories,
        Some(walk_progress),
        move |current, total, message| {
            emit_progress(
                &handle,
                "rescan-progress",
                ProgressEvent::progress_message(current, total, message),
            );
        },
    )
    .await;
    for deleted_path in &result.deleted_videos {
        let _ = state.shared.db.remove_video_by_path(deleted_path);
    }
    if !result.errors.is_empty() {
        let details = result
            .errors
            .iter()
            .map(|e| format!("ファイル: {}\nエラー: {}", e.file_path, e.error))
            .collect::<Vec<_>>()
            .join("\n\n");
        eprintln!("再スキャンエラー ({}件):\n{details}", result.errors.len());
    }
    let mut rescan_details = vec![format!("処理: {}件", result.total_processed)];
    if result.total_updated > 0 {
        rescan_details.push(format!("更新: {}件", result.total_updated));
    }
    if !result.deleted_videos.is_empty() {
        rescan_details.push(format!("削除: {}件", result.deleted_videos.len()));
    }
    if result.total_errors > 0 {
        rescan_details.push(format!("エラー: {}件", result.total_errors));
    }
    let (message, toast_type) = if result.total_processed == 0 {
        (
            "再スキャン対象の動画はありませんでした".to_string(),
            "info",
        )
    } else {
        (
            format!(
                "再スキャンが完了しました ({}）。不足しているサムネイルを生成します",
                rescan_details.join(", ")
            ),
            if result.total_errors > 0 {
                "warning"
            } else {
                "success"
            },
        )
    };
    emit_progress(
        &app,
        "rescan-progress",
        ProgressEvent::done(message, toast_type),
    );

    // 変更のない動画のサムネイルは再スキャンで保持されるため、不足分だけを生成する
    match state.shared.db.get_videos_without_thumbnails_count() {
        Ok(total_videos) => {
            let thumbnail_results = generate_thumbnails_batch(
                &state.shared,
                &app,
                ThumbFetch::Missing,
                "自動サムネイル生成",
                total_videos,
            )
            .await;
            let (message, toast_type) = if !thumbnail_results.is_empty() {
                (
                    format!(
                        "サムネイル生成が完了しました ({}件)",
                        thumbnail_results.len()
                    ),
                    "success",
                )
            } else {
                ("サムネイル生成の対象はありませんでした".to_string(), "info")
            };
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::Done {
                    message,
                    type_: Some(toast_type.to_string()),
                    silent: Some(thumbnail_results.is_empty()),
                },
            );
        }
        Err(e) => {
            eprintln!("Error during automatic thumbnail generation: {e}");
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::done("自動サムネイル生成でエラーが発生しました", "warning"),
            );
        }
    }

    Ok(ScanResult {
        total_new: 0,
        total_updated: result.total_updated,
        total_reprocessed: result.total_processed,
        total_deleted: result.deleted_videos.len() as i64,
        total_processed: Some(result.total_processed),
        total_errors: Some(result.total_errors),
        errors: result.errors,
    })
}

// ---------- コマンド: サムネイル ----------

#[tauri::command]
pub async fn generate_thumbnails(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ThumbnailResult>, String> {
    let total = state.shared.db.get_videos_without_thumbnails_count()?;
    let results = generate_thumbnails_batch(
        &state.shared,
        &app,
        ThumbFetch::Missing,
        "サムネイル生成",
        total,
    )
    .await;
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::Done {
            message: if results.is_empty() {
                "サムネイル生成の対象はありませんでした".to_string()
            } else {
                format!("サムネイル生成が完了しました ({}件)", results.len())
            },
            type_: Some(if results.is_empty() {
                "info".to_string()
            } else {
                "success".to_string()
            }),
            silent: Some(results.is_empty()),
        },
    );
    Ok(results)
}

#[tauri::command]
pub async fn regenerate_all_thumbnails(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ThumbnailResult>, String> {
    let total = state.shared.db.video_count()?;
    let results = generate_thumbnails_batch(
        &state.shared,
        &app,
        ThumbFetch::All,
        "サムネイル再生成",
        total,
    )
    .await;
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::Done {
            message: if results.is_empty() {
                "サムネイル再生成の対象はありませんでした".to_string()
            } else {
                format!("サムネイル再生成が完了しました ({}件)", results.len())
            },
            type_: Some(if results.is_empty() {
                "info".to_string()
            } else {
                "success".to_string()
            }),
            silent: Some(results.is_empty()),
        },
    );
    Ok(results)
}

#[tauri::command]
pub async fn regenerate_thumbnails_for_videos(
    app: AppHandle,
    state: State<'_, AppState>,
    video_ids: Vec<i64>,
) -> Result<Vec<ThumbnailResult>, String> {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut ids: Vec<i64> = Vec::new();
    for id in video_ids {
        if seen.insert(id) {
            ids.push(id);
        }
    }
    let mut videos: Vec<crate::models::Video> = Vec::new();
    for id in &ids {
        if let Some(video) = state.shared.db.get_video(*id)? {
            videos.push(video);
        }
    }
    let total = videos.len() as i64;
    let mut results: Vec<ThumbnailResult> = Vec::new();
    let mut processed = 0i64;
    for chunk in videos.chunks(3) {
        for video in chunk {
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::progress_file(
                    processed,
                    total,
                    format!("選択動画のサムネイル再生成中: {}", video.filename),
                    video.filename.clone(),
                ),
            );
        }
        let mut futures = Vec::new();
        for video in chunk {
            let shared_clone = state.shared.clone();
            let record = ThumbnailGenerationRecord {
                id: video.id,
                path: video.path.clone(),
                filename: video.filename.clone(),
                duration: video.duration,
            };
            futures.push(async move {
                thumbnail::generate_thumbnails(&shared_clone, &record).await
            });
        }
        let chunk_results = join_all(futures).await;
        for (video, result) in chunk.iter().zip(chunk_results) {
            if let Ok(generated) = result {
                thumbnail::emit_thumbnail_updated(
                    &app,
                    video.id,
                    Some(&generated.main_thumbnail),
                    Some(&generated.chapter_thumbnails),
                );
                results.push(generated);
            } else {
                eprintln!("Error regenerating selected thumbnail: {}", video.path);
            }
            processed += 1;
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::progress_file(
                    processed,
                    total,
                    format!("選択動画のサムネイル再生成完了: {}", video.filename),
                    video.filename.clone(),
                ),
            );
        }
    }
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::done(
            if videos.is_empty() {
                "サムネイル再生成の対象はありませんでした".to_string()
            } else {
                format!(
                    "選択動画のサムネイル再生成が完了しました ({}/{total}件)",
                    results.len()
                )
            },
            if results.len() as i64 == total {
                "success"
            } else {
                "warning"
            },
        ),
    );
    Ok(results)
}

#[tauri::command]
pub async fn generate_incomplete_thumbnails(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<IncompleteThumbnailsResult, String> {
    const BATCH_SIZE: i64 = 50;
    let total_count = state.shared.db.get_incomplete_thumbnails_count()?;
    let mut generated = 0i64;
    let mut processed = 0i64;
    let mut after_id = 0i64;
    if total_count > 0 {
        emit_progress(
            &app,
            "thumbnail-progress",
            ProgressEvent::Progress {
                current: 0,
                total: total_count,
                message: Some(format!("不完全なサムネイルを補完中 (0/{total_count})")),
                file: None,
                detail_current: None,
                detail_total: None,
                silent: Some(true),
            },
        );
    }
    loop {
        let videos = state
            .shared
            .db
            .get_incomplete_thumbnails_page(BATCH_SIZE, after_id)?;
        if videos.is_empty() {
            break;
        }
        for chunk in videos.chunks(3) {
            let mut futures = Vec::new();
            for video in chunk {
                let shared_clone = state.shared.clone();
                let record = scan_record_to_thumb(video);
                futures.push(async move {
                    thumbnail::generate_thumbnails(&shared_clone, &record).await
                });
            }
            let chunk_results = join_all(futures).await;
            for (video, result) in chunk.iter().zip(chunk_results) {
                let message = match result {
                    Ok(generated_result) => {
                        thumbnail::emit_thumbnail_updated(
                            &app,
                            video.id,
                            Some(&generated_result.main_thumbnail),
                            Some(&generated_result.chapter_thumbnails),
                        );
                        generated += 1;
                        format!("サムネイル補完完了: {}", video.filename)
                    }
                    Err(error) => {
                        eprintln!(
                            "Error generating incomplete thumbnail for {}: {error}",
                            video.path
                        );
                        format!("サムネイル補完エラー: {}", video.filename)
                    }
                };
                processed += 1;
                emit_progress(
                    &app,
                    "thumbnail-progress",
                    ProgressEvent::Progress {
                        current: processed,
                        total: total_count,
                        message: Some(message),
                        file: Some(video.filename.clone()),
                        detail_current: None,
                        detail_total: None,
                        silent: Some(true),
                    },
                );
            }
        }
        after_id = videos.last().unwrap().id;
        if (videos.len() as i64) < BATCH_SIZE {
            break;
        }
    }
    let (message, toast_type, silent) = if total_count == 0 {
        ("補完が必要なサムネイルはありませんでした".to_string(), "info", true)
    } else if generated < total_count {
        (
            format!("一部のサムネイルを補完できませんでした ({generated}/{total_count})"),
            "warning",
            false,
        )
    } else {
        (
            format!("不完全なサムネイルを補完しました ({generated}/{total_count})"),
            "info",
            false,
        )
    };
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::Done {
            message,
            type_: Some(toast_type.to_string()),
            silent: Some(silent),
        },
    );
    Ok(IncompleteThumbnailsResult {
        total: total_count,
        generated,
    })
}

#[tauri::command]
pub async fn repair_thumbnail(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<bool, String> {
    if video_id <= 0 {
        return Err("Invalid video ID".to_string());
    }
    let already_pending = {
        match state.shared.pending_thumbnail_repairs.lock() {
            Ok(mut set) => !set.insert(video_id),
            Err(_) => false,
        }
    };
    if already_pending {
        // 同一動画の補修が進行中なら完了を待って成功扱いにする
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let still_pending = state
                .shared
                .pending_thumbnail_repairs
                .lock()
                .map(|set| set.contains(&video_id))
                .unwrap_or(false);
            if !still_pending {
                break;
            }
        }
        return Ok(true);
    }

    let result = async {
        // この future がキャンセル・panic で drop されても pending フラグを必ず解除する
        struct PendingRepairGuard {
            shared: Arc<Shared>,
            video_id: i64,
        }
        impl Drop for PendingRepairGuard {
            fn drop(&mut self) {
                if let Ok(mut set) = self.shared.pending_thumbnail_repairs.lock() {
                    set.remove(&self.video_id);
                }
            }
        }
        let _guard = PendingRepairGuard {
            shared: state.shared.clone(),
            video_id,
        };

        let Some(video) = state.shared.db.get_video(video_id)? else {
            return Ok(false);
        };
        emit_progress(
            &app,
            "thumbnail-progress",
            ProgressEvent::Progress {
                current: 0,
                total: 1,
                message: Some(format!("サムネイルを補修中: {}", video.filename)),
                file: Some(video.filename.clone()),
                detail_current: None,
                detail_total: None,
                silent: Some(true),
            },
        );
        let record = ThumbnailGenerationRecord {
            id: video.id,
            path: video.path.clone(),
            filename: video.filename.clone(),
            duration: video.duration,
        };
        match thumbnail::generate_thumbnails(&state.shared, &record).await {
            Ok(repaired) => {
                thumbnail::emit_thumbnail_updated(
                    &app,
                    video.id,
                    Some(&repaired.main_thumbnail),
                    Some(&repaired.chapter_thumbnails),
                );
                emit_progress(
                    &app,
                    "thumbnail-progress",
                    ProgressEvent::Done {
                        message: format!("サムネイルを補修しました: {}", video.filename),
                        type_: Some("success".to_string()),
                        silent: Some(true),
                    },
                );
                Ok(true)
            }
            Err(e) => {
                eprintln!("Error repairing thumbnail for {}: {e}", video.path);
                emit_progress(
                    &app,
                    "thumbnail-progress",
                    ProgressEvent::done(
                        format!("サムネイルの補修に失敗しました: {}", video.filename),
                        "error",
                    ),
                );
                Ok(false)
            }
        }
    }
    .await;

    result
}

#[tauri::command]
pub fn update_thumbnail_settings(state: State<'_, AppState>, settings: ThumbnailSettings) -> bool {
    state.shared.update_settings(&settings);
    true
}

#[tauri::command]
pub fn cleanup_thumbnails(state: State<'_, AppState>) -> Result<CleanupThumbnailsResult, String> {
    thumbnail::cleanup_thumbnails(&state.shared)
}

#[tauri::command]
pub async fn generate_preview_thumbnail(
    state: State<'_, AppState>,
    video_path: String,
    timestamp: f64,
) -> Result<String, String> {
    let preview_dir = state.shared.preview_temp_dir.clone();
    std::fs::create_dir_all(&preview_dir)
        .map_err(|e| format!("プレビュー用フォルダを作成できません: {e}"))?;
    let counter = state.shared.preview_counter.fetch_add(1, Ordering::SeqCst);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let preview_path = preview_dir.join(format!(
        "movie-library-preview-{}-{millis}-{counter:x}.jpg",
        std::process::id()
    ));
    // シークバーのプレビューは最寄りキーフレームで十分（長い GOP の動画でも高速）
    thumbnail::generate_single_thumbnail(
        &state.shared,
        Path::new(&video_path),
        &preview_path,
        timestamp,
        true,
    )
    .await?;
    Ok(preview_path.to_string_lossy().to_string())
}

#[tauri::command]
pub fn delete_preview_thumbnail(
    state: State<'_, AppState>,
    preview_path: String,
) -> Result<bool, String> {
    let preview_dir_abs = match std::fs::canonicalize(&state.shared.preview_temp_dir) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let requested = Path::new(&preview_path);
    let name = requested
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext_ok = requested
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase() == "jpg")
        .unwrap_or(false);
    if !name.starts_with("movie-library-preview-") || !ext_ok {
        return Err("Invalid preview thumbnail path".to_string());
    }
    // 親ディレクトリを canonicalize して `..` や symlink で preview ディレクトリ外へ
    // 抜けないことを確認する（file 名自体は検証済みのものを付け直す）。
    let parent = requested
        .parent()
        .ok_or_else(|| "Invalid preview thumbnail path".to_string())?;
    let parent_abs = match std::fs::canonicalize(parent) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    if !parent_abs.starts_with(&preview_dir_abs) {
        return Err("Invalid preview thumbnail path".to_string());
    }
    let target_path = parent_abs.join(&name);
    match std::fs::remove_file(&target_path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
pub async fn regenerate_main_thumbnail(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<Option<crate::models::Video>, String> {
    let video = state
        .shared
        .db
        .get_video(video_id)?
        .ok_or_else(|| "Video not found".to_string())?;
    let timestamp = video.duration as f64 * (0.1 + rand_unit() * 0.8);
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::silent_progress(0, 1, "メインサムネイルを生成中..."),
    );
    match regenerate_main_thumbnail_at(&state.shared, video_id, timestamp).await {
        Ok(result) => {
            if let Some(video) = &result {
                thumbnail::emit_thumbnail_updated(
                    &app,
                    video.id,
                    video.thumbnail_path.as_deref(),
                    video.chapter_thumbnails.as_deref(),
                );
            }
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::silent_progress(1, 1, "メインサムネイルの生成が完了しました"),
            );
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::silent_done("メインサムネイルの生成が完了しました"),
            );
            Ok(result)
        }
        Err(e) => {
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::Done {
                    message: "メインサムネイルの生成に失敗しました".to_string(),
                    type_: Some("error".to_string()),
                    silent: Some(true),
                },
            );
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn regenerate_main_thumbnail_with_timestamp(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: i64,
    timestamp: f64,
) -> Result<Option<crate::models::Video>, String> {
    emit_progress(
        &app,
        "thumbnail-progress",
        ProgressEvent::silent_progress(0, 1, "指定位置のサムネイルを生成中..."),
    );
    match regenerate_main_thumbnail_at(&state.shared, video_id, timestamp).await {
        Ok(result) => {
            if let Some(video) = &result {
                thumbnail::emit_thumbnail_updated(
                    &app,
                    video.id,
                    video.thumbnail_path.as_deref(),
                    video.chapter_thumbnails.as_deref(),
                );
            }
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::silent_progress(1, 1, "指定位置のサムネイル生成が完了しました"),
            );
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::silent_done("指定位置のサムネイル生成が完了しました"),
            );
            Ok(result)
        }
        Err(e) => {
            emit_progress(
                &app,
                "thumbnail-progress",
                ProgressEvent::Done {
                    message: "指定位置のサムネイル生成に失敗しました".to_string(),
                    type_: Some("error".to_string()),
                    silent: Some(true),
                },
            );
            Err(e)
        }
    }
}

// ---------- コマンド: タグ ----------

#[tauri::command]
pub fn get_tags(state: State<'_, AppState>) -> Result<Vec<crate::models::Tag>, String> {
    state.shared.db.get_tags()
}

#[tauri::command]
pub fn add_tag_to_video(state: State<'_, AppState>, video_id: i64, tag_name: String) -> bool {
    state.shared.db.add_tag_to_video(video_id, &tag_name)
}

#[tauri::command]
pub fn remove_tag_from_video(state: State<'_, AppState>, video_id: i64, tag_name: String) -> bool {
    state.shared.db.remove_tag_from_video(video_id, &tag_name)
}

#[tauri::command]
pub fn add_tags_to_videos(
    state: State<'_, AppState>,
    video_ids: Vec<i64>,
    tag_names: Vec<String>,
) -> Result<BulkTagResult, String> {
    Ok(BulkTagResult {
        affected: state.shared.db.add_tags_to_videos(&video_ids, &tag_names)?,
    })
}

#[tauri::command]
pub fn remove_tags_from_videos(
    state: State<'_, AppState>,
    video_ids: Vec<i64>,
    tag_names: Vec<String>,
) -> Result<BulkTagResult, String> {
    Ok(BulkTagResult {
        affected: state
            .shared
            .db
            .remove_tags_from_videos(&video_ids, &tag_names)?,
    })
}

#[tauri::command]
pub fn apply_bulk_tag_changes(
    state: State<'_, AppState>,
    changes: Vec<BulkTagChange>,
) -> Result<BulkTagResult, String> {
    Ok(BulkTagResult {
        affected: state.shared.db.apply_bulk_tag_changes(&changes)?,
    })
}

#[tauri::command]
pub fn delete_tag(state: State<'_, AppState>, tag_name: String) -> bool {
    state.shared.db.delete_tag(&tag_name)
}

#[tauri::command]
pub fn update_tag(state: State<'_, AppState>, old_name: String, new_name: String) -> bool {
    state.shared.db.update_tag(&old_name, &new_name)
}

// ---------- コマンド: コンテナチェック / MP4 変換 ----------

fn extension_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

#[tauri::command]
pub async fn check_container_mismatches(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ContainerMismatchItem>, String> {
    let mut items: Vec<ContainerMismatchItem> = Vec::new();
    let total_videos = state.shared.db.video_count()?;
    if total_videos > 0 {
        emit_operation(
            &app,
            "container-check-progress",
            OperationProgress {
                current: 0,
                total: total_videos,
                message: format!("確認を準備中 (0/{total_videos})"),
                detail_current: None,
                detail_total: None,
                completed: None,
                type_: None,
                silent: Some(true),
            },
        );
    }
    const BATCH_SIZE: i64 = 100;
    let mut checked = 0i64;
    let mut after_id = 0i64;
    loop {
        let videos = state
            .shared
            .db
            .get_videos_for_container_check(BATCH_SIZE, after_id)?;
        if videos.is_empty() {
            break;
        }
        for video in &videos {
            let head = container::read_file_head(&video.path, 512);
            let kind = head
                .as_deref()
                .map(container::detect_container_kind)
                .unwrap_or(ContainerKind::Unknown);
            let extension = extension_of(&video.path);
            let verdict = container::classify_container(kind, &extension);
            let codec_status =
                playback::get_internal_playback_status(&video.path, Some(&video.codec));
            let native_playable =
                codec_status.playable && (kind == ContainerKind::Unknown || verdict.native_playable);
            if !(native_playable && !verdict.extension_mismatch) {
                let (convertible, conversion_mode, conversion_reason) =
                    match scanner::get_video_metadata(&state.shared, Path::new(&video.path)).await {
                        Ok(metadata) => {
                            let eligibility = remux::get_mp4_conversion_eligibility(&metadata);
                            (
                                eligibility.convertible,
                                eligibility.mode,
                                eligibility.reason,
                            )
                        }
                        Err(e) => (
                            false,
                            None,
                            Some(format!("ストリーム情報を取得できません: {e}")),
                        ),
                    };
                items.push(ContainerMismatchItem {
                    video_id: video.id,
                    path: video.path.clone(),
                    filename: video.filename.clone(),
                    size: video.size,
                    extension: extension.clone(),
                    detected_kind: kind.as_str().to_string(),
                    detected_label: if kind == ContainerKind::Unknown {
                        "未判定".to_string()
                    } else {
                        container::container_label(kind).to_string()
                    },
                    native_playable,
                    extension_mismatch: verdict.extension_mismatch,
                    convertible,
                    conversion_mode,
                    conversion_reason,
                });
            }
            checked += 1;
            emit_operation(
                &app,
                "container-check-progress",
                OperationProgress {
                    current: checked,
                    total: total_videos,
                    message: format!("確認中: {}", video.filename),
                    detail_current: None,
                    detail_total: None,
                    completed: None,
                    type_: None,
                    silent: None,
                },
            );
        }
        after_id = videos.last().unwrap().id;
        if (videos.len() as i64) < BATCH_SIZE {
            break;
        }
    }
    emit_operation(
        &app,
        "container-check-progress",
        OperationProgress {
            current: checked,
            total: total_videos,
            message: format!("確認が完了しました ({checked}/{total_videos})"),
            detail_current: None,
            detail_total: None,
            completed: Some(true),
            type_: None,
            silent: Some(true),
        },
    );
    Ok(items)
}

#[tauri::command]
pub async fn get_mp4_conversion_eligibility(
    state: State<'_, AppState>,
    video_id: i64,
) -> Result<Mp4ConversionEligibility, String> {
    let Some(video) = state.shared.db.get_video(video_id)? else {
        return Ok(Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("動画が見つかりません".to_string()),
        });
    };
    if video.hidden == Some(true) {
        return Ok(Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("動画が見つかりません".to_string()),
        });
    }
    if video.internal_playable == Some(true) {
        return Ok(Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("この動画は既に内蔵プレーヤーで直接再生できる見込みです".to_string()),
        });
    }
    match scanner::get_video_metadata(&state.shared, Path::new(&video.path)).await {
        Ok(metadata) => Ok(remux::get_mp4_conversion_eligibility(&metadata)),
        Err(e) => Ok(Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some(format!("ストリーム情報を取得できません: {e}")),
        }),
    }
}

fn emit_convert_progress(
    handle: &AppHandle,
    index: i64,
    total: i64,
    detail_current: Option<i64>,
    message: String,
    completed: bool,
) {
    emit_operation(
        handle,
        "container-convert-progress",
        OperationProgress {
            current: index,
            total,
            message,
            detail_current,
            detail_total: detail_current.map(|_| 100),
            completed: Some(completed),
            type_: None,
            silent: Some(true),
        },
    );
}

#[allow(clippy::too_many_arguments)]
async fn convert_one_video(
    shared: &Arc<Shared>,
    handle: &AppHandle,
    ffmpeg_path: &Path,
    video_id: i64,
    index: i64,
    total: i64,
    source_path: &mut String,
    output_path_slot: &mut Option<PathBuf>,
) -> Result<ConvertItemResult, String> {
    let video = shared
        .db
        .get_video(video_id)?
        .ok_or_else(|| "動画が見つかりません".to_string())?;
    *source_path = video.path.clone();
    if video.hidden == Some(true) {
        return Err("変換元の動画は既に一覧から除外されています".to_string());
    }
    if video.internal_playable == Some(true) {
        return Err("この動画は既に内蔵プレーヤーで直接再生できる見込みです".to_string());
    }
    let source_metadata =
        scanner::get_video_metadata(shared, Path::new(&video.path)).await?;
    let eligibility = remux::get_mp4_conversion_eligibility(&source_metadata);
    let mode = eligibility
        .mode
        .clone()
        .filter(|_| eligibility.convertible)
        .ok_or_else(|| {
            eligibility
                .reason
                .clone()
                .unwrap_or_else(|| "MP4 変換の対象外です".to_string())
        })?;
    let output_path = remux::find_converted_mp4_path(Path::new(&video.path))?;
    *output_path_slot = Some(output_path.clone());

    let conversion_label = if mode == "remux" {
        "無劣化リマックス"
    } else {
        "高品質 H.264/MP3 変換"
    };
    emit_convert_progress(
        handle,
        index,
        total,
        Some(0),
        format!("{conversion_label}を開始: {}", video.filename),
        false,
    );

    let duration = crate::media_parsers::parse_duration_value(
        source_metadata.format.duration.as_ref(),
    );
    let duration_opt = if duration > 0.0 { Some(duration) } else { None };
    let handle_clone = handle.clone();
    let filename_clone = video.filename.clone();
    let label_clone = conversion_label.to_string();
    let on_ffmpeg_progress = move |progress: Option<f64>| {
        match progress {
            None => emit_convert_progress(
                &handle_clone,
                index,
                total,
                None,
                format!("{label_clone}中: {filename_clone}"),
                false,
            ),
            Some(ratio) => {
                let detail_current = (ratio * 90.0).round().min(90.0) as i64;
                emit_convert_progress(
                    &handle_clone,
                    index,
                    total,
                    Some(detail_current),
                    format!("{label_clone}中 ({detail_current}%): {filename_clone}"),
                    false,
                );
            }
        }
    };

    if mode == "remux" {
        remux::remux_to_mp4(
            ffmpeg_path,
            Path::new(&video.path),
            &output_path,
            duration_opt,
            on_ffmpeg_progress,
        )
        .await?;
    } else {
        remux::transcode_to_mp4(
            ffmpeg_path,
            Path::new(&video.path),
            &output_path,
            duration_opt,
            on_ffmpeg_progress,
        )
        .await?;
    }
    emit_convert_progress(
        handle,
        index,
        total,
        Some(90),
        format!("品質・同期を検証中: {}", video.filename),
        false,
    );
    let converted_metadata =
        scanner::get_video_metadata(shared, &output_path).await?;
    remux::verify_converted_mp4(&source_metadata, &converted_metadata, &mode)?;
    if mode == "transcode" {
        remux::verify_high_quality_video(ffmpeg_path, Path::new(&video.path), &output_path)
            .await?;
    }
    let converted_video = scanner::process_file(shared, &output_path, true, None, false)
        .await?
        .ok_or_else(|| "変換後の動画をライブラリへ登録できませんでした".to_string())?;
    shared
        .db
        .inherit_converted_video(video_id, converted_video.id)?;
    if let Err(e) = shared.db.clear_video_hashes(video_id) {
        eprintln!(
            "Failed to clear source hashes after conversion ({}): {e}",
            video.path
        );
    }
    Ok(ConvertItemResult {
        path: video.path.clone(),
        ok: true,
        output_path: Some(output_path.to_string_lossy().to_string()),
        conversion_mode: Some(mode),
        error: None,
    })
}

#[tauri::command]
pub async fn convert_videos_to_mp4(
    app: AppHandle,
    state: State<'_, AppState>,
    video_ids: Vec<i64>,
) -> Result<ConvertVideosResult, String> {
    let ffmpeg_path = ffmpeg::get_ffmpeg_path(&state.shared)
        .ok_or_else(|| "FFmpeg binary not found".to_string())?;
    let mut seen: HashSet<i64> = HashSet::new();
    let mut unique_ids: Vec<i64> = Vec::new();
    for id in video_ids {
        if id > 0 && seen.insert(id) {
            unique_ids.push(id);
        }
    }
    let total = unique_ids.len() as i64;
    let mut items: Vec<ConvertItemResult> = Vec::new();
    let mut succeeded = 0i64;
    let mut failed = 0i64;
    if total > 0 {
        emit_convert_progress(&app, 0, total, Some(0), format!("変換を準備中 (0/{total})"), false);
    }
    for (index_usize, video_id) in unique_ids.iter().enumerate() {
        let index = index_usize as i64;
        let mut source_path = format!("(id:{video_id})");
        let mut output_path_slot: Option<PathBuf> = None;
        let outcome = convert_one_video(
            &state.shared,
            &app,
            &ffmpeg_path,
            *video_id,
            index,
            total,
            &mut source_path,
            &mut output_path_slot,
        )
        .await;
        match outcome {
            Ok(item) => {
                succeeded += 1;
                items.push(item);
            }
            Err(error) => {
                if let Some(output_path) = &output_path_slot {
                    let _ = state
                        .shared
                        .db
                        .remove_video_by_path(&output_path.to_string_lossy());
                    let _ = std::fs::remove_file(output_path);
                }
                failed += 1;
                items.push(ConvertItemResult {
                    path: source_path.clone(),
                    ok: false,
                    output_path: None,
                    conversion_mode: None,
                    error: Some(error),
                });
            }
        }
        let is_last = index + 1 == total;
        emit_convert_progress(
            &app,
            index + 1,
            total,
            if is_last { Some(100) } else { None },
            format!("変換完了 ({}/{})", index + 1, total),
            is_last,
        );
    }
    Ok(ConvertVideosResult {
        succeeded,
        failed,
        items,
    })
}

// ---------- コマンド: 重複検出 / 削除 ----------

#[tauri::command]
pub async fn find_duplicates(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DuplicateGroup>, String> {
    let generation = state.shared.duplicate_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let handle = app.clone();
    duplicates::find_duplicates(&state.shared, generation, move |current, total, message, dc, dt| {
        let _ = handle.emit(
            "duplicate-search-progress",
            DuplicateSearchProgress {
                current,
                total,
                message,
                detail_current: dc,
                detail_total: dt,
            },
        );
    })
    .await
    .map_err(error_string)
}

#[tauri::command]
pub fn cancel_duplicate_search(state: State<'_, AppState>) {
    state.shared.duplicate_generation.fetch_add(1, Ordering::SeqCst);
}

#[tauri::command]
pub async fn delete_videos(
    app: AppHandle,
    state: State<'_, AppState>,
    requests: Vec<DeleteVideoRequest>,
    move_to_trash: Option<bool>,
) -> Result<DeleteVideosResult, String> {
    let move_to_trash = move_to_trash.unwrap_or(true);
    let total = requests.len() as i64;
    let _ = app.emit(
        "delete-progress",
        DeleteProgress {
            current: 0,
            total,
            completed: None,
            message: None,
            detail_current: None,
            detail_total: None,
        },
    );
    let handle = app.clone();
    let (success, failed) = duplicates::delete_videos(
        &state.shared,
        &state.watcher,
        &requests,
        move_to_trash,
        move |event: duplicates::DeleteProgressEvent| {
            let _ = handle.emit(
                "delete-progress",
                DeleteProgress {
                    current: event.current,
                    total: event.total,
                    completed: None,
                    message: event.message,
                    detail_current: event.detail_current,
                    detail_total: event.detail_total,
                },
            );
        },
    )
    .await;
    let _ = app.emit(
        "delete-progress",
        DeleteProgress {
            current: total,
            total,
            completed: Some(true),
            message: Some(format!(
                "動画の削除が完了しました（{success}件成功、{failed}件失敗）"
            )),
            detail_current: None,
            detail_total: None,
        },
    );
    Ok(DeleteVideosResult { success, failed })
}

#[tauri::command]
pub async fn delete_library_videos(
    app: AppHandle,
    state: State<'_, AppState>,
    video_ids: Vec<i64>,
    move_to_trash: Option<bool>,
) -> Result<DeleteVideosResult, String> {
    let move_to_trash = move_to_trash.unwrap_or(true);
    let total = video_ids.len() as i64;
    let _ = app.emit(
        "delete-progress",
        DeleteProgress {
            current: 0,
            total,
            completed: None,
            message: None,
            detail_current: None,
            detail_total: None,
        },
    );
    let handle = app.clone();
    let (success, failed) = duplicates::delete_library_videos(
        &state.shared,
        &state.watcher,
        &video_ids,
        move_to_trash,
        move |current, total| {
            let _ = handle.emit(
                "delete-progress",
                DeleteProgress {
                    current,
                    total,
                    completed: None,
                    message: None,
                    detail_current: None,
                    detail_total: None,
                },
            );
        },
    )
    .await;
    let _ = app.emit(
        "delete-progress",
        DeleteProgress {
            current: total,
            total,
            completed: Some(true),
            message: Some(format!(
                "動画の削除が完了しました（{success}件成功、{failed}件失敗）"
            )),
            detail_current: None,
            detail_total: None,
        },
    );
    Ok(DeleteVideosResult { success, failed })
}
