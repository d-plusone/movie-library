//! 重複動画検出と削除（旧 src/scanner/DuplicateDetector.ts の移植）。
//! 部分ハッシュ（サイズ+再生時間+先頭/中央/末尾）でグルーピングし、
//! 削除前には必ずバイト単位の完全一致を確認する。

use crate::db::safe_parse_chapter_thumbnails;
use crate::models::{DeleteVideoRequest, DuplicateGroup, DuplicateVideo};
use crate::state::Shared;
use md5::Digest;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// ファイル比較時に一度に読み込むバイト数
const COMPARE_CHUNK_SIZE: usize = 1024 * 1024;
/// ゴミ箱移動と SQLite 更新を同時に走らせる上限
const DELETE_CONCURRENCY: usize = 4;
const HASH_PAGE_SIZE: i64 = 500;
const HASH_CHUNK_SIZE: usize = 64 * 1024;

pub fn files_are_identical(path_a: &Path, path_b: &Path) -> bool {
    let mut file_a = match std::fs::File::open(path_a) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut file_b = match std::fs::File::open(path_b) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let len_a = file_a.metadata().map(|m| m.len()).unwrap_or(0);
    let len_b = file_b.metadata().map(|m| m.len()).unwrap_or(0);
    if len_a != len_b {
        return false;
    }
    let mut buf_a = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut buf_b = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut position = 0u64;
    while position < len_a {
        let want = std::cmp::min(COMPARE_CHUNK_SIZE as u64, len_a - position) as usize;
        let read_a = match file_a.read(&mut buf_a[..want]) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let read_b = match file_b.read(&mut buf_b[..want]) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if read_a != read_b || buf_a[..read_a] != buf_b[..read_b] {
            return false;
        }
        position += read_a as u64;
    }
    true
}

