//! フロントエンドとの IPC 用 DTO 型。
//! フィールド名は camelCase で JSON 化され、src/types/types.ts の型と一致する。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterThumbnail {
    pub path: String,
    pub timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    pub duration: i64,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub added_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_thumbnails: Option<Vec<ChapterThumbnail>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watched_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch_position: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub internal_playable: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Directory {
    pub id: Option<i64>,
    pub path: String,
    pub name: String,
    pub added_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: Option<i64>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryStatus {
    pub path: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_status: Option<String>,
}

/// 進捗イベント（scan-progress / rescan-progress / thumbnail-progress）。
/// `kind` で判別するタグ付きユニオンとして JSON 化する。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ProgressEvent {
    Progress {
        current: i64,
        total: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail_current: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail_total: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        silent: Option<bool>,
    },
    Done {
        message: String,
        #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
        type_: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        silent: Option<bool>,
    },
}

/// 1 動画分のサムネイル生成完了を renderer へ即時反映するためのイベント
/// （`thumbnail-updated` チャネル）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailUpdatedEvent {
    pub video_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_thumbnails: Option<Vec<ChapterThumbnail>>,
    pub updated_at: String,
}

impl ProgressEvent {
    pub fn progress_file(
        current: i64,
        total: i64,
        message: impl Into<String>,
        file: impl Into<String>,
    ) -> Self {
        ProgressEvent::Progress {
            current,
            total,
            message: Some(message.into()),
            file: Some(file.into()),
            detail_current: None,
            detail_total: None,
            silent: None,
        }
    }

    /// 件数の分母が未確定なフェーズ（ディレクトリ走査中など）の進捗。
    /// total = 0 は「不確定」として扱われ、UI 側は不定形バーを表示する。
    /// total = 0 のまま current に発見件数などを入れて更新してもよい。
    pub fn indeterminate(message: impl Into<String>) -> Self {
        ProgressEvent::Progress {
            current: 0,
            total: 0,
            message: Some(message.into()),
            file: None,
            detail_current: None,
            detail_total: None,
            silent: None,
        }
    }

    /// ファイル名を伴わない進捗（メッセージのみを表示するスキャン処理向け）。
    pub fn progress_message(current: i64, total: i64, message: impl Into<String>) -> Self {
        ProgressEvent::Progress {
            current,
            total,
            message: Some(message.into()),
            file: None,
            detail_current: None,
            detail_total: None,
            silent: None,
        }
    }

    pub fn silent_progress(current: i64, total: i64, message: impl Into<String>) -> Self {
        ProgressEvent::Progress {
            current,
            total,
            message: Some(message.into()),
            file: None,
            detail_current: None,
            detail_total: None,
            silent: Some(true),
        }
    }

    pub fn done(message: impl Into<String>, type_: &str) -> Self {
        ProgressEvent::Done {
            message: message.into(),
            type_: Some(type_.to_string()),
            silent: None,
        }
    }

    pub fn silent_done(message: impl Into<String>) -> Self {
        ProgressEvent::Done {
            message: message.into(),
            type_: None,
            silent: Some(true),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationProgress {
    pub current: i64,
    pub total: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_current: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_total: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub silent: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateSearchProgress {
    pub current: i64,
    pub total: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_current: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_total: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteProgress {
    pub current: i64,
    pub total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 現在のファイル内での進み具合（検証率など。0〜100）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_current: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_total: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerMismatchItem {
    pub video_id: i64,
    pub path: String,
    pub filename: String,
    pub size: i64,
    pub extension: String,
    pub detected_kind: String,
    pub detected_label: String,
    pub native_playable: bool,
    pub extension_mismatch: bool,
    pub convertible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mp4ConversionEligibility {
    pub convertible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertItemResult {
    pub path: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertVideosResult {
    pub succeeded: i64,
    pub failed: i64,
    pub items: Vec<ConvertItemResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFrameResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupThumbnailsResult {
    pub removed_files: i64,
    pub total_size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileExportResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl FileExportResult {
    pub fn ok(path: String) -> Self {
        FileExportResult {
            success: true,
            path: Some(path),
            error: None,
        }
    }

    pub fn fail(error: impl Into<String>) -> Self {
        FileExportResult {
            success: false,
            path: None,
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncompleteThumbnailsResult {
    pub total: i64,
    pub generated: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub total_new: i64,
    pub total_updated: i64,
    pub total_reprocessed: i64,
    pub total_deleted: i64,
    pub total_processed: Option<i64>,
    pub total_errors: Option<i64>,
    pub errors: Vec<ScanError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanPreviewResult {
    pub total_new: i64,
    pub total_updated: i64,
    pub total_deleted: i64,
    pub total_reprocessed: i64,
    pub total_errors: i64,
    pub errors: Vec<ScanError>,
    pub scanned_directories: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanError {
    pub file_path: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailResult {
    pub main_thumbnail: String,
    pub chapter_thumbnails: Vec<ChapterThumbnail>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkTagChange {
    pub action: String,
    pub video_id: i64,
    pub tag_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkTagResult {
    pub affected: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteVideoRequest {
    pub video_id: i64,
    pub verify_against_video_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteVideosResult {
    pub success: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateVideo {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub duration: i64,
    pub partial_hash: String,
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub videos: Vec<DuplicateVideo>,
    pub hash: String,
}

/// ffprobe の JSON 出力（数値項目は数値/文字列の両方が来るため Value で受ける）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FfprobeMetadata {
    #[serde(default)]
    pub format: FfprobeFormat,
    #[serde(default)]
    pub streams: Vec<FfprobeStream>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FfprobeFormat {
    #[serde(default)]
    pub duration: Option<serde_json::Value>,
    #[serde(default)]
    pub bit_rate: Option<serde_json::Value>,
    #[serde(default)]
    pub size: Option<serde_json::Value>,
    #[serde(default)]
    pub format_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FfprobeStream {
    #[serde(default)]
    pub index: Option<i64>,
    #[serde(default)]
    pub codec_type: Option<String>,
    #[serde(default)]
    pub codec_name: Option<String>,
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub r_frame_rate: Option<String>,
    #[serde(default)]
    pub avg_frame_rate: Option<String>,
    #[serde(default)]
    pub duration: Option<serde_json::Value>,
    #[serde(default)]
    pub start_time: Option<serde_json::Value>,
    #[serde(default)]
    pub bit_rate: Option<serde_json::Value>,
}
