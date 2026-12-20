# Movie Library

Mac/Windows 対応の Tauri（Rust）製動画管理アプリケーション。React による直感的な UI で動画ファイルの整理、サムネイル表示、評価管理、内蔵プレーヤーでの再生などができます。

> 旧 Electron 版からの移行にあたり、既存の SQLite データベース（`movie-library.db`）はそのまま引き継げます。データ保存先も Electron 版と同じフォルダ（`movie-library`）を使うため、再スキャンなしでライブラリがそのまま使えます。

## 🎬 機能

### 基本機能

- 📁 **フォルダ監視**: 指定したフォルダ内の動画ファイルを自動スキャン（サブディレクトリも含む）
- 🖼️ **自動サムネイル生成**: FFmpeg を使用した高品質なサムネイル自動生成
  - ディレクトリ追加時の自動スキャン → サムネイル生成
  - 再スキャン完了時の自動サムネイル生成
- 🔍 **検索・フィルタ**: タイトル、タグ、評価、フォルダによる動画検索
- ⭐ **評価システム**: 5 段階評価とタグ付け機能
- 🎯 **詳細管理**: タイトル、説明、タグの編集
- 📅 **柔軟なソート**: ファイル名、タイトル、作成日、追加日、評価など
- 🎞️ **内蔵プレーヤー**: 視聴進捗の記録と「続きから再生」、キーボード操作（シーク/コマ送り/音量）、スクリーンショット保存、現在フレームからのサムネイル設定
- ↗️ **外部プレーヤー連携**: お好みのプレーヤーで開く + 内蔵プレーヤーで再生できないファイル時の自動フォールバック
- 🧐 **拡張子チェック**: 拡張子と中身が一致しない / 内蔵プレーヤーで再生できないコンテナ（MPEG-TS など）を検出し、**無劣化リマックス**で MP4 へ一括変換
- 🔍 **重複動画検出**: 部分ハッシュ照合による重複グループ表示とゴミ箱削除
- 🏷️ **一括タグ操作**: 表示中動画へのクイック付与・マトリクス UI による一括編集
- 🎬 **プレイリスト再生**: 選択した動画を並べ替えてそのまま再生
- ⌘ **コマンドパレット**: `Cmd/Ctrl+K` で操作を検索して実行

### UI/UX 機能

- 🎭 **ダークテーマ対応**: システム設定に従った自動切り替え
- 📱 **レスポンシブレイアウト**: グリッド/リスト表示の切り替え
- ⌨️ **キーボードナビゲーション**: 矢印キーによる直感的な操作
- 🔄 **サムネイル再生成**: ランダム位置でのメインサムネイル更新
- 📢 **統合通知システム**: 操作結果のリアルタイム表示とプログレス管理
- 🗂️ **ディレクトリフィルタ**: サブフォルダ含む柔軟なフォルダ絞り込み

### 技術仕様

- **プラットフォーム**: macOS (Apple Silicon), Windows 10/11 (x64)
- **フレームワーク**: Tauri 2（Rust バックエンド）+ WebView
- **UI**: React 19 + TypeScript（strict・`any`/`unknown` 禁止）+ TanStack Query
- **ビルド**: Tauri CLI（`pnpm tauri build`）。フロントは Vite、バックエンドは Cargo
- **データベース**: SQLite（rusqlite、既存 DB と互換）
- **動画処理**: FFmpeg / FFprobe（バンドル済み。`scripts/prepare-tauri-binaries.mjs` が配置）
- **テスト**: Vitest（TS）+ `cargo test`（Rust）
- **内蔵プレーヤーの注意**: Tauri では macOS が WKWebView、Windows が WebView2 のため、Electron/Chromium と比べてコーデック対応が異なります（特に macOS では WebM/VP9 等が再生できない場合があります。その場合は外部プレーヤー連携または MP4 変換をご利用ください）
- **サポート形式**: MP4, MOV, MKV, WebM など（再生は WebView 対応形式に依存。MPEG-TS 等は拡張子チェックから変換可能）

### パフォーマンス最適化

- **FFmpeg リソース制御**: サムネイル生成は FFmpeg 同時実行数を Windows 2 本、その他 4 本に制限（Windows は 2 スレッドも指定）
- **スマートサムネイル生成**: バッチ処理で大量の動画もスムーズに処理
- **プラットフォーム別ビルド**: macOS 版は macOS 上、Windows 版は Windows 上でビルド（GitHub Actions で両方を自動生成）

