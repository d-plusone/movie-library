/**
 * アプリケーションルート。
 * プロバイダの構成、レイアウト、グローバルキーボード操作、起動時処理を担う。
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ipc, queryKeys } from "./api/ipc";
import { addDirectoriesFlow } from "./api/operations";
import { filterVideoFacets, sortVideos } from "./lib/filters";
import { basename } from "./lib/format";
import { useDebouncedValue } from "./lib/hooks";
import { FilterProvider, useFilters } from "./state/FilterContext";
import { NotifyProvider, useNotify } from "./state/NotificationContext";
import { ProgressProvider } from "./state/ProgressContext";
import { ThemeProvider } from "./state/ThemeContext";
import { UiProvider, useUi } from "./state/UiContext";
import { BulkTagModal } from "./components/BulkTagModal";
import { ChapterDialog } from "./components/ChapterDialog";
import { CommandPalette } from "./components/CommandPalette";
import { ContinueWatchingLane } from "./components/ContinueWatchingLane";
import { CustomThumbnailDialog } from "./components/CustomThumbnailDialog";
import { DetailsPanel } from "./components/DetailsPanel";
import { DuplicatesModal } from "./components/DuplicatesModal";
import { Header } from "./components/Header";
import { PlayerModal } from "./components/PlayerModal";
import { SettingsModal } from "./components/SettingsModal";
import { ScanPreviewModal } from "./components/ScanPreviewModal";
import { Sidebar } from "./components/Sidebar";
import { TagEditDialog } from "./components/TagEditDialog";
import { Toasts } from "./components/Toasts";
import { ProgressOverlay } from "./components/ProgressOverlay";
import { VideoArea } from "./components/VideoArea";
import type { DirectoryStatus, ThumbnailUpdatedEvent, Video } from "./types";

/** グリッドの 1 行あたり表示数を測定する（旧 calculateVideosPerRow の移植） */
function measureVideosPerRow(container: HTMLDivElement): number {
  const configuredColumns = Number(container.dataset.gridColumns);
  if (Number.isInteger(configuredColumns) && configuredColumns > 0) {
    return configuredColumns;
  }

  const items = container.querySelectorAll<HTMLElement>(".video-item");
  if (items.length === 0) return 4;
  const itemWidth = items[0]!.offsetWidth + 20; // margin 込み
  return Math.floor(container.clientWidth / itemWidth) || 1;
}

