//! 重複動画検出と削除（旧 src/scanner/DuplicateDetector.ts の移植）。
//! 部分ハッシュ（サイズ+再生時間+先頭/中央/末尾）でグルーピングし、
//! 削除前には必ずバイト単位の完全一致を確認する。

use crate::db::safe_parse_chapter_thumbnails;
use crate::models::{DeleteVideoRequest, DuplicateGroup, DuplicateVideo};
use crate::network_mount::{self, MountEntry};
use crate::state::Shared;
use md5::Digest;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// ファイル比較時に一度に読み込むバイト数（SMB 上での往復回数を減らすため大きめに確保する）
const COMPARE_CHUNK_SIZE: usize = 4 * 1024 * 1024;
/// ゴミ箱移動と SQLite 更新を同時に走らせる上限
const DELETE_CONCURRENCY: usize = 4;
const HASH_PAGE_SIZE: i64 = 500;
const HASH_CHUNK_SIZE: usize = 64 * 1024;

/// バッファを EOF まで完全に埋める（SMB では 1 回の read が短く返ることがあるため必須）。
/// 以前の実装はこの前提がなく、短い読みの差だけで同一ファイルが不一致と判定されうる。
fn read_full(file: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// 進捗（0.0〜1.0）を報告しながらバイト単位で同一かどうかを判定する。
/// 進捗の通知はパーセント単位で間引く。
pub fn files_are_identical_with_progress<F>(path_a: &Path, path_b: &Path, mut on_progress: F) -> bool
where
    F: FnMut(f64),
{
    let path_a = &crate::path_resolver::resolve_path(path_a);
    let path_b = &crate::path_resolver::resolve_path(path_b);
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
    if len_a == 0 {
        on_progress(1.0);
        return true;
    }
    let mut buf_a = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut buf_b = vec![0u8; COMPARE_CHUNK_SIZE];
    let mut position = 0u64;
    let mut last_pct: i64 = -1;
    while position < len_a {
        let want = std::cmp::min(COMPARE_CHUNK_SIZE as u64, len_a - position) as usize;
        let read_a = match read_full(&mut file_a, &mut buf_a[..want]) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let read_b = match read_full(&mut file_b, &mut buf_b[..want]) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if read_a != read_b || buf_a[..read_a] != buf_b[..read_b] {
            return false;
        }
        position += read_a as u64;
        let pct = (position * 100 / len_a) as i64;
        if pct != last_pct {
            last_pct = pct;
            on_progress(position as f64 / len_a as f64);
        }
    }
    if last_pct != 100 {
        on_progress(1.0);
    }
    true
}

#[allow(dead_code)]
pub fn files_are_identical(path_a: &Path, path_b: &Path) -> bool {
    files_are_identical_with_progress(path_a, path_b, |_| {})
}

/// 削除進捗（呼び出し側が models::DeleteProgress へ変換する）
#[derive(Debug, Clone)]
pub struct DeleteProgressEvent {
    pub current: i64,
    pub total: i64,
    pub message: Option<String>,
    pub detail_current: Option<i64>,
    pub detail_total: Option<i64>,
}

fn current_uid() -> Option<String> {
    static UID_CACHE: OnceLock<Option<String>> = OnceLock::new();
    UID_CACHE
        .get_or_init(|| {
            if let Ok(uid) = std::env::var("UID") {
                let uid = uid.trim();
                if !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) {
                    return Some(uid.to_string());
                }
            }
            let output = std::process::Command::new("id")
                .arg("-u")
                .stdin(std::process::Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                Some(text)
            } else {
                None
            }
        })
        .clone()
}

