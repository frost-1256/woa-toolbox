# デバイスプロファイル作成ガイド

WoA Toolbox は **JSON デバイスプロファイル制** で複数の Qualcomm Windows on ARM 端末に対応します。  
組み込みプロファイル（`crates/woa-core/profiles/*.json`）に加え、以下のフォルダに `*.json` を配置すると独自端末を追加・上書きできます。

- **Windows**: `%APPDATA%\woa-toolbox\profiles\*.json`
- **Linux**: `~/.local/share/woa-toolbox/profiles/*.json`
- 環境変数 `WOA_TOOLBOX_DATA` でベースフォルダを変更可能

配置後、アプリの「ログと設定 → プロファイル → 再読み込み」を押すと即時反映されます（JSON 構文エラーや不正なデバイス名がある場合は警告のみ出して安全にスキップします）。

---

## アプリから自動生成する（現在の端末を基準にする）

すでに正常動作している Qualcomm WoA 端末が手元にある場合は、手書きせずに **アプリから現状スナップショットをそのままプロファイル化** できます。

1. **システム診断** 画面右上の **「現状からプロファイル作成」**、または **ログと設定 → プロファイル → 「現在の端末から作成」** を開きます。
2. プロファイル ID（例: `pipa-8-256`）、表示名、SoC 名を入力し、取得元（直近の診断結果を使う / この PC でオンライン取得 / 指定ドライブからオフライン取得）を選択します。
3. **「作成して適用」** を押すと、現在の端末状態から以下を自動抽出して `%APPDATA%\woa-toolbox\profiles\<id>.json` に保存し、そのままアクティブに切り替えます。
   - 検出された ACPI マーカー（誤適用防止ガード用）
   - 現在の論理 CPU 数・RAM 容量・システムディスク容量レンジ
   - 無効化（`ConfigFlags=1`）されている ACPI デバイス一覧
   - 検出済みサービスの `Start` 値、QcTrEE サービス GUID、WLAN ドライバ/FW・デバッグ設定、OSS QUPv3 / 指紋認証の有無
   - Epinephrine (`AKAT*` / `Epi*`) か純正 `qcdxkm` かの自動判別（純正の場合は `epinephrine_supported: false` になり GPU タブを自動非表示）
   - 既存の保護パーティション・重要バックアップ対象

生成された JSON はテキストエディタでいつでも微調整・共有できます。

---

## 組み込みプロファイル一覧

| ID | 端末 / バリアント | `support_tier` | GPU (Epinephrine) | 備考 |
|---|---|---|---|---|
| `spacewar-8-128` (`spacewar`) | Nothing Phone (1) — **RAM 8GB / UFS 128GB 専用** | `verified` | 有効 (`AKAT0001`) | 実機検証済みの基準プロファイル（LUN 0 想定 `100–140 GiB`） |
| `spacewar-8-256` | Nothing Phone (1) — RAM 8GB / UFS 256GB | `experimental` | 有効 (`AKAT0001`) | 256GB UFS バリアント用（LUN 0 想定 `200–270 GiB`） |
| `spacewar-12-256` | Nothing Phone (1) — RAM 12GB / UFS 256GB | `experimental` | 有効 (`AKAT0001`) | 12GB RAM / 256GB UFS 用（8GB UEFI と分離） |
| `vili` | Xiaomi 11T Pro (SM8350) | `experimental` | 有効 (`AKAT8350`) | Adreno 660 / OSS QUPv3 / `cust`・`mi_ext` 追加凍結 |
| `generic-qcom-woa` | 汎用 Qualcomm WoA | `generic` | **無効（GPU タブ非表示）** | 未知端末向けフォールバック（共通診断のみ） |

> **容量バリアントを分ける理由**  
> 同じ機種コード（例: `spacewar`）でも 128GB / 256GB では UFS LUN 0 の総セクタ数と GPT ジオメトリが異なり、8GB / 12GB では UEFI メモリマップも異なります。128GB 用 GPT バックアップを 256GB 実機に書き戻す事故を防ぐため、容量・RAM ごとにプロファイルを分離しています。

---

