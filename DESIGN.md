# WoA Toolbox 設計書 v2.2

2027-01-02 時点の設計です。Flutter 版（v0.4 まで）の設計書はタグ `archive/flutter-v1` にあります。

## 1. 対象と目的

Qualcomm Snapdragon 搭載の Windows on ARM 端末を対象に、診断・修復・GPU ドライバー管理・UEFI RAM 起動・GPT バックアップ/復元・Windows 展開・LineageOS 復旧を安全に行うデスクトップアプリです。

デバイスプロファイル制を採用しており、基準となる検証済み機種は Nothing Phone (1)（`spacewar-8-128`: RAM 8GB / UFS 128GB 専用）です。別容量バリアント（`spacewar-8-256` / `spacewar-12-256`）、Xiaomi 11T Pro（`vili`）、汎用フォールバック（`generic-qcom-woa`）、およびユーザー配置 JSON（`%APPDATA%\woa-toolbox\profiles\*.json`）に対応します。詳細は [docs/PROFILES.md](docs/PROFILES.md) を参照してください。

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

`woa-core` の主なモジュール：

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

外部コマンドは実行直前に必ず `guard::authorize` を通ります。禁止リストではなく許可リスト方式のため、想定外の形はすべて拒否します。テスト用の実行器も同じ検査を通ります。

| プログラム | 許可する形 |
|---|---|
| `fastboot` | `devices`、`boot <img>`、`reboot`、`getvar`（3 項目） |
| `adb` | `devices`、`reboot`、`sideload <zip>`、`/tmp` の 2 ファイルへの `push`、定型の `shell` と `exec-out` |
| `powershell` | 埋め込みのホストスクリプトを `-File` で起動する形だけ |
| `bcdedit` | `/store` でこの PC 以外の BCD を指定した形だけ |
| `bcdboot` / `dism` | この PC のシステムドライブ以外を対象にした形だけ |

イメージの書き込み、消去、ブートローダーのロックにつながる `fastboot` 命令はコード中に存在せず、ソース走査テストで検証しています。

### 3.2 端末で動かすコマンド

`adb shell` に渡す文字列は列挙型 `DeviceShell` からしか生成できません。`guard` は受け取った文字列を列挙型に戻して再文字列化し、完全一致したときだけ通します。区切り文字を足した文字列は一致せず拒否されます。

書き込み範囲は型 `WriteWindow` で表し、生成経路は次の 2 つだけです。

- 現在の GPT に実在し、書き戻しを許可したパーティションの範囲
- GPT 自身が使う、ディスクの先頭と末尾の領域

### 3.3 凍結パーティションとハードウェア保護ガード

- `super`、`abl`、`xbl`、`devinfo`、`tz`、`modem`、`boot`、`vbmeta` などの共通凍結パーティションに加え、プロファイルの `storage.extra_frozen_partitions`（例: `fsc`、`cust`、`mi_ext`）もスロット接尾辞・大文字小文字を含めて書き込めません。GPT 書き戻し時にこれらの境界が動く場合も拒否します。
- `storage.min_disk_gib..=max_disk_gib`、`storage.expected_sector_size`、`storage.ram_gb` で実機の容量・セクタ長・利用可能 RAM を照合し、別容量バリアント（例: 128GB プロファイルと 256GB 端末）の取り違えを警告します。
- `gpu.epinephrine_supported = false` のプロファイルでは GPU タブを非表示にし、`woa-core` / `woa-bridge` でも GPU 操作を拒否します。`storage.mass_storage_supported` と `uefi.fastboot_boot_supported` も同様に UI とコアの双方で制御します。
- `match_rules.acpi_markers` に一致するハードウェアが対象 Windows に見つからない場合、修復と GPU 変更を拒否します。

### 3.4 計画と承認

```text
OperationPlan ──confirm()──▶ ConfirmedPlan ──▶ Executor
  （表示できる）   画面だけ       （実行できる）
```

- 計画には対象、手順、実行コマンド、注意事項、GPT 差分が含まれます（有効期限 10 分）。
- 高リスク計画は対象の名前を入力しないと承認できません。
- 実行直前にシリアル、モード、GPT 指紋を再照合します。Windows への変更では再診断を行い、変更内容が一致するときだけ進みます。
- `Executor` は `ConfirmedPlan` のみを受け取ります。MCP サーバーのソースに承認と実行の呼び出しが無いことをテストで検証しています。

### 3.5 秘密情報

トークンは型 `Secret` で保持し、画面入力または環境変数から受け取ってファイルには保存しません。ログ書き込み前に、登録済みトークン、GitHub トークン形式、パスワード、カーネルデバッグ鍵、資格情報ファイルパスを伏せます。GitHub から保存先サーバーへリダイレクトされる際はトークンを送信しません。

