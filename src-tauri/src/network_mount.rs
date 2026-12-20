//! ネットワークマウント（SMB / NFS / AFP など）の判定ヘルパー。
//! 旧 src/utils/network-mount.ts の移植。
//!
//! NAS（SMB 共有）を登録している場合、macOS 側の都合（スリープ復帰・ネットワーク切替・
//! サーバー側のアイドル切断）で共有が勝手にアンマウントされることがある。
//! アンマウントされると「ディレクトリが本当に削除された」場合と同じエラー（ENOENT）に
//! 見えるため、単純な存在チェックだけでは誤って登録を消してしまう。

use std::io;
use std::process::Stdio;
use tokio::process::Command;

/// パスの状態: Present=存在, Missing=存在しないと断定, Unknown=一時的なエラーで不明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathState {
    Present,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// マウント元（例: //user@server/share, /dev/disk3s1s1）
    pub source: String,
    /// マウントポイント（例: /Volumes/share）
    pub mount_point: String,
    /// ファイルシステム種別（例: smbfs, apfs）
    pub fs_type: String,
}

const NETWORK_FS_TYPES: [&str; 6] = ["smbfs", "cifs", "nfs", "afpfs", "webdav", "ftp"];

/// `mount` コマンドの出力を解析する。
///
/// 例:
///   //user@server/share on /Volumes/share (smbfs, nodev, nosuid, mounted by iku)
///   map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
///
/// マウント元・マウントポイントのどちらにも空白が入り得るため、
/// 最後の " (" をオプション開始位置、その直前の最後の " on " を区切りとして扱う。
pub fn parse_mount_output(output: &str) -> Vec<MountEntry> {
    let mut entries = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(options_start) = line.rfind(" (") else {
            continue;
        };
        let head = &line[..options_start];
        let Some(separator_index) = head.rfind(" on ") else {
            continue;
        };
        let options_end = if line.ends_with(')') {
            line.len() - 1
        } else {
            line.len()
        };
        let options: Vec<&str> = line[options_start + 2..options_end]
            .split(',')
            .map(|o| o.trim())
            .collect();
        entries.push(MountEntry {
            source: head[..separator_index].to_string(),
            mount_point: head[separator_index + 4..].to_string(),
            fs_type: options.first().copied().unwrap_or("").to_string(),
        });
    }
    entries
}

/// path が dir 配下（dir 自身を含む）か判定する（文字列ベース）。
/// dir の末尾セパレータ有無・区切り文字（"/" / "\\"）・Unicode 正規化形（NFC/NFD）の
/// 違いを吸収してから比較する。
pub fn is_path_under_directory(file_path: &str, dir: &str) -> bool {
    let file_key = crate::path_resolver::path_key(file_path);
    let normalized_dir =
        crate::path_resolver::path_key(dir.trim_end_matches(['/', '\\']));
    if normalized_dir.is_empty() {
        return false;
    }
    file_key == normalized_dir
        || file_key.starts_with(&format!("{normalized_dir}/"))
        || file_key.starts_with(&format!("{normalized_dir}\\"))
}

/// file_path を含むマウントのうち、最も深いマウントポイントのものを返す
pub fn find_mount_for_path<'a>(file_path: &str, entries: &'a [MountEntry]) -> Option<&'a MountEntry> {
    let mut best: Option<&MountEntry> = None;
    for entry in entries {
        if !is_path_under_directory(file_path, &entry.mount_point) {
            continue;
        }
        if best.is_none() || entry.mount_point.len() > best.unwrap().mount_point.len() {
            best = Some(entry);
        }
    }
    best
}

/// ネットワーク越しのマウントかどうか
pub fn is_network_mount(entry: Option<&MountEntry>) -> bool {
    entry.is_some_and(|e| NETWORK_FS_TYPES.contains(&e.fs_type.to_lowercase().as_str()))
}

/// `//user@server/share` 形式のマウント元を `smb://user@server/share` に変換する。
/// SMB 以外、または変換できない形式の場合は None。
pub fn smb_url_from_source(entry: Option<&MountEntry>) -> Option<String> {
    let entry = entry?;
    if !entry.fs_type.eq_ignore_ascii_case("smbfs") {
        return None;
    }
    let rest = entry.source.strip_prefix("//")?;
    Some(format!("smb://{}", escape_url_component(rest)))
}

