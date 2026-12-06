/**
 * レンダラーのエントリポイント
 */
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { App } from "./App";
import { installBackendAPI } from "./api/tauri";
import "../styles.css";

// Tauri バックエンドへの接続（window.backendAPI）を用意してから描画する
installBackendAPI();

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: false,
      refetchOnWindowFocus: false,
    },
  },
});

const container = document.getElementById("app");
if (container === null) {
  throw new Error("#app element not found");
}

createRoot(container).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>
  </StrictMode>,
);
