import { describe, expect, it } from "vitest";
import {
  buildListOffsets,
  computeGridWindow,
  computeListWindow,
  type GridMetrics,
  type ListMetrics,
} from "../src/renderer/src/lib/virtualization";

const gridMetrics: GridMetrics = {
  itemHeight: 320,
  gap: 24,
  paddingTop: 24,
  paddingBottom: 24,
};

const listMetrics: ListMetrics = {
  gap: 8,
  paddingTop: 20,
  paddingBottom: 20,
};

/** 描画範囲＋スペーサーで復元した高さが全体の高さと一致するか検証する */
function assertGridHeightConsistent(
  total: number,
  columns: number,
  metrics: GridMetrics,
  window: ReturnType<typeof computeGridWindow>,
): void {
  const totalRows = Math.ceil(total / columns);
  const fullContentHeight =
    metrics.paddingTop +
    totalRows * metrics.itemHeight +
    Math.max(0, totalRows - 1) * metrics.gap +
    metrics.paddingBottom;

  const renderedCount = window.endIndex - window.startIndex;
  const renderedRows = Math.ceil(renderedCount / columns);
  const spacerCount = (window.topSpacer > 0 ? 1 : 0) + (window.bottomSpacer > 0 ? 1 : 0);
  const rowCount = renderedRows + spacerCount;
  const windowHeight =
    metrics.paddingTop +
    window.topSpacer +
    window.bottomSpacer +
    renderedRows * metrics.itemHeight +
    Math.max(0, rowCount - 1) * metrics.gap +
    metrics.paddingBottom;
  expect(windowHeight).toBe(fullContentHeight);
}

describe("computeGridWindow", () => {
  it("先頭では 0 件目から前後バッファ込みで描画する", () => {
    const win = computeGridWindow(100, 3, gridMetrics, 0, 800, 2);
    expect(win.startIndex).toBe(0);
    expect(win.endIndex).toBe(15);
    expect(win.topSpacer).toBe(0);
    expect(win.bottomSpacer).toBeGreaterThan(0);
    assertGridHeightConsistent(100, 3, gridMetrics, win);
  });

  it("最下部では末尾の行まで描画し、下スペーサーが 0 になる", () => {
    const total = 100;
    const columns = 3;
    const totalRows = Math.ceil(total / columns);
    const contentHeight =
      gridMetrics.paddingTop +
      totalRows * gridMetrics.itemHeight +
      (totalRows - 1) * gridMetrics.gap +
      gridMetrics.paddingBottom;
    const scrollTop = contentHeight - 800;

    const win = computeGridWindow(total, columns, gridMetrics, scrollTop, 800, 2);
    expect(win.endIndex).toBe(total);
    expect(win.bottomSpacer).toBe(0);
    expect(win.startIndex).toBeGreaterThan(0);
    expect(win.topSpacer).toBeGreaterThan(0);
    assertGridHeightConsistent(total, columns, gridMetrics, win);
  });

  it("端数行のあるグリッドでも高さが一致する", () => {
    const win = computeGridWindow(10, 3, gridMetrics, 700, 800, 2);
    expect(win.endIndex).toBe(10);
    expect(win.bottomSpacer).toBe(0);
    assertGridHeightConsistent(10, 3, gridMetrics, win);
  });

  it("0 件なら空の範囲を返す", () => {
    expect(computeGridWindow(0, 3, gridMetrics, 0, 800)).toEqual({
      startIndex: 0,
      endIndex: 0,
      topSpacer: 0,
      bottomSpacer: 0,
    });
  });

  it("どのスクロール位置でも描画範囲とスペーサーの合計高さが一致する", () => {
    const total = 137;
    const columns = 6;
    const contentHeight =
      gridMetrics.paddingTop +
      Math.ceil(total / columns) * gridMetrics.itemHeight +
      (Math.ceil(total / columns) - 1) * gridMetrics.gap +
      gridMetrics.paddingBottom;
    for (let scrollTop = 0; scrollTop <= contentHeight; scrollTop += 777) {
      const win = computeGridWindow(total, columns, gridMetrics, scrollTop, 700, 2);
      expect(win.startIndex).toBeGreaterThanOrEqual(0);
      expect(win.endIndex).toBeLessThanOrEqual(total);
      expect(win.endIndex).toBeGreaterThan(win.startIndex);
      assertGridHeightConsistent(total, columns, gridMetrics, win);
    }
  });
});

