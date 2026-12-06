const fs = require("fs");
const path = require("path");

const root = path.join(__dirname, "..");

/**
 * package.json / src-tauri/tauri.conf.json / src-tauri/Cargo.toml の
 * バージョン表記をすべて指定バージョンに揃える。
 */
function syncVersion(version) {
  const packageJsonPath = path.join(root, "package.json");
  const packageJson = JSON.parse(fs.readFileSync(packageJsonPath, "utf8"));
  packageJson.version = version;
  fs.writeFileSync(
    packageJsonPath,
    `${JSON.stringify(packageJson, null, 4)}\n`,
  );

  const tauriConfPath = path.join(root, "src-tauri", "tauri.conf.json");
  const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, "utf8"));
  tauriConf.version = version;
  fs.writeFileSync(
    tauriConfPath,
    `${JSON.stringify(tauriConf, null, 2)}\n`,
  );

  const cargoTomlPath = path.join(root, "src-tauri", "Cargo.toml");
  const cargoToml = fs.readFileSync(cargoTomlPath, "utf8");
  const updated = cargoToml.replace(
    /^(\[package\][\s\S]*?^version\s*=\s*")[^"]*(")/m,
    `$1${version}$2`,
  );
  if (updated === cargoToml) {
    throw new Error("Cargo.toml の [package] version を更新できませんでした");
  }
  fs.writeFileSync(cargoTomlPath, updated);
}

if (require.main === module) {
  const version = process.argv[2];
  if (!version) {
    console.error("Usage: node scripts/sync-version.js <version>");
    process.exit(1);
  }
  syncVersion(version);
  console.log(`Synced version to ${version}`);
}

module.exports = { syncVersion };
