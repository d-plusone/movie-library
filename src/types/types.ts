/**
 * アプリケーション全体で使用する共通型定義
 * すべての型定義をここに一元化
 */

// ========================================
// 基本的なエンティティ型
// ========================================

/**
 * 通知トーストの種別（CSS クラス名に対応）
 */
export type NotificationType = "info" | "success" | "warning" | "error";

export interface ChapterThumbnail {
  path: string;
  timestamp: number;
  index?: number;
}

export interface Video {
  id: number;
  path: string;
  title: string;
  filename: string;
  description?: string;
  rating?: number;
  tags?: string[];
  duration: number;
  size: number;
  width: number;
  height: number;
  /** ISO 8601 文字列（Tauri の JSON IPC では Date オブジェクトは渡らない） */
  addedAt: string;
  modifiedAt?: string;
  thumbnailPath?: string;
  chapterThumbnails?: ChapterThumbnail[];
  fps?: number;
  codec?: string;
  bitrate?: number;
  createdAt?: string;
  updatedAt?: string;
  watchedAt?: string;
  watchPosition?: number;
  /** 変換前ファイルなど、ディスクには残すが通常一覧には出さない動画 */
  hidden?: boolean;
  /** 変換後動画に紐づく、ディスクに保持した変換元ファイルのパス */
  originalPath?: string;
  /** 現在の内蔵プレーヤーで直接再生できる見込みがあるか */
  internalPlayable?: boolean;
}

export interface Directory {
  id?: number;
  path: string;
  name: string;
  addedAt: string;
}

/**
 * 登録ディレクトリの接続状態。
 * NAS（SMB 共有）の切断中は "offline"（登録は維持し、再接続を試行する）。
 */
export type DirectoryAvailability = "online" | "offline";

export interface DirectoryStatus {
  path: string;
  status: DirectoryAvailability;
  /** 変化前の状態（未確定の場合は undefined）。描画側の通知判定に使う */
  previousStatus?: DirectoryAvailability;
}

export interface Tag {
  id?: number;
  name: string;
  count?: number;
  color?: string;
}

// ========================================
// データ転送オブジェクト（DTO）型
// ========================================

export interface VideoCreateData {
  path: string;
  filename: string;
  title?: string;
  duration?: number;
  size?: number;
  width?: number;
  height?: number;
  fps?: number;
  codec?: string;
  bitrate?: number;
  addedAt?: string;
  createdAt?: string;
  modifiedAt?: string;
  thumbnailPath?: string;
  chapterThumbnails?: ChapterThumbnail[];
}

export interface VideoUpdateData {
  title?: string;
  rating?: number;
  description?: string;
  thumbnailPath?: string;
  chapterThumbnails?: ChapterThumbnail[];
  /** ISO 8601 文字列。null は視聴記録の消去 */
  watchedAt?: string | null;
  watchPosition?: number;
}

// ========================================
// UI関連型
// ========================================

export interface ThumbnailInfo {
  src: string;
  label: string;
}

/** 1 動画分のサムネイル生成完了通知（thumbnail-updated イベント） */
export interface ThumbnailUpdatedEvent {
  videoId: number;
  thumbnailPath?: string;
  chapterThumbnails?: ChapterThumbnail[];
  updatedAt: string;
}

export interface ThumbnailSettings {
  quality?: number;
  width?: number;
  height?: number;
  size?: string; // "1280x720" or "854x480" format
}

export interface Filter {
  tags: string[];
  directories: string[];
  rating: number;
  searchQuery?: string;
  resolutions?: string[];
  codecs?: string[];
}

export interface FilterStateData {
  selectedDirectories?: string[];
  selectedTags?: string[];
  ratingFilter?: number;
  resolutions?: string[];
  codecs?: string[];
}

// サイドバーのフィルターオプション（ラベル + 件数）
export interface FilterOptionCount {
  label: string;
  count: number;
}

export interface VideoStats {
  totalVideos: number;
  totalTags: number;
  totalDirectories: number;
  totalDuration: number;
  totalSize: number;
}

// ========================================
// 操作結果型
// ========================================

