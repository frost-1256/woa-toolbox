# WoA Toolbox 設計書 v2.2

2027-01-02 時点の設計です。Flutter 版（v0.4 まで）の設計書は、タグ `archive/flutter-v1` にあります。

## 1. 対象と目的

Qualcomm Snapdragon 搭載の Windows on ARM 端末を対象に、診断・修復・GPU ドライバー管理・UEFI RAM 起動・GPT バックアップ/復元・Windows 展開・LineageOS 復旧を安全に行うデスクトップアプリです。

**デバイスプロファイル制**を採用しており、基準となる検証済み機種は Nothing Phone (1)（`spacewar-8-128`: RAM 8GB / UFS 128GB 専用）です。同機種の別容量バリアント（`spacewar-8-256` / `spacewar-12-256`）や Xiaomi 11T Pro（`vili`）、汎用フォールバック（`generic-qcom-woa`）、さらにユーザー配置 JSON（`%APPDATA%\woa-toolbox\profiles\*.json`）に対応します。詳細は [docs/PROFILES.md](docs/PROFILES.md) を参照してください。

汎用のフラッシュツールは目指しません。端末のファームウェアを書き換える機能は持ちません。

## 2. 構成

```text
crates/
├── woa-core     UI に依存しない本体。プロファイル・判定・計画・安全ガード・実行はすべてここにある
├── woa-bridge   WinUI 3 向けのローカル JSON-RPC 2.0 標準入出力ブリッジ（計画の承認・実行と進捗配信）
├── woa-gui      クロスプラットフォーム / Linux 向けの egui 画面
└── woa-mcp      標準入出力の MCP サーバー。読み取りと計画だけ（承認・実行コードを持たない）

winui/
├── WoaToolbox.Core        C# DTO・非同期 JSON-RPC クライアント・DesignMetrics（4px グリッド / 同心角丸 / WCAG）
├── WoaToolbox.Core.Tests  xUnit テスト（実 woa-bridge --demo 往復テスト + DesignMetrics コントラスト検証）
└── WoaToolbox.WinUI       Windows メインのネイティブ WinUI 3 (.NET 10 / Windows App SDK 1.8 / x64 + ARM64)
```

`woa-core` の主なモジュールです。

| モジュール | 役割 |
|---|---|
| `profile` | デバイスプロファイル（組み込み 5 種＋ユーザー JSON 読み込み、製品コード・LUN 0 容量・ACPI による自動判別） |
| `runner` | 外部コマンドの実行。引数は配列で渡し、シェルを通さない |
| `guard` | 実行してよいコマンドの許可リストと、共通＋プロファイル別凍結パーティション |
| `device` | 端末の検出、固定、Mass Storage、端末で実行できるコマンドの定型 |
| `gpt` | GPT の解析、CRC、構成の判定、差分、書き込み範囲の型 |
| `backup` | パーティションのバックアップと復元 |
| `doctor` | プロファイル駆動の診断判定・RAM 容量バリアント照合・修復組み立て・構成バックアップ |
| `epinephrine` | Akatsuki Epinephrine GPU ドライバーの状態と設定（`epinephrine_supported=false` 機種ではブロック） |
| `uefi` | イメージのライブラリとプロファイル別 GitHub Actions からの取得 |
| `winrm` | 埋め込み PowerShell スクリプトの実行（ローカルと WinRM） |
| `plan` / `execute` | 操作計画と、承認済みの計画の実行 |
| `wizard` | プロファイル駆動の Windows 展開と LineageOS に戻す手順 |
| `sim` | テストとデモで使う模擬の端末 |

## 3. 安全設計

### 3.1 許可したコマンドだけを動かす

外部コマンドは、実行の直前に必ず `guard::authorize` を通ります。禁止リストではなく許可リストなので、想定していない形はすべて拒否します。テスト用の実行器も同じ検査を通ります。

| プログラム | 許可する形 |
|---|---|
| `fastboot` | `devices`、`boot <img>`、`reboot`、`getvar`（3 項目） |
| `adb` | `devices`、`reboot`、`sideload <zip>`、`/tmp` の 2 ファイルへの `push`、定型の `shell` と `exec-out` |
| `powershell` | 埋め込みのホストスクリプトを `-File` で起動する形だけ |
| `bcdedit` | `/store` でこの PC 以外の BCD を指定した形だけ |
| `bcdboot` / `dism` | この PC のシステムドライブ以外を対象にした形だけ |