## 4. GPT

- セクタ長は端末の `logical_block_size` を読みます。`/sys/block/sda/size` は常に 512 バイト単位のため換算してから使います。
- プライマリとバックアップを個別に読み、ヘッダーとエントリ配列の CRC を検証します。
- 2 つの写しが一致しないときはパーティション書き込みを拒否し、修復手段としての GPT 書き戻しのみ許可します。
- 書き戻しは「末尾エントリ → 末尾ヘッダー → 先頭エントリ → MBR と先頭ヘッダー」の順で行い、どの時点で中断しても少なくとも 1 つの写しが有効に残ります。
- 構成は `userdata`、`esp`、`win` の有無で判定します。

## 5. ドクター

PowerShell は事実を集めて JSON で返すだけで、判定と修復計画の組み立ては Rust の純粋関数で行います。

- 対象はオフライン（USB 接続ディスク）、WinRM、アプリ実行中の端末の 3 つです。
- オフライン診断ではハイブを管理者専用の一時フォルダへコピーして読み取り、端末のディスクは変更しません。
- ESP 未指定時はホスト PC の BCD を読まないよう、`bcdedit`（`/store` 必須）の診断をスキップします。
- SAM は `Domains\Account\Users` と `SAM\Domains\Account\Users` の両方を探索し、アカウントごとの時刻のみ取得します。

Windows 11 22H2 / 26H2（`26300.10253`）・v38 RELEASE UEFI・フル OSS ドライバー構成に対応する計 54 項目（BCD 5、無効化デバイスと Wdog 保護 6、サービス・`QcTrEE`・`EpiSensorRpc` 5、Wi-Fi 5、システム・UFS・電源安全・アカウント 9、オンラインハードウェア 24）を以下の規則で判定します。

- ADSP（`ACPI\QCOM0A1B`）/ CDSP（`ACPI\QCOM0AB0`）：対応 FW・ドライバー（`spacewar_adsp.mbn`、`spacewar_cdsp.mbn` + `EpiCdsp` / `EpiNpu`）で有効（`ConfigFlags=0`）のまま動作中なら Pass、オフラインや未起動時は任意修復（初期選択オフ）の Warn。
- `HalExtQCWdogTimer`（`Control\OSExtensionDatabase\VEN_QCOM&DEV_100B`）：存在すると起動前の BugCheck 0x124 / 0x11 SEA を招くため Fail とし、キー削除で修復。
- UFS 3 層保護と 26H2 電源安全：`DiskDrive` クラス `LowerFilters` の `EpiUfsGuard`（未設定は Warn）、`DisableDeleteNotify=1`、`BitLocker\PreventDeviceEncryption=1`、`HibernateEnabled=0`、`HiberbootEnabled=0`、`EpiSensorRpc\Parameters\AutoAttach=1`、`QcTrEE` Parameters（`RegisterShmBridge=1` 含む）を診断・修復。
- WLAN `fwVersion`：Nothing 純正 `00228` と旧 Kodiak `00816` の両方を Pass とし、稼働中の `00228` は上書きせず、欠落・不正値時は `00228` を書き込み。
- タッチ電源（TSCP / `ACPI\QCOM0AF0\0`）：FT3680 SPI 単体 DSDT 構成（`ACPI\FTSX3680\0` 稼働中）では存在しないため Skip。
- OSS QUPv3（`spacewar-qup`: `EpiI2c` / `EpiI2cSpb` / `EpiUart` / `EpiGpi` / `EpiSpi`）：未使用バスの `CM_PROB_DISABLED`（Code 22）を含め、1 インスタンス以上が正常稼働かつ障害なしなら Pass（`qci2c` 未導入も Pass）。
- 任意 OSS ドライバー 16 種（`EpiAudio`, `EpiGlyph`, `EpiSensorRpc`, `EpiSensors`, `EpiHaptics`, `EpiPmicGlink`, `EpiPort`, `EpiFlash`, `EpiCamAvs`, `EpiVenus`, `EpiCdsp`, `EpiNpu`, `EpiGnss`, `EpiNfc`, `EpiIpa`, `EpiMbb`）：稼働中なら Pass、障害時は Fail、未導入時は非ブロッキングの Warn。
- Windows Hello 指紋認証（`spacewar-fingerprint`）：`SpacewarFpWbdi`、`SpacewarEngineAdapter.dll`、`WbioSrvc`、`SpacewarFodOverlay` を確認（未導入時は Skip）。

修復の規則：

