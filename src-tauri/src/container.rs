//! コンテナ形式の判別（純粋関数）。
//! ファイル先頭バイトのシグネチャから実際のコンテナ種別を判定し、
//! 拡張子との不一致や内蔵プレーヤー再生可否を分類する。
//! 旧 src/utils/container.ts の移植。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// MP4 / M4V / MOV 系（"ftyp" ボックスなど）
    Isobmff,
    /// Matroska / WebM（EBML ヘッダ）
    Webm,
    /// MPEG-TS（188 バイト周期の同期バイト）
    MpegTs,
    Avi,
    Flv,
    /// ASF / WMV / WMA（ヘッダ GUID）
    Asf,
    Unknown,
}

impl ContainerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ContainerKind::Isobmff => "isobmff",
            ContainerKind::Webm => "webm",
            ContainerKind::MpegTs => "mpegts",
            ContainerKind::Avi => "avi",
            ContainerKind::Flv => "flv",
            ContainerKind::Asf => "asf",
            ContainerKind::Unknown => "unknown",
        }
    }
}

const ISOBMFF_BOX_TYPES: [&str; 8] = [
    "ftyp", "moov", "free", "skip", "wide", "pnot", "mdat", "junk",
];

fn read_ascii4(head: &[u8], offset: usize) -> String {
    head[offset..offset + 4]
        .iter()
        .map(|b| *b as char)
        .collect()
}

/// 先頭バイト列からコンテナ種別を判定する（判別できない場合は Unknown）
pub fn detect_container_kind(head: &[u8]) -> ContainerKind {
    if head.len() >= 12 {
        // ISOBMFF: 4 バイトのサイズの後にボックスタイプ（"ftyp" 等）
        if ISOBMFF_BOX_TYPES.contains(&read_ascii4(head, 4).as_str()) {
            return ContainerKind::Isobmff;
        }
        // Matroska / WebM: EBML マジック 0x1A45DFA3
        if head[0] == 0x1a && head[1] == 0x45 && head[2] == 0xdf && head[3] == 0xa3 {
            return ContainerKind::Webm;
        }
        // AVI: "RIFF" .... "AVI "
        if head[0] == 0x52
            && head[1] == 0x49
            && head[2] == 0x46
            && head[3] == 0x46
            && head[8] == 0x41
            && head[9] == 0x56
            && head[10] == 0x49
            && head[11] == 0x20
        {
            return ContainerKind::Avi;
        }
        // FLV: "FLV\x01"
        if head[0] == 0x46 && head[1] == 0x4c && head[2] == 0x56 && head[3] == 0x01 {
            return ContainerKind::Flv;
        }
    }

    // ASF: Header Object GUID 75B22630-668E-11CF-A6D9-00AA0062CE6C
    if head.len() >= 16
        && head[0] == 0x30
        && head[1] == 0x26
        && head[2] == 0xb2
        && head[3] == 0x75
        && head[4] == 0x8e
        && head[5] == 0x66
        && head[6] == 0xcf
        && head[7] == 0x11
        && head[8] == 0xa6
        && head[9] == 0xd9
        && head[10] == 0x00
        && head[11] == 0xaa
        && head[12] == 0x00
        && head[13] == 0x62
        && head[14] == 0xce
        && head[15] == 0x6c
    {
        return ContainerKind::Asf;
    }

    // MPEG-TS: 188 バイト周期のパケット同期バイト 0x47 を 3 点確認
    if head.len() >= 377 && head[0] == 0x47 && head[188] == 0x47 && head[376] == 0x47 {
        return ContainerKind::MpegTs;
    }

    ContainerKind::Unknown
}

/// 拡張子（ドット込み・小文字正規化済み想定）から期待されるコンテナ種別を返す
pub fn expected_kind_for_extension(extension: &str) -> Option<ContainerKind> {
    match extension.to_lowercase().as_str() {
        ".mp4" | ".m4v" | ".mov" => Some(ContainerKind::Isobmff),
        ".webm" | ".mkv" => Some(ContainerKind::Webm),
        ".ts" | ".mts" | ".m2ts" => Some(ContainerKind::MpegTs),
        ".avi" => Some(ContainerKind::Avi),
        ".flv" => Some(ContainerKind::Flv),
        ".asf" | ".wmv" | ".wma" => Some(ContainerKind::Asf),
        _ => None,
    }
}

