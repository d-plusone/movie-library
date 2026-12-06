#!/usr/bin/env node
/**
 * Tauri バンドル用の ffmpeg / ffprobe を src-tauri/resources/ffmpeg-bin/<host>/ へ配置する。
 *
 * - strict（既定）: ソースが見つからなければエラーで終了する（`pnpm tauri build` 用）
 * - --soft: ソースが無ければ警告だけ出して終了し、glob が空にならないよう
 *   プレースホルダを置く（`pnpm tauri dev` 用。実行時は PATH 等へフォールバックする）
 *
 * ソース探索順:
 *   ffmpeg:  環境変数 FFMPEG_BIN_PATH → node_modules/@ffmpeg-installer/<host>/ → PATH
 *   ffprobe: 環境変数 FFPROBE_BIN_PATH → ffprobe-bin/（既存の準備物） →
 *            node_modules/ffprobe-static/ → PATH
 */
import { copyFileSync, existsSync, mkdirSync, chmodSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const soft = process.argv.includes("--soft");

export function hostBinDir(platform = process.platform, arch = process.arch) {
  if (platform === "darwin") return arch === "arm64" ? "darwin-arm64" : "darwin-x64";
  if (platform === "win32") return "win32-x64";
  if (platform === "linux") return arch === "arm64" ? "linux-arm64" : "linux-x64";
  return `${platform}-${arch}`;
}

function staticProbePath() {
  const { platform, arch } = process;
  let os;
  let cpu;
  if (platform === "darwin") {
    os = "darwin";
    cpu = arch === "arm64" ? "arm64" : "x64";
  } else if (platform === "win32") {
    os = "win32";
    cpu = "x64";
  } else {
    os = "linux";
    cpu = arch === "arm64" ? "arm64" : "x64";
  }
  return join(root, "node_modules", "ffprobe-static", "bin", os, cpu, platform === "win32" ? "ffprobe.exe" : "ffprobe");
}

function which(command) {
  try {
    const out = execFileSync(process.platform === "win32" ? "where" : "which", [command], {
      encoding: "utf8",
    });
    const first = out.trim().split(/\r?\n/)[0];
    return first && existsSync(first) ? first : null;
  } catch {
    return null;
  }
}

const hostDir = hostBinDir();
const exeExt = process.platform === "win32" ? ".exe" : "";
const destDir = join(root, "src-tauri", "resources", "ffmpeg-bin", hostDir);
mkdirSync(destDir, { recursive: true });

const ffmpegCandidates = [
  process.env.FFMPEG_BIN_PATH,
  join(root, "node_modules", "@ffmpeg-installer", hostDir, `ffmpeg${exeExt}`),
  which("ffmpeg"),
].filter(Boolean);

const ffprobeCandidates = [
  process.env.FFPROBE_BIN_PATH,
  join(root, "ffprobe-bin", "darwin-arm64", "ffprobe"),
  join(root, "ffprobe-bin", hostDir, `ffprobe${exeExt}`),
  staticProbePath(),
  which("ffprobe"),
].filter(Boolean);

function stage(candidates, destName, label) {
  const source = candidates.find((c) => existsSync(c));
  const dest = join(destDir, destName);
  if (!source) {
    if (soft) {
      console.warn(`[prepare-tauri-binaries] ${label} が見つかりません（dev 時はフォールバックします）`);
      writeFileSync(join(destDir, `.keep-${destName}`), "");
      return;
    }
    console.error(
      `[prepare-tauri-binaries] ${label} のソースが見つかりません。\n` +
        `  候補: ${candidates.join(", ")}\n` +
        `  'pnpm install' を実行するか、FFMPEG_BIN_PATH / FFPROBE_BIN_PATH を設定してください。`,
    );
    process.exit(1);
  }
  copyFileSync(source, dest);
  if (process.platform !== "win32") {
    try {
      chmodSync(dest, 0o755);
    } catch {
      // ignore
    }
  }
  console.log(`[prepare-tauri-binaries] ${label}: ${source} -> ${dest}`);
}

stage(ffmpegCandidates, `ffmpeg${exeExt}`, "ffmpeg");
stage(ffprobeCandidates, `ffprobe${exeExt}`, "ffprobe");
