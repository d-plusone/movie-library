//! ffmpeg / ffprobe バイナリの解決とプロセス実行。
//!
//! バイナリ探索順:
//! 1. 環境変数 MOVIE_LIBRARY_FFMPEG / MOVIE_LIBRARY_FFPROBE
//! 2. Tauri の bundle resources（src-tauri/resources/ffmpeg-bin/<platform-arch>/ に
//!    scripts/prepare-tauri-binaries.mjs が配置する）
//! 3. 開発時: プロジェクト直下の ffprobe-bin/ や node_modules 配置
//! 4. 実行ファイルの隣
//! 5. PATH 上の "ffmpeg" / "ffprobe"

use crate::state::Shared;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

fn binary_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// 旧 Electron 版と同じディレクトリ命名（darwin-arm64 / win32-x64 等）
pub fn host_bin_dir() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("macos", "aarch64") => "darwin-arm64".to_string(),
        ("macos", "x86_64") => "darwin-x64".to_string(),
        ("windows", _) => "win32-x64".to_string(),
        ("linux", "aarch64") => "linux-arm64".to_string(),
        ("linux", _) => "linux-x64".to_string(),
        _ => format!("{os}-{arch}"),
    }
}

fn ensure_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(path) {
            let mode = metadata.permissions().mode();
            if mode & 0o111 == 0 {
                let mut perm = metadata.permissions();
                perm.set_mode(mode | 0o755);
                let _ = std::fs::set_permissions(path, perm);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    let _ = path;
}

fn first_existing(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    for candidate in candidates {
        if candidate.is_file() {
            ensure_executable(&candidate);
            return Some(candidate);
        }
    }
    None
}

fn resolve_binary(shared: &Shared, base: &str, env_var: &str) -> Option<PathBuf> {
    // 1. environment override
    if let Ok(value) = std::env::var(env_var) {
        let candidate = PathBuf::from(&value);
        if candidate.is_file() {
            ensure_executable(&candidate);
            return Some(candidate);
        }
    }

    let name = binary_name(base);
    let host_dir = host_bin_dir();
    let mut candidates: Vec<PathBuf> = Vec::new();

    // 2. bundled resources: <resource_dir>/resources/ffmpeg-bin/<host_dir>/<name>
    //    （tauri.conf の bundle.resources が src-tauri/resources 配下をそのままコピーする）
    if let Some(resource_dir) = &shared.resource_dir {
        candidates.push(
            resource_dir
                .join("resources")
                .join("ffmpeg-bin")
                .join(&host_dir)
                .join(&name),
        );
        // resources の配置が浅い場合の保険
        candidates.push(
            resource_dir
                .join("ffmpeg-bin")
                .join(&host_dir)
                .join(&name),
        );
    }

    // 3. dev fallbacks（cwd 基準）
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if base == "ffprobe" {
        candidates.push(cwd.join("ffprobe-bin").join("darwin-arm64").join("ffprobe"));
        candidates.push(cwd.join("ffprobe-bin").join(&host_dir).join(&name));
        // ffprobe-static の配置（darwin/arm64, win32/x64, linux/x64）
        let (static_os, static_arch) = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => ("darwin", "arm64"),
            ("macos", _) => ("darwin", "x64"),
            ("windows", _) => ("win32", "x64"),
            ("linux", "aarch64") => ("linux", "arm64"),
            _ => ("linux", "x64"),
        };
        candidates.push(
            cwd.join("node_modules")
                .join("ffprobe-static")
                .join("bin")
                .join(static_os)
                .join(static_arch)
                .join(&name),
        );
    } else {
        // @ffmpeg-installer/<host_dir>/<name>（バイナリステージング用の devDep）
        candidates.push(
            cwd.join("node_modules")
                .join("@ffmpeg-installer")
                .join(&host_dir)
                .join(&name),
        );
    }

    // 4. 実行ファイルの隣
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(&name));
            candidates.push(dir.join("ffmpeg-bin").join(&host_dir).join(&name));
        }
    }

    if let Some(found) = first_existing(candidates) {
        return Some(found);
    }

    // 5. PATH（名前だけ返し、spawn 時に OS の PATH 解決に任せる）
    Some(PathBuf::from(name))
}

pub fn get_ffmpeg_path(shared: &Shared) -> Option<PathBuf> {
    if let Ok(cache) = shared.ffmpeg_cache.lock() {
        if let Some(cached) = cache.as_ref() {
            return cached.clone();
        }
    }
    let resolved = resolve_binary(shared, "ffmpeg", "MOVIE_LIBRARY_FFMPEG");
    if let Ok(mut cache) = shared.ffmpeg_cache.lock() {
        *cache = Some(resolved.clone());
    }
    resolved
}

