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
use crate::state::Shared;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SUPPORTED_EXTENSIONS: [&str; 15] = [
    ".mp4", ".avi", ".mkv", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".3gp",
    ".ogv", ".ts", ".mts", ".m2ts",
];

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
    pub existing_videos: HashMap<String, VideoScanComparisonRecord>,
    pub problematic_paths: HashSet<String>,
    pub all_current_files: Vec<PathBuf>,
    pub deleted_paths: Vec<String>,
}

/// ディレクトリを再帰的に走査してファイル一覧を返す。
/// - シンボリックリンク（ファイル/ディレクトリ双方）もリンク先を辿る
/// - ディレクトリの読み取りに失敗した場合は failedDirs に記録する
///   （呼び出し側はこの配下を削除判定から除外する）
/// - 実体の重複訪問（シンボリックリンクの循環）は canonical path で防止する
pub fn get_all_files(directory: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut failed_dirs: Vec<PathBuf> = Vec::new();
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
                    files.push(entry.path().to_path_buf());
                }
            }
            Err(error) => {
                // パスがディレクトリらしければ failedDirs に記録し、削除判定から除外する。
                // ループ検出エラーなど broken symlink のファイル系エラーは無視する。
                if let Some(path) = error.path() {
                    if path.is_dir() {
                        failed_dirs.push(path.to_path_buf());
                    }
                }
            }
        }
    }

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