イメージの書き込み、消去、ブートローダーのロックにつながる `fastboot` の命令は、コード中のどこにもありません。ソースを走査するテストで確認しています。

### 3.2 端末で動かすコマンド

`adb shell` に渡す文字列は、列挙型 `DeviceShell` からしか作れません。`guard` は受け取った文字列を列挙型に戻し、もう一度文字列にして完全に一致したときだけ通します。区切り文字を足した文字列は一致しないので拒否されます。

書き込みの範囲は型 `WriteWindow` で表します。作り方は 2 つしかありません。

- 現在の GPT に実在し、書き戻しを許可したパーティションの範囲
- GPT 自身が使う、ディスクの先頭と末尾の領域

### 3.3 凍結パーティションとハードウェア保護ガード

- `super`、`abl`、`xbl`、`devinfo`、`tz`、`modem`、`boot`、`vbmeta` などの共通凍結パーティションに加え、プロファイルの `storage.extra_frozen_partitions`（例: `fsc`、`cust`、`mi_ext`）もスロット接尾辞・大文字小文字を含めて書き込めません。GPT 書き戻し時にこれらの境界が動く場合も拒否します。
- `storage.min_disk_gib..=max_disk_gib`、`storage.expected_sector_size`、`storage.ram_gb` で実機の容量・セクタ長・利用可能 RAM を照合し、別容量バリアント（例: 128GB プロファイルと 256GB 端末）の取り違えを警告します。
- `gpu.epinephrine_supported = false` のプロファイルでは GPU タブ自体を非表示にし、`woa-core` / `woa-bridge` でも GPU 操作を拒否します。`storage.mass_storage_supported`・`uefi.fastboot_boot_supported` も同様に UI とコアの双方で制御します。
- `match_rules.acpi_markers` に一致するハードウェアが対象 Windows に見つからない場合、修復と GPU 変更を拒否します。

### 3.4 計画と承認

```text
OperationPlan ──confirm()──▶ ConfirmedPlan ──▶ Executor
  （表示できる）   画面だけ       （実行できる）
```

- 計画には、対象、手順、実行するコマンド、注意、GPT の差分が入ります。
- 有効期限は 10 分です。
- 危険度が高い計画は、対象の名前を入力しないと承認できません。
- 実行の直前に、シリアル、モード、GPT の指紋を照合します。Windows への変更では、もう一度診断し、同じ変更内容になるときだけ進みます。
- `Executor` は `ConfirmedPlan` だけを受け取ります。MCP サーバーのソースに承認と実行の呼び出しが無いことを、テストで確認しています。

### 3.5 秘密情報

トークンは型 `Secret` で持ち、画面の入力か環境変数から受け取ります。ファイルには保存しません。ログは書き込む前に、登録済みのトークン、GitHub トークンの形、パスワード、カーネルデバッグの鍵、資格情報ファイルのパスを伏せます。GitHub から保存先のサーバーに転送されるときは、トークンを送りません。

## 4. GPT

- セクタの大きさは端末の `logical_block_size` を読みます。`/sys/block/sda/size` は常に 512 バイト単位なので、換算してから使います。
- プライマリとバックアップを別々に読み、ヘッダーとエントリ配列の CRC を検証します。
- 2 つの写しが一致しないときは、パーティションの書き込みを拒否します。GPT の書き戻しだけは、修復の手段として許可します。
- 書き戻しは、末尾のエントリ、末尾のヘッダー、先頭のエントリ、MBR と先頭のヘッダーの順です。どの時点で中断しても、少なくとも 1 つの写しが有効です。

構成は `userdata`、`esp`、`win` の有無で判定します。

## 5. ドクター

PowerShell は事実を集めて JSON で返すだけで、判定と修復の組み立ては Rust の純粋な関数で行います。

- 対象はオフライン（USB でつないだディスク）、WinRM、アプリを動かしている端末の 3 つです。
- オフラインの診断では、ハイブを管理者専用の一時フォルダにコピーして読みます。端末のディスクは変更しません。
- ESP を指定しないときは BCD を確認しません。`/store` のない `bcdedit` は、この PC の設定を読むためです。
- SAM は `Domains\Account\Users` と `SAM\Domains\Account\Users` の両方を探します。取り出すのはアカウントごとの時刻だけです。

