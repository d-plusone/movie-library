/// <reference types="vite/client" />

/**
 * renderer プロセス用のグローバル型定義
 *
 * window.backendAPI の型は src/types/backend-api.ts の BackendAPI を
 * 唯一の真実源として参照する（ここに手書きの宣言を追加しないこと）。
 */

import type { BackendAPI } from "./backend-api";

declare global {
  interface Window {
    backendAPI: BackendAPI;
  }
}

export {};