/// URL 内で問題になる文字のみをパーセントエンコードする
fn escape_url_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, ' ' | '%' | '#' | '?' | '&' | '+') {
            out.push_str(&format!("%{:02X}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// 「もう存在しない」と断定できるエラーかどうか。
/// ENOENT 以外（切断など）は一時的な切断や権限問題の可能性があるため削除判定には使わない。
pub fn is_not_exist_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// ネットワーク切断・一時的な I/O エラーでよく現れる種類かどうか（表示用）
#[allow(dead_code)]
pub fn is_transient_fs_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::StorageFull
            | io::ErrorKind::NetworkDown
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
    ) || error.raw_os_error() == Some(116) // ESTALE (Linux)
        || error.raw_os_error() == Some(70) // ESTALE (macOS)
}

#[derive(Debug, Clone, Copy)]
pub struct MissingPathContext {
    /// 対象パスが登録ディレクトリ配下か
    pub has_registered_owner: bool,
    /// 対象パス自身が登録ディレクトリ（監視ルート）か
    pub is_registered_directory_itself: bool,
    /// 所属する登録ディレクトリへアクセスできるか
    pub owner_accessible: bool,
    /// 以前 SMB だったマウントポイントが現在のマウント一覧に無いか
    pub recorded_network_mount_missing: bool,
}

/// ENOENT（存在しない）が返ったパスを「本当に削除された」か
/// 「接続が切れているだけ」かに分類する。
pub fn classify_missing_path(context: MissingPathContext) -> PathState {
    if !context.has_registered_owner {
        return PathState::Unknown;
    }
    if context.is_registered_directory_itself {
        return PathState::Unknown;
    }
    if context.recorded_network_mount_missing {
        return PathState::Unknown;
    }
    if context.owner_accessible {
        PathState::Missing
    } else {
        PathState::Unknown
    }
}

/// 現在のマウント一覧を取得する（macOS / Linux のみ。Windows は空配列）。
/// GUI 起動時は PATH が限られることがあるため絶対パスを優先する。
pub async fn read_mount_entries() -> Vec<MountEntry> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["/sbin/mount", "/usr/sbin/mount", "mount"]
    } else if cfg!(target_os = "windows") {
        return Vec::new();
    } else {
        &["/bin/mount", "/usr/bin/mount", "mount"]
    };

    for command in candidates {
        let result = Command::new(command)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        match result {
            Ok(output) => {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    return parse_mount_output(&text);
                }
                // 実行はできたが失敗した場合は他のパスを試しても同じ結果になる
                return Vec::new();
            }
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    return Vec::new();
                }
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_smb_mount() {
        let entries = parse_mount_output(
            "//user@server/media on /Volumes/media (smbfs, nodev, nosuid, mounted by iku)",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, "//user@server/media");
        assert_eq!(entries[0].mount_point, "/Volumes/media");
        assert_eq!(entries[0].fs_type, "smbfs");
    }

    #[test]
    fn parses_mount_point_with_spaces() {
        let entries = parse_mount_output(
            "//user@server/my share on /Volumes/my share (smbfs, nodev, nosuid, mounted by iku)\n\
             /dev/disk3s1s1 on /System/Volumes/Data (apfs, local, journaled, nobrowse)",
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].mount_point, "/Volumes/my share");
        assert_eq!(entries[1].fs_type, "apfs");
    }

    #[test]
    fn path_under_directory_ignores_unicode_normalization() {
        let dir_nfc = "/Volumes/media/ガ行";
        let dir_nfd = "/Volumes/media/カ\u{3099}行";
        let file_nfd = "/Volumes/media/カ\u{3099}行/動画.mp4";
        let file_nfc = "/Volumes/media/ガ行/動画.mp4";
        assert!(is_path_under_directory(file_nfd, dir_nfc));
        assert!(is_path_under_directory(file_nfc, dir_nfd));
        assert!(!is_path_under_directory("/Volumes/media/other/動画.mp4", dir_nfc));
    }

    #[test]
    fn finds_deepest_mount() {
        let entries = vec![
            MountEntry {
                source: "s".to_string(),
                mount_point: "/Volumes".to_string(),
                fs_type: "apfs".to_string(),
            },
            MountEntry {
                source: "//u@s/share".to_string(),
                mount_point: "/Volumes/media".to_string(),
                fs_type: "smbfs".to_string(),
            },
        ];
        let found = find_mount_for_path("/Volumes/media/movie.mp4", &entries).unwrap();
        assert_eq!(found.mount_point, "/Volumes/media");
        assert!(is_network_mount(Some(found)));
    }

    #[test]
    fn smb_url_conversion() {
        let entry = MountEntry {
            source: "//user@server/my share".to_string(),
            mount_point: "/Volumes/my share".to_string(),
            fs_type: "smbfs".to_string(),
        };
        assert_eq!(
            smb_url_from_source(Some(&entry)).as_deref(),
            Some("smb://user@server/my%20share")
        );
        let local = MountEntry {
            source: "/dev/disk1".to_string(),
            mount_point: "/".to_string(),
            fs_type: "apfs".to_string(),
        };
        assert_eq!(smb_url_from_source(Some(&local)), None);
    }

    #[test]
    fn classify_missing() {
        let base = MissingPathContext {
            has_registered_owner: true,
            is_registered_directory_itself: false,
            owner_accessible: true,
            recorded_network_mount_missing: false,
        };
        assert_eq!(classify_missing_path(base), PathState::Missing);

        let mut ctx = base;
        ctx.owner_accessible = false;
        assert_eq!(classify_missing_path(ctx), PathState::Unknown);

        let mut ctx = base;
        ctx.is_registered_directory_itself = true;
        assert_eq!(classify_missing_path(ctx), PathState::Unknown);

        let mut ctx = base;
        ctx.recorded_network_mount_missing = true;
        assert_eq!(classify_missing_path(ctx), PathState::Unknown);
    }

    #[test]
    fn path_under_directory_variants() {
        assert!(is_path_under_directory("/a/b/c.mp4", "/a/b"));
        assert!(is_path_under_directory("/a/b/c.mp4", "/a/b/"));
        assert!(is_path_under_directory("/a/b", "/a/b"));
        assert!(!is_path_under_directory("/a/bc/d.mp4", "/a/b"));
        assert!(!is_path_under_directory("/a/b.mp4", "/a/b"));
    }
}