54 項目は、Windows 11 22H2 / 26H2（`26300.10253`）と v38 RELEASE UEFI・UFS 3 層保護・フル OSS ドライバー構成に対応した診断項目です（BCD 5 項目、無効化デバイス 5 項目 + `HalExtQCWdogTimer` 保護、サービス 3 項目 + `QcTrEE` Parameters (`RegisterShmBridge=1` 含む) + `EpiSensorRpc AutoAttach`、Wi-Fi 5 項目（`fwVersion` `00228` / `00816` 両対応・修復時は `00228` 優先）、システム・UFS・電源安全・アカウント 9 項目、オンラインハードウェア 24 項目（CPU、基本 PnP 5 種、OSS QUPv3、指紋認証、任意 OSS ドライバー 16 種））。

最新の OSS 構成（22H2 / 26H2 + v38 RELEASE UEFI）に合わせた判定規則です。

- ADSP（`ACPI\QCOM0A1B`）および CDSP（`ACPI\QCOM0AB0`）は、対応ファームウェアとドライバー（ADSP: `spacewar_adsp.mbn`、CDSP: `spacewar_cdsp.mbn` + `EpiCdsp` / `EpiNpu`）で有効（`ConfigFlags=0`）のまま動作中なら Pass とします。オフライン診断や未起動時は任意修復（初期選択オフ）として Warn にします。
- `HalExtQCWdogTimer`（`Control\OSExtensionDatabase\VEN_QCOM&DEV_100B`）は存在すると起動前に BugCheck 0x124 / 0x11 SEA の原因になるため Fail とし、キー削除で自動修復します。
- UFS 3 層保護として `DiskDrive` クラス `LowerFilters` の `EpiUfsGuard`（未設定時は Warn）と `DisableDeleteNotify=1`、さらに 26H2 向けの `BitLocker\PreventDeviceEncryption=1`、`HibernateEnabled=0`、`HiberbootEnabled=0`、`EpiSensorRpc\Parameters\AutoAttach=1` を診断・修復します。
- WLAN `fwVersion` は Nothing 純正 `00228` と旧 Kodiak `00816` の両方を Pass とし、動作中の `00228` を `00816` で上書きしません。不正値・欠落時の修復は `00228` を書き込みます。
- タッチ電源（TSCP / `ACPI\QCOM0AF0\0`）は、新 DSDT の FT3680 SPI 単体構成（`ACPI\FTSX3680\0` が動作中）では存在しないため Skip とします。
- OSS QUPv3（`spacewar-qup`: `EpiI2c` / `EpiI2cSpb` / `EpiUart` / `EpiGpi` / `EpiSpi`）は、`EpiI2cSpb` の未使用バスが意図的に `CM_PROB_DISABLED`（Code 22）となる構成を含めて、1 インスタンス以上が動作中かつ障害がなければ Pass とします。`qci2c` 未導入も Pass です。
- 任意 OSS ドライバー 16 種（`EpiAudio`, `EpiGlyph`, `EpiSensorRpc`, `EpiSensors`, `EpiHaptics`, `EpiPmicGlink`, `EpiPort`, `EpiFlash`, `EpiCamAvs`, `EpiVenus`, `EpiCdsp`, `EpiNpu`, `EpiGnss`, `EpiNfc`, `EpiIpa`, `EpiMbb`）はオンライン時に動作中なら Pass、異常があれば Fail、未導入なら非ブロッキングの Warn とします。
- Windows Hello 指紋認証（`spacewar-fingerprint`）は、`SpacewarFpWbdi` デバイス、`SpacewarEngineAdapter.dll`、`WbioSrvc`、`SpacewarFodOverlay` を確認します（未導入時は Skip）。

修復の規則です。

- 変更の前にバックアップを作ります。オフラインではハイブと BCD のコピーを同じフォルダに、オンラインでは書き出したキーを `C:\ProgramData\WoAToolbox` に置きます。
- 既存のキーは開いて値だけを書きます。作り直しません。
- 1 件ずつ読み戻し、違ったらそこで止めます。最後にもう一度診断します。
- spacewar のハードウェアが見つからない Windows には書き込みません。
- PILC、WPSS、SSDD のキーは、保存済みの構成からだけ復元します。`.reg` ファイルは、すべてのキーが許可した場所にあるときだけ読み込みます。
- OOBE の修復は、最初は選ばれていません。新規インストールの直後は未完了が正常だからです。

## 6. GPU ドライバー

設定の置き場所は、ドライバーのソースに合わせています。

