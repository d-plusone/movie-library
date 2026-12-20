//! 動画スキャン（旧 src/scanner/VideoScanner.ts の移植）。
//! ffprobe でメタデータを取得し、DB へ upsert する。
//! NAS 切断時にサブディレクトリを読めなかった場合は、その配下の動画を
//! 「削除された」と誤判定しないよう保護する。

use crate::db::{
    iso_to_millis, systemtime_to_iso, systemtime_to_millis, VideoCreateData,
    VideoScanComparisonRecord,
};
use crate::ffmpeg;
use crate::media_parsers;
use crate::models::{FfprobeMetadata, ScanError};
use crate::network_mount;
use crate::path_resolver::path_key;
use crate::state::Shared;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

pub const SUPPORTED_EXTENSIONS: [&str; 15] = [
    ".mp4", ".avi", ".mkv", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".3gp",
    ".ogv", ".ts", ".mts", ".m2ts",
];

/// ffprobe などスキャン対象 1 件あたりの処理の同時実行数。
/// ネットワーク越しの ffprobe は 1 本あたり数百 ms かかるため、並列化で短縮する。
const PROCESS_CONCURRENCY: usize = 4;

/// 登録ディレクトリの存在確認（NAS 切断時に無限に待たないための上限）
const DIR_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// 1 ディレクトリの再帰走査の上限。巨大なライブラリでも通常は十分収まる値にし、
/// NAS 切断などで walkdir が固まった場合にスキャン全体がハングしないようにする。
const DIR_WALK_TIMEOUT: Duration = Duration::from_secs(180);
/// 1 ファイルの ffprobe の上限（NAS 切断などでプロセスが応答しない場合の保護）
const FFPROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// ディレクトリ走査で見つけた 1 ファイル分の情報。
/// 走査時の stat 結果を保持し、後段で同じファイルをもう一度 stat しないようにする。
#[derive(Debug, Clone)]
pub struct WalkedFile {
    pub path: PathBuf,
    /// 更新時刻（ミリ秒）。取得できなかった場合は 0
    pub modified_ms: i64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ProcessedVideo {
    pub id: i64,
    pub path: PathBuf,
    pub filename: String,
    pub title: String,
    pub duration: i64,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub codec: String,
    pub bitrate: i64,
    pub created_at: String,
    pub modified_at: String,
    pub added_at: String,
    pub is_new_video: bool,
    pub needs_thumbnails: bool,
}

pub fn is_video_file(file_path: &Path) -> bool {
    let Some(file_name) = file_path.file_name() else {
        return false;
    };
    let file_name = file_name.to_string_lossy();
    // macOS の隠しファイル（Resource Fork）・ドットファイル・システムファイルをスキップ
    if file_name.starts_with('.') {
        return false;
    }
    if matches!(
        file_name.as_ref(),
        ".DS_Store" | "Thumbs.db" | "desktop.ini" | ".AppleDouble" | ".localized"
    ) {
        return false;
    }
    let ext = file_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    SUPPORTED_EXTENSIONS.contains(&ext.as_str())
}

fn is_skipped_entry_name(name: &str) -> bool {
    name.starts_with('.')
        || name == "__MACOSX"
        || name == "System Volume Information"
        || name == "$RECYCLE.BIN"
}

pub struct ScanState {
    /// キーは [`crate::path_resolver::path_key`]（NFC 正規化したパス）。
    /// DB の表記とファイルシステムの表記が Unicode 正規化形だけ違う場合でも同一とみなす。
    pub existing_videos: HashMap<String, VideoScanComparisonRecord>,
    /// 再処理が必要な動画。開けるよう実ファイル側のパスを保持する。
    pub problematic_paths: HashSet<PathBuf>,
    pub all_current_files: Vec<WalkedFile>,
    pub deleted_paths: Vec<String>,
}

fn basename_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// ディレクトリを再帰的に走査してファイル一覧を返す。
/// - シンボリックリンク（ファイル/ディレクトリ双方）もリンク先を辿る
/// - ディレクトリの読み取りに失敗した場合は failedDirs に記録する
///   （呼び出し側はこの配下を削除判定から除外する）
/// - 実体の重複訪問（シンボリックリンクの循環）は canonical path で防止する
/// - on_progress には発見した動画ファイル数が定期的に渡される（NAS での長時間走査の可視化用）。
///   登録済み動画数を分母にした進捗と尺度を揃えるため、動画以外のファイルは数えない
pub fn get_all_files_with_progress<F>(directory: &Path, on_progress: F) -> (Vec<WalkedFile>, Vec<PathBuf>)
where
    F: Fn(usize),
{
    let mut files: Vec<WalkedFile> = Vec::new();
    let mut failed_dirs: Vec<PathBuf> = Vec::new();
    let mut discovered = 0usize;
    let mut last_report = Instant::now();
    let visited_real_dirs = std::cell::RefCell::new(HashSet::<PathBuf>::new());

    let walker = walkdir::WalkDir::new(directory)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                if let Ok(real) = std::fs::canonicalize(entry.path()) {
                    visited_real_dirs.borrow_mut().insert(real);
                }
                return true;
            }
            if is_skipped_entry_name(&entry.file_name().to_string_lossy()) {
                return false;
            }
            // 循環防止: 実体ディレクトリの二重訪問（symlink の循環）を枝刈りする
            if entry.file_type().is_dir() {
                if let Ok(real) = std::fs::canonicalize(entry.path()) {
                    let mut visited = visited_real_dirs.borrow_mut();
                    if visited.contains(&real) {
                        return false;
                    }
                    visited.insert(real);
                }
            }
            true
        });

    for entry in walker {
        match entry {
            Ok(entry) => {
                if entry.depth() == 0 {
                    continue;
                }
                if entry.file_type().is_file() {
                    // 走査時点のメタデータを保持し、後段での再 stat を避ける
                    let metadata = entry.metadata().ok();
                    let modified_ms = metadata
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .map(systemtime_to_millis)
                        .unwrap_or(0);
                    files.push(WalkedFile {
                        path: entry.path().to_path_buf(),
                        modified_ms,
                    });
                    if is_video_file(&entry.path()) {
                        discovered += 1;
                        if discovered % 256 == 0
                            || last_report.elapsed() >= Duration::from_millis(500)
                        {
                            last_report = Instant::now();
                            on_progress(discovered);
                        }
                    }
                }
            }
            Err(error) => {
                // 読み取りエラー後の再 stat は失敗し得るため、is_dir() の結果に依存せず
                // エラー対象を必ず failed_dirs に記録して配下の動画を削除判定から除外する。
                if let Some(path) = error.path() {
                    failed_dirs.push(path.to_path_buf());
                }
            }
        }
    }

    on_progress(discovered);
    (files, failed_dirs)
}

