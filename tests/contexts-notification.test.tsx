import { act, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  NotifyProvider,
  useNotify,
} from "../src/renderer/src/state/NotificationContext";
import { formatDuration } from "../src/renderer/src/lib/format";

let api: ReturnType<typeof useNotify>;

function Harness() {
  api = useNotify();
  return (
    <ul data-testid="toasts">
      {api.toasts.map((toast) => (
        <li key={toast.id} data-testid={`toast-${toast.id}`}>
          {toast.message}
        </li>
      ))}
    </ul>
  );
}

function renderNotify() {
  return render(
    <NotifyProvider>
      <Harness />
    </NotifyProvider>,
  );
}

describe("NotificationContext", () => {
  it("suppresses duplicate messages within one second", () => {
    vi.useFakeTimers();
    renderNotify();
    let firstId = 0;
    let secondId = 0;
    act(() => {
      firstId = api.notify("same", "info");
      secondId = api.notify("same", "info");
    });
    expect(secondId).not.toBe(firstId);
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText("same")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1001);
      api.notify("same", "info");
    });
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
  });

  it("shows at most three toasts and removes the oldest", () => {
    renderNotify();
    act(() => {
      api.notify("one");
      api.notify("two");
      api.notify("three");
      api.notify("four");
    });
    expect(screen.getAllByRole("listitem")).toHaveLength(3);
    expect(screen.queryByText("one")).not.toBeInTheDocument();
    expect(screen.getByText("four")).toBeInTheDocument();
  });

  it("auto-dismisses after five seconds and can be paused/resumed", () => {
    vi.useFakeTimers();
    renderNotify();
    let id = 0;
    act(() => {
      id = api.notify("hello");
    });
    expect(screen.getByText("hello")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(2000);
      api.pauseAutoDismiss(id);
      vi.advanceTimersByTime(10000);
    });
    expect(screen.getByText("hello")).toBeInTheDocument();

    act(() => {
      api.resumeAutoDismiss(id);
      vi.advanceTimersByTime(2999);
    });
    expect(screen.getByText("hello")).toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByText("hello")).not.toBeInTheDocument();
  });

  it("dismisses manually", () => {
    renderNotify();
    let id = 0;
    act(() => {
      id = api.notify("bye");
    });
    act(() => {
      api.dismiss(id);
    });
    expect(screen.queryByText("bye")).not.toBeInTheDocument();
  });

  it("formats duration helper used in toast messages (smoke)", () => {
    expect(formatDuration(75)).toBe("00:01:15");
  });
});