function Shell() {
  const qc = useQueryClient();
  const { notify } = useNotify();
  const ui = useUi();
  const filterState = useFilters();
  const { filters, sort, search, view } = filterState;

  const listRef = useRef<HTMLDivElement | null>(null);
  const startupRanRef = useRef(false);
  const [firstPainted, setFirstPainted] = useState(false);
  /** 接続エラーを通知済みのディレクトリ（起動時処理との二重通知を防ぐ） */
  const offlineNotifiedRef = useRef<Set<string>>(new Set());

  const debouncedSearch = useDebouncedValue(search, 200);
  const syncAvailableDirectories = filterState.syncAvailableDirectories;

  const videosQuery = useQuery({
    queryKey: queryKeys.videos,
    queryFn: () => ipc().getVideos(),
    staleTime: Infinity,
  });
  const directoriesQuery = useQuery({
    queryKey: queryKeys.directories,
    queryFn: () => ipc().getDirectories(),
    staleTime: Infinity,
  });
  const directoryStatusesQuery = useQuery({
    queryKey: queryKeys.directoryStatuses,
    queryFn: () => ipc().getDirectoryStatuses(),
    staleTime: Infinity,
    // 接続確認は NAS I/O を伴うため、初回カード描画後に始める。
    enabled: firstPainted,
  });

  const allVideos = videosQuery.data ?? [];
  const availableDirectoryCount = filterState.availableDirectories.length;

  // React が最初のカード群を描画した後で main 側の重い初期化を解放する。
  // 2 フレーム待つことで、通知用 IPC が初回の合成を先回りしないようにする。
  useEffect(() => {
    if (!videosQuery.isSuccess || firstPainted) return;
    let secondFrame: number | undefined;
    const firstFrame = window.requestAnimationFrame(() => {
      secondFrame = window.requestAnimationFrame(() => {
        setFirstPainted(true);
        void ipc().rendererReady().catch((error) => {
          console.error("Failed to notify main process of first paint:", error);
        });
      });
    });
    return () => {
      window.cancelAnimationFrame(firstFrame);
      if (secondFrame !== undefined) window.cancelAnimationFrame(secondFrame);
    };
  }, [firstPainted, videosQuery.isSuccess]);

  // フィルタ結果とサイドバーのファセットを同じ1回の走査で共有する。
  const facets = useMemo(
    () =>
      filterVideoFacets(
        allVideos,
        filters,
        availableDirectoryCount,
        debouncedSearch,
      ),
    [allVideos, filters, availableDirectoryCount, debouncedSearch],
  );
  const visibleVideos = useMemo(
    () => sortVideos(facets.visible, sort),
    [facets.visible, sort],
  );

  // フィルタ変更などで選択位置が表示件数の外に出たら末尾（空なら未選択）へ寄せる
  useEffect(() => {
    if (ui.selectedIndex >= visibleVideos.length) {
      ui.setSelectedIndex(visibleVideos.length > 0 ? visibleVideos.length - 1 : -1);
    }
  }, [visibleVideos.length, ui.selectedIndex, ui.setSelectedIndex]);
  const selectedVideos = useMemo(() => {
    if (ui.selectedVideoOrder.length === 0) return [];
    const byId = new Map(allVideos.map((video) => [video.id, video]));
    return ui.selectedVideoOrder
      .map((videoId) => byId.get(videoId))
      .filter((video): video is Video => video !== undefined);
  }, [allVideos, ui.selectedVideoOrder]);

  // ディレクトリ一覧と接続状態をフィルタ状態へ同期。
  // 接続エラー中のディレクトリは選択対象から外れ（復帰時に自動で戻る）、フィルタは非活性になる
  useEffect(() => {
    if (directoriesQuery.data === undefined) return;
    const statuses = directoryStatusesQuery.data ?? {};
    const paths = directoriesQuery.data.map((directory) => directory.path);
    const unavailablePaths = paths.filter(
      (path) => statuses[path] === "offline",
    );
    syncAvailableDirectories(paths, unavailablePaths);
  }, [
    directoriesQuery.data,
    directoryStatusesQuery.data,
    syncAvailableDirectories,
  ]);

  const playVideo = useCallback(
    (video: Video): void => {
      const mode = localStorage.getItem("playbackMode") ?? "internal";
      if (mode === "external") {
        void ipc().openVideo(video.path);
      } else {
        ui.openPlayer(video.id);
      }
    },
    [ui],
  );

  // ウォッチャー由来の IPC イベントでキャッシュを更新する。
  // 追加・削除の完了トーストは main の進捗イベント（ProgressContext）側から出る
  useEffect(() => {
    const onVideoAdded = (): void => {
      void qc.invalidateQueries({ queryKey: queryKeys.videos });
    };
    const onVideoRemoved = (): void => {
      void qc.invalidateQueries({ queryKey: queryKeys.videos });
    };
    window.backendAPI.onVideoAdded(onVideoAdded);
    window.backendAPI.onVideoRemoved(onVideoRemoved);
    return () => {
      window.backendAPI.offVideoAdded(onVideoAdded);
      window.backendAPI.offVideoRemoved(onVideoRemoved);
    };
  }, [qc]);

  // サムネイル生成完了イベントを動画一覧キャッシュへ即時反映する。
  // 一括生成中は高頻度で届くため、短い間隔でまとめて 1 回の更新にする。
  useEffect(() => {
    const pending = new Map<number, ThumbnailUpdatedEvent>();
    let flushTimer: number | null = null;
    const flush = (): void => {
      flushTimer = null;
      if (pending.size === 0) return;
      const events = new Map(pending);
      pending.clear();
      qc.setQueryData<Video[]>(queryKeys.videos, (current) => {
        if (!current) return current;
        return current.map((video) => {
          const event = events.get(video.id);
          if (event === undefined) return video;
          return {
            ...video,
            thumbnailPath: event.thumbnailPath ?? video.thumbnailPath,
            chapterThumbnails: event.chapterThumbnails ?? video.chapterThumbnails,
            updatedAt: event.updatedAt,
          };
        });
      });
    };
    const onThumbnailUpdated = (data: ThumbnailUpdatedEvent): void => {
      pending.set(data.videoId, data);
      if (flushTimer === null) {
        flushTimer = window.setTimeout(flush, 120);
      }
    };
    window.backendAPI.onThumbnailUpdated(onThumbnailUpdated);
    return () => {
      window.backendAPI.offThumbnailUpdated(onThumbnailUpdated);
      if (flushTimer !== null) window.clearTimeout(flushTimer);
    };
  }, [qc]);

  // NAS（SMB 共有）の接続エラー / 再接続の通知。
  // 切断中も登録は維持される（main 側が接続エラーとして保持し再接続を試行する）
  useEffect(() => {
    const handler = (data: DirectoryStatus): void => {
      void qc.invalidateQueries({ queryKey: queryKeys.directoryStatuses });
      if (data.status === "offline") {
        if (offlineNotifiedRef.current.has(data.path)) return;
        offlineNotifiedRef.current.add(data.path);
        notify(
          `フォルダに接続できません（再接続を試行中）: ${basename(data.path)}`,
          "warning",
        );
        return;
      }
      // 初回確認（previousStatus なし）では通知しない
      if (data.previousStatus !== "offline") return;
      offlineNotifiedRef.current.delete(data.path);
      notify(`フォルダに再接続しました: ${basename(data.path)}`, "success");
      // 切断中に増えたファイルを取り込むには再スキャンが必要
      void qc.invalidateQueries({ queryKey: queryKeys.videos });
    };
    window.backendAPI.onDirectoryStatusChanged(handler);
    return () => {
      window.backendAPI.offDirectoryStatusChanged(handler);
    };
  }, [qc, notify]);

  // ネイティブメニュー（Cmd+, / Cmd+O）からの IPC イベント
  useEffect(() => {
    const onOpenSettings = (): void => {
      ui.setSettingsOpen(true);
    };
    const onOpenAddDirectory = (): void => {
      void ui.runScanExclusive(async () => {
        await addDirectoriesFlow({ qc, notify });
      });
    };
    window.backendAPI.onOpenSettings(onOpenSettings);
    window.backendAPI.onOpenAddDirectory(onOpenAddDirectory);
    return () => {
      window.backendAPI.offOpenSettings(onOpenSettings);
      window.backendAPI.offOpenAddDirectory(onOpenAddDirectory);
    };
  }, [ui, qc, notify]);

  // 起動時処理: 接続できないフォルダの通知 + 不完全サムネイルの補完。
  // NAS の切断中でも登録は削除しない（main 側がオフラインとして保持し再接続を試行する）
  useEffect(() => {
    if (startupRanRef.current) return;
    if (!firstPainted) return;
    const directories = directoriesQuery.data;
    if (directories === undefined) return;

    startupRanRef.current = true;

    void (async () => {
      try {
        const statuses = await ipc().getDirectoryStatuses();
        const newlyOffline = directories.filter(
          (directory) =>
            statuses[directory.path] === "offline" &&
            !offlineNotifiedRef.current.has(directory.path),
        );
        for (const directory of newlyOffline) {
          offlineNotifiedRef.current.add(directory.path);
        }
        if (newlyOffline.length === 1) {
          notify(
            `フォルダに接続できません（再接続を試行中）: ${basename(newlyOffline[0]!.path)}`,
            "warning",
          );
        } else if (newlyOffline.length > 1) {
          notify(
            `${newlyOffline.length}個のフォルダに接続できません（再接続を試行中）`,
            "warning",
          );
        }
      } catch (e) {
        console.warn("Failed to check directory availability:", e);
      }

      // 不完全なサムネイルをバックグラウンドで補完
      // （完了トーストは main の進捗イベント（ProgressContext）側から出る）
      try {
        const result = await ipc().generateIncompleteThumbnails();
        if (result.generated > 0) {
          await qc.invalidateQueries({ queryKey: queryKeys.videos });
        }
      } catch (e) {
        console.error("Error during incomplete thumbnail generation:", e);
      }
    })();
  }, [directoriesQuery.data, firstPainted, qc, notify]);

  // グローバルキーボード操作（Esc / Enter / Space / 矢印）
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent): void => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        ui.setCommandPaletteOpen(true);
        return;
      }
      const target = e.target as HTMLElement | null;
      if (
        target !== null &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT")
      ) {
        return;
      }

      // Esc: 開いている UI を優先度順に閉じる
      if (e.key === "Escape") {
        if (ui.commandPaletteOpen) {
          ui.setCommandPaletteOpen(false);
          return;
        }
        if (ui.continueWatchingOpen) {
          ui.setContinueWatchingOpen(false);
          return;
        }
        if (ui.playerVideoId !== null) {
          ui.closePlayer();
          return;
        }
        if (ui.chapterRequest !== null) {
          ui.closeChapter();
          return;
        }
        if (ui.customThumbVideoId !== null) {
          ui.closeCustomThumb();
          return;
        }
        if (ui.tagEditName !== null) {
          ui.closeTagEdit();
          return;
        }
        if (ui.detailsVideoId !== null) {
          ui.closeDetails();
          return;
        }
        if (ui.selectedVideoIds.size > 0) {
          ui.clearVideoSelection();
        }
        return;
      }

      // モーダル中はグリッドナビゲーションを行わない
      if (ui.anyModalOpen) return;

      const videos = visibleVideos;
      if (videos.length === 0) return;

      // フォーカス中のボタン等の標準操作（Enter/Space）を動画操作より優先する
      const isInteractiveTarget =
        target !== null &&
        (target.tagName === "BUTTON" ||
          target.tagName === "A" ||
          target.isContentEditable);

      if (e.key === "Enter") {
        if (isInteractiveTarget) return;
        e.preventDefault();
        const current = videos[ui.selectedIndex];
        if (current !== undefined) playVideo(current);
        return;
      }
      if (e.key === " ") {
        if (isInteractiveTarget) return;
        e.preventDefault();
        const current = videos[ui.selectedIndex];
        if (current !== undefined) ui.openDetails(current.id);
        return;
      }

      if (
        e.key !== "ArrowUp" &&
        e.key !== "ArrowDown" &&
        e.key !== "ArrowLeft" &&
        e.key !== "ArrowRight"
      ) {
        return;
      }

      // --- 矢印ナビゲーション ---
      e.preventDefault();

      const total = videos.length;
      const currentIndex =
        ui.selectedIndex >= 0 ? Math.min(ui.selectedIndex, total - 1) : 0;
      let nextIndex = currentIndex;

      if (view === "grid" && listRef.current !== null) {
        const perRow = measureVideosPerRow(listRef.current);
        const row = Math.floor(currentIndex / perRow);
        const col = currentIndex % perRow;
        const rows = Math.ceil(total / perRow);

        switch (e.key) {
          case "ArrowUp":
            nextIndex =
              row > 0 ? currentIndex - perRow : Math.min((rows - 1) * perRow + col, total - 1);
            break;
          case "ArrowDown":
            nextIndex =
              row < rows - 1
                ? Math.min(currentIndex + perRow, total - 1)
                : col < total
                  ? col
                  : 0;
            break;
          case "ArrowLeft":
            nextIndex = currentIndex > 0 ? currentIndex - 1 : total - 1;
            break;
          case "ArrowRight":
            nextIndex = currentIndex < total - 1 ? currentIndex + 1 : 0;
            break;
        }
      } else {
        switch (e.key) {
          case "ArrowUp":
          case "ArrowLeft":
            nextIndex = currentIndex > 0 ? currentIndex - 1 : total - 1;
            break;
          case "ArrowDown":
          case "ArrowRight":
            nextIndex = currentIndex < total - 1 ? currentIndex + 1 : 0;
            break;
        }
      }

      if (nextIndex === currentIndex) return;

      // 選択項目を描画範囲に含め、見えない場合は画面内へスクロールする
      ui.setSelectedIndex(nextIndex);
      ui.ensureRendered(nextIndex);

      // 詳細パネルが開いている場合は内容も追従させる
      if (ui.detailsVideoId !== null) {
        const nextVideo = videos[nextIndex];
        if (nextVideo !== undefined) ui.openDetails(nextVideo.id);
      }
    };

    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [ui, view, visibleVideos, playVideo]);

  return (
    <div id="app">
      <Header />
      <ContinueWatchingLane videos={allVideos} onPlay={playVideo} />
      <main className="main-content">
        <Sidebar facets={facets} />
        <VideoArea videos={visibleVideos} listRef={listRef} />
        <DetailsPanel />
      </main>

      {/* モーダル群 */}
      <PlayerModal />
      <CommandPalette />
      <SettingsModal />
      <ScanPreviewModal />
      <BulkTagModal videos={visibleVideos} selectedVideos={selectedVideos} />
      <DuplicatesModal />
      <ChapterDialog />
      <CustomThumbnailDialog />
      <TagEditDialog />

      <Toasts />
      <ProgressOverlay />
    </div>
  );
}

export function App() {
  return (
    <ThemeProvider>
      <NotifyProvider>
        <ProgressProvider>
          <FilterProvider>
            <UiProvider>
              <Shell />
            </UiProvider>
          </FilterProvider>
        </ProgressProvider>
      </NotifyProvider>
    </ThemeProvider>
  );
}
