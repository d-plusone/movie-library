import { defineConfig } from "vitest/config";

// レンダラーの Vite ルートとは別に、プロジェクト直下の tests/ を対象にする。
export default defineConfig({
  test: {
    include: ["tests/**/*.test.{ts,tsx}"],
    environment: "jsdom",
    setupFiles: ["tests/setup.ts"],
  },
});