## 🛡️ 開発規約・コーディング規約

### TypeScript 型安全性

このプロジェクトでは**厳格な型安全性**を重視しています：

- ❌ **`any` 型の使用禁止**: コードの型安全性を保つため、`any` 型の使用は禁止されています
- ❌ **`unknown` 型の使用禁止**: 同様に `unknown` 型も使用せず、適切な型定義を行ってください
- ✅ **適切な型定義**: `src/types/types.ts` にて一元的に型を管理し、インターフェースを活用してください
- ✅ **型インポート**: `import type` を使用して型のみのインポートを明示してください

```typescript
// ❌ 悪い例
function processData(data: any): any {
  return data.someProperty;
}

// ✅ 良い例
import type { Video, VideoUpdateData } from "../types/types";

function processVideo(video: Video): VideoUpdateData {
  return {
    title: video.title,
    rating: video.rating,
  };
}
```

### ESLint 設定

- 未使用の変数・インポート・関数の警告が有効になっています
- 型安全性を確保するためのルールが設定されています
- コミット前には必ず `pnpm lint` でチェックしてください

### AI 開発者への注意

AI による開発支援を受ける際は、以下の点にご注意ください：

- `any` や `unknown` 型を提案された場合は、適切な型定義への置き換えを要求してください
- 型定義は `src/types/types.ts` で一元管理されているため、まずこちらを確認してください
- 新しい型が必要な場合は、既存の命名規則に従って追加してください

## 📦 インストール

### リリース版 (推奨)