export interface ScanResult {
  totalNew: number;
  totalUpdated: number;
  totalReprocessed: number;
  totalDeleted?: number;
  totalProcessed?: number;
  totalErrors?: number;
  /** 処理に失敗したファイルの詳細（件数だけでは原因が分からないため表示に使う） */
  errors?: ScanError[];
}

/** 実際のDB更新を行わずに算出したスキャン差分。 */
export interface ScanPreviewResult {
  totalNew: number;
  totalUpdated: number;
  totalDeleted: number;
  totalReprocessed: number;
  totalErrors: number;
  errors: ScanError[];
  scannedDirectories: number;
}

/**
 * プログレスイベント（scan-progress / watch-progress / rescan-progress / thumbnail-progress チャネルのペイロード）
 * 「進捗中」と「完了」を判別可能ユニオンで表現する
 */
export type ProgressEvent =
  | {
      kind: "progress";
      current: number;
      total: number;
      /** 表示用メッセージ（省略時は受信側でラベルを生成する） */
      message?: string;
      /** 処理対象ファイル名 */
      file?: string;
      /** 現在の対象内の進捗（操作進捗で使用） */
      detailCurrent?: number;
      detailTotal?: number;
      /** true のときトースト通知は出さず、進捗オーバーレイにのみ表示する */
      silent?: boolean;
    }
  | {
      kind: "done";
      message: string;
      /** トーストの種別（省略時は "success"） */
      type?: NotificationType;
      /** true のときはトーストを出さない（no-op 完了。進行中エントリが無ければオーバーレイにも出さない） */
      silent?: boolean;
    };

/** 重複検索の進捗（duplicate-search-progress チャネル） */
export interface DuplicateSearchProgress {
  current: number;
  total: number;
  message: string;
  /** 現在の工程内の進捗（部分ハッシュ更新時のみ設定） */
  detailCurrent?: number;
  detailTotal?: number;
}

/** 汎用の操作進捗（container-check-progress / container-convert-progress チャネル） */
export interface OperationProgress {
  current: number;
  total: number;
  message: string;
  /** 現在の対象内の進捗（例: FFmpeg の変換率） */
  detailCurrent?: number;
  detailTotal?: number;
  /** true のとき、この操作自体が完了したことを示す */
  completed?: boolean;
  type?: NotificationType;
  silent?: boolean;
}

/**
 * 拡張子チェックで検出された「再生できない / 拡張子不一致」動画
 */
export interface ContainerMismatchItem {
  videoId: number;
  path: string;
  filename: string;
  size: number;
  /** パスの拡張子（ドット付き・小文字） */
  extension: string;
  /** 実際のコンテナ種別（"isobmff" | "webm" | "asf" | "mpegts" | "avi" | "flv" | "unknown"） */
  detectedKind: string;
  detectedLabel: string;
  /** 内蔵プレーヤーで再生できないコンテナか（MPEG-TS 等） */
  nativePlayable: boolean;
  /** 拡張子と実際のコンテナが一致しないか */
  extensionMismatch: boolean;
  /** 別 MP4 ファイルへ変換可能か */
  convertible: boolean;
  /** 実行する変換モード */
  conversionMode?: Mp4ConversionMode;
  /** 変換できない場合の理由 */
  conversionReason?: string;
}

export type Mp4ConversionMode = "remux" | "transcode";

/** 1本の動画を内蔵再生向け MP4 に変換できるかの事前確認結果 */
export interface Mp4ConversionEligibility {
  convertible: boolean;
  mode?: Mp4ConversionMode;
  reason?: string;
}

/** 単一動画の変換結果 */
export interface ConvertItemResult {
  path: string;
  ok: boolean;
  /** 成功時に新規作成した MP4 のパス */
  outputPath?: string;
  /** 成功時に利用した変換モード */
  conversionMode?: Mp4ConversionMode;
  error?: string;
}

/** 一括変換の結果 */
export interface ConvertVideosResult {
  succeeded: number;
  failed: number;
  items: ConvertItemResult[];
}

/** フレームキャプチャ（スクリーンショット保存）の結果 */
export interface CaptureFrameResult {
  success: boolean;
  outputPath?: string;
  error?: string;
}

