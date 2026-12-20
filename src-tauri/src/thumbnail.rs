//! サムネイル生成（旧 src/thumbnail/ThumbnailGenerator.ts の移植）。
//! ffmpeg の同時実行数はアプリ全体で制限する（Windows 2 / その他 4）。
//! 1 動画あたり最大 6 本（メイン + チャプター）の ffmpeg を起動するため、
//! サムネイル内部並列とバッチ並列の両方にこの上限が効く。

use crate::db::{safe_parse_chapter_thumbnails, ThumbnailGenerationRecord, VideoScanRecord};
use crate::ffmpeg;
use crate::models::{
    ChapterThumbnail, CleanupThumbnailsResult, ThumbnailResult, ThumbnailUpdatedEvent,
};
use crate::state::Shared;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter};

/// クリーンアップ対象から除外する「直近に書き込まれたファイル」の猶予期間（5 分）。
/// サムネイル生成はファイル書き込み後に DB 更新を行うため、その間にクリーンアップが
/// 走ると生成直後のファイルを孤立と誤判定しうる。
const THUMBNAIL_CLEANUP_GRACE: Duration = Duration::from_secs(5 * 60);

pub trait ThumbnailTarget {
    fn thumb_id(&self) -> i64;
    fn thumb_path(&self) -> PathBuf;
    fn thumb_duration(&self) -> i64;
}

impl ThumbnailTarget for ThumbnailGenerationRecord {
    fn thumb_id(&self) -> i64 {
        self.id
    }
    fn thumb_path(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }
    fn thumb_duration(&self) -> i64 {
        self.duration
    }
}

impl ThumbnailTarget for VideoScanRecord {
    fn thumb_id(&self) -> i64 {
        self.id
    }
    fn thumb_path(&self) -> PathBuf {
        PathBuf::from(&self.path)
    }
    fn thumb_duration(&self) -> i64 {
        self.duration
    }
}

pub fn ensure_thumbnails_directory(shared: &Shared) {
    let _ = std::fs::create_dir_all(&shared.thumbnails_dir);
}

/// サムネイル生成結果を renderer の動画一覧へ即時反映するイベントを送る。
/// 一括生成中でも 1 本終わるごとにカードへ画像が表示されるようにする。
pub fn emit_thumbnail_updated(
    handle: &AppHandle,
    video_id: i64,
    thumbnail_path: Option<&str>,
    chapter_thumbnails: Option<&[ChapterThumbnail]>,
) {
    let _ = handle.emit(
        "thumbnail-updated",
        ThumbnailUpdatedEvent {
            video_id,
            thumbnail_path: thumbnail_path.map(|p| p.to_string()),
            chapter_thumbnails: chapter_thumbnails.map(|c| c.to_vec()),
            updated_at: crate::db::now_iso(),
        },
    );
}

/// 1 枚のサムネイルを生成する。
/// `fast_seek` が true のときは `-skip_frame nokey` を付け、最寄りのキーフレームだけを
/// デコードする（チャプター/プレビュー用。長い GOP の 4K 動画でも大幅に高速）。
pub async fn generate_single_thumbnail(
    shared: &Arc<Shared>,
    video_path: &Path,
    output_path: &Path,
    timestamp: f64,
    fast_seek: bool,
) -> Result<String, String> {
    let ffmpeg_path = ffmpeg::get_ffmpeg_path(shared)
        .ok_or_else(|| "FFmpeg binary not found".to_string())?;
    let settings = shared.settings_snapshot();
    let width = settings.width.unwrap_or(1280);
    let height = settings.height.unwrap_or(720);
    let quality = settings.quality.unwrap_or(1);

    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let formatted_timestamp = format!("{timestamp:.1}");
    let threads = if cfg!(target_os = "windows") {
        "2"
    } else {
        "0"
    };
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:black"
    );
    let input_path = crate::path_resolver::resolve_path(video_path);
    let mut args: Vec<String> = vec![
        "-ss".to_string(),
        formatted_timestamp,
    ];
    if fast_seek {
        args.push("-skip_frame".to_string());
        args.push("nokey".to_string());
    }
    args.extend([
        "-i".to_string(),
        input_path.to_string_lossy().to_string(),
        "-threads".to_string(),
        threads.to_string(),
        "-vframes".to_string(),
        "1".to_string(),
        "-q:v".to_string(),
        quality.to_string(),
        "-vf".to_string(),
        filter,
        "-f".to_string(),
        "image2".to_string(),
        "-y".to_string(),
        output_path.to_string_lossy().to_string(),
    ]);

    let _permit = shared
        .ffmpeg_semaphore
        .acquire()
        .await
        .map_err(|_| "ffmpeg セマフォが閉じられています".to_string())?;
    ffmpeg::run_capture(&ffmpeg_path, &args)
        .await
        .map_err(|e| format!("Failed to generate thumbnail: {e}"))?;
    Ok(output_path.to_string_lossy().to_string())
}

