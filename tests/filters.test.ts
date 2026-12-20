import { describe, expect, it } from "vitest";
import {
  codecOptions,
  filterVideoFacets,
  filterVideos,
  resolutionOptions,
  sortVideos,
} from "../src/renderer/src/lib/filters";
import type { FilterState, Video } from "../src/renderer/src/types";

function video(id: number, tags: string[], rating: number): Video {
  return {
    id,
    path: `/videos/${id}.mp4`,
    title: `Video ${id}`,
    filename: `${id}.mp4`,
    duration: 60,
    size: 1,
    width: 1920,
    height: 1080,
    addedAt: "2026-01-01T00:00:00.000Z",
    tags,
    rating,
  };
}

function state(overrides: Partial<FilterState> = {}): FilterState {
  return {
    rating: 0,
    tags: [],
    directories: [],
    resolutions: [],
    codecs: [],
    tagMatchMode: "OR",
    unratedOnly: false,
    untaggedOnly: false,
    internalPlaybackUnavailableOnly: false,
    ...overrides,
  };
}

describe("video filters", () => {
  const videos = [video(1, ["A", "B"], 0), video(2, ["A"], 3), video(3, [], 0)];

  it("supports OR and AND tag matching", () => {
    expect(filterVideos(videos, state({ tags: ["A", "B"], tagMatchMode: "OR" }), 0, "").map((item) => item.id)).toEqual([1, 2]);
    expect(filterVideos(videos, state({ tags: ["A", "B"], tagMatchMode: "AND" }), 0, "").map((item) => item.id)).toEqual([1]);
  });

  it("can select unrated and untagged videos independently", () => {
    expect(filterVideos(videos, state({ unratedOnly: true }), 0, "").map((item) => item.id)).toEqual([1, 3]);
    expect(filterVideos(videos, state({ untaggedOnly: true }), 0, "").map((item) => item.id)).toEqual([3]);
    expect(filterVideos(videos, state({ unratedOnly: true, untaggedOnly: true }), 0, "").map((item) => item.id)).toEqual([3]);
  });

  it("can filter videos unavailable in the internal player", () => {
    const withPlaybackStatus = [
      { ...videos[0]!, internalPlayable: true },
      { ...videos[1]!, internalPlayable: false },
      { ...videos[2]!, internalPlayable: false },
    ];
    expect(
      filterVideos(
        withPlaybackStatus,
        state({ internalPlaybackUnavailableOnly: true }),
        0,
        "",
      ).map((item) => item.id),
    ).toEqual([2, 3]);
  });

  it("filters by directory and search query", () => {
    const directed = [
      { ...video(1, [], 0), path: "/a/one.mp4", title: "Alpha Movie" },
      { ...video(2, [], 0), path: "/b/two.mp4", title: "Beta Movie" },
      { ...video(3, [], 0), path: "/a/three.mp4", title: "Gamma" },
    ];
    expect(
      filterVideos(
        directed,
        state({ directories: ["/a"] }),
        2,
        "",
      ).map((item) => item.id),
    ).toEqual([1, 3]);
    // ディレクトリ未選択時は利用可能ディレクトリがある限り何も表示しない
    expect(filterVideos(directed, state({ directories: [] }), 2, "")).toEqual([]);
    expect(
      filterVideos(directed, state({ directories: ["/a", "/b"] }), 2, "beta").map(
        (item) => item.id,
      ),
    ).toEqual([2]);
    expect(
      filterVideos(directed, state({ directories: ["/a", "/b"] }), 2, "gamma").map(
        (item) => item.id,
      ),
    ).toEqual([3]);
  });

  it("filters by rating, resolution and codec", () => {
    const detailed: Video[] = [
      { ...video(1, [], 5), width: 3840, height: 2160, codec: "hevc" },
      { ...video(2, [], 3), width: 1920, height: 1080, codec: "h264" },
      { ...video(3, [], 0), width: 640, height: 360, codec: "" },
    ];
    expect(
      filterVideos(detailed, state({ rating: 3 }), 0, "").map((item) => item.id),
    ).toEqual([1, 2]);
    expect(
      filterVideos(detailed, state({ resolutions: ["4K"] }), 0, "").map(
        (item) => item.id,
      ),
    ).toEqual([1]);
    expect(
      filterVideos(detailed, state({ codecs: ["h264"] }), 0, "").map(
        (item) => item.id,
      ),
    ).toEqual([2]);
  });
});

describe("facets and sorting", () => {
  const videos = [
    { ...video(1, ["A"], 2), title: "Bravo", codec: "h264", width: 1280, height: 720 },
    { ...video(2, ["A", "B"], 5), title: "Alpha", codec: "hevc", width: 3840, height: 2160 },
    { ...video(3, [], 0), title: "Charlie", codec: "h264", width: 640, height: 360 },
  ];

  it("builds visible list and per-axis facets in one pass", () => {
    const facets = filterVideoFacets(videos, state({ rating: 2 }), 0, "");
    expect(facets.visible.map((item) => item.id)).toEqual([1, 2]);
    expect(facets.resolutions.map((item) => item.id)).toEqual([1, 2]);
    expect(facets.codecs.map((item) => item.id)).toEqual([1, 2]);
    // タグ軸はタグフィルタ以外の条件を反映する
    expect(facets.tags.map((item) => item.id)).toEqual([1, 2]);
  });

  it("returns sorted resolution and codec options with counts", () => {
    expect(resolutionOptions(videos)).toEqual([
      { label: "4K", count: 1 },
      { label: "720p", count: 1 },
      { label: "SD", count: 1 },
    ]);
    expect(codecOptions(videos)).toEqual([
      { label: "h264", count: 2 },
      { label: "hevc", count: 1 },
    ]);
  });

  it("sorts by field and order including null values", () => {
    const items = [
      { ...video(1, [], 0), duration: 120 },
      { ...video(2, [], 2), duration: 60 },
      { ...video(3, [], 0), duration: 300 },
    ];
    expect(
      sortVideos(items, { field: "duration", order: "DESC" }).map((item) => item.id),
    ).toEqual([3, 1, 2]);
    expect(
      sortVideos(items, { field: "duration", order: "ASC" }).map((item) => item.id),
    ).toEqual([2, 1, 3]);
    expect(
      sortVideos(items, { field: "rating", order: "DESC" }).map((item) => item.id),
    ).toEqual([2, 1, 3]);
  });
});
