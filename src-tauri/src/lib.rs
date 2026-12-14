//! Movie Library — Tauri エントリポイント。
//! ウィンドウ・メニュー管理、状態（DB/監視）の構築、カスタムプロトコル登録を行う。

mod commands;
mod container;
mod db;
mod duplicates;
mod ffmpeg;
mod local_file;
mod media_parsers;
mod models;
mod network_mount;
mod path_resolver;
mod playback;
mod remux;
mod scanner;
mod state;
mod thumbnail;
mod watcher;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::DialogExt;

const APP_NAME: &str = "movie-library";

/// データディレクトリを解決する。
/// - MOVIE_LIBRARY_DATA_DIR 環境変数があればそれを使う
/// - 開発時（debug ビルド）はカレントディレクトリ（旧 Electron 版 dev の db 配置に合わせる）
/// - リリース時は Electron 版と同じ userData 相当の場所（既存 DB を引き継ぐため）:
///   macOS:   ~/Library/Application Support/movie-library
///   Windows: %APPDATA%\movie-library
///   Linux:   ~/.config/movie-library
fn resolve_data_dir(app: &AppHandle) -> PathBuf {
    if let Ok(value) = std::env::var("MOVIE_LIBRARY_DATA_DIR") {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    if cfg!(debug_assertions) {
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }
    let home = app.path().home_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library")
            .join("Application Support")
            .join(APP_NAME)
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join(APP_NAME)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join(APP_NAME)
    }
}