fn is_video_problematic(video: &VideoScanComparisonRecord) -> bool {
    video.width == 0
        || video.height == 0
        || video.duration == 0
        || video.codec.is_empty()
        || video.codec == "unknown"
        || video.fps == 0
}

const SCAN_PAGE_SIZE: i64 = 500;

/// 対象ディレクトリ配下の登録済み動画数を返す。
/// ディレクトリ走査中は正確な分母が確定しないため、この件数を進捗バーの推定分母に使う。
fn count_registered_videos_under(shared: &Arc<Shared>, directories: &[PathBuf]) -> usize {
    let resolved_dirs: Vec<String> = directories
        .iter()
        .map(|dir| {
            crate::path_resolver::resolve_path(dir)
                .to_string_lossy()
                .to_string()
        })
        .collect();
    let mut count = 0usize;
    let mut after_id = 0i64;
    loop {
        let page = match shared
            .db
            .get_videos_for_scan_comparison_page(SCAN_PAGE_SIZE, after_id)
        {
            Ok(page) => page,
            Err(e) => {
                eprintln!("Failed to count videos for scan progress: {e}");
                break;
            }
        };
        if page.is_empty() {
            break;
        }
        count += page
            .iter()
            .filter(|video| {
                resolved_dirs
                    .iter()
                    .any(|dir| network_mount::is_path_under_directory(&video.path, dir))
            })
            .count();
        after_id = page.last().unwrap().id;
        if (page.len() as i64) < SCAN_PAGE_SIZE {
            break;
        }
    }
    count
}

