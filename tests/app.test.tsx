import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { App } from "../src/renderer/src/App";
import type { Tag, Video } from "../src/types/types";
import { installMockBackend, videoFixture } from "./helpers/mockBackend";

function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, refetchOnWindowFocus: false },
    },
  });
}

function renderApp(videos: Video[], tags: Tag[] = []) {
  const backend = installMockBackend();
  backend.getVideos.mockResolvedValue(videos);
  backend.getTags.mockResolvedValue(tags);
  backend.getDirectories.mockResolvedValue([
    {
      id: 1,
      path: "/videos",
      name: "videos",
      addedAt: "2026-01-01T00:00:00.000Z",
    },
  ]);
  backend.getDirectoryStatuses.mockResolvedValue({ "/videos": "online" });

  const queryClient = createQueryClient();
  const utils = render(
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>,
  );
  return { backend, queryClient, ...utils };
}

function storedSelectedDirectories(): string[] | null {
  const raw = localStorage.getItem("filterState");
  if (raw === null) return null;
  return (
    (JSON.parse(raw) as { selectedDirectories?: string[] }).selectedDirectories ??
    null
  );
}

describe("App integration", () => {
  it("shows all videos on first launch and persists directories after sync", async () => {
    const videos = Array.from({ length: 50 }, (_, index) =>
      videoFixture(index + 1),
    );
    renderApp(videos);

    await waitFor(() =>
      expect(screen.getByText("50 動画")).toBeInTheDocument(),
    );
    const rendered = document.querySelectorAll(".video-item");
    expect(rendered.length).toBeGreaterThan(0);
    expect(rendered.length).toBeLessThan(50);
    await waitFor(() =>
      expect(storedSelectedDirectories()).toEqual(["/videos"]),
    );
    expect(document.querySelector(".directory-item.selected")).not.toBeNull();
  });

  it("navigates with arrow keys and does not conflict with focused controls", async () => {
    const videos = Array.from({ length: 10 }, (_, index) =>
      videoFixture(index + 1),
    );
    renderApp(videos);
    await waitFor(() =>
      expect(screen.getByText("10 動画")).toBeInTheDocument(),
    );

    fireEvent.keyDown(document, { key: "ArrowRight" });
    await waitFor(() =>
      expect(
        document.querySelector(".video-item.selected")?.getAttribute(
          "data-index",
        ),
      ).toBe("1"),
    );

    const listViewBtn = document.getElementById("listViewBtn")!;
    listViewBtn.focus();
    fireEvent.keyDown(listViewBtn, { key: "Enter" });
    await new Promise((resolve) => setTimeout(resolve, 20));
    // フォーカス中のボタンの Enter で動画が再生されないこと
    expect(
      screen.queryByRole("dialog", { name: "動画プレーヤー" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("complementary", { name: "動画詳細" }),
    ).not.toBeInTheDocument();
  });

  it("toggles tags with keyboard without triggering global video shortcuts", async () => {
    const videos = Array.from({ length: 10 }, (_, index) =>
      videoFixture(index + 1, {
        tags: index < 5 ? ["tagA"] : [],
      }),
    );
    renderApp(videos, [{ name: "tagA", count: 5 }]);

    await waitFor(() =>
      expect(screen.getByText("10 動画")).toBeInTheDocument(),
    );
    const tagItem = document.querySelector<HTMLElement>(".tag-item");
    expect(tagItem).not.toBeNull();
    tagItem!.focus();
    fireEvent.keyDown(tagItem!, { key: "Enter" });

    await waitFor(() =>
      expect(screen.getByText("5 動画")).toBeInTheDocument(),
    );
    expect(tagItem).toHaveClass("selected");
    expect(
      screen.queryByRole("dialog", { name: "動画プレーヤー" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("complementary", { name: "動画詳細" }),
    ).not.toBeInTheDocument();
  });

  it("clamps the selected index when filtering shrinks the list", async () => {
    const videos = Array.from({ length: 20 }, (_, index) =>
      videoFixture(index + 1, {
        tags: index < 5 ? ["tagA"] : [],
      }),
    );
    renderApp(videos, [{ name: "tagA", count: 5 }]);
    await waitFor(() =>
      expect(screen.getByText("20 動画")).toBeInTheDocument(),
    );

    const target = document.querySelector<HTMLElement>(
      '.video-item[data-index="10"]',
    );
    expect(target).not.toBeNull();
    fireEvent.click(target!);
    await waitFor(() =>
      expect(
        document.querySelector(".video-item.selected")?.getAttribute(
          "data-index",
        ),
      ).toBe("10"),
    );

    const tagItem = document.querySelector<HTMLElement>(".tag-item")!;
    fireEvent.click(tagItem);
    await waitFor(() =>
      expect(screen.getByText("5 動画")).toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(
        document.querySelector(".video-item.selected")?.getAttribute(
          "data-index",
        ),
      ).toBe("4"),
    );
  });

  it("wraps to the last item with ArrowUp at the top while keeping the DOM windowed", async () => {
    const videos = Array.from({ length: 20 }, (_, index) =>
      videoFixture(index + 1),
    );
    renderApp(videos);
    await waitFor(() =>
      expect(screen.getByText("20 動画")).toBeInTheDocument(),
    );

    const first = document.querySelector<HTMLElement>(
      '.video-item[data-index="0"]',
    );
    expect(first).not.toBeNull();
    fireEvent.click(first!);

    const list = document.getElementById("videoList")!;
    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      writable: true,
      value: 0,
    });
    Object.defineProperty(list, "clientHeight", {
      configurable: true,
      value: 600,
    });

    fireEvent.keyDown(document, { key: "ArrowUp" });
    await waitFor(() =>
      expect(
        document.querySelector(".video-item.selected")?.getAttribute(
          "data-index",
        ),
      ).toBe("18"),
    );
    expect(document.querySelectorAll(".video-item").length).toBeLessThan(20);
  });
});
