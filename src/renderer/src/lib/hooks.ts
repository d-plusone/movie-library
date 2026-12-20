/**
 * 汎用フック群
 */
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from "react";
import {
  buildListOffsets,
  computeGridWindow,
  computeListWindow,
  type GridMetrics,
  type ListMetrics,
  type VirtualWindow,
} from "./virtualization";

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(", ");

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(
    container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
  ).filter((el) => el.getAttribute("aria-hidden") !== "true");
}

/**
 * モーダル表示中、Tab キーでのフォーカス移動をコンテナ内に閉じ込め、
 * 表示直後はコンテナ内にフォーカスが無ければ先頭要素へ移す。
 */
export function useFocusTrap(
  containerRef: RefObject<HTMLElement | null>,
  active: boolean,
): void {
  const focusedContainerRef = useRef<HTMLElement | null>(null);

  // 動画情報の読み込み待ちなどでモーダルが後からマウントされる場合にも
  // 追従できるよう、依存配列を指定せず毎回最新の containerRef.current を参照する。
  useEffect(() => {
    if (!active) {
      focusedContainerRef.current = null;
      return;
    }
    const container = containerRef.current;
    if (!container) return;

    if (focusedContainerRef.current !== container) {
      focusedContainerRef.current = container;
      if (!container.contains(document.activeElement)) {
        getFocusableElements(container)[0]?.focus({ preventScroll: true });
      }
    }

    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== "Tab") return;
      const focusable = getFocusableElements(container);
      if (focusable.length === 0) return;
      const first = focusable[0]!;
      const last = focusable[focusable.length - 1]!;
      const activeElement = document.activeElement as HTMLElement | null;

      if (event.shiftKey) {
        if (activeElement === first || !container.contains(activeElement)) {
          event.preventDefault();
          last.focus({ preventScroll: true });
        }
      } else if (activeElement === last || !container.contains(activeElement)) {
        event.preventDefault();
        first.focus({ preventScroll: true });
      }
    };

    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  });
}

/** 値の変更を指定ミリ秒遅延させて反映する */
export function useDebouncedValue<T>(value: T, delayMs: number): T {
  const [debounced, setDebounced] = useState(value);
  useEffect(() => {
    const timer = window.setTimeout(() => setDebounced(value), delayMs);
    return () => window.clearTimeout(timer);
  }, [value, delayMs]);
  return debounced;
}

const DEFAULT_VIEWPORT_HEIGHT = 800;
const DEFAULT_GRID_METRICS: GridMetrics = {
  itemHeight: 320,
  gap: 24,
  paddingTop: 24,
  paddingBottom: 24,
};
const DEFAULT_LIST_METRICS: ListMetrics = {
  gap: 8,
  paddingTop: 20,
  paddingBottom: 20,
};
const DEFAULT_LIST_ITEM_HEIGHT = 128;
const EMPTY_VIRTUAL_WINDOW: VirtualWindow = {
  startIndex: 0,
  endIndex: 0,
  topSpacer: 0,
  bottomSpacer: 0,
};

interface VirtualLayout {
  total: number;
  view: "grid" | "list";
  columns: number;
  gridMetrics: GridMetrics;
  listMetrics: ListMetrics;
  listOffsets: readonly number[];
  viewportHeight: number;
}

function computeWindowForLayout(
  layout: VirtualLayout,
  scrollTop: number,
): VirtualWindow {
  if (layout.view === "grid") {
    return computeGridWindow(
      layout.total,
      layout.columns,
      layout.gridMetrics,
      scrollTop,
      layout.viewportHeight,
    );
  }
  return computeListWindow(
    layout.total,
    layout.listOffsets,
    layout.listMetrics,
    scrollTop,
    layout.viewportHeight,
  );
}

function sameVirtualWindow(a: VirtualWindow, b: VirtualWindow): boolean {
  return (
    a.startIndex === b.startIndex &&
    a.endIndex === b.endIndex &&
    a.topSpacer === b.topSpacer &&
    a.bottomSpacer === b.bottomSpacer
  );
}

export interface VirtualRenderResult {
  /** 描画開始 index（含む） */
  startIndex: number;
  /** 描画終了 index（含まない） */
  endIndex: number;
  topSpacer: number;
  bottomSpacer: number;
  /** 指定 index を描画範囲に含め、必要なら画面内へスクロールする */
  revealIndex: (index: number) => void;
}

/**
 * 可視範囲と前後のバッファだけを描画する仮想スクロール。
 * スクロールコンテナのサイズ・余白・行高を実測し、CSS の変化にも追従する。
 */