/** サムネイルクリーンアップの結果 */
export interface CleanupThumbnailsResult {
  removedFiles: number;
  totalSize: number;
}

export interface FileExportResult {
  success: boolean;
  path?: string;
  error?: string;
}

/** 起動時サムネイル補完の結果 */
export interface IncompleteThumbnailsResult {
  /** 走査した動画数 */
  total: number;
  /** サムネイルを生成した動画数 */
  generated: number;
}

// ========================================
// アプリケーション制御型（app.tsから移動）
// ========================================

// ソート関連の型
export interface SortState {
  field: string;
  order: "ASC" | "DESC";
}

// サムネイル表示関連の型
export interface ThumbnailData {
  path: string;
  timestamp: number;
  index: number;
}

// 一括タグ操作の型
export interface BulkTagChange {
  action: "add" | "remove";
  videoId: number;
  tagName: string;
}

export interface BulkTagResult {
  affected: number;
}

// ========================================
// サムネイル生成関連型（ThumbnailGenerator.tsから移動）
// ========================================

export interface ThumbnailResult {
  mainThumbnail: string;
  chapterThumbnails: ChapterThumbnail[];
}

export interface RegenerateResult {
  thumbnailPath: string;
  timestamp: number;
  formattedTimestamp: string;
}

export interface ThumbnailOptions {
  width?: number;
  height?: number;
  quality?: number;
}

// ========================================
// ビジネスロジック型
// ========================================

export interface ProcessedVideo extends Video {
  isNewVideo: boolean;
  needsThumbnails: boolean;
}

export interface ScanError {
  filePath: string;
  error: string;
  errorCode?: string;
  timestamp: string;
}

export interface ComprehensiveScanResult {
  newVideos: ProcessedVideo[];
  updatedVideos: ProcessedVideo[];
  deletedVideos: string[];
  reprocessedVideos: ProcessedVideo[];
  errors: ScanError[];
}

export interface ForceRescanResult {
  processedVideos: ProcessedVideo[];
  updatedVideos: ProcessedVideo[];
  deletedVideos: string[];
  totalProcessed: number;
  totalUpdated: number;
  totalErrors: number;
  errors: ScanError[];
}

// ========================================
// プログレス管理型
// ========================================

export interface ProgressCallback {
  (progress: { current: number; total: number; file: string }): void;
}

// ========================================
// ビューモード型
// ========================================

export type ViewType = "grid" | "list";

// ========================================
// FFmpeg メタデータ型
// ========================================

export interface VideoMetadata {
  format: {
    duration?: number | string;
    bit_rate?: number | string;
    size?: number | string;
    format_name?: string;
  };
  streams: Array<{
    index?: number;
    codec_type?: string;
    codec_name?: string;
    width?: number;
    height?: number;
    r_frame_rate?: string;
    avg_frame_rate?: string;
    duration?: number | string;
    start_time?: number | string;
    bit_rate?: number | string;
  }>;
}

// Duplicate detection types
export interface DuplicateVideo {
  id: number;
  path: string;
  filename: string;
  size: number;
  width: number;
  height: number;
  duration: number;
  partialHash: string;
  thumbnailPath?: string | null;
}

export interface DuplicateGroup {
  videos: DuplicateVideo[];
  hash: string;
}

export interface DeleteVideosResult {
  success: number;
  failed: number;
}

/**
 * 重複動画の削除リクエスト。
 * verifyAgainstVideoId は同一グループ内で保持する動画の ID — 削除前に
 * バイト単位で内容が一致することを確認するための基準として main 側で使用する。
 */
export interface DeleteVideoRequest {
  videoId: number;
  verifyAgainstVideoId: number;
}

export interface DeleteProgress {
  current: number;
  total: number;
  /** 削除処理全体が完了したイベントかどうか */
  completed?: boolean;
  /** 完了時の内部向けメッセージ。進捗オーバーレイでは必要に応じて利用する */
  message?: string;
  /** 現在のファイル内での進み具合（検証率など。0〜100） */
  detailCurrent?: number;
  detailTotal?: number;
}