fn custom_menu_item(
    app: &AppHandle,
    id: &str,
    label: &str,
    accelerator: Option<&str>,
) -> tauri::Result<MenuItem<tauri::Wry>> {
    if let Some(accel) = accelerator {
        if let Ok(item) = MenuItem::with_id(app, id, label, true, Some(accel)) {
            return Ok(item);
        }
    }
    MenuItem::with_id(app, id, label, true, None::<&str>)
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    // アプリメニュー（macOS）
    let about_item = custom_menu_item(app, "about", "Movie Library について", None)?;
    let app_sep_1 = PredefinedMenuItem::separator(app)?;
    let hide_item = PredefinedMenuItem::hide(app, None)?;
    let hide_others_item = PredefinedMenuItem::hide_others(app, None)?;
    let app_sep_2 = PredefinedMenuItem::separator(app)?;
    let quit_item = PredefinedMenuItem::quit(app, None)?;
    let app_submenu = Submenu::with_id_and_items(
        app,
        "app-menu",
        "Movie Library",
        true,
        &[
            &about_item,
            &app_sep_1,
            &hide_item,
            &hide_others_item,
            &app_sep_2,
            &quit_item,
        ],
    )?;

    // ファイル
    let add_dir_item = custom_menu_item(
        app,
        "open-add-directory",
        "ディレクトリを追加",
        Some("CmdOrCtrl+O"),
    )?;
    let file_sep_1 = PredefinedMenuItem::separator(app)?;
    let settings_item = custom_menu_item(app, "open-settings", "設定", Some("CmdOrCtrl+,"))?;
    let file_sep_2 = PredefinedMenuItem::separator(app)?;
    let close_item = PredefinedMenuItem::close_window(app, None)?;
    let file_submenu = Submenu::with_id_and_items(
        app,
        "file-menu",
        "ファイル",
        true,
        &[
            &add_dir_item,
            &file_sep_1,
            &settings_item,
            &file_sep_2,
            &close_item,
        ],
    )?;

    // 編集
    let undo_item = PredefinedMenuItem::undo(app, None)?;
    let redo_item = PredefinedMenuItem::redo(app, None)?;
    let edit_sep = PredefinedMenuItem::separator(app)?;
    let cut_item = PredefinedMenuItem::cut(app, None)?;
    let copy_item = PredefinedMenuItem::copy(app, None)?;
    let paste_item = PredefinedMenuItem::paste(app, None)?;
    let select_all_item = PredefinedMenuItem::select_all(app, None)?;
    let edit_submenu = Submenu::with_id_and_items(
        app,
        "edit-menu",
        "編集",
        true,
        &[
            &undo_item,
            &redo_item,
            &edit_sep,
            &cut_item,
            &copy_item,
            &paste_item,
            &select_all_item,
        ],
    )?;

    // 表示
    let devtools_item = custom_menu_item(app, "toggle-devtools", "開発者ツールを表示", None)?;
    let view_sep = PredefinedMenuItem::separator(app)?;
    let fullscreen_item = PredefinedMenuItem::fullscreen(app, None)?;
    let view_submenu = Submenu::with_id_and_items(
        app,
        "view-menu",
        "表示",
        true,
        &[&devtools_item, &view_sep, &fullscreen_item],
    )?;

    // ウィンドウ
    let minimize_item = PredefinedMenuItem::minimize(app, None)?;
    let maximize_item = PredefinedMenuItem::maximize(app, None)?;
    let window_close_item = PredefinedMenuItem::close_window(app, None)?;
    let window_submenu = Submenu::with_id_and_items(
        app,
        "window-menu",
        "ウィンドウ",
        true,
        &[&minimize_item, &maximize_item, &window_close_item],
    )?;

    // ヘルプ
    let repo_item = custom_menu_item(app, "open-repository", "Movie Library について", None)?;
    let help_submenu = Submenu::with_id_and_items(
        app,
        "help-menu",
        "ヘルプ",
        true,
        &[&repo_item],
    )?;

    if cfg!(target_os = "macos") {
        Ok(Menu::with_items(
            app,
            &[&app_submenu, &file_submenu, &edit_submenu, &view_submenu, &window_submenu, &help_submenu],
        )?)
    } else {
        Ok(Menu::with_items(
            app,
            &[&file_submenu, &edit_submenu, &view_submenu, &window_submenu, &help_submenu],
        )?)
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_uri_scheme_protocol("local-file", |ctx, request| {
            let app_handle = ctx.app_handle();
            match app_handle.try_state::<state::AppState>() {
                Some(state) => local_file::serve_local_file(
                    &request,
                    &state.shared.db,
                    &state.shared.thumbnails_dir,
                    &state.shared.preview_temp_dir,
                ),
                None => tauri::http::Response::builder()
                    .status(tauri::http::StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Vec::new())
                    .expect("fallback response"),
            }
        })
        .menu(|app| build_menu(app))
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            match id {
                "open-add-directory" => {
                    let _ = app.emit("open-add-directory", ());
                }
                "open-settings" => {
                    let _ = app.emit("open-settings", ());
                }
                "toggle-devtools" => {
                    if let Some(window) = app.get_webview_window("main") {
                        window.open_devtools();
                    }
                }
                "about" => {
                    app.dialog()
                        .message("動画ファイルの管理と再生を支援するアプリケーションです。")
                        .title("Movie Library について")
                        .show(|_| {});
                }
                "open-repository" => {
                    use tauri_plugin_opener::OpenerExt;
                    let _ = app.opener().open_url(
                        "https://github.com/d-plusone/movie-library/",
                        None::<&str>,
                    );
                }
                _ => {}
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let data_dir = resolve_data_dir(&handle);
            std::fs::create_dir_all(&data_dir)?;

            let db_path = data_dir.join("movie-library.db");
            let db = Arc::new(
                db::Db::open(&db_path).map_err(|e| -> Box<dyn std::error::Error> {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, e).into()
                })?,
            );
            let resource_dir = app.path().resource_dir().ok();
            let home_dir = app.path().home_dir().ok();
            let shared = state::Shared::new(db, data_dir, resource_dir, home_dir);
            thumbnail::ensure_thumbnails_directory(&shared);
            let watcher = watcher::WatcherService::create(shared.clone(), handle.clone());
            app.manage(state::AppState { shared: shared.clone(), watcher: watcher.clone() });

            // renderer から first-paint 通知が来ない異常時でも監視が停止し続けないよう、
            // 10 秒後に遅延初期化をフォールバック起動する（冪等）。
            let shared_clone = shared.clone();
            let watcher_clone = watcher.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                if !shared_clone
                    .deferred_started
                    .swap(true, Ordering::SeqCst)
                {
                    commands::start_deferred(shared_clone, watcher_clone).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::renderer_ready,
            commands::get_videos,
            commands::update_video,
            commands::delete_library_videos,
            commands::open_video,
            commands::has_video_updates,
            commands::capture_frame,
            commands::backup_database_to,
            commands::export_tags_to,
            commands::get_directories,
            commands::add_directory,
            commands::remove_directory,
            commands::scan_directories,
            commands::preview_scan,
            commands::rescan_all_videos,
            commands::get_directory_statuses,
            commands::check_directory_exists,
            commands::generate_thumbnails,
            commands::generate_incomplete_thumbnails,
            commands::repair_thumbnail,
            commands::regenerate_all_thumbnails,
            commands::regenerate_thumbnails_for_videos,
            commands::regenerate_main_thumbnail,
            commands::regenerate_main_thumbnail_with_timestamp,
            commands::update_thumbnail_settings,
            commands::cleanup_thumbnails,
            commands::get_thumbnails_dir,
            commands::generate_preview_thumbnail,
            commands::delete_preview_thumbnail,
            commands::get_tags,
            commands::add_tag_to_video,
            commands::remove_tag_from_video,
            commands::add_tags_to_videos,
            commands::remove_tags_from_videos,
            commands::apply_bulk_tag_changes,
            commands::delete_tag,
            commands::update_tag,
            commands::find_duplicates,
            commands::cancel_duplicate_search,
            commands::delete_videos,
            commands::check_container_mismatches,
            commands::get_mp4_conversion_eligibility,
            commands::convert_videos_to_mp4,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Electron 版と同様、ウィンドウを閉じたらアプリを終了する
                api.prevent_close();
                window.app_handle().exit(0);
            }
        });

    let app = builder
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::ExitRequested { .. } = event {
            if let Some(state) = app_handle.try_state::<state::AppState>() {
                state.watcher.cleanup();
                state.shared.db.checkpoint();
            }
        }
    });
}
