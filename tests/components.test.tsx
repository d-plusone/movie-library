import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useEffect, useState, type ReactNode } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { BulkTagModal } from "../src/renderer/src/components/BulkTagModal";
import { ChapterDialog } from "../src/renderer/src/components/ChapterDialog";
import { PlayerModal } from "../src/renderer/src/components/PlayerModal";
import { SettingsModal } from "../src/renderer/src/components/SettingsModal";
import { FilterProvider } from "../src/renderer/src/state/FilterContext";
import { NotifyProvider } from "../src/renderer/src/state/NotificationContext";
import { ProgressProvider } from "../src/renderer/src/state/ProgressContext";
import { ThemeProvider } from "../src/renderer/src/state/ThemeContext";
import { UiProvider, useUi } from "../src/renderer/src/state/UiContext";
import type { Video } from "../src/types/types";
import { installMockBackend, videoFixture } from "./helpers/mockBackend";

function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false, refetchOnWindowFocus: false },
    },
  });
}

function FullProviders({ children }: { children: ReactNode }) {
  const [queryClient] = useState(createQueryClient);
  return (
    <QueryClientProvider client={queryClient}>
      <ThemeProvider>
        <NotifyProvider>
          <ProgressProvider>
            <FilterProvider>
              <UiProvider>{children}</UiProvider>
            </FilterProvider>
          </ProgressProvider>
        </NotifyProvider>
      </ThemeProvider>
    </QueryClientProvider>
  );
}

describe("SettingsModal", () => {
  it("does not apply the filter-save checkbox until Save is clicked", async () => {
    localStorage.setItem(
      "filterState",
      JSON.stringify({ selectedDirectories: ["/videos"] }),
    );
    installMockBackend();

    function Opener() {
      const ui = useUi();
      return (
        <>
          <button type="button" onClick={() => ui.setSettingsOpen(true)}>
            open-settings
          </button>
          <SettingsModal />
        </>
      );
    }

    render(
      <FullProviders>
        <Opener />
      </FullProviders>,
    );

    fireEvent.click(screen.getByRole("button", { name: "open-settings" }));
    const checkbox = await screen.findByRole("checkbox", {
      name: /フィルタリング状態を保存する/,
    });
    expect(checkbox).toBeChecked();

    fireEvent.click(checkbox);
    expect(checkbox).not.toBeChecked();
    fireEvent.click(document.getElementById("cancelSettingsBtn")!);

    // キャンセルでは保存済みフィルタも設定値も変更されない
    expect(localStorage.getItem("saveFilterState")).toBeNull();
    expect(localStorage.getItem("filterState")).not.toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "open-settings" }));
    const reopened = await screen.findByRole("checkbox", {
      name: /フィルタリング状態を保存する/,
    });
    expect(reopened).toBeChecked();
    fireEvent.click(reopened);
    fireEvent.click(document.getElementById("saveSettingsBtn")!);

    expect(localStorage.getItem("saveFilterState")).toBe("false");
    expect(localStorage.getItem("filterState")).toBeNull();
  });
});

describe("BulkTagModal", () => {
  function BulkTagOpener({ videos }: { videos: Video[] }) {
    const ui = useUi();
    useEffect(() => {
      ui.setBulkTagOpen(true);
    }, [ui.setBulkTagOpen]);
    return <BulkTagModal videos={videos} />;
  }

  it("keeps edits when background video updates replace prop references", async () => {
    const backend = installMockBackend();
    backend.getTags.mockResolvedValue([{ name: "A", count: 1 }]);
    const queryClient = createQueryClient();
    const initial = [videoFixture(1, { tags: [] })];

    const tree = (videos: Video[]) => (
      <QueryClientProvider client={queryClient}>
        <NotifyProvider>
          <UiProvider>
            <BulkTagOpener videos={videos} />
          </UiProvider>
        </NotifyProvider>
      </QueryClientProvider>
    );

    const { rerender } = render(tree(initial));
    const checkbox = await screen.findByLabelText("Video 1 の A");
    expect(checkbox).not.toBeChecked();
    fireEvent.click(checkbox);
    expect(checkbox).toBeChecked();

    // 背景のサムネイル更新などで videos 配列の参照だけが差し替わったケース
    rerender(tree([videoFixture(1, { tags: [], title: "Video 1 (updated)" })]));
    const updatedCheckbox = document.querySelector<HTMLInputElement>(
      'input.tag-checkbox[data-video-id="1"]',
    );
    expect(updatedCheckbox).not.toBeNull();
    expect(updatedCheckbox).toBeChecked();
  });
});

