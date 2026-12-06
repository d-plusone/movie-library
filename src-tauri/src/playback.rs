//! 内蔵プレーヤーでの再生可否の判定（純粋関数）。
//! 旧 src/utils/playback-compatibility.ts の移植。
//!
//! 実際の再生可否は OS / WebView のビルドにも依存するため、対応外と断定
//! できない組み合わせを「対応」とは返さない。変換については、再エンコード
//! を行わない MP4 ストリームコピーで内蔵再生可能になるものだけを許可する。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackIncompatibilityReason {
    Container,
    Codec,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalPlaybackStatus {
    pub playable: bool,
    pub reason: Option<PlaybackIncompatibilityReason>,
}

impl InternalPlaybackStatus {
    pub fn playable() -> Self {
        InternalPlaybackStatus {
            playable: true,
            reason: None,
        }
    }

    fn unplayable(reason: PlaybackIncompatibilityReason) -> Self {
        InternalPlaybackStatus {
            playable: false,
            reason: Some(reason),
        }
    }
}

/// （拡張子, 対応映像コーデック）の組み合わせ。
/// Tauri では macOS が WKWebView のため、WebM/VP9 等は実際には再生できない
/// 場合がある。ここでは WebView 共通の安全側の目安として扱う。
fn native_codecs_for_extension(ext: &str) -> Option<&'static [&'static str]> {
    match ext {
        ".mp4" | ".m4v" | ".mov" => Some(&["h264", "av1"]),
        ".webm" | ".mkv" => Some(&["av1", "vp8", "vp9"]),
        _ => None,
    }
}

const LOSSLESS_MP4_VIDEO_CODECS: [&str; 1] = ["h264"];
const LOSSLESS_MP4_AUDIO_CODECS: [&str; 2] = ["aac", "mp3"];

fn normalize_codec(codec: Option<&str>) -> String {
    codec.unwrap_or("").trim().to_lowercase()
}

/// パスまたはファイル名から小文字の拡張子を取り出す。（ドット込み、無ければ空文字）
pub fn media_extension(value: &str) -> String {
    let name = value.rsplit(['/', '\\']).next().unwrap_or(value);
    match name.rfind('.') {
        Some(dot) => name[dot..].to_lowercase(),
        None => String::new(),
    }
}

/// スキャン済み情報で分かる範囲の内蔵プレーヤー再生可否。
pub fn get_internal_playback_status(
    file_path_or_name: &str,
    video_codec: Option<&str>,
) -> InternalPlaybackStatus {
    let ext = media_extension(file_path_or_name);
    let supported = match native_codecs_for_extension(&ext) {
        Some(codecs) => codecs,
        None => {
            return InternalPlaybackStatus::unplayable(PlaybackIncompatibilityReason::Container)
        }
    };
    let codec = normalize_codec(video_codec);
    if !supported.contains(&codec.as_str()) {
        let reason = if codec.is_empty() || codec == "unknown" {
            PlaybackIncompatibilityReason::Unknown
        } else {
            PlaybackIncompatibilityReason::Codec
        };
        return InternalPlaybackStatus::unplayable(reason);
    }
    InternalPlaybackStatus::playable()
}

/// 映像コーデックだけで分かる、無劣化 MP4 化の事前候補。
pub fn can_potentially_remux_video_to_mp4(video_codec: Option<&str>) -> bool {
    LOSSLESS_MP4_VIDEO_CODECS.contains(&normalize_codec(video_codec).as_str())
}

/// MP4 ストリームコピーで内蔵再生を期待できる音声コーデックか。
pub fn can_remux_audio_to_mp4(audio_codec: Option<&str>) -> bool {
    LOSSLESS_MP4_AUDIO_CODECS.contains(&normalize_codec(audio_codec).as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmv_is_container_unplayable() {
        let status = get_internal_playback_status("/library/old.wmv", Some("wmv3"));
        assert!(!status.playable);
        assert_eq!(
            status.reason,
            Some(PlaybackIncompatibilityReason::Container)
        );
    }

    #[test]
    fn accepts_mp4_h264() {
        assert!(get_internal_playback_status("movie.mp4", Some("h264")).playable);
    }

    #[test]
    fn hevc_mp4_is_codec_unplayable() {
        let status = get_internal_playback_status("movie.mp4", Some("hevc"));
        assert!(!status.playable);
        assert_eq!(status.reason, Some(PlaybackIncompatibilityReason::Codec));
    }

    #[test]
    fn unknown_codec_reason() {
        let status = get_internal_playback_status("movie.mp4", None);
        assert_eq!(status.reason, Some(PlaybackIncompatibilityReason::Unknown));
    }

    #[test]
    fn remux_candidates() {
        assert!(can_potentially_remux_video_to_mp4(Some("H264")));
        assert!(!can_potentially_remux_video_to_mp4(Some("vp9")));
        assert!(can_remux_audio_to_mp4(Some("aac")));
        assert!(!can_remux_audio_to_mp4(Some("ac3")));
    }
}
