/**
 * バックエンドアクセスと React Query のキー定義
 */
import type { BackendAPI } from "../../../types/backend-api";
import type { ProgressEvent } from "../../../types/types";

/** window.backendAPI へのアクセス（tauri.ts が注入する） */
export function ipc(): BackendAPI {
  if (window.backendAPI === undefined) {
    throw new Error(
      "backendAPI is not available - Tauri backend may not have loaded",
    );
  }
  return window.backendAPI;
}

export const queryKeys = {
  videos: ["videos"] as const,
  tags: ["tags"] as const,
  directories: ["directories"] as const,
  directoryStatuses: ["directory-statuses"] as const,
} as const;

/** 進捗イベントが「進捗中」かどうかの型ガード */
export function isProgressStart(event: ProgressEvent): boolean {
  return event.kind === "progress";
}