/// スキャン系メソッド共通の前処理。
/// `on_walk_progress` には (発見した動画ファイル数, 推定分母の登録済み動画数) が渡される。
pub async fn collect_scan_state(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
    errors: &mut Vec<ScanError>,
    context_label: &str,
    on_walk_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
) -> ScanState {
    let mut all_current_files: Vec<WalkedFile> = Vec::new();
    let mut scanned_dirs: HashSet<PathBuf> = HashSet::new();
    let mut failed_subdirs: HashSet<PathBuf> = HashSet::new();
    let mut discovered_total = 0usize;
    let expected_total = count_registered_videos_under(shared, directories);

    for dir in directories {
        // 登録ディレクトリの表記と実体が違う場合（Unicode 正規化形など）も解決して走査する
        let dir = &crate::path_resolver::resolve_path(dir);
        // アクセス可否（タイムアウト付き。NAS 切断時にここで固まらないようにする）
        match tokio::time::timeout(DIR_CHECK_TIMEOUT, tokio::fs::metadata(dir)).await {
            Ok(Ok(_)) => {
                let dir_for_task = dir.clone();
                let fallback_dir = dir.clone();
                let base = discovered_total;
                let progress = on_walk_progress.clone();
                let walk_result = tokio::time::timeout(
                    DIR_WALK_TIMEOUT,
                    tokio::task::spawn_blocking(move || {
                        get_all_files_with_progress(&dir_for_task, move |count| {
                            if let Some(callback) = &progress {
                                callback(base + count, expected_total);
                            }
                        })
                    }),
                )
                .await;
                let (files, failed) = match walk_result {
                    Ok(Ok(result)) => result,
                    Ok(Err(join_error)) => {
                        eprintln!(
                            "Directory walk task failed during {context_label}: {}: {join_error}",
                            dir.display()
                        );
                        errors.push(ScanError {
                            file_path: dir.to_string_lossy().to_string(),
                            error: format!("Directory scan task failed: {join_error}"),
                            error_code: None,
                            timestamp: crate::db::now_iso(),
                        });
                        (Vec::new(), vec![fallback_dir])
                    }
                    Err(_) => {
                        eprintln!(
                            "Directory walk timed out during {context_label}: {}",
                            dir.display()
                        );
                        errors.push(ScanError {
                            file_path: dir.to_string_lossy().to_string(),
                            error: format!(
                                "Directory scan timed out after {}s",
                                DIR_WALK_TIMEOUT.as_secs()
                            ),
                            error_code: Some("timeout".to_string()),
                            timestamp: crate::db::now_iso(),
                        });
                        // scanned_dirs に入れないことで、既存動画が削除扱いになるのを防ぐ
                        continue;
                    }
                };
                let mut video_count = 0usize;
                for file in files {
                    if is_video_file(&file.path) {
                        all_current_files.push(file);
                        video_count += 1;
                    }
                }
                discovered_total += video_count;
                scanned_dirs.insert(dir.clone());
                for failed_dir in failed {
                    eprintln!(
                        "Skipping inaccessible subdirectory during {context_label}: {}",
                        failed_dir.display()
                    );
                    errors.push(ScanError {
                        file_path: failed_dir.to_string_lossy().to_string(),
                        error: "Subdirectory could not be read during recursive scan (transient I/O error?)".to_string(),
                        error_code: None,
                        timestamp: crate::db::now_iso(),
                    });
                    failed_subdirs.insert(failed_dir);
                }
            }
            Ok(Err(error)) => {
                eprintln!(
                    "Skipping inaccessible directory during {context_label}: {}",
                    dir.display()
                );
                errors.push(ScanError {
                    file_path: dir.to_string_lossy().to_string(),
                    error: format!("Directory inaccessible: {error}"),
                    error_code: error.raw_os_error().map(|c| c.to_string()),
                    timestamp: crate::db::now_iso(),
                });
            }
            Err(_) => {
                eprintln!(
                    "Directory check timed out during {context_label}: {}",
                    dir.display()
                );
                errors.push(ScanError {
                    file_path: dir.to_string_lossy().to_string(),
                    error: format!(
                        "Directory check timed out after {}s",
                        DIR_CHECK_TIMEOUT.as_secs()
                    ),
                    error_code: Some("timeout".to_string()),
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    // NFC キー → 実ファイルパス（表記の揺れを吸収する）
    let current_files: HashMap<String, PathBuf> = all_current_files
        .iter()
        .map(|f| (path_key(&f.path.to_string_lossy()), f.path.clone()))
        .collect();

    let mut deleted_paths: Vec<String> = Vec::new();
    let mut existing_videos: HashMap<String, VideoScanComparisonRecord> = HashMap::new();
    let mut problematic_paths: HashSet<PathBuf> = HashSet::new();

    let mut after_id = 0i64;
    loop {
        let page = match shared
            .db
            .get_videos_for_scan_comparison_page(SCAN_PAGE_SIZE, after_id)
        {
            Ok(page) => page,
            Err(e) => {
                eprintln!("Failed to load videos for scan comparison: {e}");
                break;
            }
        };
        if page.is_empty() {
            break;
        }
        for existing in &page {
            let key = path_key(&existing.path);
            if let Some(fs_path) = current_files.get(&key) {
                if is_video_problematic(existing) {
                    problematic_paths.insert(fs_path.clone());
                }
                existing_videos.insert(key, existing.clone());
                continue;
            }
            let under_failed = failed_subdirs
                .iter()
                .any(|d| network_mount::is_path_under_directory(&existing.path, &d.to_string_lossy()));
            if under_failed {
                continue;
            }
            let belongs_to_scanned = scanned_dirs
                .iter()
                .any(|d| network_mount::is_path_under_directory(&existing.path, &d.to_string_lossy()));
            if belongs_to_scanned {
                deleted_paths.push(existing.path.clone());
            }
        }
        after_id = page.last().unwrap().id;
        if (page.len() as i64) < SCAN_PAGE_SIZE {
            break;
        }
    }

    ScanState {
        existing_videos,
        problematic_paths,
        all_current_files,
        deleted_paths,
    }
}

pub async fn get_video_metadata(shared: &Arc<Shared>, file_path: &Path) -> Result<FfprobeMetadata, String> {
    let ffprobe = ffmpeg::get_ffprobe_path(shared)
        .ok_or_else(|| "ffprobe not found".to_string())?;
    // -v error: 成功時は影響なし。失敗時に ffprobe の理由（moov atom not found 等）を
    // stderr から受け取り、エラーメッセージとして表示できるようにする。
    let args: Vec<String> = [
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(std::iter::once(
        crate::path_resolver::resolve_path(file_path).to_string_lossy().to_string(),
    ))
    .collect();
    let stdout = tokio::time::timeout(FFPROBE_TIMEOUT, ffmpeg::run_capture(&ffprobe, &args))
        .await
        .map_err(|_| {
            format!(
                "FFprobe がタイムアウトしました ({}s): {}",
                FFPROBE_TIMEOUT.as_secs(),
                file_path.display()
            )
        })??;
    serde_json::from_str::<FfprobeMetadata>(&stdout)
        .map_err(|e| format!("FFprobe の出力をパースできません: {e}"))
}

/// DB / ファイルシステムの状態収集だけを行い、差分件数を返す（プレビュー用）。
pub async fn preview_scan(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
    on_walk_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
) -> crate::models::ScanPreviewResult {
    let mut errors: Vec<ScanError> = Vec::new();
    let state = collect_scan_state(
        shared,
        directories,
        &mut errors,
        "preview",
        on_walk_progress,
    )
    .await;
    let mut already_counted: HashSet<String> = HashSet::new();
    let mut total_new = 0i64;
    let mut total_updated = 0i64;

    for walked in &state.all_current_files {
        let key = path_key(&walked.path.to_string_lossy());
        let Some(existing) = state.existing_videos.get(&key) else {
            total_new += 1;
            already_counted.insert(key);
            continue;
        };
        // 走査時に取得済みの mtime を使う（ここで再度 stat しない）
        let existing_ms = iso_to_millis(&existing.modified_at).unwrap_or(0);
        if existing_ms != walked.modified_ms {
            total_updated += 1;
            already_counted.insert(key);
        }
    }

    let total_reprocessed = state
        .problematic_paths
        .iter()
        .filter(|p| !already_counted.contains(&path_key(&p.to_string_lossy())))
        .count() as i64;

    crate::models::ScanPreviewResult {
        total_new,
        total_updated,
        total_deleted: state.deleted_paths.len() as i64,
        total_reprocessed,
        total_errors: errors.len() as i64,
        errors,
        scanned_directories: directories.len() as i64,
    }
}

#[derive(Default)]
pub struct ComprehensiveScanOutcome {
    pub new_videos: Vec<ProcessedVideo>,
    pub updated_videos: Vec<ProcessedVideo>,
    pub deleted_videos: Vec<String>,
    pub reprocessed_videos: Vec<ProcessedVideo>,
    pub errors: Vec<ScanError>,
}

pub async fn comprehensive_scan<F>(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
    on_walk_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    mut on_progress: F,
) -> ComprehensiveScanOutcome
where
    F: FnMut(i64, i64, String),
{
    let mut result = ComprehensiveScanOutcome::default();
    let state = collect_scan_state(
        shared,
        directories,
        &mut result.errors,
        "scan",
        on_walk_progress,
    )
    .await;
    result.deleted_videos.extend(state.deleted_paths.iter().cloned());

    let problematic_videos: Vec<PathBuf> = state.problematic_paths.iter().cloned().collect();
    // problematic は all_current_files の部分集合なので、総数は all_current_files の件数で足りる
    let total_files = state.all_current_files.len() as i64;
    let mut processed_count = 0i64;
    let mut already_processed: HashSet<String> = HashSet::new();

    // 変更が無いファイルは走査時の mtime だけで判定できるため、先に進捗だけ進める。
    // 変更・新規ファイルは ffprobe を並列実行するためのキューへ回す。
    let mut queue: Vec<(PathBuf, Option<VideoScanComparisonRecord>)> = Vec::new();
    let mut unchanged_count = 0i64;
    for walked in &state.all_current_files {
        let key = path_key(&walked.path.to_string_lossy());
        let existing = state.existing_videos.get(&key).cloned();
        // DB の表記と実ファイルの表記が正規化形だけ違う場合は、DB 側を実体に合わせる。
        // これをしないと以後のパス検索（監視・サムネイル生成）が外れて重複行が生まれる。
        if let Some(record) = &existing {
            let fs_path = walked.path.to_string_lossy();
            if record.path != fs_path {
                if let Err(e) = shared.db.update_video_path(record.id, &fs_path) {
                    eprintln!("Failed to normalize video path {}: {e}", record.path);
                }
            }
        }
        let needs_process = match &existing {
            None => true,
            Some(existing_video) => {
                iso_to_millis(&existing_video.modified_at).unwrap_or(0) != walked.modified_ms
            }
        };
        if needs_process {
            queue.push((walked.path.clone(), existing));
        } else if !state.problematic_paths.contains(&walked.path) {
            // 問題のある動画は mtime が同じでも後段で再処理するため、未変更に含めない
            unchanged_count += 1;
        }
    }
    // 変更なしファイルは一瞬で確認できるため、1 件ずつイベントを送らずまとめて進捗に反映する
    // （数万件でも IPC や再描画を溢れさせない）
    if unchanged_count > 0 {
        processed_count += unchanged_count;
        on_progress(
            processed_count,
            total_files,
            format!("変更なし: {unchanged_count} 件を確認"),
        );
    }
    if !queue.is_empty() {
        // 走査完了時点で正確な分母が確定したことを、最初の完了を待たずに反映する
        on_progress(
            processed_count,
            total_files,
            "メタデータを確認中...".to_string(),
        );
    }

    let mut join_set: JoinSet<(
        PathBuf,
        Option<VideoScanComparisonRecord>,
        Result<Option<ProcessedVideo>, String>,
    )> = JoinSet::new();
    let mut next = 0usize;
    loop {
        while join_set.len() < PROCESS_CONCURRENCY && next < queue.len() {
            let (path, existing) = queue[next].clone();
            let shared_clone = shared.clone();
            join_set.spawn(async move {
                let processed =
                    process_file(&shared_clone, &path, false, existing.as_ref(), existing.is_none())
                        .await;
                (path, existing, processed)
            });
            next += 1;
        }
        let Some(joined) = join_set.join_next().await else {
            break;
        };
        match joined {
            Ok((path, existing, processed)) => {
                processed_count += 1;
                on_progress(
                    processed_count,
                    total_files,
                    format!("スキャン中: {}", basename_of(&path)),
                );
                let key = path_key(&path.to_string_lossy());
                match processed {
                    Ok(Some(video)) => {
                        if existing.is_none() {
                            result.new_videos.push(video);
                        } else {
                            result.updated_videos.push(video);
                        }
                        already_processed.insert(key);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!("Error processing file: {}: {error}", path.display());
                        result.errors.push(ScanError {
                            file_path: key,
                            error,
                            error_code: None,
                            timestamp: crate::db::now_iso(),
                        });
                    }
                }
            }
            Err(join_error) => {
                processed_count += 1;
                on_progress(
                    processed_count,
                    total_files,
                    "スキャン処理が中断されました".to_string(),
                );
                result.errors.push(ScanError {
                    file_path: String::new(),
                    error: format!("スキャン処理が中断されました: {join_error}"),
                    error_code: None,
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    for problematic_path in problematic_videos {
        let key = path_key(&problematic_path.to_string_lossy());
        if already_processed.contains(&key) {
            continue;
        }
        processed_count += 1;
        let basename = basename_of(&problematic_path);
        on_progress(processed_count, total_files, format!("再処理: {basename}"));
        let existing = state.existing_videos.get(&key);
        match process_file(
            shared,
            &problematic_path,
            true,
            existing,
            existing.is_none(),
        )
        .await
        {
            Ok(Some(video)) => result.reprocessed_videos.push(video),
            Ok(None) => {}
            Err(error) => {
                eprintln!("Error reprocessing video: {}: {error}", problematic_path.display());
                result.errors.push(ScanError {
                    file_path: problematic_path.to_string_lossy().to_string(),
                    error,
                    error_code: None,
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    result
}

#[derive(Default)]
pub struct ForceRescanOutcome {
    pub processed_videos: Vec<ProcessedVideo>,
    pub updated_videos: Vec<ProcessedVideo>,
    pub deleted_videos: Vec<String>,
    pub total_processed: i64,
    pub total_updated: i64,
    pub total_errors: i64,
    pub errors: Vec<ScanError>,
}

pub async fn force_rescan_all<F>(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
    on_walk_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    mut on_progress: F,
) -> ForceRescanOutcome
where
    F: FnMut(i64, i64, String),
{
    let mut result = ForceRescanOutcome::default();
    let state = collect_scan_state(
        shared,
        directories,
        &mut result.errors,
        "rescan",
        on_walk_progress,
    )
    .await;
    result.deleted_videos.extend(state.deleted_paths.iter().cloned());

    let total_files = state.all_current_files.len() as i64;
    let mut processed_count = 0i64;
    if total_files > 0 {
        on_progress(0, total_files, "再スキャン中...".to_string());
    }

    let mut join_set: JoinSet<(
        PathBuf,
        Option<VideoScanComparisonRecord>,
        Result<Option<ProcessedVideo>, String>,
    )> = JoinSet::new();
    let mut next = 0usize;
    loop {
        while join_set.len() < PROCESS_CONCURRENCY && next < state.all_current_files.len() {
            let path = state.all_current_files[next].path.clone();
            let existing = state
                .existing_videos
                .get(&path_key(&path.to_string_lossy()))
                .cloned();
            if let Some(record) = &existing {
                let fs_path = path.to_string_lossy();
                if record.path != fs_path {
                    if let Err(e) = shared.db.update_video_path(record.id, &fs_path) {
                        eprintln!("Failed to normalize video path {}: {e}", record.path);
                    }
                }
            }
            let shared_clone = shared.clone();
            join_set.spawn(async move {
                let processed =
                    process_file(&shared_clone, &path, true, existing.as_ref(), existing.is_none())
                        .await;
                (path, existing, processed)
            });
            next += 1;
        }
        let Some(joined) = join_set.join_next().await else {
            break;
        };
        processed_count += 1;
        result.total_processed += 1;
        match joined {
            Ok((path, existing, processed)) => {
                on_progress(
                    processed_count,
                    total_files,
                    format!("再スキャン中: {}", basename_of(&path)),
                );
                match processed {
                    Ok(Some(video)) => {
                        let has_changes = match &existing {
                            Some(existing_video) => {
                                existing_video.duration != video.duration
                                    || existing_video.width != video.width
                                    || existing_video.height != video.height
                                    || existing_video.size != video.size
                                    || existing_video.title != video.title
                            }
                            None => true,
                        };
                        if has_changes {
                            result.total_updated += 1;
                            result.updated_videos.push(video.clone());
                        }
                        result.processed_videos.push(video);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        result.total_errors += 1;
                        eprintln!("Error processing video file: {}: {error}", path.display());
                        result.errors.push(ScanError {
                            file_path: path.to_string_lossy().to_string(),
                            error,
                            error_code: None,
                            timestamp: crate::db::now_iso(),
                        });
                    }
                }
            }
            Err(join_error) => {
                result.total_errors += 1;
                on_progress(processed_count, total_files, "再スキャン中...".to_string());
                result.errors.push(ScanError {
                    file_path: String::new(),
                    error: format!("再スキャン処理が中断されました: {join_error}"),
                    error_code: None,
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    result
}

fn resolve_video_title(existing: Option<&VideoScanComparisonRecord>, stem: &str) -> String {
    existing
        .map(|record| record.title.clone())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| stem.to_string())
}

/// 単一ファイルのメタデータを取得して DB へ upsert する。
/// 既存で未変更なら既存情報を返す。force の場合は常に再処理する。
///
/// `path_key_lookup_checked` が true の場合は、呼び出し側（スキャン）が既に
/// NFC 正規化キーで既存レコードを照合済みのため、DB 全体の再走査フォールバックを省略する。
pub async fn process_file(
    shared: &Arc<Shared>,
    file_path: &Path,
    force_reprocess: bool,
    existing_hint: Option<&VideoScanComparisonRecord>,
    path_key_lookup_checked: bool,
) -> Result<Option<ProcessedVideo>, String> {
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if file_name.starts_with('.') {
        return Ok(None);
    }

    let stats = tokio::time::timeout(DIR_CHECK_TIMEOUT, tokio::fs::metadata(file_path))
        .await
        .map_err(|_| format!("ファイル情報の取得がタイムアウトしました: {}", file_path.display()))?
        .map_err(|e| format!("ファイル情報を取得できません: {e}"))?;
    let mtime = stats.modified().unwrap_or_else(|_| std::time::SystemTime::now());
    let btime = stats.created().unwrap_or(mtime);
    let mtime_ms = systemtime_to_millis(mtime);

    // 既存レコード（呼び出し側のヒントがあればそれを使い、無ければ DB から引く）
    let existing_record = match existing_hint {
        Some(record) => Some(record.clone()),
        None => {
            let fs_path = file_path.to_string_lossy().to_string();
            let mut found = shared.db.get_video_by_path(&fs_path).map_err(|e| e)?;
            if found.is_none() && !path_key_lookup_checked && !fs_path.is_ascii() {
                // 正規化形の違いで見つからない場合: キー一致の行を探し、パスを実体に合わせる
                if let Some((id, _db_path)) = shared
                    .db
                    .find_video_id_by_path_key(&path_key(&fs_path))
                    .map_err(|e| e)?
                {
                    shared.db.update_video_path(id, &fs_path).map_err(|e| e)?;
                    found = shared.db.get_video_by_path(&fs_path).map_err(|e| e)?;
                }
            }
            found.map(|v| VideoScanComparisonRecord {
                id: v.id,
                path: v.path.clone(),
                title: v.title.clone(),
                duration: v.duration,
                size: v.size,
                width: v.width,
                height: v.height,
                fps: v.fps.unwrap_or(0),
                codec: v.codec.unwrap_or_default(),
                modified_at: v.modified_at.clone().unwrap_or_default(),
                thumbnail_path: v.thumbnail_path.clone(),
                chapter_thumbnails: v.chapter_thumbnails.clone().unwrap_or_default(),
            })
        }
    };

    if !force_reprocess {
        if let Some(existing) = &existing_record {
            if iso_to_millis(&existing.modified_at).unwrap_or(0) == mtime_ms {
                return Ok(Some(ProcessedVideo {
                    id: existing.id,
                    path: file_path.to_path_buf(),
                    filename: file_name.clone(),
                    title: if existing.title.is_empty() {
                        file_name.clone()
                    } else {
                        existing.title.clone()
                    },
                    duration: existing.duration,
                    size: existing.size,
                    width: existing.width,
                    height: existing.height,
                    fps: existing.fps,
                    codec: existing.codec.clone(),
                    bitrate: 0,
                    created_at: existing.modified_at.clone(),
                    modified_at: existing.modified_at.clone(),
                    added_at: existing.modified_at.clone(),
                    is_new_video: false,
                    needs_thumbnails: false,
                }));
            }
        }
    }

    let metadata = get_video_metadata(shared, file_path).await?;
    let video_stream = metadata
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"));
    let stream = video_stream.or_else(|| metadata.streams.first());

    let stem = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let duration = media_parsers::parse_duration_value(metadata.format.duration.as_ref()) as i64;
    let bitrate = media_parsers::parse_bitrate_value(metadata.format.bit_rate.as_ref());

    let (width, height, fps, codec) = match stream {
        Some(s) => (
            s.width.unwrap_or(0),
            s.height.unwrap_or(0),
            media_parsers::parse_frame_rate(s.r_frame_rate.as_deref()) as i64,
            s.codec_name.clone().unwrap_or_else(|| "unknown".to_string()),
        ),
        None => (0, 0, 0, "unknown".to_string()),
    };

    let created_iso = systemtime_to_iso(btime);
    let modified_iso = systemtime_to_iso(mtime);
    let now = crate::db::now_iso();

    // ファイルの更新時刻が変わっていない場合は中身も同じなので、既存サムネイルを保持する
    // （全動画再スキャンで全サムネイルを作り直さないため）。
    let preserved_thumbnails = existing_record
        .as_ref()
        .filter(|existing| iso_to_millis(&existing.modified_at).unwrap_or(0) == mtime_ms);
    let preserved_thumbnail_path = preserved_thumbnails
        .and_then(|existing| existing.thumbnail_path.clone())
        .filter(|path| !path.is_empty());
    let preserved_chapter_thumbnails = preserved_thumbnails
        .map(|existing| existing.chapter_thumbnails.clone());

    // 既存タイトル（ユーザーが編集した場合を含む）は再スキャンで上書きしない。
    // 新規登録時のみファイル名の stem をタイトルとして使う。
    let title = resolve_video_title(existing_record.as_ref(), &stem);

    let data = VideoCreateData {
        path: file_path.to_string_lossy().to_string(),
        filename: file_name.clone(),
        title: Some(title.clone()),
        duration: Some(duration),
        size: Some(stats.len() as i64),
        width: Some(width),
        height: Some(height),
        fps: Some(fps),
        codec: Some(codec.clone()),
        bitrate: Some(bitrate),
        created_at: Some(created_iso.clone()),
        modified_at: Some(modified_iso.clone()),
        thumbnail_path: preserved_thumbnail_path,
        chapter_thumbnails: preserved_chapter_thumbnails,
    };
    let video_id = shared
        .db
        .add_video(&data)
        .map_err(|e| format!("動画の登録に失敗しました: {e}"))?;
    let is_new = existing_record.is_none();

    Ok(Some(ProcessedVideo {
        id: video_id,
        path: file_path.to_path_buf(),
        filename: file_name,
        title,
        duration,
        size: stats.len() as i64,
        width,
        height,
        fps,
        codec,
        bitrate,
        created_at: created_iso,
        modified_at: modified_iso,
        added_at: now,
        is_new_video: is_new,
        needs_thumbnails: is_new,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_file_detection() {
        assert!(is_video_file(Path::new("/a/b/movie.MP4")));
        assert!(is_video_file(Path::new("/a/b/movie.mkv")));
        assert!(!is_video_file(Path::new("/a/b/._movie.mp4")));
        assert!(!is_video_file(Path::new("/a/b/.hidden.mp4")));
        assert!(!is_video_file(Path::new("/a/b/movie.txt")));
        assert!(!is_video_file(Path::new("/a/b/.DS_Store")));
    }

    #[test]
    fn walk_collects_metadata_and_reports_progress() {
        let dir = std::env::temp_dir().join(format!(
            "movie-library-walk-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"data").unwrap();

        let counts = std::cell::RefCell::new(Vec::<usize>::new());
        let (files, failed) =
            get_all_files_with_progress(&dir, |n| counts.borrow_mut().push(n));

        assert!(failed.is_empty());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, file);
        // 走査時の mtime を保持している（後段で再 stat しない）
        assert!(files[0].modified_ms > 0);
        assert_eq!(counts.borrow().last().copied(), Some(1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_records_inaccessible_directories_without_restat() {
        let missing = std::env::temp_dir().join(format!(
            "movie-library-walk-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&missing);
        let (files, failed) = get_all_files_with_progress(&missing, |_| {});
        assert!(files.is_empty());
        assert!(failed.contains(&missing));
    }

    #[test]
    fn preserves_existing_title_and_uses_stem_for_new_video() {
        let existing = VideoScanComparisonRecord {
            id: 1,
            path: "/a.mp4".to_string(),
            title: "ユーザーが編集したタイトル".to_string(),
            duration: 10,
            size: 1,
            width: 640,
            height: 480,
            fps: 30,
            codec: "h264".to_string(),
            modified_at: "2025-01-01T00:00:00.000Z".to_string(),
            thumbnail_path: None,
            chapter_thumbnails: Vec::new(),
        };
        assert_eq!(resolve_video_title(Some(&existing), "a"), "ユーザーが編集したタイトル");
        assert_eq!(resolve_video_title(None, "a"), "a");
    }

    #[test]
    fn problematic_detection() {
        let good = VideoScanComparisonRecord {
            id: 1,
            path: "/a.mp4".to_string(),
            title: "a".to_string(),
            duration: 10,
            size: 1,
            width: 640,
            height: 480,
            fps: 30,
            codec: "h264".to_string(),
            modified_at: "2025-01-01T00:00:00.000Z".to_string(),
            thumbnail_path: None,
            chapter_thumbnails: Vec::new(),
        };
        assert!(!is_video_problematic(&good));
        let mut bad = good.clone();
        bad.width = 0;
        assert!(is_video_problematic(&bad));
        let mut bad2 = good.clone();
        bad2.codec = "unknown".to_string();
        assert!(is_video_problematic(&bad2));
    }
}


#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn probe_real_library_scan() {
        let data_dir = std::path::PathBuf::from(
            "/private/var/folders/w8/7ct2y_4d69q9qrgksk_xp6vh0000gn/T/opencode/ml-realscan2",
        );
        let db = std::sync::Arc::new(crate::db::Db::open(&data_dir.join("movie-library.db")).unwrap());
        let shared = crate::state::Shared::new(db.clone(), data_dir.clone(), None, None);
        let dirs: Vec<PathBuf> = db
            .get_directories()
            .unwrap()
            .into_iter()
            .map(|d| PathBuf::from(d.path))
            .filter(|p| p.exists())
            .collect();
        let result = tauri::async_runtime::block_on(comprehensive_scan(&shared, &dirs, None, |_, _, _| {}));
        eprintln!(
            "scan: new={} updated={} reprocessed={} deleted={} errors={}",
            result.new_videos.len(), result.updated_videos.len(),
            result.reprocessed_videos.len(), result.deleted_videos.len(), result.errors.len()
        );
        for e in &result.errors {
            eprintln!("SCAN-ERROR: {} :: {}", e.file_path, e.error);
        }
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