## スキーマ早見表

### 1. 基本情報・安全レベル
- `id`: 英数字・`-`・`_` のみ（例: `"pipa-8-256"`）。既存 ID と同じにすると組み込みを上書きします。
- `aliases`: 旧 ID 互換のエイリアス配列。
- `display_name` / `soc` / `variant`: UI ヘッダーやプロファイル一覧に表示。
- `support_tier`: `"verified"` / `"experimental"` / `"generic"`。`verified` 以外ではホームに注意バナーを表示し、高リスク操作（GPT 復元・Windows 展開・LineageOS 復旧）の計画にも警告を自動付与します。
- `cautions`: 絶対にやってはいけない注意事項（文鎮化防止メモ）。
- `hardware`: `storage_type`（例 `"UFS 3.1"`）、`ab_slots`、`display_panel`、`bootloader_notes`、`driver_repo_url`。

### 2. 自動判別・保護ガード (`match_rules`)
- `adb_products`: `ro.product.device` と完全一致（大文字小文字無視）させる配列。
- `acpi_markers`: `HKLM\SYSTEM\...\Enum\ACPI` のキー名にマッチする正規表現断片。自動判別だけでなく、**「ホスト PC（x86 等）の Windows を誤って書き換えない保護ガード」** にも使われます。

### 3. ストレージ・保護パーティション (`storage`)
- `disk`: 対象ブロックデバイス（安全チェック通過は `sd[a-z]` または `mmcblk[0-9]+` のみ）。
- `expected_sector_size`: 期待セクタ長（UFS は `4096`、eMMC は `512`、`null` で検証なし）。不一致時は警告を表示。
- `udc`: Recovery の USB Gadget コントローラ名（例 `"a600000.dwc3"`）。
- `mass_storage_supported`: `false` にすると Recovery Mass Storage 操作と計画作成をブロック。
- `ram_gb` / `storage_gb` / `min_disk_gib` / `max_disk_gib`: リカバリ時の LUN 0 容量照合・オンライン診断時の利用可能 RAM 照合に使用。
- `forbidden_luns`: 絶対に生書き込みしてはならない LUN の注記（ホームの「端末仕様・注意事項」に表示）。
- `required_backup_partitions`: パーティション画面で「重要」バッジを付け、「重要を選択」で 1 クリック選択できる一覧（例: `persist`, `modemst1`, `modemst2`, `fsg`）。
- `extra_frozen_partitions`: 共通の凍結リスト（`xbl`, `abl`, `tz`, `super`, `boot` 等）に追加で書き戻し禁止にするパーティション名（`_a` / `_b` サフィックス自動吸収）。

### 4. ドクター診断 (`doctor`)
- `expected_cpus`: オンライン時の期待論理 CPU 数（`null` でチェックなし）。
- `toxic_bcd`: ホスト PC 由来で削除すべき BCD エントリ一覧（Windows インストール時にも自動削除）。
- `disabled_devices`: 起動障害を起こすため `ConfigFlags=1` にすべき ACPI デバイス（`allow_online_ok: true` と `online_pnp_pattern` を指定した ADSP / CDSP 等はオンライン正常動作時に Pass）。不要機種は `[]`。
- `check_wdog_guard` / `check_ufs_guard` / `check_power_safety` / `check_sensor_rpc`: `HalExtQCWdogTimer` (`OSExtensionDatabase\VEN_QCOM&DEV_100B`) 保護、`EpiUfsGuard` LowerFilter と `DisableDeleteNotify=1`、BitLocker 自動暗号化抑止・`HibernateEnabled=0`・`HiberbootEnabled=0`、`EpiSensorRpc\Parameters\AutoAttach=1` の診断を有効化。
- `services`: 期待するサービス `Start` 値（`absent_ok` を指定すると未導入時に Pass）。
- `qctree` / `subsystems`: Qualcomm 固有のレジストリ構成チェック（`FSListener=0` / `QseeLogBuffer=0` / `RegisterShmBridge=1` / 検証済み SecureServices）・バックアップ対象。不要機種は `null` / `[]`。
- `wlan`: WLAN アダプタ検出正規表現、修復時に書き込む推奨 `expected_fw_version`（例: `"00228"`）、および診断で Pass とみなす `accepted_fw_versions`（例: `["00228", "00816"]`；`null`/空の場合は `GlobalDebugLogOutput` のみ検証）。
- `pnp` / `qup_services` / `fingerprint`: オンライン PnP 診断（`pattern` に加え `service` / `name_pattern` マッチにも対応し、全 16 種 OSS ドライバーを非ブロッキングで検証）、OSS QUPv3 (`EpiI2c` 等)、Windows Hello 指紋認証チェック。

