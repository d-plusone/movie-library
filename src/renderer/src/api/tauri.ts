/**
 * Tauri バックエンドへの接続層。
 *
 * window.backendAPI（BackendAPI インタフェース）を Tauri の invoke / listen と
 * dialog プラグインで実装する。コンポーネント側はこのインタフェースだけに依存し、
 * 旧 Electron の preload（contextBridge）には依存しない。
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import type { BackendAPI } from "../../../types/backend-api";
import type {
  BulkTagChange,
  DeleteProgress,
  DeleteVideoRequest,
  DirectoryStatus,
  DuplicateSearchProgress,
  OperationProgress,
  ProgressEvent,
  ThumbnailSettings,
  ThumbnailUpdatedEvent,
  VideoUpdateData,
} from "../../../types/types";

/**
 * on/off で同一のラッパー関数参照を共有するためのマップ生成。
 * （無名関数を毎回生成すると unlisten が効かずリスナーがリークする）
 */
function createListenerPair<T>(
  eventName: string,
): {
  on: (callback: (data: T) => void) => void;
  off: (callback: (data: T) => void) => void;
} {
  const listenerMap = new Map<(data: T) => void, UnlistenFn>();
  const pendingMap = new Map<(data: T) => void, Promise<UnlistenFn>>();
  return {
    on: (callback) => {
      const existing = listenerMap.get(callback);
      if (existing !== undefined) {
        existing();
        listenerMap.delete(callback);
      }
      let pending: Promise<UnlistenFn>;
      pending = listen<T>(eventName, (event) => {
        callback(event.payload);
      }).then((unlisten) => {
        // 登録待ちの間に off された場合はその場で解除する
        if (pendingMap.get(callback) === pending) {
          listenerMap.set(callback, unlisten);
          pendingMap.delete(callback);
        } else {
          unlisten();
        }
        return unlisten;
      });
      pendingMap.set(callback, pending);
      void pending.catch(() => undefined);
    },
    off: (callback) => {
      pendingMap.delete(callback);
      const listener = listenerMap.get(callback);
      if (listener !== undefined) {
        listener();
        listenerMap.delete(callback);
      }
    },
  };
}

function createEventListenerPair(
  eventName: string,
): { on: (callback: () => void) => void; off: (callback: () => void) => void } {
  const pair = createListenerPair<unknown>(eventName);
  const wrapped = new Map<() => void, (data: unknown) => void>();
  return {
    on: (callback) => {
      const existing = wrapped.get(callback);
      if (existing !== undefined) pair.off(existing);
      const handler = (): void => callback();
      wrapped.set(callback, handler);
      pair.on(handler);
    },
    off: (callback) => {
      const handler = wrapped.get(callback);
      if (handler !== undefined) {
        pair.off(handler);
        wrapped.delete(callback);
      }
    },
  };
}

const duplicateSearchListeners = createListenerPair<DuplicateSearchProgress>(
  "duplicate-search-progress",
);
const containerCheckListeners = createListenerPair<OperationProgress>(
  "container-check-progress",
);
const containerConvertListeners = createListenerPair<OperationProgress>(
  "container-convert-progress",
);
const deleteProgressListeners = createListenerPair<DeleteProgress>(
  "delete-progress",
);
const scanProgressListeners = createListenerPair<ProgressEvent>("scan-progress");
const watchProgressListeners = createListenerPair<ProgressEvent>(
  "watch-progress",
);
const rescanProgressListeners = createListenerPair<ProgressEvent>(
  "rescan-progress",
);
const scanPreviewProgressListeners = createListenerPair<ProgressEvent>(
  "scan-preview-progress",
);
const thumbnailProgressListeners = createListenerPair<ProgressEvent>(
  "thumbnail-progress",
);
const thumbnailUpdatedListeners = createListenerPair<ThumbnailUpdatedEvent>(
  "thumbnail-updated",
);
const directoryStatusListeners = createListenerPair<DirectoryStatus>(
  "directory-status-changed",
);
const videoAddedListeners = createListenerPair<string>("video-added");
const videoRemovedListeners = createListenerPair<string>("video-removed");
const openSettingsListeners = createEventListenerPair("open-settings");
const openAddDirectoryListeners = createEventListenerPair("open-add-directory");

function exportStamp(): string {
  return new Date().toISOString().replace(/[:.]/g, "-");
}

