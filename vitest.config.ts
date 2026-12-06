import { defineConfig } from "vitest/config";

// renderer の Vite ルート（src/renderer）とは別に、プロジェクト直下の tests/ を対象にする。
export default defineConfig({
  test: {
    include: ["tests/**/*.test.ts"],
  },
});
