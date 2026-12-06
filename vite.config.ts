import { resolve } from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri 用の Vite 設定。renderer は src/renderer が root。
// 開発時は Tauri (tauri.conf.json の devUrl) が http://localhost:1420 を読む。
export default defineConfig({
  plugins: [react()],
  root: resolve(__dirname, "src/renderer"),
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
  },
  build: {
    outDir: resolve(__dirname, "dist-renderer"),
    emptyOutDir: true,
  },
});