### 5. GPU / Epinephrine (`gpu`)
- `epinephrine_supported`: **純正 `qcdxkm` 等を使う（Epinephrine 未使用）機種では必ず `false`** にしてください。`false` にすると WinUI 3 の `GPU ドライバー` タブが非表示になり、コア側でも `gpu.status` / `gpu_change` をブロックします。
- `driver_stack`: 端末仕様カードに表示する GPU スタック名。
- `hardware_id` / `instance` / `expected_major` / `firmware`: Epinephrine 利用機種向けの ACPI ID・ドライバメジャー・ファームウェアサイズ規則。

### 6. UEFI (`uefi`)
- `fastboot_boot_supported`: `fastboot boot` (RAM 起動) に対応していない機種は `false`。
- `repository` / `main_branch` / `workflow` / `artifact` / `fallback_artifacts` / `image_prefix`: GitHub Actions からの取得設定（`artifact` を優先し、旧ラン向けに `fallback_artifacts` を順に探索。空にするとローカルインポート専用）。
- `required_fix_commit` / `required_fix_tag` / `required_fix_label`: 必須修正コミット（例: IRM 修正）の有無判定（不要なら `null`）。
- `recommended_commit` / `recommended_tag` / `recommended_label`: 推奨ベースラインコミット（例: v38 RELEASE 26H2 KEP + `UfsGuardDxe`）の有無判定（不要なら `null`）。

---

## 最小カスタムプロファイル例（Epinephrine 未使用の Qualcomm WoA 機種）

```json
{
  "id": "mydevice-8-256",
  "display_name": "My Phone (8GB / 256GB)",
  "soc": "Snapdragon 870 (SM8250)",
  "variant": "RAM 8GB / UFS 256GB",
  "support_tier": "experimental",
  "cautions": [
    "実機操作前に必ず GPT と persist / modemst1 / modemst2 / fsg をバックアップしてください"
  ],
  "hardware": {
    "storage_type": "UFS 3.1",
    "ab_slots": true,
    "display_panel": "1080x2400 OLED",
    "bootloader_notes": ["音量下 + 電源で Fastboot"]
  },
  "match_rules": {
    "adb_products": ["mydevice"],
    "acpi_markers": ["QCOM080D", "QCOM"]
  },
  "storage": {
    "disk": "sda",
    "expected_sector_size": 4096,
    "udc": "a600000.dwc3",
    "mass_storage_supported": true,
    "ram_gb": 8,
    "storage_gb": 256,
    "min_disk_gib": 200,
    "max_disk_gib": 270,
    "required_backup_partitions": ["persist", "modemst1", "modemst2", "fsg"],
    "extra_frozen_partitions": ["fsc"]
  },
  "doctor": {
    "expected_cpus": 8,
    "toxic_bcd": ["isolatedcontext", "flightsigning", "allowedinmemorysettings"],
    "services": [
      { "name": "cnghwassist", "wanted": 4, "why": "4 以外では起動に失敗することがあります" }
    ],
    "wlan": { "driver_match_regex": "Qualcomm|FastConnect", "driver_label": "Qualcomm WLAN", "expected_fw_version": null },
    "config_backup_prefix": "mydevice-config"
  },
  "gpu": {
    "epinephrine_supported": false,
    "driver_stack": "Qualcomm qcdxkm (純正)"
  },
  "uefi": {
    "fastboot_boot_supported": true,
    "repository": "",
    "image_prefix": "Mu-mydevice"
  }
}
```