pub fn calculate_partial_hash(file_path: &Path) -> Result<String, String> {
    let mut hasher = md5::Md5::new();
    let file_size = std::fs::metadata(file_path)
        .map_err(|e| e.to_string())?
        .len();
    if file_size < (HASH_CHUNK_SIZE as u64) * 3 {
        let data = std::fs::read(file_path).map_err(|e| e.to_string())?;
        hasher.update(&data);
        return Ok(format!("{:x}", hasher.finalize()));
    }
    let mut file = std::fs::File::open(file_path).map_err(|e| e.to_string())?;
    let positions = [
        0u64,
        file_size / 2 - (HASH_CHUNK_SIZE as u64) / 2,
        file_size - HASH_CHUNK_SIZE as u64,
    ];
    for position in positions {
        file.seek(SeekFrom::Start(position))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; HASH_CHUNK_SIZE];
        file.read_exact(&mut buf).map_err(|e| e.to_string())?;
        hasher.update(&buf);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn throw_if_cancelled(shared: &Shared, generation: u64) -> Result<(), String> {
    if shared.duplicate_generation.load(Ordering::SeqCst) != generation {
        return Err("DUPLICATE_SEARCH_CANCELLED".to_string());
    }
    Ok(())
}

async fn update_partial_hashes<F>(
    shared: &Arc<Shared>,
    generation: u64,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(i64, i64),
{
    let total = shared
        .db
        .count_without_partial_hash()
        .map_err(|e| e)?;
    let mut completed = 0i64;
    let mut after_id = 0i64;
    on_progress(0, total);
    loop {
        throw_if_cancelled(shared, generation)?;
        let videos = shared
            .db
            .get_videos_without_partial_hash_page(HASH_PAGE_SIZE, after_id)
            .map_err(|e| e)?;
        if videos.is_empty() {
            break;
        }
        for chunk in videos.chunks(4) {
            throw_if_cancelled(shared, generation)?;
            let mut futures = Vec::new();
            for (id, path) in chunk {
                let id = *id;
                let path_buf = PathBuf::from(path);
                let shared_clone = shared.clone();
                futures.push(async move {
                    throw_if_cancelled(&shared_clone, generation)?;
                    if !path_buf.exists() {
                        return Ok(());
                    }
                    let log_path = path_buf.clone();
                    let hash =
                        tokio::task::spawn_blocking(move || calculate_partial_hash(&path_buf))
                            .await;
                    match hash {
                        Ok(Ok(hash)) => {
                            throw_if_cancelled(&shared_clone, generation)?;
                            let _ = shared_clone.db.set_partial_hash(id, &hash);
                        }
                        Ok(Err(e)) => eprintln!("Failed to hash {}: {e}", log_path.display()),
                        Err(e) => eprintln!("Failed to hash {}: {e}", log_path.display()),
                    }
                    Ok(())
                });
            }
            let results: Vec<Result<(), String>> = futures::future::join_all(futures).await;
            for result in results {
                let _ = result?;
                completed += 1;
                on_progress(completed, total);
            }
        }
        after_id = videos.last().unwrap().0;
        if (videos.len() as i64) < HASH_PAGE_SIZE {
            break;
        }
    }
    Ok(())
}


/// 重複を検索する。進捗は (current, total, message, detail_current, detail_total)。
pub async fn find_duplicates<F>(
    shared: &Arc<Shared>,
    generation: u64,
    mut on_progress: F,
) -> Result<Vec<DuplicateGroup>, String>
where
    F: FnMut(i64, i64, String, Option<i64>, Option<i64>),
{
    throw_if_cancelled(shared, generation)?;
    on_progress(0, 3, "部分ハッシュを更新中...".to_string(), None, None);
    update_partial_hashes(shared, generation, |current, total| {
        on_progress(0, 3, "部分ハッシュを更新中...".to_string(), Some(current), Some(total));
    })
    .await?;
    throw_if_cancelled(shared, generation)?;

    on_progress(1, 3, "動画情報を取得中...".to_string(), None, None);
    let mut groups: HashMap<String, Vec<crate::db::DuplicateDetectionRecord>> = HashMap::new();
    let mut after_id = 0i64;
    loop {
        let videos = shared
            .db
            .get_videos_for_duplicate_page(HASH_PAGE_SIZE, after_id)
            .map_err(|e| e)?;
        if videos.is_empty() {
            break;
        }
        let page_len = videos.len() as i64;
        after_id = videos.last().unwrap().id;
        for video in videos {
            throw_if_cancelled(shared, generation)?;
            if video.partial_hash.is_empty() {
                continue;
            }
            let key = format!(
                "{}_{}_{}",
                video.size, video.duration, video.partial_hash
            );
            groups.entry(key).or_default().push(video);
        }
        if page_len < HASH_PAGE_SIZE {
            break;
        }
    }

    on_progress(2, 3, "重複を検索中...".to_string(), None, None);
    let mut duplicate_groups: Vec<DuplicateGroup> = Vec::new();
    for (hash, video_group) in groups {
        if video_group.len() >= 2 {
            // 元実装の hash キーは `${size}_${duration}_${partialHash}` 形式。
            // フロントは表示に使わないためそのまま保持する。
            duplicate_groups.push(DuplicateGroup {
                hash,
                videos: video_group
                    .into_iter()
                    .map(|v| DuplicateVideo {
                        id: v.id,
                        path: v.path,
                        filename: v.filename,
                        size: v.size,
                        width: v.width,
                        height: v.height,
                        duration: v.duration,
                        partial_hash: v.partial_hash,
                        thumbnail_path: v.thumbnail_path,
                    })
                    .collect(),
            });
        }
    }
    on_progress(3, 3, "完了".to_string(), None, None);
    Ok(duplicate_groups)
}

pub fn remove_video_file(
    watcher: Option<&crate::watcher::WatcherService>,
    file_path: &Path,
    move_to_trash: bool,
) -> Result<(), String> {
    if let Some(watcher) = watcher {
        watcher.mark_expected_file_removal(file_path);
    }
    let result = if move_to_trash {
        trash::delete(file_path).map_err(|e| format!("ゴミ箱への移動に失敗しました: {e}"))
    } else {
        std::fs::remove_file(file_path).map_err(|e| format!("ファイルの削除に失敗しました: {e}"))
    };
    if result.is_err() {
        if let Some(watcher) = watcher {
            watcher.cancel_expected_file_removal(file_path);
        }
    }
    result
}

fn remove_thumbnails(thumbnail_path: Option<&str>, chapter_json: &str) {
    if let Some(path) = thumbnail_path {
        let _ = std::fs::remove_file(path);
    }
    for chapter in safe_parse_chapter_thumbnails(chapter_json) {
        let _ = std::fs::remove_file(&chapter.path);
    }
}

async fn run_delete_concurrent<F, Fut>(
    total: usize,
    mut task_factory: F,
) -> Vec<Result<(), String>>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut results = Vec::with_capacity(total);
    let mut index = 0usize;
    while index < total {
        let chunk_end = std::cmp::min(index + DELETE_CONCURRENCY, total);
        let mut futures = Vec::new();
        for i in index..chunk_end {
            futures.push(task_factory(i));
        }
        let chunk_results = futures::future::join_all(futures).await;
        results.extend(chunk_results);
        index = chunk_end;
    }
    results
}

/// 重複削除: 保持動画とバイト単位で一致する場合のみ削除する。
pub async fn delete_videos<F>(
    shared: &Arc<Shared>,
    watcher: &crate::watcher::WatcherService,
    requests: &[DeleteVideoRequest],
    move_to_trash: bool,
    mut on_progress: F,
) -> (i64, i64)
where
    F: FnMut(i64, i64) + Send,
{
    let total = requests.len() as i64;
    let mut success = 0i64;
    let mut failed = 0i64;
    let mut completed = 0i64;
    let requests_owned: Vec<DeleteVideoRequest> =
        requests.iter().cloned().collect();
    // 並列数は削除競合を避けるため逐次チャンクで実行する（ffmpeg と違いファイル移動は直列で十分）
    for (index, request) in requests_owned.iter().enumerate() {
        let _ = index;
        match delete_one_duplicate(shared, watcher, request, move_to_trash) {
            Ok(()) => success += 1,
            Err(error) => {
                failed += 1;
                eprintln!("Failed to delete video {}: {error}", request.video_id);
            }
        }
        completed += 1;
        on_progress(completed, total);
    }
    (success, failed)
}

fn delete_one_duplicate(
    shared: &Arc<Shared>,
    watcher: &crate::watcher::WatcherService,
    request: &DeleteVideoRequest,
    move_to_trash: bool,
) -> Result<(), String> {
    let video = shared
        .db
        .get_video_for_delete(request.video_id)
        .map_err(|e| e)?
        .ok_or_else(|| format!("Video {} not found", request.video_id))?;
    let reference = shared
        .db
        .get_video_for_delete(request.verify_against_video_id)
        .map_err(|e| e)?
        .ok_or_else(|| {
            format!(
                "検証用の動画 (id: {}) が見つからないため削除をスキップしました: {}",
                request.verify_against_video_id, video.0
            )
        })?;
    if !files_are_identical(Path::new(&video.0), Path::new(&reference.0)) {
        return Err(format!(
            "保持する動画とバイト内容が一致しないため削除をスキップしました（誤検出の可能性）: {}",
            video.0
        ));
    }
    remove_video_file(Some(watcher), Path::new(&video.0), move_to_trash)?;
    remove_thumbnails(video.1.as_deref(), &video.2);
    // DB 削除に失敗しても次回スキャンで片付く（旧挙動）
    let _ = shared.db.delete_video_by_id(request.video_id);
    Ok(())
}

/// ライブラリから選択した動画をファイルごと削除する（検証なし）。
pub async fn delete_library_videos<F>(
    shared: &Arc<Shared>,
    watcher: &crate::watcher::WatcherService,
    video_ids: &[i64],
    move_to_trash: bool,
    mut on_progress: F,
) -> (i64, i64)
where
    F: FnMut(i64, i64) + Send,
{
    let total = video_ids.len() as i64;
    let mut success = 0i64;
    let mut failed = 0i64;
    // アプリ自身の削除であることを監視側に先に伝える（TTL 60 秒で自然に失効する）。
    // 並列タスクから watcher を直接参照できないため、ここでまとめて予約する。
    for video_id in video_ids {
        if let Ok(Some((path, _, _))) = shared.db.get_video_for_delete(*video_id) {
            watcher.mark_expected_file_removal(Path::new(&path));
        }
    }
    let results = run_delete_concurrent(video_ids.len(), |index| {
        let video_id = video_ids[index];
        let shared_clone = shared.clone();
        async move { delete_one_library_video(&shared_clone, None, video_id, move_to_trash) }
    })
    .await;
    for (i, result) in results.into_iter().enumerate() {
        match result {
            Ok(()) => success += 1,
            Err(error) => {
                failed += 1;
                eprintln!("Failed to delete selected video {}: {error}", video_ids[i]);
            }
        }
        on_progress((i + 1) as i64, total);
    }
    (success, failed)
}

fn delete_one_library_video(
    shared: &Arc<Shared>,
    watcher: Option<&crate::watcher::WatcherService>,
    video_id: i64,
    move_to_trash: bool,
) -> Result<(), String> {
    let video = shared
        .db
        .get_video_for_delete(video_id)
        .map_err(|e| e)?
        .ok_or_else(|| format!("Video {video_id} not found"))?;
    remove_video_file(watcher, Path::new(&video.0), move_to_trash)?;
    remove_thumbnails(video.1.as_deref(), &video.2);
    let _ = shared.db.delete_video_by_id(video_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn temp_file(name: &str, content: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "movie-library-dup-test-{}-{name}",
            std::process::id()
        ));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(content).unwrap();
        path
    }

    #[test]
    fn identical_files_detection() {
        let a = temp_file("a.bin", b"hello world");
        let b = temp_file("b.bin", b"hello world");
        let c = temp_file("c.bin", b"hello worle");
        assert!(files_are_identical(&a, &b));
        assert!(!files_are_identical(&a, &c));
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
        let _ = std::fs::remove_file(&c);
    }

    #[test]
    fn partial_hash_stable_for_same_content() {
        let a = temp_file("h1.bin", &vec![7u8; 500_000]);
        let b = temp_file("h2.bin", &vec![7u8; 500_000]);
        let ha = calculate_partial_hash(&a).unwrap();
        let hb = calculate_partial_hash(&b).unwrap();
        assert_eq!(ha, hb);
        assert_eq!(ha.len(), 32);
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }
}
