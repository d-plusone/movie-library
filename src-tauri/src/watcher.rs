//! ディレクトリ監視と NAS（SMB）切断対策（旧 src/main/directory-watcher.ts の移植）。
//! - chokidar の代わりに notify crate を使用する
//! - ファイル削除は再確認してから DB を更新する（切断と本当の削除を区別）
//! - NAS 切断時は登録を維持し、オフライン表示のまま再接続（必要なら再マウント）を試みる
//! - SMB の再マウントは macOS のみ対応（osascript → open フォールバック）

use crate::models::{DirectoryStatus, ProgressEvent};
use crate::network_mount::{self, MountEntry, PathState};
use crate::scanner;
use crate::state::Shared;
use crate::thumbnail;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const MISSING_CONFIRM_DELAYS_SECS: [u64; 3] = [3, 10, 30];
const LOCAL_MISSING_CONFIRM_DELAYS_SECS: [u64; 1] = [3];
const RECONNECT_DELAYS_SECS: [u64; 4] = [3, 10, 30, 60];
const MAX_CONSECUTIVE_MOUNT_ATTEMPTS: u32 = 3;
const FS_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const MOUNT_WAIT: Duration = Duration::from_secs(20);
const NETWORK_HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(60);
const EXPECTED_FILE_REMOVAL_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
enum WatchMsg {
    Added(PathBuf),
    Removed(PathBuf),
    RemovedDir(PathBuf),
}

pub struct WatcherService {
    shared: Arc<Shared>,
    handle: AppHandle,
    event_sender: tokio::sync::mpsc::UnboundedSender<WatchMsg>,
    watchers: Mutex<HashMap<String, RecommendedWatcher>>,
    availability: Mutex<HashMap<String, String>>,
    reconnect_running: Mutex<HashSet<String>>,
    reconnect_attempts: Mutex<HashMap<String, u32>>,
    network_mount_urls: Mutex<HashMap<String, String>>,
    network_mount_urls_loaded: Mutex<bool>,
    mount_entries_cache: Mutex<Option<(Instant, Vec<MountEntry>)>>,
    registered_dirs_cache: Mutex<Option<(Instant, Vec<String>)>>,
    health_check_started: std::sync::atomic::AtomicBool,
    expected_file_removals: Mutex<HashMap<PathBuf, Instant>>,
}

impl WatcherService {
    pub fn create(shared: Arc<Shared>, handle: AppHandle) -> Arc<WatcherService> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WatchMsg>();
        let service = Arc::new(WatcherService {
            shared,
            handle,
            event_sender: tx,
            watchers: Mutex::new(HashMap::new()),
            availability: Mutex::new(HashMap::new()),
            reconnect_running: Mutex::new(HashSet::new()),
            reconnect_attempts: Mutex::new(HashMap::new()),
            network_mount_urls: Mutex::new(HashMap::new()),
            network_mount_urls_loaded: Mutex::new(false),
            mount_entries_cache: Mutex::new(None),
            registered_dirs_cache: Mutex::new(None),
            health_check_started: std::sync::atomic::AtomicBool::new(false),
            expected_file_removals: Mutex::new(HashMap::new()),
        });