/// ゴミ箱内で衝突しないファイル名を決める（"name.ext" → "name 2.ext" ...）
fn unique_trash_path(trash_dir: &Path, file_name: &str) -> Option<PathBuf> {
    let direct = trash_dir.join(file_name);
    if !direct.exists() {
        return Some(direct);
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 2..10_000u32 {
        let candidate = trash_dir.join(format!("{stem} {n}{ext}"));
        if !candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// ネットワークボリューム上の `.Trashes/<uid>/` へ移動する（同一ボリューム内の rename のため高速）。
/// Finder 経由のゴミ箱移動が SMB 上で遅く・不安定なことへの対策。
pub fn move_to_volume_trash(mount_point: &Path, file_path: &Path) -> Result<PathBuf, String> {
    let uid = current_uid().ok_or_else(|| "ユーザーIDを取得できません".to_string())?;
    let trash_dir = mount_point.join(".Trashes").join(&uid);
    std::fs::create_dir_all(&trash_dir)
        .map_err(|e| format!("ボリュームのゴミ箱を作成できません: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&trash_dir, std::fs::Permissions::from_mode(0o700));
    }
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let dest = unique_trash_path(&trash_dir, &file_name)
        .ok_or_else(|| "ゴミ箱のファイル名を決められません".to_string())?;
    std::fs::rename(file_path, &dest)
        .map_err(|e| format!("ボリュームのゴミ箱への移動に失敗しました: {e}"))?;
    Ok(dest)
}

/// ゴミ箱へ移動する。ネットワークボリューム上のファイルは同一ボリュームの `.Trashes` へ
/// rename する（データ転送なしで高速）。失敗時は通常のゴミ箱機構にフォールバックする。
pub fn move_to_trash_smart(file_path: &Path, mounts: &[MountEntry]) -> Result<(), String> {
    let path_str = file_path.to_string_lossy().to_string();
    if let Some(mount) = network_mount::find_mount_for_path(&path_str, mounts) {
        if network_mount::is_network_mount(Some(mount)) {
            match move_to_volume_trash(Path::new(&mount.mount_point), file_path) {
                Ok(_) => return Ok(()),
                Err(error) => {
                    eprintln!(
                        "ネットワークボリュームのゴミ箱移動に失敗したため通常のゴミ箱を試行します ({}): {error}",
                        file_path.display()
                    );
                }
            }
        }
    }
    trash::delete(file_path).map_err(|e| format!("ゴミ箱への移動に失敗しました: {e}"))
}

pub fn calculate_partial_hash(file_path: &Path) -> Result<String, String> {
    let resolved = crate::path_resolver::resolve_path(file_path);
    let file_path = resolved.as_path();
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
    mounts: &[MountEntry],
) -> Result<(), String> {
    if let Some(watcher) = watcher {
        watcher.mark_expected_file_removal(file_path);
    }
    let result = if move_to_trash {
        move_to_trash_smart(file_path, mounts)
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
/// 検証（全バイト比較）の進み具合も含めて進捗を報告する。
pub async fn delete_videos<F>(
    shared: &Arc<Shared>,
    watcher: &Arc<crate::watcher::WatcherService>,
    requests: &[DeleteVideoRequest],
    move_to_trash: bool,
    on_progress: F,
) -> (i64, i64)
where
    F: Fn(DeleteProgressEvent) + Send + Sync + 'static,
{
    let total = requests.len() as i64;
    let mounts = Arc::new(network_mount::read_mount_entries().await);
    let on_progress = Arc::new(on_progress);
    let requests_owned: Vec<DeleteVideoRequest> = requests.iter().cloned().collect();
    let results = run_delete_concurrent(requests_owned.len(), |index| {
        let request = requests_owned[index].clone();
        let shared_clone = shared.clone();
        let watcher = watcher.clone();
        let mounts_clone = mounts.clone();
        let on_progress_clone = on_progress.clone();
        async move {
            let index_i64 = index as i64;
            let reporter = {
                let on_progress = on_progress_clone.clone();
                Arc::new(move |message: String, detail_current: Option<i64>| {
                    on_progress(DeleteProgressEvent {
                        current: index_i64,
                        total,
                        message: Some(message),
                        detail_current,
                        detail_total: detail_current.map(|_| 100),
                    });
                }) as Arc<dyn Fn(String, Option<i64>) + Send + Sync>
            };
            // 全バイト比較やゴミ箱移動は同期 I/O なので blocking pool へ逃がし、
            // チャンク内の削除を実際に並列実行する。
            tokio::task::spawn_blocking(move || {
                delete_one_duplicate(
                    &shared_clone,
                    watcher.as_ref(),
                    &request,
                    move_to_trash,
                    mounts_clone.as_slice(),
                    &reporter,
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("削除処理が中断されました: {error}")))
        }
    })
    .await;
    let mut success = 0i64;
    let mut failed = 0i64;
    for (request, result) in requests_owned.iter().zip(results) {
        match result {
            Ok(()) => success += 1,
            Err(error) => {
                failed += 1;
                eprintln!("Failed to delete video {}: {error}", request.video_id);
            }
        }
    }
    (success, failed)
}

fn delete_one_duplicate(
    shared: &Arc<Shared>,
    watcher: &crate::watcher::WatcherService,
    request: &DeleteVideoRequest,
    move_to_trash: bool,
    mounts: &[MountEntry],
    reporter: &Arc<dyn Fn(String, Option<i64>) + Send + Sync>,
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
    let filename = Path::new(&video.0)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| video.0.clone());
    reporter(format!("検証中: {filename}"), Some(0));
    let identical = files_are_identical_with_progress(
        Path::new(&video.0),
        Path::new(&reference.0),
        |ratio| {
            let pct = (ratio * 100.0).round() as i64;
            reporter(format!("検証中: {filename} ({pct}%)"), Some(pct));
        },
    );
    if !identical {
        return Err(format!(
            "保持する動画とバイト内容が一致しないため削除をスキップしました（誤検出の可能性）: {}",
            video.0
        ));
    }
    if move_to_trash {
        reporter(format!("ゴミ箱へ移動中: {filename}"), Some(90));
    } else {
        reporter(format!("削除中: {filename}"), Some(90));
    }
    remove_video_file(Some(watcher), Path::new(&video.0), move_to_trash, mounts)?;
    remove_thumbnails(video.1.as_deref(), &video.2);
    // DB 削除に失敗しても次回スキャンで片付く（旧挙動）
    let _ = shared.db.delete_video_by_id(request.video_id);
    Ok(())
}

/// ライブラリから選択した動画をファイルごと削除する（検証なし）。
pub async fn delete_library_videos<F>(
    shared: &Arc<Shared>,
    watcher: &Arc<crate::watcher::WatcherService>,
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
    let mounts = Arc::new(network_mount::read_mount_entries().await);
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
        let watcher = watcher.clone();
        let mounts_clone = mounts.clone();
        async move {
            // 失敗時に予約済みの expected_file_removal を解除できるよう watcher を渡す
            tokio::task::spawn_blocking(move || {
                delete_one_library_video(
                    &shared_clone,
                    Some(watcher.as_ref()),
                    video_id,
                    move_to_trash,
                    mounts_clone.as_slice(),
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("削除処理が中断されました: {error}")))
        }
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
    mounts: &[MountEntry],
) -> Result<(), String> {
    let video = shared
        .db
        .get_video_for_delete(video_id)
        .map_err(|e| e)?
        .ok_or_else(|| format!("Video {video_id} not found"))?;
    remove_video_file(watcher, Path::new(&video.0), move_to_trash, mounts)?;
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

    #[test]
    fn identical_compare_reports_progress_to_completion() {
        let content = vec![42u8; 300_000];
        let a = temp_file("p1.bin", &content);
        let b = temp_file("p2.bin", &content);
        let mut reports: Vec<f64> = Vec::new();
        let identical =
            files_are_identical_with_progress(&a, &b, |ratio| reports.push(ratio));
        assert!(identical);
        assert!(!reports.is_empty());
        assert!(reports.windows(2).all(|w| w[1] >= w[0]));
        assert_eq!(*reports.last().unwrap(), 1.0);
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

    #[test]
    fn identical_compare_detects_difference_in_middle() {
        let content_a = vec![1u8; 200_000];
        let mut content_b = content_a.clone();
        content_b[150_000] = 9;
        let a = temp_file("m1.bin", &content_a);
        let b = temp_file("m2.bin", &content_b);
        assert!(!files_are_identical(&a, &b));
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

    #[test]
    fn unique_trash_path_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!(
            "movie-library-trash-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("movie.mp4"), b"x").unwrap();
        std::fs::write(dir.join("movie 2.mp4"), b"x").unwrap();
        let candidate = unique_trash_path(&dir, "movie.mp4").unwrap();
        assert_eq!(candidate.file_name().unwrap(), "movie 3.mp4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_to_volume_trash_moves_into_dot_trashes() {
        let base = std::env::temp_dir().join(format!(
            "movie-library-volume-trash-{}",
            std::process::id()
        ));
        let mount = base.join("mount");
        let movie_dir = mount.join("videos");
        std::fs::create_dir_all(&movie_dir).unwrap();
        let source = movie_dir.join("clip.mp4");
        std::fs::write(&source, b"data").unwrap();

        let dest = move_to_volume_trash(&mount, &source).unwrap();
        assert!(!source.exists());
        assert!(dest.exists());
        assert!(dest.starts_with(mount.join(".Trashes")));
        assert_eq!(dest.file_name().unwrap(), "clip.mp4");

        // 同名ファイルを2つ目も衝突なく移動できる
        std::fs::write(&source, b"data2").unwrap();
        let dest2 = move_to_volume_trash(&mount, &source).unwrap();
        assert_ne!(dest, dest2);
        assert!(dest2.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
