import { vi, type Mock } from "vitest";
import type { BackendAPI } from "../../src/types/backend-api";
import type { Video } from "../../src/types/types";

type AnyMethod = (...args: never[]) => unknown;

export type MockedBackendAPI = {
  [K in keyof BackendAPI]: BackendAPI[K] extends AnyMethod
    ? Mock<BackendAPI[K]>
    : BackendAPI[K];
};

export function videoFixture(id: number, overrides: Partial<Video> = {}): Video {
  return {
    id,
    path: `/videos/video-${id}.mp4`,
    title: `Video ${id}`,
    filename: `video-${id}.mp4`,
    duration: 3600,
    size: 1024 * 1024,
    width: 1920,
    height: 1080,
    addedAt: new Date(2026, 0, 1 + (id % 28)).toISOString(),
    tags: [],
    rating: 0,
    internalPlayable: true,
    ...overrides,
  };
}

/**
 * レンダラーのテスト用に window.backendAPI の全メソッドを vi.fn で埋めたモックを作る。
 * テストごとに必要な戻り値だけ overrides で差し替える。
 */
export function createMockBackend(
  overrides: Partial<MockedBackendAPI> = {},
): MockedBackendAPI {
  const backend = {
    isProduction: false,
    rendererReady: vi.fn(async () => undefined),

    getVideos: vi.fn(async () => []),
    updateVideo: vi.fn(async () => true),
    deleteLibraryVideos: vi.fn(async () => ({ success: 0, failed: 0 })),
    openVideo: vi.fn(async () => undefined),
    hasVideoUpdates: vi.fn(async () => false),
    captureFrame: vi.fn(async () => ({ success: false })),
    selectScreenshotDir: vi.fn(async () => null),
    backupDatabase: vi.fn(async () => ({ success: false })),
    exportTags: vi.fn(async () => ({ success: false })),

    getDirectories: vi.fn(async () => []),
    addDirectory: vi.fn(async () => 1),
    removeDirectory: vi.fn(async () => true),
    chooseDirectory: vi.fn(async () => []),
    scanDirectories: vi.fn(async () => ({
      totalNew: 0,
      totalUpdated: 0,
      totalDeleted: 0,
      totalReprocessed: 0,
      errors: [],
    })),
    previewScan: vi.fn(async () => ({
      scannedDirectories: 0,
      totalNew: 0,
      totalUpdated: 0,
      totalDeleted: 0,
      totalReprocessed: 0,
      totalErrors: 0,
      errors: [],
    })),
    rescanAllVideos: vi.fn(async () => ({
      totalNew: 0,
      totalUpdated: 0,
      totalDeleted: 0,
      totalReprocessed: 0,
      errors: [],
    })),
    getDirectoryStatuses: vi.fn(async () => ({})),

    generateThumbnails: vi.fn(async () => []),
    generateIncompleteThumbnails: vi.fn(async () => ({
      generated: 0,
      failed: 0,
    })),
    repairThumbnail: vi.fn(async () => false),
    regenerateAllThumbnails: vi.fn(async () => []),
    regenerateThumbnailsForVideos: vi.fn(async () => []),
    regenerateMainThumbnail: vi.fn(async () => null),
    regenerateMainThumbnailWithTimestamp: vi.fn(async () => null),
    updateThumbnailSettings: vi.fn(async () => true),
    cleanupThumbnails: vi.fn(async () => ({ removedFiles: 0, totalSize: 0 })),
    getThumbnailsDir: vi.fn(async () => ""),
    generatePreviewThumbnail: vi.fn(async () => ""),
    deletePreviewThumbnail: vi.fn(async () => true),

    getTags: vi.fn(async () => []),
    addTagToVideo: vi.fn(async () => true),
    removeTagFromVideo: vi.fn(async () => true),
    addTagsToVideos: vi.fn(async () => ({ affected: 0 })),
    removeTagsFromVideos: vi.fn(async () => ({ affected: 0 })),
    applyBulkTagChanges: vi.fn(async () => ({ affected: 0 })),
    deleteTag: vi.fn(async () => true),
    updateTag: vi.fn(async () => true),

    checkDirectoryExists: vi.fn(async () => true),

    findDuplicates: vi.fn(async () => []),
    cancelDuplicateSearch: vi.fn(async () => undefined),
    deleteVideos: vi.fn(async () => ({ success: 0, failed: 0 })),

    checkContainerMismatches: vi.fn(async () => []),
    getMp4ConversionEligibility: vi.fn(async () => ({
      convertible: false,
      reason: "not supported",
    })),
    convertVideosToMp4: vi.fn(async () => ({
      succeeded: 0,
      failed: 0,
      items: [],
    })),

    onContainerCheckProgress: vi.fn(),
    offContainerCheckProgress: vi.fn(),
    onContainerConvertProgress: vi.fn(),
    offContainerConvertProgress: vi.fn(),

    onScanProgress: vi.fn(),
    offScanProgress: vi.fn(),
    onWatchProgress: vi.fn(),
    offWatchProgress: vi.fn(),
    onRescanProgress: vi.fn(),
    offRescanProgress: vi.fn(),
    onScanPreviewProgress: vi.fn(),
    offScanPreviewProgress: vi.fn(),
    onThumbnailProgress: vi.fn(),
    offThumbnailProgress: vi.fn(),
    onThumbnailUpdated: vi.fn(),
    offThumbnailUpdated: vi.fn(),
    onDuplicateSearchProgress: vi.fn(),
    offDuplicateSearchProgress: vi.fn(),
    onVideoAdded: vi.fn(),
    offVideoAdded: vi.fn(),
    onVideoRemoved: vi.fn(),
    offVideoRemoved: vi.fn(),
    onDirectoryStatusChanged: vi.fn(),
    offDirectoryStatusChanged: vi.fn(),
    onDeleteProgress: vi.fn(),
    offDeleteProgress: vi.fn(),
    onOpenSettings: vi.fn(),
    offOpenSettings: vi.fn(),
    onOpenAddDirectory: vi.fn(),
    offOpenAddDirectory: vi.fn(),
  } as unknown as MockedBackendAPI;

  Object.assign(backend, overrides);
  return backend;
}

/** createMockBackend で作ったモックを window.backendAPI に注入する */
export function installMockBackend(
  overrides: Partial<MockedBackendAPI> = {},
): MockedBackendAPI {
  const backend = createMockBackend(overrides);
  window.backendAPI = backend;
  return backend;
}

/** イベントリスナー登録をキャプチャできる簡易リスナー配列 */
export function createListenerRegistry<T>(): {
  on: (callback: (data: T) => void) => void;
  off: (callback: (data: T) => void) => void;
  emit: (data: T) => void;
} {
  const listeners = new Set<(data: T) => void>();
  return {
    on: (callback) => {
      listeners.add(callback);
    },
    off: (callback) => {
      listeners.delete(callback);
    },
    emit: (data) => {
      for (const listener of [...listeners]) listener(data);
    },
  };
}
