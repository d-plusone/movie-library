# リリースガイド

## 自動リリースの流れ

バージョンの基準は Git タグです。`package.json` / `src-tauri/tauri.conf.json` /
`src-tauri/Cargo.toml` のバージョンは `pnpm run version:*`（`scripts/sync-version.js`）で
まとめて同期されます。

```bash
pnpm run version:current   # 現在のビルドバージョンを確認
pnpm run version:patch     # 次のバージョンでコミット+タグを作成してプッシュ
# minor / major も同様
```

1. **開発とテスト**

   - `main`または`develop`ブランチにプッシュするとビルドテストが実行されます
   - プルリクエストでもビルドテストが実行されます
   - 品質チェック（lint / 型チェック / Vitest / `cargo test`）が先に走り、失敗すればビルドしません

2. **リリースの作成**

   ```bash
   # バージョンを更新（コミットとタグが作成される）
   pnpm run version:patch

   # タグをプッシュ
   git push origin --tags
   ```

3. **自動ビルドとリリース**
   - タグがプッシュされると GitHub Actions が実行されます
   - タグのバージョンが `package.json` / `tauri.conf.json` / `Cargo.toml` へ同期されます
   - macOS (Apple Silicon) と Windows (x64) 向けのビルドが作成されます
   - GitHub Releases に自動的に公開されます

## 生成されるファイル

### macOS

- `Movie Library_<version>_aarch64.dmg` - インストーラー (Apple Silicon)

### Windows

- `Movie Library_<version>_x64-setup.exe` - NSIS インストーラー
- `Movie Library_<version>_x64_en-US.msi` - MSI インストーラー

## 手動ビルド

ローカルでビルドを実行する場合:

```bash
# 依存関係をインストール
pnpm install

# macOS用ビルド（macOS 上で実行）
pnpm run build:mac

# Windows用ビルド（Windows 上で実行。macOS からのクロスビルドはできません）
pnpm run build:win
```

ビルド時（`beforeBuildCommand`）に `scripts/prepare-tauri-binaries.mjs` が
ffmpeg / ffprobe を `src-tauri/resources/ffmpeg-bin/<platform-arch>/` へ配置します。
ソースは `@ffmpeg-installer/*`（optionalDependencies）と `ffprobe-static` です。

## トラブルシューティング

### ビルドエラー（バイナリが見つからない）

`prepare-tauri-binaries` が ffmpeg / ffprobe を見つけられない場合は中断します。
`pnpm install` を実行するか、`FFMPEG_BIN_PATH` / `FFPROBE_BIN_PATH` で
バイナリの場所を指定してください。

### コード署名エラー (macOS)

現行設定ではアドホック署名 (`signingIdentity: "-"`) を使うため、証明書なしで
ビルドできます（公証は行われません）。本格リリースでは Apple Developer 証明書が
必要です。

### Windows 用ビルドエラー

- Microsoft C++ Build Tools と WebView2（Windows 11 は標準搭載）が必要です
- GitHub Actions では自動的にセットアップされます
