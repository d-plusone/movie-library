/**
 * Tauri バックエンドとの IPC 契約（Rust コマンド ↔ renderer 共通の型定義）
 *
 * このインターフェースが window.backendAPI の唯一の真実源（Single Source of Truth）。
 * - src/renderer/src/api/tauri.ts がこの型で実装するため、メンバーの過不足はコンパイルエラーになる
 * - global.d.ts はこの型を Window.backendAPI へ反映する
 * - Rust 側にコマンドを追加・変更した場合は、必ずここも更新する
 */

import type {
  CleanupThumbnailsResult,
  CaptureFrameResult,
  BulkTagChange,
  BulkTagResult,
  ContainerMismatchItem,
  Mp4ConversionEligibility,
  ConvertVideosResult,
  DeleteProgress,
  DeleteVideoRequest,
  DeleteVideosResult,
  Directory,
  DirectoryAvailability,
  DirectoryStatus,
  DuplicateGroup,
  DuplicateSearchProgress,
  IncompleteThumbnailsResult,
  OperationProgress,
  ProgressEvent,
  FileExportResult,
  ScanResult,
  ScanPreviewResult,
  Tag,
  ThumbnailResult,
  ThumbnailSettings,
  ThumbnailUpdatedEvent,
  Video,
  VideoUpdateData,
} from "./types";

export interface BackendAPI {
  /** production ビルドかどうか（Vite の import.meta.env.PROD） */
  isProduction: boolean;
  /** 最初の画面描画が終わったことを バックエンドへ通知する */
  rendererReady(): Promise<void>;

  // ---- Video operations ----
  getVideos(): Promise<Video[]>;
  updateVideo(id: number, data: VideoUpdateData): Promise<boolean>;
  /** 指定した動画をファイルごとゴミ箱へ移動し、ライブラリから削除する */
  deleteLibraryVideos(videoIds: number[], moveToTrash?: boolean): Promise<DeleteVideosResult>;
  openVideo(filePath: string): Promise<void>;
  hasVideoUpdates(lastCheckTime: number): Promise<boolean>;
  /** 現在のフレームを PNG で保存する（最高画質スクリーンショット） */
  captureFrame(
    videoPath: string,
    timestamp: number,
    outputDir: string,
  ): Promise<CaptureFrameResult>;
  selectScreenshotDir(): Promise<string | null>;
  backupDatabase(): Promise<FileExportResult>;
  exportTags(format: "json" | "csv"): Promise<FileExportResult>;

  // ---- Directory operations ----
  getDirectories(): Promise<Directory[]>;
  /** ディレクトリを登録して新規 ID を返す */
  addDirectory(path: string): Promise<number>;
  removeDirectory(path: string): Promise<boolean>;
  chooseDirectory(): Promise<string[]>;
  scanDirectories(): Promise<ScanResult>;
  previewScan(): Promise<ScanPreviewResult>;
  rescanAllVideos(): Promise<ScanResult>;
  /**
   * 登録ディレクトリの接続状態（path -> "online" | "offline"）。
   * NAS の切断中も登録は維持され、offline として報告される。
   */
  getDirectoryStatuses(): Promise<Record<string, DirectoryAvailability>>;

  // ---- Thumbnail operations ----
  generateThumbnails(): Promise<ThumbnailResult[]>;
  generateIncompleteThumbnails(): Promise<IncompleteThumbnailsResult>;
  /** 画像ロードに失敗した動画のサムネイルを一度だけ補修する */
  repairThumbnail(videoId: number): Promise<boolean>;
  regenerateAllThumbnails(): Promise<ThumbnailResult[]>;
  regenerateThumbnailsForVideos(videoIds: number[]): Promise<ThumbnailResult[]>;
  /** null は再生成後の再取得時点で動画が削除済みだった場合 */
  regenerateMainThumbnail(videoId: number): Promise<Video | null>;
  regenerateMainThumbnailWithTimestamp(
    videoId: number,
    timestamp: number,
  ): Promise<Video | null>;
  updateThumbnailSettings(settings: ThumbnailSettings): Promise<boolean>;
  cleanupThumbnails(): Promise<CleanupThumbnailsResult>;
  getThumbnailsDir(): Promise<string>;
  generatePreviewThumbnail(
    videoPath: string,
    timestamp: number,
  ): Promise<string>;
  deletePreviewThumbnail(previewPath: string): Promise<boolean>;