export function useVirtualRender<T extends { id: number }>(
  items: readonly T[],
  view: "grid" | "list",
  columns: number,
  containerRef: RefObject<HTMLDivElement | null>,
): VirtualRenderResult {
  const total = items.length;
  const hasItems = total > 0;

  const [viewportHeight, setViewportHeight] = useState(() =>
    typeof window === "undefined"
      ? DEFAULT_VIEWPORT_HEIGHT
      : window.innerHeight || DEFAULT_VIEWPORT_HEIGHT,
  );
  // スクロール位置は ref で保持し、描画範囲が変わったときだけ再描画する。
  // （毎フレーム setState すると WebView でスクロールがカクつくため）
  const scrollTopRef = useRef(0);
  const [, setWindowRevision] = useState(0);
  const windowRef = useRef<VirtualWindow>(EMPTY_VIRTUAL_WINDOW);
  const [gridMetrics, setGridMetrics] =
    useState<GridMetrics>(DEFAULT_GRID_METRICS);
  const [listMetrics, setListMetrics] =
    useState<ListMetrics>(DEFAULT_LIST_METRICS);
  const [estimatedItemHeight, setEstimatedItemHeight] = useState(
    DEFAULT_LIST_ITEM_HEIGHT,
  );
  const [heightsVersion, setHeightsVersion] = useState(0);
  // 幅変更時にも再描画してリスト項目の高さを再実測させるためのカウンタ
  const [, setResizeVersion] = useState(0);
  const heightsRef = useRef<Map<number, number>>(new Map());
  const estimatedFromMeasurementRef = useRef(false);
  const sizeRef = useRef({ width: 0, height: 0 });

  // コンテナのサイズ・余白・グリッド項目の高さを実測する。
  // メディアクエリで余白や行高が変わっても ResizeObserver で追従する。
  useLayoutEffect(() => {
    const el = containerRef.current;
    if (el === null) return;

    const measure = (): void => {
      const width = el.clientWidth;
      const height = el.clientHeight;
      if (sizeRef.current.width !== width || sizeRef.current.height !== height) {
        sizeRef.current = { width, height };
        setViewportHeight(height || DEFAULT_VIEWPORT_HEIGHT);
        setResizeVersion((version) => version + 1);
      }

      const style = window.getComputedStyle(el);
      const gap = Number.parseFloat(style.rowGap) || 0;
      const paddingTop = Number.parseFloat(style.paddingTop) || 0;
      const paddingBottom = Number.parseFloat(style.paddingBottom) || 0;

      if (view === "grid") {
        const firstItem = el.querySelector<HTMLElement>(".video-item");
        const measuredHeight =
          firstItem !== null && firstItem.offsetHeight > 0
            ? firstItem.offsetHeight
            : null;
        setGridMetrics((current) => {
          const itemHeight = measuredHeight ?? current.itemHeight;
          return current.itemHeight === itemHeight &&
            current.gap === gap &&
            current.paddingTop === paddingTop &&
            current.paddingBottom === paddingBottom
            ? current
            : { itemHeight, gap, paddingTop, paddingBottom };
        });
      } else {
        setListMetrics((current) =>
          current.gap === gap &&
          current.paddingTop === paddingTop &&
          current.paddingBottom === paddingBottom
            ? current
            : { gap, paddingTop, paddingBottom },
        );
      }
    };

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [containerRef, view, columns, hasItems]);

  // スクロール位置を rAF で間引いて追従し、描画範囲が変わった場合のみ再描画する
  useEffect(() => {
    const el = containerRef.current;
    if (el === null) return;
    let frame = 0;
    const onScroll = (): void => {
      if (frame !== 0) return;
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        const nextScrollTop = el.scrollTop;
        scrollTopRef.current = nextScrollTop;
        const nextWindow = computeWindowForLayout(
          layoutRef.current,
          nextScrollTop,
        );
        if (!sameVirtualWindow(nextWindow, windowRef.current)) {
          setWindowRevision((revision) => revision + 1);
        }
      });
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      el.removeEventListener("scroll", onScroll);
      if (frame !== 0) window.cancelAnimationFrame(frame);
    };
  }, [containerRef]);

  // リスト表示は項目ごとに高さが異なるため、描画済み項目の高さを実測して保持する
  useLayoutEffect(() => {
    if (view !== "list") return;
    const el = containerRef.current;
    if (el === null) return;

    let changed = false;
    let firstMeasured: number | null = null;
    el.querySelectorAll<HTMLElement>(".video-item").forEach((node) => {
      const index = Number(node.dataset.index);
      const item = Number.isInteger(index) ? items[index] : undefined;
      if (item === undefined) return;
      const height = node.offsetHeight;
      if (height <= 0) return;
      if (heightsRef.current.get(item.id) !== height) {
        heightsRef.current.set(item.id, height);
        changed = true;
      }
      if (firstMeasured === null) firstMeasured = height;
    });

    if (!estimatedFromMeasurementRef.current && firstMeasured !== null) {
      estimatedFromMeasurementRef.current = true;
      setEstimatedItemHeight(firstMeasured);
    }
    if (changed) setHeightsVersion((version) => version + 1);
  });

  const listOffsets = useMemo(() => {
    if (view !== "list") return [0];
    const heights = new Array<number>(total);
    for (let i = 0; i < total; i += 1) {
      const item = items[i]!;
      heights[i] = heightsRef.current.get(item.id) ?? estimatedItemHeight;
    }
    return buildListOffsets(heights, listMetrics.gap);
  }, [
    view,
    items,
    total,
    estimatedItemHeight,
    listMetrics.gap,
    heightsVersion,
  ]);

  const layout: VirtualLayout = {
    total,
    view,
    columns,
    gridMetrics,
    listMetrics,
    listOffsets,
    viewportHeight,
  };
  const layoutRef = useRef<VirtualLayout>(layout);
  layoutRef.current = layout;

  const virtualWindow = computeWindowForLayout(
    layout,
    scrollTopRef.current,
  );
  windowRef.current = virtualWindow;

  const revealIndex = useCallback(
    (index: number): void => {
      const el = containerRef.current;
      if (el === null || index < 0 || index >= total) return;

      let itemTop: number;
      let itemHeight: number;
      let contentHeight: number;
      if (view === "grid") {
        const totalRows = Math.ceil(total / columns);
        const stride = gridMetrics.itemHeight + gridMetrics.gap;
        itemTop =
          gridMetrics.paddingTop + Math.floor(index / columns) * stride;
        itemHeight = gridMetrics.itemHeight;
        contentHeight =
          gridMetrics.paddingTop +
          totalRows * gridMetrics.itemHeight +
          Math.max(0, totalRows - 1) * gridMetrics.gap +
          gridMetrics.paddingBottom;
      } else {
        const start = listOffsets[index] ?? 0;
        const end = listOffsets[index + 1] ?? start;
        itemTop = listMetrics.paddingTop + start;
        itemHeight = Math.max(0, end - start - listMetrics.gap);
        const itemsHeight =
          total > 0 ? (listOffsets[total] ?? 0) - listMetrics.gap : 0;
        contentHeight =
          listMetrics.paddingTop + itemsHeight + listMetrics.paddingBottom;
      }

      const viewTop = el.scrollTop;
      const viewBottom = viewTop + el.clientHeight;
      const isVisible =
        itemTop >= viewTop && itemTop + itemHeight <= viewBottom;
      if (isVisible) return;

      const maxScroll = Math.max(0, contentHeight - el.clientHeight);
      const target = Math.min(
        maxScroll,
        Math.max(0, itemTop + itemHeight / 2 - el.clientHeight / 2),
      );
      // 修正前と同じくキーボード移動時はなめらかにスクロールする
      if (typeof el.scrollTo === "function") {
        el.scrollTo({ top: target, behavior: "smooth" });
      } else {
        el.scrollTop = target;
        scrollTopRef.current = el.scrollTop;
        const nextWindow = computeWindowForLayout(
          layoutRef.current,
          scrollTopRef.current,
        );
        if (!sameVirtualWindow(nextWindow, windowRef.current)) {
          setWindowRevision((revision) => revision + 1);
        }
      }
    },
    [
      containerRef,
      total,
      view,
      columns,
      gridMetrics,
      listMetrics,
      listOffsets,
    ],
  );

  return {
    startIndex: virtualWindow.startIndex,
    endIndex: virtualWindow.endIndex,
    topSpacer: virtualWindow.topSpacer,
    bottomSpacer: virtualWindow.bottomSpacer,
    revealIndex,
  };
}

/** localStorage の値を React state として扱う（書き込みも同期） */
export function useStoredState<T extends string>(
  key: string,
  defaultValue: T,
): [T, (value: T) => void] {
  const [value, setValue] = useState<T>(() => {
    const stored = localStorage.getItem(key);
    return stored === null ? defaultValue : (stored as T);
  });
  const update = useCallback(
    (next: T) => {
      setValue(next);
      localStorage.setItem(key, next);
    },
    [key],
  );
  return [value, update];
}