- 変更前にバックアップを作成します（オフラインはハイブと BCD のコピーを同フォルダへ、オンラインはエクスポートしたキーを `C:\ProgramData\WoAToolbox` へ保存）。
- 既存キーは削除・再作成せず、開いて値のみ書き込みます。
- 1 件ずつ読み戻して不一致なら即中断し、完了後に再診断します。
- 対象ハードウェア（`acpi_markers`）が見つからない Windows には書き込みません。
- PILC、WPSS、SSDD のキーは保存済み構成からのみ復元し、`.reg` は全キーが許可パス内にあるときだけ読み込みます。
- OOBE の修復は初期選択オフにします（新規インストール直後は未完了が正常なため）。

## 6. GPU ドライバー

設定の配置はドライバー本体の仕様に合わせています。

| 値 | 場所 |
|---|---|
| `EpiWddmMode`、`EpiWddmBootStrikes` | `Services\Epinephrine` |
| `EpiW4bFlip`、`EpiGpuAuto`、`EpiHwVsync` | デバイスの `Device Parameters` |
| 診断値 | `Device Parameters\EpiDiag`（起動中だけ） |
| `VkApps`、`Versions` | `C:\ProgramData\Epinephrine\umd.cfg` |

- WARP フォールバックは `VkApps` を空にして `Versions=4` を設定し、元の一覧はコメントに保持します（`Versions` が 2 / 3 だと黒画面になるため 4 以外は警告）。
- `umd.cfg` は BOM なしで出力します（BOM があると Windows が `[umd]` を認識できないため）。
- 強制割り当てはドライバーストア内の `DriverVer` 20.x の INF のみを対象とします。
- フル WDDM への切り替えはファームウェア 3 種がそろっているときだけ許可します。

## 7. UEFI

- 登録時に `ANDROID!` マジックとサイズを確認して SHA-256 を記録し、起動直前に再照合します。
- 起動は `fastboot boot`（RAM 起動）のみで、端末ストレージへの書き込みは行いません。
- GitHub Actions 成果物は `uefi-spacewar-RELEASE`（v36 `4f73276` 以降）を優先し、古い実行には旧 `uefi-spacewar` へフォールバックします。
- GitHub 比較 API で必須 IRM 修正（`200bed84`）と推奨ベースライン v38（`a8ca635`: 26H2 KEP + `UfsGuardDxe` LUN 1-4 WP・22H2 互換）の含有を判定し、v38 以降の最新 `main` ビルド（なければ必須修正を含む最新ビルド）を推奨表示します。

## 8. 画面

### Windows（WinUI 3・メイン）

- Mica Backdrop、カスタムタイトルバー（プロファイル切替・権限/DEMO バッジ）、`NavigationView` によるネイティブ Fluent 2 UI。
- `WoaToolbox.Core/DesignMetrics.cs` により 4px グリッド（`U = 4`）、同心角丸階層（外枠 `12px` → ネスト `8px` → コントロール `6px` → ピル `12px`）、`ContentDialog` 内寸幅制約（`540px <= 620 - 48`）、Dark / Light 両テーマの WCAG コントラスト比 `>= 6.0:1` を自動テストで保証します。
- 計画確認ダイアログは注意事項を 1 つのコールアウトに集約し、各ステップのコマンド詳細を折りたたみ表示します。
- 長時間処理は `woa-bridge` のワーカースレッドで実行し、`event/progress` / `event/completed` 通知で非同期に進捗を更新します。

### Linux / クロスプラットフォーム（egui）

- `woa-gui` は Linux 向けフォールバックおよびヘッドレス UI テスト用に維持しています。

## 9. テスト

| 対象 | 方法 |
|---|---|
| GPT | 実機のダンプ `gpt_sda_stock.bin`、512 と 4096 バイトのセクタ、破損の検出 |
| 安全の規則 | 禁止した命令の総当たり、許可した形の往復、ソースの走査 |
| 計画と実行 | 模擬の端末で、バックアップから復元、修復、インストールまで通す |
| PowerShell | 実際の Windows PowerShell と使い捨てのレジストリキーで動かす |
| 画面 | ウィンドウなしで描画し、クリックで操作する |
| MCP | 実際のプログラムを起動し、標準入出力でやり取りする |

テストで実機は使いません。ハイブ読み込み（`reg load`）と実 BCD の変更は管理者権限が必要なため自動テスト対象外です。

## 10. 埋め込み PowerShell スクリプトについての設計方針

`woa-toolbox` は外部の `spacewar-kit` スクリプトを呼び出さず、バイナリに埋め込んだ自己完結型の PowerShell スクリプト（`collect.ps1` / `apply.ps1` 等）のみを実行します。判定・計画・承認・ターゲット検証（ホスト PC の BCD やレジストリ誤書き換え防止）を Rust 側で一元管理し、既存レジストリキーを消さずに値単位の更新と読み戻し検証まで一貫して保証するためです。