  // ---- Tag operations ----
  getTags(): Promise<Tag[]>;
  addTagToVideo(videoId: number, tagName: string): Promise<boolean>;
  removeTagFromVideo(videoId: number, tagName: string): Promise<boolean>;
  addTagsToVideos(videoIds: number[], tagNames: string[]): Promise<BulkTagResult>;
  removeTagsFromVideos(videoIds: number[], tagNames: string[]): Promise<BulkTagResult>;
  applyBulkTagChanges(changes: BulkTagChange[]): Promise<BulkTagResult>;
  deleteTag(tagName: string): Promise<boolean>;
  updateTag(oldName: string, newName: string): Promise<boolean>;

  // ---- Directory management ----
  checkDirectoryExists(dirPath: string): Promise<boolean>;

  // ---- Duplicate detection ----
  findDuplicates(): Promise<DuplicateGroup[]>;
  cancelDuplicateSearch(): Promise<void>;
  /**
   * 重複動画を削除する。各リクエストの verifyAgainstVideoId で指定した
   * 「保持する」動画とバイト単位で内容が一致することを、main 側が削除前に確認する。
   */
  deleteVideos(
    requests: DeleteVideoRequest[],
    moveToTrash?: boolean,
  ): Promise<DeleteVideosResult>;

  // ---- 内蔵再生チェック / MP4 変換 ----
  /** ライブラリ内の「拡張子不一致 or 内蔵再生不可」動画を列挙する */
  checkContainerMismatches(): Promise<ContainerMismatchItem[]>;
  /** 詳細画面用の、単一動画に対する MP4 変換可否 */
  getMp4ConversionEligibility(videoId: number): Promise<Mp4ConversionEligibility>;
  /** 選択された動画を別 MP4 に変換し、元は一覧から除外する */
  convertVideosToMp4(videoIds: number[]): Promise<ConvertVideosResult>;
  onContainerCheckProgress(
    callback: (data: OperationProgress) => void,
  ): void;
  offContainerCheckProgress(
    callback: (data: OperationProgress) => void,
  ): void;
  onContainerConvertProgress(
    callback: (data: OperationProgress) => void,
  ): void;
  offContainerConvertProgress(
    callback: (data: OperationProgress) => void,
  ): void;

  // ---- Event listeners ----
  onScanProgress(callback: (data: ProgressEvent) => void): void;
  offScanProgress(callback: (data: ProgressEvent) => void): void;
  /** ファイル監視による追加・削除の処理進捗（手動スキャンとは別チャネル） */
  onWatchProgress(callback: (data: ProgressEvent) => void): void;
  offWatchProgress(callback: (data: ProgressEvent) => void): void;
  onRescanProgress(callback: (data: ProgressEvent) => void): void;
  offRescanProgress(callback: (data: ProgressEvent) => void): void;
  /** 差分プレビューモーダル内に表示する進捗（オーバーレイとは別チャネル） */
  onScanPreviewProgress(callback: (data: ProgressEvent) => void): void;
  offScanPreviewProgress(callback: (data: ProgressEvent) => void): void;
  onThumbnailProgress(callback: (data: ProgressEvent) => void): void;
  offThumbnailProgress(callback: (data: ProgressEvent) => void): void;
  /** 1 動画分のサムネイル生成・更新が完了した（一括生成中も逐次届く） */
  onThumbnailUpdated(callback: (data: ThumbnailUpdatedEvent) => void): void;
  offThumbnailUpdated(callback: (data: ThumbnailUpdatedEvent) => void): void;
  onDuplicateSearchProgress(
    callback: (data: DuplicateSearchProgress) => void,
  ): void;
  offDuplicateSearchProgress(
    callback: (data: DuplicateSearchProgress) => void,
  ): void;
  onVideoAdded(callback: (filePath: string) => void): void;
  offVideoAdded(callback: (filePath: string) => void): void;
  onVideoRemoved(callback: (filePath: string) => void): void;
  offVideoRemoved(callback: (filePath: string) => void): void;
  /** ディレクトリの接続状態が変化した（NAS 切断 / 再接続） */
  onDirectoryStatusChanged(callback: (data: DirectoryStatus) => void): void;
  offDirectoryStatusChanged(callback: (data: DirectoryStatus) => void): void;
  onDeleteProgress(callback: (data: DeleteProgress) => void): void;
  offDeleteProgress(callback: (data: DeleteProgress) => void): void;
  onOpenSettings(callback: () => void): void;
  offOpenSettings(callback: () => void): void;
  onOpenAddDirectory(callback: () => void): void;
  offOpenAddDirectory(callback: () => void): void;

}