        // パスごとに同じワーカーへ振り分けて直列処理する。
        // 1 イベントごとに無制限に spawn すると、Added と Removed の完了順が入れ替わって
        // 削除済みファイルが DB に残ったり、大量コピー時に処理が溢れたりするため。
        const WATCH_WORKERS: usize = 4;
        let mut workers: Vec<tokio::sync::mpsc::UnboundedSender<WatchMsg>> =
            Vec::with_capacity(WATCH_WORKERS);
        for _ in 0..WATCH_WORKERS {
            let (worker_tx, mut worker_rx) =
                tokio::sync::mpsc::unbounded_channel::<WatchMsg>();
            let svc = service.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(msg) = worker_rx.recv().await {
                    match msg {
                        WatchMsg::Added(path) => svc.handle_added(path).await,
                        WatchMsg::Removed(path) => svc.handle_removed(path).await,
                        WatchMsg::RemovedDir(path) => svc.handle_removed_dir(path).await,
                    }
                }
            });
            workers.push(worker_tx);
        }
        tauri::async_runtime::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let path = match &msg {
                    WatchMsg::Added(path)
                    | WatchMsg::Removed(path)
                    | WatchMsg::RemovedDir(path) => path,
                };
                let mut hasher = DefaultHasher::new();
                path.hash(&mut hasher);
                let index = (hasher.finish() as usize) % workers.len();
                let _ = workers[index].send(msg);
            }
        });
        service
    }

    fn emit<T: Serialize + Clone>(&self, event: &str, payload: T) {
        let _ = self.handle.emit(event, payload);
    }

    fn emit_progress(&self, channel: &str, payload: ProgressEvent) {
        self.emit(channel, payload);
    }

    // ---- 期待削除（アプリ自身で行う削除を監視側の外部削除と区別する） ----

    pub fn mark_expected_file_removal(&self, file_path: &Path) {
        let key = std::path::absolute(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        if let Ok(mut map) = self.expected_file_removals.lock() {
            let now = Instant::now();
            map.retain(|_, expires| *expires >= now);
            map.insert(key, now + EXPECTED_FILE_REMOVAL_TTL);
        }
    }

    pub fn cancel_expected_file_removal(&self, file_path: &Path) {
        let key = std::path::absolute(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        if let Ok(mut map) = self.expected_file_removals.lock() {
            map.remove(&key);
        }
    }

    fn consume_expected_file_removal(&self, file_path: &Path) -> bool {
        let key = std::path::absolute(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        if let Ok(mut map) = self.expected_file_removals.lock() {
            if let Some(expires) = map.remove(&key) {
                return expires >= Instant::now();
            }
        }
        false
    }

    // ---- 可用性 ----

    pub fn status_snapshot(&self) -> HashMap<String, String> {
        self.availability
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default()
    }

    pub fn availability_of(&self, dir_path: &str) -> Option<String> {
        self.availability
            .lock()
            .ok()
            .and_then(|m| m.get(dir_path).cloned())
    }

    pub fn set_availability(&self, dir_path: &str, status: &str) {
        let previous = {
            let mut map = match self.availability.lock() {
                Ok(m) => m,
                Err(_) => return,
            };
            let previous = map.get(dir_path).cloned();
            if previous.as_deref() == Some(status) {
                return;
            }
            map.insert(dir_path.to_string(), status.to_string());
            previous
        };
        self.emit(
            "directory-status-changed",
            DirectoryStatus {
                path: dir_path.to_string(),
                status: status.to_string(),
                previous_status: previous,
            },
        );
    }

    pub async fn is_directory_accessible(&self, dir_path: &Path) -> bool {
        // DB と FS で Unicode 正規化形が違っても判定できるよう実在表記へ解決する
        let resolved = crate::path_resolver::resolve_path(dir_path);
        match tokio::time::timeout(FS_CHECK_TIMEOUT, tokio::fs::metadata(&resolved)).await {
            Ok(Ok(_)) => true,
            _ => false,
        }
    }

    async fn is_recorded_network_mount_missing(&self, target_path: &str) -> bool {
        self.load_network_mount_urls().await;
        let recorded_mount_point = {
            let urls = match self.network_mount_urls.lock() {
                Ok(u) => u,
                Err(_) => return false,
            };
            if urls.is_empty() {
                return false;
            }
            let mut best: Option<String> = None;
            for mount_point in urls.keys() {
                if !network_mount::is_path_under_directory(target_path, mount_point) {
                    continue;
                }
                if best.is_none() || mount_point.len() > best.as_ref().unwrap().len() {
                    best = Some(mount_point.clone());
                }
            }
            best
        };
        let Some(recorded_mount_point) = recorded_mount_point else {
            return false;
        };
        let entries = self.get_mount_entries(false).await;
        !entries.iter().any(|e| e.mount_point == recorded_mount_point)
    }

    /// ディレクトリが利用可能か（アクセス可能かつ、以前の SMB マウントが消えていない）
    pub async fn is_directory_available(&self, dir_path: &Path) -> bool {
        let dir_str = dir_path.to_string_lossy().to_string();
        if self.is_recorded_network_mount_missing(&dir_str).await {
            return false;
        }
        self.is_directory_accessible(dir_path).await
    }

    async fn check_path_state(&self, target_path: &Path) -> PathState {
        match tokio::time::timeout(FS_CHECK_TIMEOUT, tokio::fs::metadata(target_path)).await {
            Ok(Ok(_)) => PathState::Present,
            Ok(Err(error)) if network_mount::is_not_exist_error(&error) => {
                let target_str = target_path.to_string_lossy().to_string();
                let Some(owner) = self.find_registered_directory_owner(&target_str).await else {
                    return PathState::Unknown;
                };
                let recorded_missing = self.is_recorded_network_mount_missing(&owner).await;
                let owner_accessible = if recorded_missing {
                    false
                } else {
                    self.is_directory_accessible(Path::new(&owner)).await
                };
                network_mount::classify_missing_path(network_mount::MissingPathContext {
                    has_registered_owner: true,
                    is_registered_directory_itself: owner == target_str,
                    owner_accessible,
                    recorded_network_mount_missing: recorded_missing,
                })
            }
            _ => PathState::Unknown,
        }
    }

    /// 削除と断定する前に再確認する。
    async fn confirm_removal(&self, target_path: &Path) -> PathState {
        let mut state = self.check_path_state(target_path).await;
        let target_str = target_path.to_string_lossy().to_string();
        let is_network = state == PathState::Unknown
            || self.is_under_network_mount(&target_str).await;
        let delays: &[u64] = if is_network {
            &MISSING_CONFIRM_DELAYS_SECS
        } else {
            &LOCAL_MISSING_CONFIRM_DELAYS_SECS
        };
        for wait_secs in delays {
            if state == PathState::Present {
                return state;
            }
            tokio::time::sleep(Duration::from_secs(*wait_secs)).await;
            state = self.check_path_state(target_path).await;
        }
        state
    }

    async fn get_mount_entries(&self, force: bool) -> Vec<MountEntry> {
        if !force {
            if let Ok(cache) = self.mount_entries_cache.lock() {
                if let Some((at, entries)) = cache.as_ref() {
                    if at.elapsed() < Duration::from_secs(5) {
                        return entries.clone();
                    }
                }
            }
        }
        let entries = network_mount::read_mount_entries().await;
        if let Ok(mut cache) = self.mount_entries_cache.lock() {
            *cache = Some((Instant::now(), entries.clone()));
        }
        entries
    }

    async fn is_under_network_mount(&self, target_path: &str) -> bool {
        let entries = self.get_mount_entries(false).await;
        let mount = network_mount::find_mount_for_path(target_path, &entries);
        network_mount::is_network_mount(mount)
    }

    fn network_mount_info_path(&self) -> PathBuf {
        self.shared.network_mounts_path()
    }

    async fn load_network_mount_urls(&self) {
        let already_loaded = self
            .network_mount_urls_loaded
            .lock()
            .map(|g| *g)
            .unwrap_or(true);
        if already_loaded {
            return;
        }
        let path = self.network_mount_info_path();
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(obj) = parsed.as_object() {
                        if let Ok(mut map) = self.network_mount_urls.lock() {
                            for (mount_point, url) in obj {
                                if let Some(url) = url.as_str() {
                                    if url.starts_with("smb://") {
                                        map.insert(mount_point.clone(), url.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
                if let Ok(mut loaded) = self.network_mount_urls_loaded.lock() {
                    *loaded = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Ok(mut loaded) = self.network_mount_urls_loaded.lock() {
                    *loaded = true;
                }
            }
            Err(_) => {
                // 破損・権限エラー時は次回また読み込む
            }
        }
    }

    async fn save_network_mount_urls(&self) {
        let path = self.network_mount_info_path();
        let memory: HashMap<String, String> = self
            .network_mount_urls
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        let mut merged: HashMap<String, String> = HashMap::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = parsed.as_object() {
                    for (k, v) in obj {
                        if let Some(v) = v.as_str() {
                            merged.insert(k.clone(), v.to_string());
                        }
                    }
                }
            }
        }
        merged.extend(memory);
        let temp_path = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(&merged) {
            if std::fs::write(&temp_path, text).is_ok() {
                let _ = std::fs::rename(&temp_path, &path);
            }
        }
    }

    pub async fn remember_network_mount(&self, dir_path: &str) {
        self.load_network_mount_urls().await;
        let entries = self.get_mount_entries(false).await;
        let mount = network_mount::find_mount_for_path(dir_path, &entries);
        let url = network_mount::smb_url_from_source(mount);
        let Some((mount_point, url)) = mount.zip(url).map(|(m, u)| (m.mount_point.clone(), u)) else {
            return;
        };
        let changed = {
            let mut map = match self.network_mount_urls.lock() {
                Ok(m) => m,
                Err(_) => return,
            };
            if map.get(&mount_point) == Some(&url) {
                false
            } else {
                map.insert(mount_point, url);
                true
            }
        };
        if changed {
            self.save_network_mount_urls().await;
        }
    }

    fn find_remount_url(&self, dir_path: &str) -> Option<String> {
        let urls = self.network_mount_urls.lock().ok()?;
        let mut best: Option<(String, String)> = None;
        for (mount_point, url) in urls.iter() {
            if !network_mount::is_path_under_directory(dir_path, mount_point) {
                continue;
            }
            if best.is_none() || mount_point.len() > best.as_ref().unwrap().0.len() {
                best = Some((mount_point.clone(), url.clone()));
            }
        }
        best.map(|(_, url)| url)
    }

    async fn attempt_remount(&self, dir_path: &str) -> bool {
        if !cfg!(target_os = "macos") {
            return false;
        }
        let entries = self.get_mount_entries(true).await;
        self.load_network_mount_urls().await;
        let Some(url) = self.find_remount_url(dir_path) else {
            return false;
        };
        let already_mounted = entries
            .iter()
            .any(|e| network_mount::smb_url_from_source(Some(e)).as_deref() == Some(url.as_str()));
        if already_mounted {
            return false;
        }
        eprintln!("Attempting to remount {url} for {dir_path}");
        let script = format!("mount volume {}", serde_json::to_string(&url).unwrap_or_default());
        let mounted = run_command_timeout("/usr/bin/osascript", &["-e", &script], MOUNT_WAIT).await
            || run_command_timeout("/usr/bin/open", &[&url], Duration::from_secs(15)).await;
        if !mounted {
            eprintln!("Failed to remount SMB share: {url}");
            return false;
        }
        let deadline = Instant::now() + MOUNT_WAIT;
        while Instant::now() < deadline {
            if self.is_directory_available(Path::new(dir_path)).await {
                return true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        false
    }

    // ---- 切断時の再接続 ----

    fn clear_reconnect_attempts(&self, dir_path: &str) {
        if let Ok(mut attempts) = self.reconnect_attempts.lock() {
            attempts.remove(dir_path);
        }
    }

    pub async fn handle_directory_unavailable(self: &Arc<Self>, dir_path: &str, reason: &str) {
        self.stop_watching(dir_path);
        self.set_availability(dir_path, "offline");
        let already_running = {
            match self.reconnect_running.lock() {
                Ok(mut set) => !set.insert(dir_path.to_string()),
                Err(_) => true,
            }
        };
        if already_running {
            return;
        }
        eprintln!("Directory unavailable ({reason}): {dir_path}");
        self.clear_reconnect_attempts(dir_path);
        let svc = self.clone();
        let dir_string = dir_path.to_string();
        tauri::async_runtime::spawn(async move {
            svc.reconnect_loop(dir_string).await;
        });
    }

    async fn reconnect_loop(self: &Arc<Self>, dir_path: String) {
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            if let Ok(mut attempts) = self.reconnect_attempts.lock() {
                attempts.insert(dir_path.clone(), attempt);
            }
            let delay_index = std::cmp::min(attempt as usize - 1, RECONNECT_DELAYS_SECS.len() - 1);
            // 初回は RECONNECT_DELAYS_SECS[0] を待ってから試行する
            tokio::time::sleep(Duration::from_secs(
                RECONNECT_DELAYS_SECS[delay_index],
            ))
            .await;

            if !self.is_directory_registered(&dir_path).await {
                self.forget_directory(&dir_path);
                break;
            }
            if self.is_directory_available(Path::new(&dir_path)).await {
                self.mark_directory_online(&dir_path).await;
                break;
            }
            if attempt <= MAX_CONSECUTIVE_MOUNT_ATTEMPTS || attempt % 10 == 0 {
                if self.attempt_remount(&dir_path).await {
                    self.mark_directory_online(&dir_path).await;
                    break;
                }
            }
            if !self.is_directory_registered(&dir_path).await {
                self.forget_directory(&dir_path);
                break;
            }
        }
        if let Ok(mut set) = self.reconnect_running.lock() {
            set.remove(&dir_path);
        }
        self.clear_reconnect_attempts(&dir_path);
    }

    async fn mark_directory_online(&self, dir_path: &str) {
        if !self.is_directory_registered(dir_path).await {
            self.forget_directory(dir_path);
            return;
        }
        self.set_availability(dir_path, "online");
        let has_watcher = self
            .watchers
            .lock()
            .map(|m| m.contains_key(dir_path))
            .unwrap_or(false);
        if !has_watcher {
            self.start_watching(dir_path);
        }
        self.remember_network_mount(dir_path).await;
    }

    async fn is_directory_registered(&self, dir_path: &str) -> bool {
        match self.shared.db.get_directories() {
            Ok(directories) => directories.iter().any(|d| d.path == dir_path),
            Err(_) => false,
        }
    }

    pub fn forget_directory(&self, dir_path: &str) {
        self.clear_reconnect_attempts(dir_path);
        if let Ok(mut map) = self.availability.lock() {
            map.remove(dir_path);
        }
    }

    async fn handle_unreachable_path(self: &Arc<Self>, target_path: &Path) {
        let target_str = target_path.to_string_lossy().to_string();
        let Some(owner) = self.find_registered_directory_owner(&target_str).await else {
            return;
        };
        if self.availability_of(&owner).as_deref() == Some("offline") {
            return;
        }
        if self.is_directory_available(Path::new(&owner)).await {
            return;
        }
        self.handle_directory_unavailable_owned(owner, "contained path became unreachable")
            .await;
    }

    // Arc<Self> 受け取り版のラッパー（内部の spawn が必要な箇所から使う）
    async fn handle_directory_unavailable_owned(self: &Arc<Self>, dir_path: String, reason: &str) {
        self.handle_directory_unavailable(&dir_path, reason).await
    }

    async fn find_registered_directory_owner(&self, target_path: &str) -> Option<String> {
        let paths = self.get_registered_directory_paths().await;
        let mut best: Option<String> = None;
        for dir_path in paths {
            if !network_mount::is_path_under_directory(target_path, &dir_path) {
                continue;
            }
            if best.is_none() || dir_path.len() > best.as_ref().unwrap().len() {
                best = Some(dir_path);
            }
        }
        best
    }

    async fn get_registered_directory_paths(&self) -> Vec<String> {
        if let Ok(cache) = self.registered_dirs_cache.lock() {
            if let Some((at, paths)) = cache.as_ref() {
                if at.elapsed() < Duration::from_secs(5) {
                    return paths.clone();
                }
            }
        }
        let paths: Vec<String> = self
            .shared
            .db
            .get_directories()
            .map(|dirs| dirs.into_iter().map(|d| d.path).collect::<Vec<String>>())
            .unwrap_or_default();
        if let Ok(mut cache) = self.registered_dirs_cache.lock() {
            *cache = Some((Instant::now(), paths.clone()));
        }
        paths
    }

    pub fn invalidate_registered_directories_cache(&self) {
        if let Ok(mut cache) = self.registered_dirs_cache.lock() {
            *cache = None;
        }
    }

    fn start_health_check(self: &Arc<Self>) {
        if self
            .health_check_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let svc = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(NETWORK_HEALTH_CHECK_INTERVAL);
            interval.tick().await; // 初回 tick は即時なので読み飛ばす
            loop {
                interval.tick().await;
                svc.check_network_directories_health().await;
            }
        });
    }

    async fn check_network_directories_health(self: &Arc<Self>) {
        let directories = self.get_registered_directory_paths().await;
        for dir_path in directories {
            if self.availability_of(&dir_path).as_deref() != Some("online") {
                continue;
            }
            if !self.is_under_network_mount(&dir_path).await {
                continue;
            }
            if self.is_directory_available(Path::new(&dir_path)).await {
                continue;
            }
            self.handle_directory_unavailable(&dir_path, "periodic health check failed")
                .await;
        }
    }

    // ---- 監視 ----

    pub fn start_watching(&self, directory_path: &str) {
        {
            let watchers = match self.watchers.lock() {
                Ok(w) => w,
                Err(_) => return,
            };
            if watchers.contains_key(directory_path) {
                return;
            }
        }
        let sender = self.event_sender.clone();
        // 監視対象は実在する表記へ解決する（DB とファイルシステムで Unicode 正規化形が違う場合がある）
        let watch_path = crate::path_resolver::resolve_path(Path::new(directory_path));
        let mut watcher = match notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            let Ok(event) = res else { return };
            for path in &event.paths {
                let msg = match &event.kind {
                    EventKind::Create(notify::event::CreateKind::File)
                    | EventKind::Create(notify::event::CreateKind::Any) => {
                        WatchMsg::Added(path.clone())
                    }
                    EventKind::Remove(notify::event::RemoveKind::File) => {
                        WatchMsg::Removed(path.clone())
                    }
                    EventKind::Remove(notify::event::RemoveKind::Folder) => {
                        WatchMsg::RemovedDir(path.clone())
                    }
                    EventKind::Remove(notify::event::RemoveKind::Any) => {
                        // 拡張子でファイル/ディレクトリを判別する（ディレクトリ削除は
                        // FSEvents で Any として届くことがあり、取りこぼすと配下の動画が残る）
                        if scanner::is_video_file(path) {
                            WatchMsg::Removed(path.clone())
                        } else {
                            WatchMsg::RemovedDir(path.clone())
                        }
                    }
                    _ => continue,
                };
                let _ = sender.send(msg);
            }
        }) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("Failed to create watcher for {directory_path}: {e}");
                return;
            }
        };
        if let Err(e) = watcher.watch(&watch_path, RecursiveMode::Recursive) {
            eprintln!("Failed to watch {directory_path}: {e}");
            return;
        }
        if let Ok(mut watchers) = self.watchers.lock() {
            watchers.insert(directory_path.to_string(), watcher);
        }
    }

    pub fn stop_watching(&self, directory_path: &str) {
        if let Ok(mut watchers) = self.watchers.lock() {
            watchers.remove(directory_path);
        }
    }

    pub async fn start_watching_all(self: &Arc<Self>) {
        self.load_network_mount_urls().await;
        let directories = self
            .shared
            .db
            .get_directories()
            .unwrap_or_default();
        for directory in directories {
            let path = Path::new(&directory.path);
            if self.is_directory_available(path).await {
                self.set_availability(&directory.path, "online");
                self.start_watching(&directory.path);
                self.remember_network_mount(&directory.path).await;
                continue;
            }
            self.handle_directory_unavailable(&directory.path, "not accessible at startup")
                .await;
        }
        self.start_health_check();
    }

    pub fn cleanup(&self) {
        if let Ok(mut map) = self.expected_file_removals.lock() {
            map.clear();
        }
        if let Ok(mut watchers) = self.watchers.lock() {
            watchers.clear();
        }
        if let Ok(mut attempts) = self.reconnect_attempts.lock() {
            attempts.clear();
        }
        if let Ok(mut running) = self.reconnect_running.lock() {
            running.clear();
        }
    }

    // ---- イベント処理 ----

    async fn handle_added(self: &Arc<Self>, file_path: PathBuf) {
        if !scanner::is_video_file(&file_path) {
            return;
        }
        if std::fs::metadata(&file_path).map(|m| !m.is_file()).unwrap_or(true) {
            return;
        }
        let basename = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.emit_progress(
            "watch-progress",
            ProgressEvent::silent_progress(
                0,
                1,
                format!("新しい動画を処理中: {basename}"),
            ),
        );
        let processed =
            scanner::process_file(&self.shared, &file_path, false, None, false).await;
        match processed {
            Ok(video) => {
                self.emit("video-added", file_path.to_string_lossy().to_string());
                match &video {
                    Some(_) => self.emit_progress(
                        "watch-progress",
                        ProgressEvent::done(
                            format!("新しい動画が追加されました: {basename}"),
                            "success",
                        ),
                    ),
                    None => self.emit_progress(
                        "watch-progress",
                        ProgressEvent::Done {
                            message: "新しい動画は追加されませんでした".to_string(),
                            type_: Some("info".to_string()),
                            silent: Some(true),
                        },
                    ),
                }
                if let Some(video) = video {
                    if video.needs_thumbnails {
                        self.emit_progress(
                            "thumbnail-progress",
                            ProgressEvent::silent_progress(
                                0,
                                1,
                                format!("サムネイル生成中: {}", video.filename),
                            ),
                        );
                        let record = crate::db::ThumbnailGenerationRecord {
                            id: video.id,
                            path: video.path.to_string_lossy().to_string(),
                            filename: video.filename.clone(),
                            duration: video.duration,
                        };
                        let generated =
                            thumbnail::generate_thumbnails(&self.shared, &record).await;
                        match generated {
                            Ok(generated_result) => {
                                thumbnail::emit_thumbnail_updated(
                                    &self.handle,
                                    video.id,
                                    Some(&generated_result.main_thumbnail),
                                    Some(&generated_result.chapter_thumbnails),
                                );
                                self.emit_progress(
                                    "thumbnail-progress",
                                    ProgressEvent::done(
                                        format!(
                                            "サムネイル生成が完了しました: {}",
                                            video.filename
                                        ),
                                        "success",
                                    ),
                                )
                            }
                            Err(error) => {
                                eprintln!(
                                    "Error generating thumbnails for {}: {error}",
                                    video.path.display()
                                );
                                self.emit_progress(
                                    "thumbnail-progress",
                                    ProgressEvent::done(
                                        format!(
                                            "サムネイルの生成に失敗しました: {}",
                                            video.filename
                                        ),
                                        "error",
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            Err(error) => {
                eprintln!("Error processing new video file: {}: {error}", file_path.display());
                self.emit_progress(
                    "watch-progress",
                    ProgressEvent::done(
                        format!("新しい動画の追加に失敗しました: {basename}"),
                        "error",
                    ),
                );
            }
        }
    }

    async fn handle_removed(self: &Arc<Self>, file_path: PathBuf) {
        if !scanner::is_video_file(&file_path) {
            return;
        }
        if self.consume_expected_file_removal(&file_path) {
            return;
        }
        let file_str = file_path.to_string_lossy().to_string();
        let Some(owner) = self.find_registered_directory_owner(&file_str).await else {
            // 登録ディレクトリ外のファイルは対象外
            return;
        };
        if self.availability_of(&owner).as_deref() == Some("offline") {
            return;
        }
        if !self.is_directory_available(Path::new(&owner)).await {
            self.handle_directory_unavailable(
                &owner,
                "file unlinked while directory is unreachable",
            )
            .await;
            return;
        }
        let state = self.confirm_removal(&file_path).await;
        if state != PathState::Missing {
            if state == PathState::Unknown {
                self.handle_unreachable_path(&file_path).await;
            }
            return;
        }
        // 監視イベント完了時点で再度ファイルの有無を確認し、
        // Added 処理と競合して削除済みファイルが登録されるのを防ぐ。
        if let Ok(metadata) = tokio::fs::metadata(&file_path).await {
            if metadata.is_file() {
                return;
            }
        }
        let basename = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.emit_progress(
            "watch-progress",
            ProgressEvent::silent_progress(0, 1, format!("動画を削除中: {basename}")),
        );
        if self.shared.db.remove_video_by_path(&file_str) {
            self.emit("video-removed", file_str.clone());
        }
        self.emit_progress(
            "watch-progress",
            ProgressEvent::done(format!("動画が削除されました: {basename}"), "info"),
        );
    }

    async fn handle_removed_dir(self: &Arc<Self>, dir_path: PathBuf) {
        let dir_str = dir_path.to_string_lossy().to_string();
        let dir_key = crate::path_resolver::path_key(&dir_str);
        let registered = self.get_registered_directory_paths().await;
        let is_registered_root = registered
            .iter()
            .any(|d| crate::path_resolver::path_key(d) == dir_key);

        if is_registered_root {
            let state = self.confirm_removal(&dir_path).await;
            if state == PathState::Present {
                return;
            }
            let state_label = match state {
                PathState::Present => "present",
                PathState::Missing => "missing",
                PathState::Unknown => "unknown",
            };
            self.handle_directory_unavailable(
                &dir_str,
                &format!("watch root unavailable ({state_label})"),
            )
            .await;
            return;
        }

        // 登録ディレクトリ配下のサブフォルダ削除。FSEvents では配下のファイル削除
        // イベントが個別に来ないことがあるため、該当フォルダ配下の DB レコードを直接削除する。
        let Some(owner) = self.find_registered_directory_owner(&dir_str).await else {
            return;
        };
        if self.availability_of(&owner).as_deref() == Some("offline") {
            return;
        }
        if !self.is_directory_available(Path::new(&owner)).await {
            self.handle_directory_unavailable(
                &owner,
                "subdirectory unlinked while directory is unreachable",
            )
            .await;
            return;
        }
        let state = self.confirm_removal(&dir_path).await;
        if state != PathState::Missing {
            if state == PathState::Unknown {
                self.handle_unreachable_path(&dir_path).await;
            }
            return;
        }
        if tokio::fs::metadata(&dir_path).await.is_ok() {
            return;
        }
        let removed_paths = match self.shared.db.remove_videos_under_directory(&dir_str) {
            Ok(paths) => paths,
            Err(error) => {
                eprintln!(
                    "Failed to remove videos under deleted directory {}: {error}",
                    dir_path.display()
                );
                return;
            }
        };
        if removed_paths.is_empty() {
            return;
        }
        let folder_name = dir_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| dir_str.clone());
        let count = removed_paths.len() as i64;
        self.emit_progress(
            "watch-progress",
            ProgressEvent::silent_progress(
                0,
                count,
                format!("削除されたフォルダの動画を整理中: {folder_name}"),
            ),
        );
        for path in removed_paths {
            self.emit("video-removed", path);
        }
        self.emit_progress(
            "watch-progress",
            ProgressEvent::done(
                format!("削除されたフォルダの動画を{count}件削除しました: {folder_name}"),
                "info",
            ),
        );
    }
}

async fn run_command_timeout(program: &str, args: &[&str], timeout: Duration) -> bool {
    let result = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output(),
    )
    .await;
    match result {
        Ok(Ok(output)) => output.status.success(),
        _ => false,
    }
}