describe("ChapterDialog", () => {
  function ChapterOpener() {
    const ui = useUi();
    useEffect(() => {
      ui.openChapter({ videoId: 1, startIndex: 2 });
    }, [ui.openChapter]);
    return <ChapterDialog />;
  }

  it("applies startIndex and traps focus when video data arrives later", async () => {
    const backend = installMockBackend();
    let resolveVideos!: (videos: Video[]) => void;
    backend.getVideos.mockReturnValue(
      new Promise<Video[]>((resolve) => {
        resolveVideos = resolve;
      }),
    );
    const queryClient = createQueryClient();

    render(
      <QueryClientProvider client={queryClient}>
        <UiProvider>
          <ChapterOpener />
        </UiProvider>
      </QueryClientProvider>,
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await act(async () => {
      resolveVideos([
        videoFixture(1, {
          thumbnailPath: "/thumb/main.jpg",
          chapterThumbnails: [
            { path: "/thumb/c0.jpg", timestamp: 10 },
            { path: "/thumb/c1.jpg", timestamp: 20 },
            { path: "/thumb/c2.jpg", timestamp: 30 },
            { path: "/thumb/c3.jpg", timestamp: 40 },
          ],
        }),
      ]);
    });

    const dialog = await screen.findByRole("dialog", {
      name: "チャプターサムネイル",
    });
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText("3 / 5")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "チャプターダイアログを閉じる" }),
    ).toHaveFocus();

    fireEvent.keyDown(document, { key: "ArrowRight" });
    expect(screen.getByText("4 / 5")).toBeInTheDocument();
  });
});

describe("PlayerModal", () => {
  function PlayerOpener() {
    const ui = useUi();
    useEffect(() => {
      ui.openPlayer(1);
    }, [ui.openPlayer]);
    return <PlayerModal />;
  }

  function renderPlayer() {
    const queryClient = createQueryClient();
    render(
      <QueryClientProvider client={queryClient}>
        <NotifyProvider>
          <UiProvider>
            <PlayerOpener />
          </UiProvider>
        </NotifyProvider>
      </QueryClientProvider>,
    );
  }

  function watchPositionCalls(
    updateVideo: ReturnType<typeof installMockBackend>["updateVideo"],
  ): Array<[number, { watchPosition?: number }]> {
    return updateVideo.mock.calls.filter(
      (call) =>
        typeof call[1] === "object" &&
        call[1] !== null &&
        "watchPosition" in call[1],
    ) as Array<[number, { watchPosition?: number }]>;
  }

  it("does not overwrite watchPosition=0 with the final position after ended", async () => {
    const backend = installMockBackend();
    backend.getVideos.mockResolvedValue([
      videoFixture(1, { duration: 100, watchPosition: 50 }),
    ]);
    renderPlayer();

    await waitFor(() =>
      expect(document.getElementById("internalPlayer")).not.toBeNull(),
    );
    const video = document.getElementById("internalPlayer") as HTMLVideoElement;
    Object.defineProperty(video, "currentTime", {
      configurable: true,
      writable: true,
      value: 100,
    });

    act(() => {
      video.dispatchEvent(new Event("ended"));
    });
    await waitFor(() =>
      expect(backend.updateVideo).toHaveBeenCalledWith(1, { watchPosition: 0 }),
    );

    fireEvent.click(document.getElementById("closePlayerBtn")!);
    await act(async () => {
      await Promise.resolve();
    });

    expect(watchPositionCalls(backend.updateVideo)).toEqual([
      [1, { watchPosition: 0 }],
    ]);
  });

  it("saves the final watch position when closing during playback", async () => {
    const backend = installMockBackend();
    backend.getVideos.mockResolvedValue([
      videoFixture(1, { duration: 100, watchPosition: 50 }),
    ]);
    renderPlayer();

    await waitFor(() =>
      expect(document.getElementById("internalPlayer")).not.toBeNull(),
    );
    const video = document.getElementById("internalPlayer") as HTMLVideoElement;
    Object.defineProperty(video, "currentTime", {
      configurable: true,
      writable: true,
      value: 42,
    });

    fireEvent.click(document.getElementById("closePlayerBtn")!);
    await waitFor(() =>
      expect(backend.updateVideo).toHaveBeenCalledWith(1, { watchPosition: 42 }),
    );
  });
});