pub fn get_ffprobe_path(shared: &Shared) -> Option<PathBuf> {
    if let Ok(cache) = shared.ffprobe_cache.lock() {
        if let Some(cached) = cache.as_ref() {
            return cached.clone();
        }
    }
    let resolved = resolve_binary(shared, "ffprobe", "MOVIE_LIBRARY_FFPROBE");
    if let Ok(mut cache) = shared.ffprobe_cache.lock() {
        *cache = Some(resolved.clone());
    }
    resolved
}

/// プロセスを実行し、成功時の stdout（UTF-8）を返す。失敗時は stderr を含むエラーを返す。
pub async fn run_capture(binary: &Path, args: &[String]) -> Result<String, String> {
    run_capture_output(binary, args).await.map(|(stdout, _)| stdout)
}

/// プロセスを実行し、(stdout, stderr) を返す。失敗時は stderr を含むエラーを返す。
pub async fn run_capture_output(binary: &Path, args: &[String]) -> Result<(String, String), String> {
    let output = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("{} を起動できません: {e}", binary.display()))?;
    if output.status.success() {
        Ok((
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.trim();
        Err(if reason.is_empty() {
            format!("{} がコード {} で終了しました", binary.display(), output.status.code().unwrap_or(-1))
        } else {
            reason.to_string()
        })
    }
}

fn parse_timestamp(value: &str) -> Option<f64> {
    let parts: Vec<f64> = value.split(':').filter_map(|p| p.parse::<f64>().ok()).collect();
    if parts.len() != 3 {
        return None;
    }
    Some(parts[0] * 3600.0 + parts[1] * 60.0 + parts[2])
}

/// ffmpeg を -progress pipe:1 付きで実行し、out_time から進捗率（0..1）を報告する。
/// duration が不明な場合は None を報告する（継続中であることを伝えるため）。
pub async fn run_ffmpeg_with_progress<F>(
    ffmpeg: &Path,
    args: &[String],
    duration_seconds: Option<f64>,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(Option<f64>) + Send + Sync + 'static,
{
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ffmpeg を起動できません: {e}"))?;

    let stdout = child.stdout.take().expect("stdout は pipe 設定済み");
    let stderr_handle = {
        let stderr = child.stderr.take().expect("stderr は pipe 設定済み");
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > 1024 * 1024 {
                            let excess = buf.len() - 1024 * 1024;
                            buf.drain(..excess);
                        }
                    }
                    Err(_) => break,
                }
            }
            String::from_utf8_lossy(&buf).to_string()
        })
    };

    let mut reader = BufReader::new(stdout);
    let mut out_time_us: Option<f64> = None;
    let mut out_time_ms: Option<f64> = None;
    let mut out_time: Option<String> = None;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if let Some(sep) = trimmed.find('=') {
                    if sep == 0 {
                        continue;
                    }
                    let key = &trimmed[..sep];
                    let value = &trimmed[sep + 1..];
                    match key {
                        "out_time_us" => {
                            out_time_us = value.parse::<f64>().ok();
                        }
                        "out_time_ms" => {
                            out_time_ms = value.parse::<f64>().ok();
                        }
                        "out_time" => {
                            out_time = Some(value.to_string());
                        }
                        "progress" => {
                            if let Some(duration) = duration_seconds {
                                let timestamp = out_time_us
                                    .map(|us| us / 1_000_000.0)
                                    .or_else(|| out_time_ms.map(|ms| ms / 1_000_000.0))
                                    .or_else(|| out_time.as_deref().and_then(parse_timestamp));
                                if let Some(ts) = timestamp {
                                    if ts.is_finite() && duration > 0.0 {
                                        on_progress(Some((ts / duration).clamp(0.0, 1.0)));
                                    }
                                }
                            } else {
                                on_progress(None);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(e) => {
                let _ = child.kill().await;
                return Err(format!("ffmpeg の出力を読めません: {e}"));
            }
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("ffmpeg の終了を待てません: {e}"))?;
    let stderr = stderr_handle.await.unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        let reason = stderr.trim();
        Err(if reason.is_empty() {
            format!(
                "ffmpeg が終了コード {} で失敗しました",
                status.code().unwrap_or(-1)
            )
        } else {
            reason.to_string()
        })
    }
}