1. [Releases](https://github.com/d-plusone/movie-library/releases) から最新版をダウンロード
2. お使いのプラットフォーム用のファイルを選択:
   - **macOS**: `Movie Library_x.x.x_aarch64.dmg`
   - **Windows**: `Movie Library_x.x.x_x64-setup.exe`

### ⚠️ macOS で「壊れている」と表示される場合

このアプリは Apple Developer 証明書による署名・公証 (notarization) を行っていないため、macOS がインターネットからのダウンロードをブロックすることがあります。

**解決方法**: アプリをインストール後、ターミナルで以下のコマンドを実行してください。

```bash
xattr -rd com.apple.quarantine "/Applications/Movie Library.app"
```

その後、通常通りアプリを起動できます。

### 開発版

```bash
# リポジトリをクローン
git clone https://github.com/d-plusone/movie-library.git
cd movie-library

# 依存関係をインストール（パッケージマネージャは pnpm）
pnpm install

# アプリを起動（Tauri 開発モード）
pnpm dev
```

## 🚀 使い方

### 初期設定

1. アプリを起動
2. 「フォルダを追加」ボタンをクリック
3. 動画ファイルが保存されているフォルダを選択
4. 自動的にスキャンとサムネイル生成が開始されます
   - サブフォルダも自動的にスキャンされます
   - スキャン完了後、自動でサムネイル生成が実行されます

### 基本操作

- **グリッド/リスト表示切り替え**: 右上のビューボタン
- **検索**: 右上の検索バーに入力
- **評価フィルタ**: 左サイドバーの星ボタン
- **フォルダフィルタ**: 左サイドバーのフォルダリスト（サブフォルダ含む）
- **ソート**: 左サイドバーのソート選択（デフォルト: 作成日の新しい順）
- **詳細表示**: 動画をクリック
- **再生**: Enter キーまたは「再生」ボタン

### 自動化機能

- **フォルダ追加時**: スキャン → サムネイル生成を自動実行
- **再スキャン実行時**: 全動画再スキャン → サムネイル生成を自動実行
- **プログレス表示**: 長時間の処理は統合プログレスバーで進捗表示

### キーボードショートカット

- `↑↓←→`: 動画選択 (グリッド: 2 次元, リスト: 1 次元)
- `Enter`: 選択した動画を再生
- `Space`: 選択した動画の詳細を開く
- `Esc`: モーダル / 詳細パネルなどを優先順に閉じる
- `Cmd/Ctrl+K`: コマンドパレット
- `Cmd/Ctrl+O`: フォルダを追加
- `Cmd/Ctrl+,`: 設定を開く

## 🛠️ 開発

### 必要環境

- Node.js 22.12+（`.nvmrc` 参照）
- pnpm 11+
- Rust stable toolchain（`rustup` でインストール。[Tauri の前提条件](https://v2.tauri.app/start/prerequisites/) も参照）
- FFmpeg / FFprobe（ビルド時にスクリプトが自動配置。開発時は PATH 上のものでも可）

### セットアップ

```bash
# 依存関係をインストール
pnpm install

# 開発モード（Vite + Tauri。renderer はホットリロード、Rust 側は自動再コンパイル）
pnpm dev

# フロントエンドのみビルド（dist-renderer/ へ出力）
pnpm build:renderer

# 型チェック（単一 tsconfig で renderer / tests をカバー）
pnpm type-check

# ユニットテスト（Node/jsdom。純粋ロジック〜Context・コンポーネント・App統合まで）
pnpm test                                     # 1回実行（TypeScript / Vitest）
pnpm test:watch                               # ファイル変更を監視して自動再実行
cargo test --manifest-path src-tauri/Cargo.toml   # Rust

# パッケージビルド（ffmpeg/ffprobe の配置とフロントビルドを自動実行）
pnpm build:mac    # macOS用（macOS 上で実行）
pnpm build:win    # Windows用（Windows 上で実行）
```

### Windows ビルド

Tauri では macOS から Windows 向けインストーラーを作るクロスビルドはできません。
Windows 版は Windows マシン（または GitHub Actions の windows-latest）上でビルドしてください。

```bash
# Windows 上で依存関係をインストール（ffmpeg.exe を取得）
pnpm install --frozen-lockfile

# Windowsビルドを実行（prepare スクリプトが ffmpeg.exe / ffprobe.exe を配置する）
pnpm build:win
```

バイナリの配置は `scripts/prepare-tauri-binaries.mjs` が行い、不足している場合は
取得方法を案内して中断します（`pnpm tauri build` の beforeBuildCommand から自動実行）。

### プロジェクト構造

```
movie-library/
├── src/
│   ├── renderer/          # フロントエンド (React 19 + TypeScript)
│   │   ├── index.html     # エントリ HTML
│   │   ├── styles.css     # スタイルシート
│   │   └── src/
│   │       ├── main.tsx   # React エントリ（Tauri API の注入もここで行う）
│   │       ├── App.tsx    # レイアウト・キーボード操作・起動時処理
│   │       ├── api/       # Tauri invoke/listen への接続層と操作フロー
│   │       ├── state/     # コンテキスト（テーマ/通知/進捗/フィルタ/UI）
│   │       ├── components/# UI コンポーネント群
│   │   └── lib/           # フォーマット・フィルタ・フック等のユーティリティ
│   └── types/             # 型契約（backend-api.ts = IPC の真実源, types.ts）
├── src-tauri/             # Rust バックエンド (Tauri 2)
│   ├── src/
│   │   ├── lib.rs         # ウィンドウ/メニュー/プロトコル登録と起動処理
│   │   ├── commands.rs    # Tauri コマンド（旧 IPC ハンドラ）
│   │   ├── db.rs          # SQLite データ層（rusqlite、既存 DB 互換）
│   │   ├── scanner.rs     # 動画スキャン
│   │   ├── thumbnail.rs   # サムネイル生成
│   │   ├── duplicates.rs  # 重複検出・削除
│   │   ├── remux.rs       # MP4 リマックス/高品質変換
│   │   ├── watcher.rs     # フォルダ監視・NAS 再接続
│   │   ├── ffmpeg.rs      # ffmpeg/ffprobe の解決とプロセス実行
│   │   ├── local_file.rs  # local-file:// プロトコル（動画・画像配信）
│   │   └── container.rs / playback.rs / media_parsers.rs / network_mount.rs
│   ├── capabilities/      # Tauri パーミッション定義
│   ├── resources/         # ffmpeg/ffprobe のステージング先（ビルド時に配置）
│   └── tauri.conf.json    # Tauri 設定
├── tests/                 # Vitest テスト（純粋ロジック / Context / コンポーネント / App統合）
├── scripts/               # prepare-tauri-binaries / バージョン管理スクリプト
├── vite.config.ts         # Vite 設定（root は src/renderer）
└── .github/workflows/     # CI/CDワークフロー
```

## 🔄 リリース

GitHub での自動リリースが設定されています:

```bash
# バージョンアップ（package.json / tauri.conf.json / Cargo.toml を同期し、コミット+タグを作成）
pnpm run version:patch   # minor / major も同様

# タグをプッシュ（自動ビルド開始）
git push origin --tags
```

詳細は [RELEASE.md](RELEASE.md) を参照してください。

## 🐛 トラブルシューティング

### Windows で CPU 使用率が高い

アプリには以下の最適化が組み込まれています:

- FFmpeg プロセス: 同時 2 本に制限（Windows）
- FFmpeg スレッド: 2 スレッドに制限（Windows）
- macOS / Linux: FFmpeg 同時実行数は 4 本

それでも重い場合:

- 大量の動画を一度にスキャンしない
- フォルダを分けて追加する
- サムネイル生成中は他のアプリを閉じる

### Windows でサムネイル生成が失敗する

ffmpeg バイナリの問題の可能性があります:

- アプリを再インストール
- ウイルス対策ソフトが ffmpeg をブロックしていないか確認
- インストール先パスに特殊文字が含まれていないか確認

### Windows で再インストール後にデータが消える

アプリ名が一貫して`movie-library`に設定されているため、通常はデータが保持されます:

- データ保存先: `C:\Users\<ユーザー名>\AppData\Roaming\movie-library\`
- データベース: `movie-library.db`
- サムネイル: `thumbnails/` フォルダ

アンインストール時も AppData（上記フォルダ）には触れないため、データは削除されません

### MOV ファイルが表示されない

- アプリを再起動してディレクトリを再スキャン
- サブフォルダ内の MOV ファイルは自動的に検出されます

### サブフォルダの動画が表示されない

- フォルダフィルタで親フォルダが選択されているか確認
- ディレクトリフィルタを「全て選択」に設定してみる

### 自動サムネイル生成が動作しない

- 設定画面で「全ての動画を再スキャン」を実行
- プログレス表示で処理状況を確認

### アーキテクチャエラー (ARM64/Intel)

```bash
# エラー例: mach-o file, but is an incompatible architecture
# 解決方法: 依存関係を完全に再インストール
rm -rf node_modules
pnpm install
```

### TypeScript コンパイルエラー

```bash
# 型エラーの確認（単一 tsconfig で renderer / tests をカバー）
pnpm type-check
```

### ビルドエラー

```bash
# 依存関係の再インストール
rm -rf node_modules
pnpm install
```

- Rust 側のビルド成果物が壊れている場合: `cargo clean --manifest-path src-tauri/Cargo.toml`
- ffmpeg / ffprobe が見つからない場合: `pnpm prepare:binaries`（配置スクリプトを再実行）

### サムネイル生成エラー

- FFmpeg が正しくインストールされているか確認
- 動画ファイルの形式がサポートされているか確認
- ファイルパスに特殊文字が含まれていないか確認

### データベースエラー

データの保存先（`movie-library.db` の場所）:

- macOS: `~/Library/Application Support/movie-library/`
- Windows: `C:\Users\<ユーザー名>\AppData\Roaming\movie-library\`
- 開発時（`pnpm dev`）: プロジェクト直下

- アプリを完全に終了して再起動
- `movie-library.db` ファイルを削除（データは失われます）
- 旧形式の日付などが残っている場合: アプリ起動時に自動で正規化されます（Rust 側の `db.rs` が移行を兼ねます）

### Windows アンインストールの問題

Tauri の NSIS インストーラーでアンインストールする場合は「アプリと機能」から
Movie Library を選択してください。アンインストールでアプリ本体（Program Files 側）は
削除されますが、データ（`%APPDATA%\movie-library`）は削除されず残ります。
完全に消したい場合は、エクスプローラーで上記フォルダを手動で削除してください。

## 📄 ライセンス

MIT License - 詳細は [LICENSE](LICENSE) ファイルを参照してください。

## 🤝 貢献

1. このリポジトリをフォーク
2. フィーチャーブランチを作成 (`git checkout -b feature/amazing-feature`)
3. 変更をコミット (`git commit -m 'Add amazing feature'`)
4. ブランチにプッシュ (`git push origin feature/amazing-feature`)
5. プルリクエストを作成

## 📞 サポート

- 🐛 バグレポート: [Issues](https://github.com/d-plusone/movie-library/issues)
- 💡 機能要望: [Issues](https://github.com/d-plusone/movie-library/issues)
- 📖 ドキュメント: [Wiki](https://github.com/d-plusone/movie-library/wiki)

---

**Movie Library** - 動画管理をもっとシンプルに、もっと楽しく。