const backendAPI: BackendAPI = {
  isProduction: import.meta.env.PROD === true,
  rendererReady: async (): Promise<void> => {
    await invoke("renderer_ready");
  },

  // Video operations
  getVideos: () => invoke("get_videos"),
  updateVideo: (id: number, data: VideoUpdateData) =>
    invoke("update_video", { id, data }),
  deleteLibraryVideos: (videoIds: number[], moveToTrash: boolean = true) =>
    invoke("delete_library_videos", { videoIds, moveToTrash }),
  openVideo: (filePath: string) => invoke("open_video", { filePath }),
  hasVideoUpdates: (lastCheckTime: number) =>
    invoke("has_video_updates", { lastCheckTime }),
  captureFrame: (videoPath: string, timestamp: number, outputDir: string) =>
    invoke("capture_frame", { videoPath, timestamp, outputDir }),
  selectScreenshotDir: async (): Promise<string | null> => {
    const selected = await open({
      title: "スクリーンショットの保存先フォルダを選択",
      directory: true,
      multiple: false,
    });
    return typeof selected === "string" ? selected : null;
  },
  backupDatabase: async () => {
    const path = await save({
      title: "データベースをバックアップ",
      defaultPath: `movie-library-backup-${exportStamp()}.db`,
      filters: [{ name: "SQLite database", extensions: ["db"] }],
    });
    if (path === null) return { success: false, error: "キャンセルしました" };
    return invoke("backup_database_to", { path });
  },
  exportTags: async (format: "json" | "csv") => {
    const path = await save({
      title: `タグを${format.toUpperCase()}でエクスポート`,
      defaultPath: `movie-library-tags-${exportStamp()}.${format}`,
      filters: [{ name: format.toUpperCase(), extensions: [format] }],
    });
    if (path === null) return { success: false, error: "キャンセルしました" };
    return invoke("export_tags_to", { format, path });
  },

  // Directory operations
  getDirectories: () => invoke("get_directories"),
  addDirectory: (path: string) => invoke("add_directory", { path }),
  removeDirectory: (path: string) => invoke("remove_directory", { path }),
  chooseDirectory: async (): Promise<string[]> => {
    const selected = await open({
      title: "動画フォルダを選択",
      directory: true,
      multiple: true,
    });
    if (selected === null) return [];
    return Array.isArray(selected) ? selected : [selected];
  },
  scanDirectories: () => invoke("scan_directories"),
  previewScan: () => invoke("preview_scan"),
  rescanAllVideos: () => invoke("rescan_all_videos"),
  getDirectoryStatuses: () => invoke("get_directory_statuses"),

  // Thumbnail operations
  generateThumbnails: () => invoke("generate_thumbnails"),
  generateIncompleteThumbnails: () => invoke("generate_incomplete_thumbnails"),
  repairThumbnail: (videoId: number) =>
    invoke("repair_thumbnail", { videoId }),
  regenerateAllThumbnails: () => invoke("regenerate_all_thumbnails"),
  regenerateThumbnailsForVideos: (videoIds: number[]) =>
    invoke("regenerate_thumbnails_for_videos", { videoIds }),
  regenerateMainThumbnail: (videoId: number) =>
    invoke("regenerate_main_thumbnail", { videoId }),
  updateThumbnailSettings: (settings: ThumbnailSettings) =>
    invoke("update_thumbnail_settings", { settings }),
  cleanupThumbnails: () => invoke("cleanup_thumbnails"),
  getThumbnailsDir: () => invoke("get_thumbnails_dir"),
  generatePreviewThumbnail: (videoPath: string, timestamp: number) =>
    invoke("generate_preview_thumbnail", { videoPath, timestamp }),
  deletePreviewThumbnail: (previewPath: string) =>
    invoke("delete_preview_thumbnail", { previewPath }),
  regenerateMainThumbnailWithTimestamp: (videoId: number, timestamp: number) =>
    invoke("regenerate_main_thumbnail_with_timestamp", { videoId, timestamp }),

  // Tag operations
  getTags: () => invoke("get_tags"),
  addTagToVideo: (videoId: number, tagName: string) =>
    invoke("add_tag_to_video", { videoId, tagName }),
  removeTagFromVideo: (videoId: number, tagName: string) =>
    invoke("remove_tag_from_video", { videoId, tagName }),
  addTagsToVideos: (videoIds: number[], tagNames: string[]) =>
    invoke("add_tags_to_videos", { videoIds, tagNames }),
  removeTagsFromVideos: (videoIds: number[], tagNames: string[]) =>
    invoke("remove_tags_from_videos", { videoIds, tagNames }),
  applyBulkTagChanges: (changes: BulkTagChange[]) =>
    invoke("apply_bulk_tag_changes", { changes }),
  deleteTag: (tagName: string) => invoke("delete_tag", { tagName }),
  updateTag: (oldName: string, newName: string) =>
    invoke("update_tag", { oldName, newName }),

  // Directory management
  checkDirectoryExists: (dirPath: string) =>
    invoke("check_directory_exists", { dirPath }),

  // Duplicate detection
  findDuplicates: () => invoke("find_duplicates"),
  cancelDuplicateSearch: () => invoke("cancel_duplicate_search"),
  deleteVideos: (requests: DeleteVideoRequest[], moveToTrash: boolean = true) =>
    invoke("delete_videos", { requests, moveToTrash }),

  // Container check / MP4 conversion
  checkContainerMismatches: () => invoke("check_container_mismatches"),
  getMp4ConversionEligibility: (videoId: number) =>
    invoke("get_mp4_conversion_eligibility", { videoId }),
  convertVideosToMp4: (videoIds: number[]) =>
    invoke("convert_videos_to_mp4", { videoIds }),
  onContainerCheckProgress: (callback: (data: OperationProgress) => void) => {
    containerCheckListeners.on(callback);
  },
  offContainerCheckProgress: (callback: (data: OperationProgress) => void) => {
    containerCheckListeners.off(callback);
  },
  onContainerConvertProgress: (callback: (data: OperationProgress) => void) => {
    containerConvertListeners.on(callback);
  },
  offContainerConvertProgress: (callback: (data: OperationProgress) => void) => {
    containerConvertListeners.off(callback);
  },

  // Event listeners
  onDuplicateSearchProgress: (
    callback: (data: DuplicateSearchProgress) => void,
  ) => {
    duplicateSearchListeners.on(callback);
  },
  offDuplicateSearchProgress: (
    callback: (data: DuplicateSearchProgress) => void,
  ) => {
    duplicateSearchListeners.off(callback);
  },
  onScanProgress: (callback: (data: ProgressEvent) => void) => {
    scanProgressListeners.on(callback);
  },
  offScanProgress: (callback: (data: ProgressEvent) => void) => {
    scanProgressListeners.off(callback);
  },
  onWatchProgress: (callback: (data: ProgressEvent) => void) => {
    watchProgressListeners.on(callback);
  },
  offWatchProgress: (callback: (data: ProgressEvent) => void) => {
    watchProgressListeners.off(callback);
  },
  onRescanProgress: (callback: (data: ProgressEvent) => void) => {
    rescanProgressListeners.on(callback);
  },
  offRescanProgress: (callback: (data: ProgressEvent) => void) => {
    rescanProgressListeners.off(callback);
  },
  onScanPreviewProgress: (callback: (data: ProgressEvent) => void) => {
    scanPreviewProgressListeners.on(callback);
  },
  offScanPreviewProgress: (callback: (data: ProgressEvent) => void) => {
    scanPreviewProgressListeners.off(callback);
  },
  onThumbnailProgress: (callback: (data: ProgressEvent) => void) => {
    thumbnailProgressListeners.on(callback);
  },
  offThumbnailProgress: (callback: (data: ProgressEvent) => void) => {
    thumbnailProgressListeners.off(callback);
  },
  onThumbnailUpdated: (callback: (data: ThumbnailUpdatedEvent) => void) => {
    thumbnailUpdatedListeners.on(callback);
  },
  offThumbnailUpdated: (callback: (data: ThumbnailUpdatedEvent) => void) => {
    thumbnailUpdatedListeners.off(callback);
  },
  onVideoAdded: (callback: (filePath: string) => void) => {
    videoAddedListeners.on(callback);
  },
  offVideoAdded: (callback: (filePath: string) => void) => {
    videoAddedListeners.off(callback);
  },
  onVideoRemoved: (callback: (filePath: string) => void) => {
    videoRemovedListeners.on(callback);
  },
  offVideoRemoved: (callback: (filePath: string) => void) => {
    videoRemovedListeners.off(callback);
  },
  onDirectoryStatusChanged: (callback: (data: DirectoryStatus) => void) => {
    directoryStatusListeners.on(callback);
  },
  offDirectoryStatusChanged: (callback: (data: DirectoryStatus) => void) => {
    directoryStatusListeners.off(callback);
  },
  onDeleteProgress: (callback: (data: DeleteProgress) => void) => {
    deleteProgressListeners.on(callback);
  },
  offDeleteProgress: (callback: (data: DeleteProgress) => void) => {
    deleteProgressListeners.off(callback);
  },
  onOpenSettings: (callback: () => void) => {
    openSettingsListeners.on(callback);
  },
  offOpenSettings: (callback: () => void) => {
    openSettingsListeners.off(callback);
  },
  onOpenAddDirectory: (callback: () => void) => {
    openAddDirectoryListeners.on(callback);
  },
  offOpenAddDirectory: (callback: () => void) => {
    openAddDirectoryListeners.off(callback);
  },
};

/** window.backendAPI を注入する（main.tsx から起動時に一度だけ呼ぶ） */
export function installBackendAPI(): void {
  window.backendAPI = backendAPI;
}
