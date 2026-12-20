import { act, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  ProgressProvider,
  useProgress,
} from "../src/renderer/src/state/ProgressContext";
import {
  NotifyProvider,
  useNotify,
} from "../src/renderer/src/state/NotificationContext";
import {
  createListenerRegistry,
  installMockBackend,
} from "./helpers/mockBackend";
import type { ProgressEvent } from "../src/types/types";

let progressApi: ReturnType<typeof useProgress>;
let notifyApi: ReturnType<typeof useNotify>;

function Harness() {
  progressApi = useProgress();
  notifyApi = useNotify();
  return (
    <div>
      <span data-testid="entries">
        {progressApi.entries
          .map(
            (entry) =>
              `${entry.id}:${entry.completed ? "done" : "run"}:${entry.current}/${entry.total}`,
          )
          .join("|")}
      </span>
      <span data-testid="has-owners">{String(progressApi.hasOwners)}</span>
      <ul>
        {notifyApi.toasts.map((toast) => (
          <li key={toast.id} data-testid={`toast-${toast.type}`}>
            {toast.message}
          </li>
        ))}
      </ul>
    </div>
  );
}

function setupBackend() {
  const scan = createListenerRegistry<ProgressEvent>();
  const rescan = createListenerRegistry<ProgressEvent>();
  const backend = installMockBackend();
  backend.onScanProgress.mockImplementation((callback) => scan.on(callback));
  backend.offScanProgress.mockImplementation((callback) => scan.off(callback));
  backend.onRescanProgress.mockImplementation((callback) => rescan.on(callback));
  backend.offRescanProgress.mockImplementation((callback) => rescan.off(callback));
  return { backend, scan, rescan };
}

function renderProgress() {
  return render(
    <NotifyProvider>
      <ProgressProvider>
        <Harness />
      </ProgressProvider>
    </NotifyProvider>,
  );
}

describe("ProgressContext", () => {
  it("tracks progress, completion and delayed removal", () => {
    vi.useFakeTimers();
    const { scan } = setupBackend();
    renderProgress();

    act(() => {
      scan.emit({
        kind: "progress",
        current: 1,
        total: 3,
        message: "スキャン中",
      });
    });
    expect(screen.getByTestId("entries")).toHaveTextContent(
      "scan-progress:run:1/3",
    );
    expect(screen.getByTestId("toast-info")).toHaveTextContent("スキャン中");

    act(() => {
      scan.emit({ kind: "done", message: "スキャン完了", type: "success" });
    });
    expect(screen.getByTestId("entries")).toHaveTextContent(
      "scan-progress:done:3/3",
    );
    expect(screen.getByTestId("toast-success")).toHaveTextContent(
      "スキャン完了",
    );

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(screen.getByTestId("entries")).toHaveTextContent("");
  });

  it("auto-completes entries when the done event is missing", () => {
    vi.useFakeTimers();
    const { scan } = setupBackend();
    renderProgress();

    act(() => {
      scan.emit({ kind: "progress", current: 1, total: 5 });
    });
    act(() => {
      vi.advanceTimersByTime(31000);
    });
    expect(screen.getByTestId("entries")).toHaveTextContent(
      "scan-progress:done:5/5",
    );

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(screen.getByTestId("entries")).toHaveTextContent("");
  });

  it("computes hasOwners only while an owner operation is active", () => {
    const { rescan } = setupBackend();
    renderProgress();

    act(() => {
      rescan.emit({ kind: "progress", current: 0, total: 5 });
    });
    expect(screen.getByTestId("entries")).toHaveTextContent(
      "settings-rescan-all:run:0/5",
    );
    expect(screen.getByTestId("has-owners")).toHaveTextContent("true");

    act(() => {
      rescan.emit({ kind: "done", message: "完了", silent: true });
    });
    expect(screen.getByTestId("entries")).toHaveTextContent(
      "settings-rescan-all:done:5/5",
    );
    expect(screen.getByTestId("has-owners")).toHaveTextContent("false");
  });

  it("unregisters all listeners on unmount", () => {
    const { backend } = setupBackend();
    const { unmount } = renderProgress();
    unmount();
    expect(backend.offScanProgress).toHaveBeenCalled();
    expect(backend.offWatchProgress).toHaveBeenCalled();
    expect(backend.offRescanProgress).toHaveBeenCalled();
    expect(backend.offThumbnailProgress).toHaveBeenCalled();
    expect(backend.offDeleteProgress).toHaveBeenCalled();
    expect(backend.offContainerCheckProgress).toHaveBeenCalled();
    expect(backend.offContainerConvertProgress).toHaveBeenCalled();
  });
});