describe("buildListOffsets / computeListWindow", () => {
  it("累積オフセットを gap 込みで作る", () => {
    expect(buildListOffsets([100, 200], 8)).toEqual([0, 108, 316]);
  });

  it("可視範囲と上下スペーサーで全体の高さを保つ", () => {
    const heights = [120, 150, 120, 180, 120];
    const offsets = buildListOffsets(heights, listMetrics.gap);
    const fullHeight =
      listMetrics.paddingTop +
      (offsets[heights.length]! - listMetrics.gap) +
      listMetrics.paddingBottom;

    const win = computeListWindow(heights.length, offsets, listMetrics, 320, 200, 0);
    expect(win.startIndex).toBe(2);
    expect(win.endIndex).toBe(4);
    expect(win.topSpacer).toBeGreaterThan(0);
    expect(win.bottomSpacer).toBeGreaterThan(0);

    const renderedHeights = heights.slice(win.startIndex, win.endIndex);
    const renderedHeight = renderedHeights.reduce((sum, height) => sum + height, 0);
    const renderedGaps = Math.max(0, renderedHeights.length - 1) * listMetrics.gap;
    const totalGaps =
      renderedGaps +
      (win.topSpacer > 0 ? listMetrics.gap : 0) +
      (win.bottomSpacer > 0 ? listMetrics.gap : 0);
    const windowHeight =
      listMetrics.paddingTop +
      win.topSpacer +
      win.bottomSpacer +
      renderedHeight +
      totalGaps +
      listMetrics.paddingBottom;
    expect(windowHeight).toBe(fullHeight);
  });

  it("最下部にスクロールすると末尾まで描画する", () => {
    const heights = [120, 120, 120, 120, 120];
    const offsets = buildListOffsets(heights, listMetrics.gap);
    const fullHeight =
      listMetrics.paddingTop +
      (offsets[heights.length]! - listMetrics.gap) +
      listMetrics.paddingBottom;
    const scrollTop = fullHeight - 200;

    const win = computeListWindow(
      heights.length,
      offsets,
      listMetrics,
      scrollTop,
      200,
      0,
    );
    expect(win.endIndex).toBe(heights.length);
    expect(win.bottomSpacer).toBe(0);
    expect(win.topSpacer).toBeGreaterThan(0);
  });

  it("0 件なら空の範囲を返す", () => {
    expect(
      computeListWindow(0, [0], listMetrics, 0, 800),
    ).toEqual({
      startIndex: 0,
      endIndex: 0,
      topSpacer: 0,
      bottomSpacer: 0,
    });
  });

  it("高さがバラバラでも任意のスクロール位置で合計高さが保たれる", () => {
    const heights = Array.from({ length: 60 }, (_, index) =>
      index % 5 === 0 ? 170 : 120,
    );
    const offsets = buildListOffsets(heights, listMetrics.gap);
    const fullHeight =
      listMetrics.paddingTop +
      (offsets[heights.length]! - listMetrics.gap) +
      listMetrics.paddingBottom;

    for (let scrollTop = 0; scrollTop <= fullHeight; scrollTop += 333) {
      const win = computeListWindow(
        heights.length,
        offsets,
        listMetrics,
        scrollTop,
        500,
        400,
      );
      expect(win.startIndex).toBeGreaterThanOrEqual(0);
      expect(win.endIndex).toBeLessThanOrEqual(heights.length);
      expect(win.endIndex).toBeGreaterThan(win.startIndex);

      const renderedHeight = heights
        .slice(win.startIndex, win.endIndex)
        .reduce((sum, height) => sum + height, 0);
      const renderedCount = win.endIndex - win.startIndex;
      const gaps =
        Math.max(0, renderedCount - 1) * listMetrics.gap +
        (win.topSpacer > 0 ? listMetrics.gap : 0) +
        (win.bottomSpacer > 0 ? listMetrics.gap : 0);
      expect(
        listMetrics.paddingTop +
          win.topSpacer +
          win.bottomSpacer +
          renderedHeight +
          gaps +
          listMetrics.paddingBottom,
      ).toBe(fullHeight);
    }
  });
});
