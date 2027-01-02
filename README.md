# WoA Toolbox

Qualcomm Windows on ARM 端末を診断・修復・復旧するデスクトップアプリです。Windows ではネイティブ WinUI 3 (.NET 10 / Windows App SDK 1.8) フロントエンド + Rust コア（`woa-core` / `woa-bridge`）で動作し、Linux では `egui`（`woa-gui`）フロントエンドを利用できます。設計と安全モデルは [DESIGN.md](DESIGN.md) を参照してください。

## 対応デバイス（デバイスプロファイル制）

組み込みプロファイル（`crates/woa-core/profiles/*.json`）に加え、`%APPDATA%\woa-toolbox\profiles\*.json` に JSON を配置することで任意の WoA 端末を追加・上書きできます。

| プロファイル ID | 対象モデル | 備考 |
|---|---|---|
| `spacewar-8-128` (`spacewar`) | Nothing Phone (1) — RAM 8GB / UFS 128GB 専用 | 検証済みフル対応（Windows 11 22H2 & 26H2・Doctor 54 項目・v38 UEFI・UFS 3 層保護・Epinephrine・OSS ドライバー群） |
| `spacewar-8-256` | Nothing Phone (1) — RAM 8GB / UFS 256GB | 256GB UFS バリアント用プロファイル |
| `spacewar-12-256` | Nothing Phone (1) — RAM 12GB / UFS 256GB | 12GB RAM / 256GB UFS バリアント用プロファイル |
| `vili` | Xiaomi 11T Pro (SM8350) | 汎用 WoA 診断・Akatsuki Epinephrine (`AKAT8350`)・OSS QUPv3・UEFI/GPT 管理 |
| `generic-qcom-woa` | 汎用 Qualcomm WoA | 未知の Snapdragon WoA 端末向けフォールバック |

Recovery 接続時は LUN 0 のディスク容量とセクタサイズを、オンライン診断時は利用可能 RAM を照合し、容量バリアントの取り違えを警告します。カスタムプロファイルの作成方法は [docs/PROFILES.md](docs/PROFILES.md) を参照してください。

## できること

| 画面 | 内容 |
|---|---|
| ホーム | 端末の検出とモード判定、再起動、リカバリの Mass Storage 有効化 |
| ドクター | Windows（22H2 / 26H2）の 54 項目診断・修復（Wdog/UFS 保護、電源安全設定、ADSP/CDSP、WLAN、QUPv3、指紋、OSS ドライバー 16 種）、Wi-Fi・レジストリ構成の保存と復元 |
| GPU ドライバー | Akatsuki Epinephrine の状態、WDDM モード、`umd.cfg`、WARP 緊急フォールバック、ログ |
| UEFI | イメージ管理、GitHub Actions からの取得（`uefi-spacewar-RELEASE` 優先・v38 ベースライン判定）、RAM 起動 |
| パーティション | GPT の検証、バックアップと復元、LineageOS 復旧、Windows のインストール |
| ログと設定 | 実行コマンドと結果の記録・書き出し、接続とプロファイルの設定 |

変更をともなう操作は、必ず「計画 → 内容の確認 → 実行」の順に進みます。

## ビルド

### Windows（WinUI 3 + Rust コア・推奨）

Rust 1.92 以降と .NET 10 SDK が必要です。

```powershell
cargo build -p woa-bridge --release
dotnet build winui\WoaToolbox.WinUI\WoaToolbox.WinUI.csproj -c Release -r win-x64
# ARM64 実機向け
dotnet build winui\WoaToolbox.WinUI\WoaToolbox.WinUI.csproj -c Release -r win-arm64
```

### Rust ワークスペース（ブリッジ・MCP・egui 版）

```sh
cargo build --workspace --release
```

`target/release/` に次の 3 つが生成されます（Linux では拡張子なし）。

- `woa-toolbox-bridge.exe` — WinUI 3 用 JSON-RPC 2.0 バックエンド
- `woa-toolbox-gui.exe` — クロスプラットフォーム / Linux 用 egui デスクトップアプリ
- `woa-toolbox-mcp.exe` — MCP サーバー（読み取り・計画作成のみ）

## 使う前に

- `adb` と `fastboot` を `PATH` に置くか、「ログと設定」で場所を指定します。
- オフラインの診断と修復には管理者権限が必要です。不足時は画面のボタンから管理者として再起動できます。
- WinRM 用の資格情報は PowerShell の `Get-Credential | Export-Clixml phone_cred.xml` で作成します。アプリが保存するのはファイルパスのみです。
- UEFI のダウンロードには GitHub トークン（Actions 読み取り権限）が必要です。トークンは保存しません。毎回の入力を省く場合は環境変数 `WOA_GITHUB_TOKEN` に設定します。
- Linux では Noto Sans CJK などの日本語フォントを導入してください。別フォントを使う場合は環境変数 `WOA_TOOLBOX_FONT` にファイルを指定します。
- Linux で利用できるのは adb、fastboot、UEFI の機能です。Windows の診断と修復には Windows PC が必要です。

データの保存先は Windows では `%APPDATA%\woa-toolbox`、Linux では `~/.local/share/woa-toolbox` です。環境変数 `WOA_TOOLBOX_DATA` で変更できます。

## 端末なしで試す

```powershell
# WinUI 3 版デモモード（全画面スクリーンショット出力は --screenshot <フォルダ>）
.\winui\WoaToolbox.WinUI\bin\Release\net10.0-windows10.0.22621.0\win-x64\WoaToolbox.exe --demo

# egui 版デモモード
cargo run -p woa-gui -- --demo
```

模擬の端末で動作し、外部コマンドも通信も使いません。`--screenshot <フォルダ>` を付けると全画面の画像を保存して終了します。

## MCP サーバー

標準入出力の JSON-RPC 2.0 で動作します。設定例：

```json
{
  "mcpServers": {
    "woa-toolbox": { "command": "C:\\path\\to\\woa-toolbox-mcp.exe" }
  }
}
```

| ツール | 内容 |
|---|---|
| `list_profiles` | 組み込み＋カスタムのデバイスプロファイル一覧 |
| `list_devices` / `get_device_status` | 端末の一覧と状態 |
| `get_gpt_layout` | GPT の内容と CRC の検証結果 |
| `run_doctor` | ドクターの診断（`profile` 指定可） |
| `get_epinephrine_status` | GPU ドライバーの状態とログ（`profile` 指定可） |
| `list_uefi_images` | UEFI ライブラリの一覧 |
| `plan_repair` / `plan_fastboot_boot` / `plan_backup` | 操作計画の作成 |
| `get_operation_log` | 最新セッションのログ |

このサーバーには計画を実行する機能がありません。実行できるのは画面で内容を確認したときだけです。

## テスト

```powershell
# Rust ワークスペース（woa-core / woa-bridge / woa-gui / woa-mcp）
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# WinUI 3 コア・ブリッジ往復・DesignMetrics コントラストテスト
dotnet test winui\WoaToolbox.Core.Tests\WoaToolbox.Core.Tests.csproj
```

テストは模擬の端末のみを使い、`adb` と `fastboot` は呼びません。Windows では埋め込みの PowerShell スクリプトも `HKCU\Software` の使い捨てキーに対して実際に実行します。

## 以前の版

Flutter 版（1.x）はタグ `archive/flutter-v1` にあります。1.x で作成したパーティションバックアップはこの版でも読み込めます。
