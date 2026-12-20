/**
 * 動画一覧の仮想スクロール（表示範囲の計算）。
 * グリッドは行高が一定、リストは項目ごとに実測した高さを使って
 * 可視範囲と上下スペーサーの高さを求める。
 */

export interface GridMetrics {
  /** 1 カードの高さ (px) */
  itemHeight: number;
  /** 行・列の gap (px) */
  gap: number;
  paddingTop: number;
  paddingBottom: number;
}

export interface ListMetrics {
  gap: number;
  paddingTop: number;
  paddingBottom: number;
}

export interface VirtualWindow {
  /** 描画開始 index（含む） */
  startIndex: number;
  /** 描画終了 index（含まない） */
  endIndex: number;
  /** 先頭に置くスペーサーの高さ (px) */
  topSpacer: number;
  /** 末尾に置くスペーサーの高さ (px) */
  bottomSpacer: number;
}

export const OVERSCAN_GRID_ROWS = 2;
export const OVERSCAN_LIST_PX = 600;

const EMPTY_WINDOW: VirtualWindow = {
  startIndex: 0,
  endIndex: 0,
  topSpacer: 0,
  bottomSpacer: 0,
};

/**
 * 項目ごとの高さから累積オフセットを作る。
 * offsets[i] は項目 i の先頭位置（gap は各項目の後ろに加算）。
 */
export function buildListOffsets(
  heights: readonly number[],
  gap: number,
): number[] {
  const offsets = new Array<number>(heights.length + 1);
  offsets[0] = 0;
  for (let i = 0; i < heights.length; i += 1) {
    offsets[i + 1] = offsets[i]! + heights[i]! + gap;
  }
  return offsets;
}

export function computeGridWindow(
  total: number,
  columns: number,
  metrics: GridMetrics,
  scrollTop: number,
  viewportHeight: number,
  overscanRows: number = OVERSCAN_GRID_ROWS,
): VirtualWindow {
  if (total <= 0 || columns <= 0) return EMPTY_WINDOW;

  const totalRows = Math.ceil(total / columns);
  const stride = metrics.itemHeight + metrics.gap;
  const contentTop = scrollTop - metrics.paddingTop;

  const rawFirstRow = Math.floor(contentTop / stride);
  const firstVisibleRow = Math.min(
    Math.max(0, rawFirstRow),
    totalRows - 1,
  );
  const visibleEndRow = Math.max(
    firstVisibleRow + 1,
    Math.min(totalRows, Math.ceil((contentTop + viewportHeight) / stride)),
  );

  const startRow = Math.max(0, firstVisibleRow - overscanRows);
  const endRow = Math.min(totalRows, visibleEndRow + overscanRows);

  const startIndex = startRow * columns;
  const endIndex = Math.min(total, endRow * columns);
  // スペーサー行と最初の項目行の間にも gap が入るため、その分を差し引く
  const topSpacer = startRow === 0 ? 0 : startRow * stride - metrics.gap;
  const bottomSpacer =
    endRow >= totalRows ? 0 : (totalRows - endRow) * stride - metrics.gap;

  return { startIndex, endIndex, topSpacer, bottomSpacer };
}

/** y 座標を含む項目 index を返す（末尾を超える場合は total - 1） */
function findItemIndexAtY(
  offsets: readonly number[],
  total: number,
  y: number,
): number {
  let low = 0;
  let high = total;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (offsets[mid + 1]! <= y) {
      low = mid + 1;
    } else {
      high = mid;
    }
  }
  return Math.min(low, total - 1);
}

export function computeListWindow(
  total: number,
  offsets: readonly number[],
  metrics: ListMetrics,
  scrollTop: number,
  viewportHeight: number,
  overscanPx: number = OVERSCAN_LIST_PX,
): VirtualWindow {
  if (total <= 0 || offsets.length < total + 1) return EMPTY_WINDOW;

  const visibleTop = scrollTop - metrics.paddingTop;
  const startIndex = findItemIndexAtY(
    offsets,
    total,
    Math.max(0, visibleTop - overscanPx),
  );
  const endCandidate = findItemIndexAtY(
    offsets,
    total,
    Math.max(0, visibleTop + viewportHeight + overscanPx),
  );
  const endIndex = Math.min(
    total,
    Math.max(startIndex + 1, endCandidate + 1),
  );

  // スペーサーと最初の項目の間にも gap が入るため、その分を差し引く
  const topSpacer =
    startIndex === 0 ? 0 : Math.max(0, offsets[startIndex]! - metrics.gap);
  const bottomSpacer =
    endIndex >= total
      ? 0
      : Math.max(0, offsets[total]! - offsets[endIndex]! - metrics.gap);

  return { startIndex, endIndex, topSpacer, bottomSpacer };
}
