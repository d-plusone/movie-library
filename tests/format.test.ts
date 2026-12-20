import { describe, expect, it } from "vitest";
import {
  basename,
  formatDate,
  formatDuration,
  formatFileSize,
  formatFps,
  getFileExtension,
  getResolutionLabel,
  parseDateTimeValue,
  pathToFileUrl,
} from "../src/renderer/src/lib/format";

describe("format utilities", () => {
  it("formats duration as HH:MM:SS", () => {
    expect(formatDuration(0)).toBe("00:00:00");
    expect(formatDuration(59.9)).toBe("00:00:59");
    expect(formatDuration(3661)).toBe("01:01:01");
    expect(formatDuration(-5)).toBe("00:00:00");
    expect(formatDuration(Number.NaN)).toBe("00:00:00");
  });

  it("formats file size including bigint and TB", () => {
    expect(formatFileSize(0)).toBe("0 Bytes");
    expect(formatFileSize(1024)).toBe("1 KB");
    expect(formatFileSize(1024 ** 3)).toBe("1 GB");
    expect(formatFileSize(BigInt(1024) ** BigInt(4))).toBe("1 TB");
  });

  it("extracts file extension in uppercase", () => {
    expect(getFileExtension("movie.mp4")).toBe("MP4");
    expect(getFileExtension("archive.tar.gz")).toBe("GZ");
    expect(getFileExtension("noext")).toBe("");
    expect(getFileExtension(".hidden")).toBe("");
    expect(getFileExtension("trailing.")).toBe("");
  });

  it("extracts basename for unix and windows paths", () => {
    expect(basename("/videos/a/b.mp4")).toBe("b.mp4");
    expect(basename("C:\\videos\\b.mp4")).toBe("b.mp4");
    expect(basename("plain.mp4")).toBe("plain.mp4");
  });

  it("parses date values safely", () => {
    expect(parseDateTimeValue(undefined)).toBe(0);
    expect(parseDateTimeValue(null)).toBe(0);
    expect(parseDateTimeValue("invalid")).toBe(0);
    expect(parseDateTimeValue("2026-01-01T00:00:00.000Z")).toBe(
      Date.parse("2026-01-01T00:00:00.000Z"),
    );
    const date = new Date("2026-01-01T00:00:00.000Z");
    expect(parseDateTimeValue(date)).toBe(date.getTime());
  });

  it("builds local-file URL for unix and windows paths and escapes query chars", () => {
    expect(pathToFileUrl("/Users/iku/a b#1?.mp4")).toBe(
      "local-file://local/Users/iku/a%20b%231%3F.mp4",
    );
    expect(pathToFileUrl("C:\\videos\\a.mp4")).toBe(
      "local-file://local/C:/videos/a.mp4",
    );
    expect(pathToFileUrl("")).toBe("");
  });

  it("returns resolution labels by long side", () => {
    expect(getResolutionLabel(3840, 2160)).toBe("4K");
    expect(getResolutionLabel(2560, 1440)).toBe("1440p");
    expect(getResolutionLabel(1920, 1080)).toBe("1080p");
    expect(getResolutionLabel(1280, 720)).toBe("720p");
    expect(getResolutionLabel(640, 360)).toBe("SD");
    expect(getResolutionLabel(0, 0)).toBeNull();
  });

  it("formats fps and dates", () => {
    expect(formatFps(0)).toBe("0");
    expect(formatFps(Number.NaN)).toBe("-");
    expect(formatFps(29.97)).toBe("29.97");
    expect(formatFps(30)).toBe("30");
    expect(formatDate("invalid")).toBe("-");
  });
});
