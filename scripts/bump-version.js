const { spawnSync } = require("child_process");
const { resolveLatestReleaseVersion } = require("./resolve-version");
const { syncVersion } = require("./sync-version");

const increment = process.argv[2];
const increments = {
  major: (version) => `${Number(version[0]) + 1}.0.0`,
  minor: (version) => `${version[0]}.${Number(version[1]) + 1}.0`,
  patch: (version) => `${version[0]}.${version[1]}.${Number(version[2]) + 1}`,
};

if (!increments[increment]) {
  console.error("Usage: node scripts/bump-version.js <major|minor|patch>");
  process.exit(1);
}

const currentVersion = resolveLatestReleaseVersion().split("-")[0].split(".");
const nextVersion = increments[increment](currentVersion);

// package.json / tauri.conf.json / Cargo.toml を同期し、まとめて1コミット+タグにする
syncVersion(nextVersion);

function runGit(args) {
  const result = spawnSync("git", args, { stdio: "inherit" });
  if (result.error) {
    console.error(result.error.message);
    process.exit(1);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
}

runGit(["add", "package.json", "src-tauri/tauri.conf.json", "src-tauri/Cargo.toml"]);
runGit(["commit", "-m", `Bump version to ${nextVersion}`]);
runGit(["tag", `v${nextVersion}`]);
console.log(`Bumped version to ${nextVersion} (tag v${nextVersion})`);