/// スキャン系メソッド共通の前処理。
pub async fn collect_scan_state(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
    errors: &mut Vec<ScanError>,
    context_label: &str,
) -> ScanState {
    let mut all_current_files: Vec<PathBuf> = Vec::new();
    let mut scanned_dirs: HashSet<PathBuf> = HashSet::new();
    let mut failed_subdirs: HashSet<PathBuf> = HashSet::new();

    for dir in directories {
        // アクセス可否（タイムアウトなしの単純チェック。NAS 切断時はここで失敗する）
        match tokio::fs::metadata(dir).await {
            Ok(_) => {
                let dir_for_task = dir.clone();
                let fallback_dir = dir.clone();
                let (files, failed) =
                    tokio::task::spawn_blocking(move || get_all_files(&dir_for_task))
                        .await
                        .unwrap_or_else(|_| (Vec::new(), vec![fallback_dir]));
                for file in files {
                    if is_video_file(&file) {
                        all_current_files.push(file);
                    }
                }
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
            Err(error) => {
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
        }
    }

    let current_file_paths: HashSet<String> = all_current_files
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let mut deleted_paths: Vec<String> = Vec::new();
    let mut existing_videos: HashMap<String, VideoScanComparisonRecord> = HashMap::new();
    let mut problematic_paths: HashSet<String> = HashSet::new();

    const PAGE_SIZE: i64 = 500;
    let mut after_id = 0i64;
    loop {
        let page = match shared
            .db
            .get_videos_for_scan_comparison_page(PAGE_SIZE, after_id)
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
            if current_file_paths.contains(&existing.path) {
                if is_video_problematic(existing) {
                    problematic_paths.insert(existing.path.clone());
                }
                existing_videos.insert(existing.path.clone(), existing.clone());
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
        if (page.len() as i64) < PAGE_SIZE {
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
    let args: Vec<String> = [
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain(std::iter::once(file_path.to_string_lossy().to_string()))
    .collect();
    let stdout = ffmpeg::run_capture(&ffprobe, &args).await?;
    serde_json::from_str::<FfprobeMetadata>(&stdout)
        .map_err(|e| format!("FFprobe の出力をパースできません: {e}"))
}

/// DB / ファイルシステムの状態収集だけを行い、差分件数を返す（プレビュー用）。
pub async fn preview_scan(
    shared: &Arc<Shared>,
    directories: &[PathBuf],
) -> crate::models::ScanPreviewResult {
    let mut errors: Vec<ScanError> = Vec::new();
    let state = collect_scan_state(shared, directories, &mut errors, "preview").await;
    let mut already_counted: HashSet<String> = HashSet::new();
    let mut total_new = 0i64;
    let mut total_updated = 0i64;

    for file_path in &state.all_current_files {
        let key = file_path.to_string_lossy().to_string();
        let Some(existing) = state.existing_videos.get(&key) else {
            total_new += 1;
            already_counted.insert(key);
            continue;
        };
        match tokio::fs::metadata(file_path).await {
            Ok(stats) => {
                let mtime_ms = stats
                    .modified()
                    .map(systemtime_to_millis)
                    .unwrap_or(0);
                let existing_ms = iso_to_millis(&existing.modified_at).unwrap_or(0);
                if existing_ms != mtime_ms {
                    total_updated += 1;
                    already_counted.insert(key);
                }
            }
            Err(error) => {
                errors.push(ScanError {
                    file_path: key,
                    error: error.to_string(),
                    error_code: error.raw_os_error().map(|c| c.to_string()),
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    let total_reprocessed = state
        .problematic_paths
        .iter()
        .filter(|p| !already_counted.contains(*p))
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
    mut on_progress: F,
) -> ComprehensiveScanOutcome
where
    F: FnMut(i64, i64, String),
{
    let mut result = ComprehensiveScanOutcome::default();
    let state = collect_scan_state(shared, directories, &mut result.errors, "scan").await;
    result.deleted_videos.extend(state.deleted_paths.iter().cloned());

    let problematic_videos: Vec<String> = state.problematic_paths.iter().cloned().collect();
    let total_files = (state.all_current_files.len() + problematic_videos.len()) as i64;
    let mut processed_count = 0i64;
    let mut already_processed: HashSet<String> = HashSet::new();

    for file_path in &state.all_current_files {
        processed_count += 1;
        let basename = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        on_progress(processed_count, total_files, basename.clone());

        let key = file_path.to_string_lossy().to_string();
        let existing = state.existing_videos.get(&key);
        let needs_process = match existing {
            None => true,
            Some(existing_video) => match tokio::fs::metadata(file_path).await {
                Ok(stats) => {
                    let mtime_ms = stats.modified().map(systemtime_to_millis).unwrap_or(0);
                    iso_to_millis(&existing_video.modified_at).unwrap_or(0) != mtime_ms
                }
                Err(_) => true,
            },
        };
        if !needs_process {
            continue;
        }
        match process_file(shared, file_path, false, existing).await {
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
                eprintln!("Error processing file: {}: {error}", file_path.display());
                result.errors.push(ScanError {
                    file_path: key.clone(),
                    error,
                    error_code: None,
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    for problematic_path in problematic_videos {
        if already_processed.contains(&problematic_path) {
            continue;
        }
        processed_count += 1;
        let path_buf = PathBuf::from(&problematic_path);
        let basename = path_buf
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        on_progress(processed_count, total_files, format!("再処理: {basename}"));
        let existing = state.existing_videos.get(&problematic_path);
        match process_file(shared, &path_buf, true, existing).await {
            Ok(Some(video)) => result.reprocessed_videos.push(video),
            Ok(None) => {}
            Err(error) => {
                eprintln!("Error reprocessing video: {problematic_path}: {error}");
                result.errors.push(ScanError {
                    file_path: problematic_path.clone(),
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
    mut on_progress: F,
) -> ForceRescanOutcome
where
    F: FnMut(i64, i64, String),
{
    let mut result = ForceRescanOutcome::default();
    let state = collect_scan_state(shared, directories, &mut result.errors, "rescan").await;
    result.deleted_videos.extend(state.deleted_paths.iter().cloned());

    let total_files = state.all_current_files.len() as i64;
    let mut processed_count = 0i64;
    for file_path in &state.all_current_files {
        processed_count += 1;
        result.total_processed += 1;
        let basename = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        on_progress(processed_count, total_files, basename);

        let key = file_path.to_string_lossy().to_string();
        let existing = state.existing_videos.get(&key);
        match process_file(shared, file_path, true, existing).await {
            Ok(Some(video)) => {
                let has_changes = match existing {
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
                eprintln!("Error processing video file: {}: {error}", file_path.display());
                result.errors.push(ScanError {
                    file_path: key,
                    error,
                    error_code: None,
                    timestamp: crate::db::now_iso(),
                });
            }
        }
    }

    result
}

/// 単一ファイルのメタデータを取得して DB へ upsert する。
/// 既存で未変更なら既存情報を返す。force の場合は常に再処理する。
pub async fn process_file(
    shared: &Arc<Shared>,
    file_path: &Path,
    force_reprocess: bool,
    existing_hint: Option<&VideoScanComparisonRecord>,
) -> Result<Option<ProcessedVideo>, String> {
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if file_name.starts_with('.') {
        return Ok(None);
    }

    let stats = tokio::fs::metadata(file_path)
        .await
        .map_err(|e| format!("ファイル情報を取得できません: {e}"))?;
    let mtime = stats.modified().unwrap_or_else(|_| std::time::SystemTime::now());
    let btime = stats.created().unwrap_or(mtime);
    let mtime_ms = systemtime_to_millis(mtime);

    // 既存レコード（呼び出し側のヒントがあればそれを使い、無ければ DB から引く）
    let existing_record = match existing_hint {
        Some(record) => Some(record.clone()),
        None => shared
            .db
            .get_video_by_path(&file_path.to_string_lossy())
            .map_err(|e| e)?
            .map(|v| VideoScanComparisonRecord {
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
            }),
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

    let data = VideoCreateData {
        path: file_path.to_string_lossy().to_string(),
        filename: file_name.clone(),
        title: Some(stem.clone()),
        duration: Some(duration),
        size: Some(stats.len() as i64),
        width: Some(width),
        height: Some(height),
        fps: Some(fps),
        codec: Some(codec.clone()),
        bitrate: Some(bitrate),
        created_at: Some(created_iso.clone()),
        modified_at: Some(modified_iso.clone()),
        thumbnail_path: None,
        chapter_thumbnails: None,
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
        title: stem,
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
