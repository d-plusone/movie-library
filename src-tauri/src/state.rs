//! アプリ全体で共有する状態。
//! Tauri の managed state として登録され、各コマンドから参照される。

use crate::db::Db;
use crate::models::ThumbnailSettings;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

pub struct Shared {
    pub db: Arc<Db>,
    pub data_dir: PathBuf,
    pub thumbnails_dir: PathBuf,
    pub preview_temp_dir: PathBuf,
    /// Tauri の resource_dir（バンドル済み ffmpeg 等を探すため）。
    /// dev 時は target/debug 等を指すため、解決に失敗しても問題ない。
    pub resource_dir: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub ffmpeg_cache: Mutex<Option<Option<PathBuf>>>,
    pub ffprobe_cache: Mutex<Option<Option<PathBuf>>>,
    pub thumbnail_settings: Mutex<ThumbnailSettings>,
    /// ffmpeg 同時実行数の上限（Windows 2 / その他 4。旧 Electron 版と同じ）
    pub ffmpeg_semaphore: Arc<Semaphore>,
    /// 重複検索の世代番号（キャンセル判定用）
    pub duplicate_generation: AtomicU64,
    /// サムネイル補修の重複実行防止（補修中の video_id 集合）
    pub pending_thumbnail_repairs: Mutex<HashSet<i64>>,
    /// 遅延初期化（二進ファイル確認・監視開始）を開始したか
    pub deferred_started: AtomicBool,
    /// プレビュー thumbnail の一意識別子用カウンタ
    pub preview_counter: AtomicU64,
}

pub struct AppState {
    pub shared: Arc<Shared>,
    pub watcher: Arc<crate::watcher::WatcherService>,
}

impl Shared {
    pub fn new(
        db: Arc<Db>,
        data_dir: PathBuf,
        resource_dir: Option<PathBuf>,
        home_dir: Option<PathBuf>,
    ) -> Arc<Shared> {
        let thumbnails_dir = data_dir.join("thumbnails");
        let preview_temp_dir = std::env::temp_dir().join("movie-library-previews");
        let max_concurrency = if cfg!(target_os = "windows") { 2 } else { 4 };
        Arc::new(Shared {
            db,
            data_dir,
            thumbnails_dir,
            preview_temp_dir,
            resource_dir,
            home_dir,
            ffmpeg_cache: Mutex::new(None),
            ffprobe_cache: Mutex::new(None),
            thumbnail_settings: Mutex::new(ThumbnailSettings {
                quality: Some(1),
                width: Some(1280),
                height: Some(720),
                size: None,
            }),
            ffmpeg_semaphore: Arc::new(Semaphore::new(max_concurrency)),
            duplicate_generation: AtomicU64::new(0),
            pending_thumbnail_repairs: Mutex::new(HashSet::new()),
            deferred_started: AtomicBool::new(false),
            preview_counter: AtomicU64::new(0),
        })
    }

    pub fn settings_snapshot(&self) -> ThumbnailSettings {
        self.thumbnail_settings
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn update_settings(&self, new_settings: &ThumbnailSettings) {
        if let Ok(mut settings) = self.thumbnail_settings.lock() {
            if new_settings.quality.is_some() {
                settings.quality = new_settings.quality;
            }
            if new_settings.width.is_some() {
                settings.width = new_settings.width;
            }
            if new_settings.height.is_some() {
                settings.height = new_settings.height;
            }
            if new_settings.size.is_some() {
                settings.size = new_settings.size.clone();
            }
        }
    }

    pub fn network_mounts_path(&self) -> PathBuf {
        self.data_dir.join("network-mounts.json")
    }
}

