//! パスの正規化と実ファイル解決。
//!
//! macOS のファイル名は Unicode 正規化形が一定しない:
//! - SMB 共有の readdir は NFD（濁点などを分解した形）を返すことが多い
//! - 旧 Electron 版が保存した DB のパスは NFC のことが多い
//! - 一部の共有では、正規化形が違うだけで open が ENOENT になる
//!
//! そのため、パスの一致判定は NFC に正規化したキーで行い、
//! ファイルを開く前には [`resolve_existing_path`] で実在する表記へ解決する。

use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// パスの比較用キー（NFC 正規化）。
pub fn path_key(path: &str) -> String {
    path.nfc().collect()
}

/// 実在するパスを返す。
/// 指定された表記がそのまま存在すればそれを返し、無ければ親ディレクトリの
/// 列挙結果から NFC キーが一致するエントリを探して返す。
pub fn resolve_existing_path(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return Some(path.to_path_buf());
    }
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let wanted = path_key(&file_name.to_string_lossy());
    let mut fallback: Option<PathBuf> = None;
    for entry in std::fs::read_dir(parent).ok()?.flatten() {
        if path_key(&entry.file_name().to_string_lossy()) != wanted {
            continue;
        }
        let candidate = entry.path();
        if candidate == path {
            return Some(candidate);
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    fallback
}

/// [`resolve_existing_path`] の失敗時そのまま返す版。
pub fn resolve_path(path: &Path) -> PathBuf {
    resolve_existing_path(path).unwrap_or_else(|| path.to_path_buf())
}

/// 文字列パス版。
pub fn resolve_path_str(path: &str) -> PathBuf {
    resolve_path(Path::new(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "movie-library-path-resolver-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn path_key_normalizes_nfc() {
        let nfc = "ガギ_日本語.mp4";
        let nfd = "カ\u{3099}キ\u{3099}_日本語.mp4";
        assert_ne!(nfc, nfd);
        assert_eq!(path_key(nfc), path_key(nfd));
    }

    #[test]
    fn resolves_nfd_entry_from_nfc_request() {
        let dir = temp_dir("nfd");
        // ファイルシステム側は NFD 表記のエントリ
        let nfd_name = "動画_カ\u{3099}行.mp4";
        let nfd_path = dir.join(nfd_name);
        fs::write(&nfd_path, b"x").unwrap();

        // DB 側は NFC 表記を要求（APFS は正規化非依存なので exists 自体は true になりうる）
        let nfc_path = dir.join("動画_ガ行.mp4");
        let resolved = resolve_existing_path(&nfc_path).unwrap();
        assert!(fs::metadata(&resolved).is_ok());
        assert_eq!(path_key(&resolved.to_string_lossy()), path_key(&nfd_path.to_string_lossy()));
        // 正規化キーでの一致判定も確認する
        assert_eq!(path_key(&nfd_name), path_key("動画_ガ行.mp4"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prefers_exact_match_and_falls_back() {
        let dir = temp_dir("exact");
        let exact = dir.join("exact.mp4");
        fs::write(&exact, b"x").unwrap();
        assert_eq!(resolve_existing_path(&exact), Some(exact.clone()));

        let missing = dir.join("missing.mp4");
        assert_eq!(resolve_existing_path(&missing), None);
        assert_eq!(resolve_path(&missing), missing);
        let _ = fs::remove_dir_all(&dir);
    }
}
