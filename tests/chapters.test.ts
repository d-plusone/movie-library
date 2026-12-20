import { describe, expect, it } from "vitest";
import { parseChapters } from "../src/renderer/src/lib/chapters";

describe("parseChapters", () => {
  it("returns an empty array for non-array input", () => {
    expect(parseChapters(undefined)).toEqual([]);
    expect(parseChapters(null as never)).toEqual([]);
    expect(parseChapters("invalid" as never)).toEqual([]);
  });

  it("filters out invalid entries while keeping valid chapters", () => {
    const raw = [
      { path: "/thumb/1.jpg", timestamp: 0 },
      { path: "/thumb/2.jpg", timestamp: "bad" },
      { path: 123, timestamp: 10 },
      null,
      { path: "/thumb/3.jpg", timestamp: 20 },
    ];
    expect(parseChapters(raw as never)).toEqual([
      { path: "/thumb/1.jpg", timestamp: 0 },
      { path: "/thumb/3.jpg", timestamp: 20 },
    ]);
  });
});