| 値 | 場所 |
|---|---|
| `EpiWddmMode`、`EpiWddmBootStrikes` | `Services\Epinephrine` |
| `EpiW4bFlip`、`EpiGpuAuto`、`EpiHwVsync` | デバイスの `Device Parameters` |
| 診断値 | `Device Parameters\EpiDiag`（起動中だけ） |
| `VkApps`、`Versions` | `C:\ProgramData\Epinephrine\umd.cfg` |

- WARP フォールバックは、`VkApps` を空にして `Versions=4` にします。元の一覧はコメントに残します。`Versions` を 2 か 3 にすると画面が真っ黒になるため、4 以外は警告します。
- `umd.cfg` は BOM なしで書きます。BOM があると、Windows が `[umd]` を見つけられません。
- 強制割り当ては、ドライバーストアにある `DriverVer` 20.x の INF だけが対象です。
- フル WDDM への切り替えは、ファームウェア 3 つがそろっているときだけ行えます。

## 7. UEFI

- 追加するときに `ANDROID!` と大きさを確認し、SHA-256 を記録します。起動の直前にもう一度照合します。
- 起動は `fastboot boot` だけです。端末には書き込みません。
- GitHub Actions の成果物は `uefi-spacewar-RELEASE`（v36 `4f73276` 以降）を優先して取得し、古いワークフロー実行には旧 `uefi-spacewar` へフォールバックします。
- GitHub の比較 API で、必須の IRM 修正（`200bed84`）および推奨ベースライン v38（`a8ca635`: 26H2 KEP + `UfsGuardDxe` LUN 1-4 WP・22H2 互換）を含むビルドかどうかを判定します。
- 推奨するのは、v38 以降を含む `main` の最新ビルドです。なければ必須修正を含む最新のビルドを示します。

## 8. 画面

### Windows（WinUI 3・メイン）

- Mica Backdrop・カスタムタイトルバー（プロファイル切替・権限/DEMO バッジ）・`NavigationView` によるネイティブ Fluent 2 UI。
- `WoaToolbox.Core/DesignMetrics.cs` で 4px グリッド（`U = 4`）、同心角丸階層（外枠カード / ダイアログ `12px` → ネストカード / コールアウト `8px` → コントロール / バッジ `6px` → カプセルピル `H/2 = 12px`）、`ContentDialog` 内寸の厳密幅制約（`540px <= 620 - 48`）、Dark / Light 両テーマの WCAG コントラスト比 `>= 6.0:1` を自動テストで保証します。
- 計画確認ダイアログは複数の注意を 1 つのコールアウトに統合し、コマンド詳細は各ステップまたは一括で開閉できる折りたたみ表示にしています。
- 時間のかかる処理は `woa-bridge` 側のワーカースレッドで実行し、`event/progress` / `event/completed` 通知で非同期に進捗バーを更新します。

### Linux / クロスプラットフォーム（egui）

- 既存の `woa-gui` は Linux 向けフォールバックおよびヘッドレス UI テスト用に維持しています。

## 9. テスト

| 対象 | 方法 |
|---|---|
| GPT | 実機のダンプ `gpt_sda_stock.bin`、512 と 4096 バイトのセクタ、破損の検出 |
| 安全の規則 | 禁止した命令の総当たり、許可した形の往復、ソースの走査 |
| 計画と実行 | 模擬の端末で、バックアップから復元、修復、インストールまで通す |
| PowerShell | 実際の Windows PowerShell と使い捨てのレジストリキーで動かす |
| 画面 | ウィンドウなしで描画し、クリックで操作する |
| MCP | 実際のプログラムを起動し、標準入出力でやり取りする |

テストで実機は使いません。ハイブの読み込み（`reg load`）と本物の BCD の変更は管理者の権限が必要なため、自動テストの対象外です。

## 10. 埋め込み PowerShell スクリプトについての設計方針

`woa-toolbox` は外部の `spacewar-kit` スクリプトを呼び出さず、自身のバイナリに埋め込んだ自己完結型の PowerShell スクリプト（`collect.ps1` / `apply.ps1` 等）だけを実行します。判定・修復計画・承認・ターゲット検証（ホスト PC の BCD やレジストリを誤って書き換えないガード）をすべて Rust 側で一元管理し、既存のレジストリキーを消さずに値単位で書き換えと読み戻し検証まで一貫して保証するためです（過去の外部スクリプトにあった既存キーの上書き消去やオフライン ESP 未指定時のホスト BCD 参照といった事故を構造的に防ぎます）。