/// 人間可読なコンテナ名
pub fn container_label(kind: ContainerKind) -> &'static str {
    match kind {
        ContainerKind::Isobmff => "MP4 (ISOBMFF)",
        ContainerKind::Webm => "WebM/Matroska",
        ContainerKind::MpegTs => "MPEG-TS",
        ContainerKind::Avi => "AVI",
        ContainerKind::Flv => "FLV",
        ContainerKind::Asf => "ASF / Windows Media",
        ContainerKind::Unknown => "不明",
    }
}

#[allow(dead_code)]
pub struct ContainerVerdict {
    pub kind: ContainerKind,
    /// 内蔵プレーヤーで再生可能なコンテナか
    pub native_playable: bool,
    /// 拡張子と実際のコンテナが一致しないか
    pub extension_mismatch: bool,
}

/// 判定結果を分類する。
/// - native_playable=false: MPEG-TS 等の内蔵非対応コンテナ
/// - extension_mismatch=true: 拡張子と中身が不一致（例: 中身が TS の .mp4）
pub fn classify_container(kind: ContainerKind, extension: &str) -> ContainerVerdict {
    let expected = expected_kind_for_extension(extension);
    let extension_mismatch =
        kind != ContainerKind::Unknown && expected.is_some() && expected != Some(kind);
    // WebView の <video> で直接再生できるコンテナ種別。
    // 注: Tauri では macOS が WKWebView のため、WebM/VP9 は再生できない場合がある
    // （Electron/Chromium との互換性の違いとして README に明記）。
    let native_playable = matches!(kind, ContainerKind::Isobmff | ContainerKind::Webm);
    ContainerVerdict {
        kind,
        native_playable,
        extension_mismatch,
    }
}

/// ファイル先頭最大 n バイトを読む（読めない場合は None）
pub fn read_file_head(path: &str, n: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; n];
    let mut read_total = 0usize;
    while read_total < n {
        match file.read(&mut buf[read_total..]) {
            Ok(0) => break,
            Ok(k) => read_total += k,
            Err(_) => return None,
        }
    }
    buf.truncate(read_total);
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(bytes: &[u8]) -> Vec<u8> {
        bytes.to_vec()
    }

    #[test]
    fn detects_isobmff_from_ftyp() {
        let mut bytes = vec![0, 0, 0, 24];
        bytes.extend_from_slice(b"ftypisom");
        bytes.extend_from_slice(&[0u8; 16]);
        assert_eq!(detect_container_kind(&head(&bytes)), ContainerKind::Isobmff);
    }

    #[test]
    fn detects_webm_from_ebml() {
        let mut bytes = vec![0x1a, 0x45, 0xdf, 0xa3];
        bytes.extend_from_slice(&[0u8; 16]);
        assert_eq!(detect_container_kind(&head(&bytes)), ContainerKind::Webm);
    }

    #[test]
    fn detects_mpegts_sync_bytes() {
        let mut bytes = vec![0u8; 512];
        bytes[0] = 0x47;
        bytes[188] = 0x47;
        bytes[376] = 0x47;
        assert_eq!(detect_container_kind(&head(&bytes)), ContainerKind::MpegTs);
    }

    #[test]
    fn detects_avi_and_flv() {
        assert_eq!(
            detect_container_kind(&head(b"RIFFxxxxAVI ")),
            ContainerKind::Avi
        );
        assert_eq!(
            detect_container_kind(&head(b"FLV\x01xxxxxxxx")),
            ContainerKind::Flv
        );
    }

    #[test]
    fn extension_mismatch_mp4_with_ts_content() {
        let verdict = classify_container(ContainerKind::MpegTs, ".mp4");
        assert!(verdict.extension_mismatch);
        assert!(!verdict.native_playable);
    }

    #[test]
    fn expected_kind_mapping() {
        assert_eq!(
            expected_kind_for_extension(".MKV"),
            Some(ContainerKind::Webm)
        );
        assert_eq!(expected_kind_for_extension(".xyz"), None);
    }
}