/// 動画 1 本分のメイン + チャプターサムネイルを生成し DB を更新する。
pub async fn generate_thumbnails<T: ThumbnailTarget>(
    shared: &Arc<Shared>,
    video: &T,
) -> Result<ThumbnailResult, String> {
    ensure_thumbnails_directory(shared);
    let video_path = video.thumb_path();
    let duration = video.thumb_duration() as f64;
    let video_id = video.thumb_id();

    let main_thumbnail_path = shared.thumbnails_dir.join(format!("{video_id}_main.jpg"));
    let main_timestamp = duration * 0.05;
    generate_single_thumbnail(shared, &video_path, &main_thumbnail_path, main_timestamp, false)
        .await?;

    let ratios: [(f64, usize); 5] = [(0.20, 0), (0.35, 1), (0.50, 2), (0.65, 3), (0.80, 4)];
    let mut futures = Vec::new();
    for (ratio, index) in ratios {
        let shared_clone = shared.clone();
        let video_path_clone = video_path.clone();
        let chapter_path = shared.thumbnails_dir.join(format!("{video_id}_chapter_{index}.jpg"));
        let timestamp = duration * ratio;
        futures.push(async move {
            let result =
                generate_single_thumbnail(
                    &shared_clone,
                    &video_path_clone,
                    &chapter_path,
                    timestamp,
                    true,
                )
                .await;
            match result {
                Ok(_) => Some(ChapterThumbnail {
                    path: chapter_path.to_string_lossy().to_string(),
                    timestamp,
                    index: Some(index as i64),
                }),
                Err(error) => {
                    eprintln!(
                        "Failed to generate chapter thumbnail for {} (index {index}): {error}",
                        video_path_clone.display()
                    );
                    None
                }
            }
        });
    }
    let chapter_results = futures::future::join_all(futures).await;
    let chapter_thumbnails: Vec<ChapterThumbnail> =
        chapter_results.into_iter().flatten().collect();

    let main_str = main_thumbnail_path.to_string_lossy().to_string();
    if !shared.db.update_thumbnail_fields(
        video_id,
        Some(&main_str),
        Some(&chapter_thumbnails),
    ) {
        return Err(format!(
            "サムネイル情報をDBへ保存できませんでした (video_id: {video_id})"
        ));
    }

    Ok(ThumbnailResult {
        main_thumbnail: main_str,
        chapter_thumbnails,
    })
}

pub fn main_thumbnail_path(shared: &Shared, video_id: i64) -> PathBuf {
    shared.thumbnails_dir.join(format!("{video_id}_main.jpg"))
}

/// 不要なサムネイル画像を削除する。
/// 生成直後（5 分以内）のファイルは DB 未コミットとの競合を避けて対象外にする。
pub fn cleanup_thumbnails(shared: &Arc<Shared>) -> Result<CleanupThumbnailsResult, String> {
    let mut valid_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    const PAGE_SIZE: i64 = 500;
    let mut after_id = 0i64;
    loop {
        let page = shared
            .db
            .get_thumbnail_references_page(PAGE_SIZE, after_id)
            .map_err(|e| e)?;
        if page.is_empty() {
            break;
        }
        for (id, thumb, chapters) in &page {
            if let Some(t) = thumb {
                valid_paths.insert(PathBuf::from(t));
            }
            for chapter in safe_parse_chapter_thumbnails(chapters) {
                valid_paths.insert(PathBuf::from(chapter.path));
            }
            after_id = *id;
        }
        if (page.len() as i64) < PAGE_SIZE {
            break;
        }
    }

    let mut dirs: Vec<PathBuf> = vec![shared.thumbnails_dir.clone()];
    if let Some(parent) = shared.thumbnails_dir.parent() {
        dirs.push(parent.join("chapters"));
    }

    let mut removed_files = 0i64;
    let mut total_size = 0i64;
    let now = SystemTime::now();

    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_path = entry.path();
            let Ok(stats) = entry.metadata() else {
                continue;
            };
            if !stats.is_file() {
                continue;
            }
            // 生成直後ファイルの誤削除防止（DB コミット前のものを除外）
            if let Ok(mtime) = stats.modified() {
                if now.duration_since(mtime).unwrap_or_default() < THUMBNAIL_CLEANUP_GRACE {
                    continue;
                }
            }
            if !valid_paths.contains(&file_path) {
                total_size += stats.len() as i64;
                if std::fs::remove_file(&file_path).is_ok() {
                    removed_files += 1;
                }
            }
        }
        let _ = &now;
    }

    Ok(CleanupThumbnailsResult {
        removed_files,
        total_size,
    })
}

