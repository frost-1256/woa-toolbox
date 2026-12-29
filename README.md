# WoA Toolbox

Nothing Phone (1)（spacewar / SM7325）で動く Windows on ARM を診断・修復・復旧するデスクトップアプリです。Rust と egui で書いています。設計と安全の考え方は [DESIGN.md](DESIGN.md) を読んでください。

## できること

| 画面 | 内容 |
|---|---|
| ホーム | 端末の検出とモード判定、再起動、リカバリの Mass Storage 有効化 |
| ドクター | 端末の Windows を 31 項目で診断し、既知の問題を修復（ADSP・OSS QUPv3・指紋認証に対応）。Wi-Fi とレジストリ構成の保存と復元 |
| GPU ドライバー | Akatsuki Epinephrine の状態、WDDM モード、`umd.cfg`、WARP 緊急フォールバック、ログ |
| UEFI | イメージの管理、GitHub Actions からのダウンロード、RAM からの起動 |
| パーティション | GPT の検証、バックアップと復元、LineageOS に戻す、Windows のインストール |
| ログと設定 | 実行したコマンドと結果の記録、書き出し、接続の設定 |

変更をともなう操作は、必ず「計画 → 内容の確認 → 実行」の順に進みます。

## ビルド

Rust 1.92 以降が必要です。

```sh
cargo build --workspace --release
```

`target/release/` に次の 2 つができます（Linux では拡張子なし）。

- `woa-toolbox-gui.exe` — デスクトップアプリ
- `woa-toolbox-mcp.exe` — MCP サーバー

## 使う前に

- `adb` と `fastboot` を `PATH` に置くか、「ログと設定」で場所を指定します。
- オフラインの診断と修復には管理者の権限が必要です。足りないときは、画面のボタンで管理者として開き直せます。
- WinRM で使う資格情報は、PowerShell の `Get-Credential | Export-Clixml phone_cred.xml` で作ります。アプリが保存するのはファイルの場所だけです。
- UEFI のダウンロードには GitHub トークン（Actions の読み取り権限）が必要です。トークンは保存しません。毎回の入力を省くときは、環境変数 `WOA_GITHUB_TOKEN` に設定します。
- Linux では Noto Sans CJK などの日本語フォントを入れてください。ほかのフォントを使うときは、環境変数 `WOA_TOOLBOX_FONT` にファイルを指定します。
- Linux で使えるのは adb、fastboot、UEFI の機能です。Windows の診断と修復には Windows の PC が必要です。

データの保存先は Windows では `%APPDATA%\woa-toolbox`、Linux では `~/.local/share/woa-toolbox` です。環境変数 `WOA_TOOLBOX_DATA` で変更できます。

## 端末なしで試す

```sh
cargo run -p woa-gui -- --demo
```

模擬の端末で動きます。外部のコマンドも通信も使いません。`--screenshot <フォルダ>` を付けると、全画面の画像を保存して終了します。

## MCP サーバー

標準入出力の JSON-RPC 2.0 で動きます。設定の例です。

```json
{
  "mcpServers": {
    "woa-toolbox": { "command": "C:\\path\\to\\woa-toolbox-mcp.exe" }
  }
}
```

| ツール | 内容 |
|---|---|
| `list_devices` / `get_device_status` | 端末の一覧と状態 |
| `get_gpt_layout` | GPT の内容と CRC の検証結果 |
| `run_doctor` | ドクターの診断 |
| `get_epinephrine_status` | GPU ドライバーの状態とログ |
| `list_uefi_images` | UEFI ライブラリの一覧 |
| `plan_repair` / `plan_fastboot_boot` / `plan_backup` | 操作計画の作成 |
| `get_operation_log` | 最新セッションのログ |

このサーバーには計画を実行する機能がありません。実行できるのは、画面で内容を確認したときだけです。

## テスト

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

テストは模擬の端末だけを使い、`adb` と `fastboot` は呼びません。Windows では、埋め込みの PowerShell スクリプトも `HKCU\Software` の使い捨てキーに対して実際に動かします。

## 以前の版

Flutter 版（1.x）はタグ `archive/flutter-v1` にあります。1.x で作ったパーティションのバックアップは、この版でも読み込めます。
