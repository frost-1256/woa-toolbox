//! Plans: everything that changes something is first described, shown and confirmed.
//!
//! [`OperationPlan`] cannot be executed. [`OperationPlan::confirm`] turns it into a [`ConfirmedPlan`], the
//! only thing the executor takes. Only the GUI calls `confirm`, after the user has seen the preview.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::backup::{self, Backup};
use crate::device::{Device, DeviceMode, MASS_STORAGE_SCRIPT, Phone, RebootTarget};
use crate::doctor::{self, ConfigBackup, Report, Snapshot, SystemOp};
use crate::epinephrine::{self, Change};
use crate::gpt::{self, GptChange, GptPair, Layout, human_size};
use crate::profile::DeviceProfile;
use crate::uefi;
use crate::winrm::WinTarget;
use crate::wizard::InstallRequest;
use crate::{Error, Result};

/// A plan describes a moment. After this time it has to be made again.
pub const LIFETIME: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    /// Changes nothing permanently.
    Low,
    /// Changes Windows settings; a backup of the old state is made first.
    Medium,
    /// Overwrites partitions or a volume.
    High,
}

impl Risk {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "低",
            Self::Medium => "中",
            Self::High => "高",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// What must still be true when the plan runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Binding {
    pub serial: Option<String>,
    pub mode: Option<DeviceMode>,
    pub gpt_fingerprint: Option<String>,
    /// The Windows installation, for changes inside Windows.
    pub windows: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: String,
    /// The commands or registry changes, one per line.
    pub commands: Vec<String>,
}

impl Step {
    fn new(title: impl Into<String>, commands: Vec<String>) -> Self {
        Self { title: title.into(), commands }
    }
}

/// Everything the executor needs. The preview is made from the same data.
#[derive(Debug, Clone)]
pub(crate) enum Action {
    Reboot {
        from: DeviceMode,
        target: RebootTarget,
    },
    MassStorage,
    Letters {
        disk: Box<crate::winrm::GadgetDisk>,
        desired: [Option<char>; 2],
    },
    OnlineGadget {
        disk_number: u32,
    },
    Boot {
        sha256: String,
    },
    Backup {
        partitions: Vec<String>,
    },
    RestorePartition {
        backup: Backup,
        partition: String,
    },
    RestoreTable {
        backup: Backup,
    },
    Repair {
        target: WinTarget,
        selected: Vec<String>,
        config: Option<ConfigBackup>,
        ops: Vec<SystemOp>,
        profile: Box<DeviceProfile>,
    },
    ConfigBackup {
        target: WinTarget,
        profile: Box<DeviceProfile>,
    },
    ConfigRestore {
        target: WinTarget,
        config: ConfigBackup,
        ops: Vec<SystemOp>,
        profile: Box<DeviceProfile>,
    },
    Driver {
        target: WinTarget,
        change: Change,
        ops: Vec<SystemOp>,
        profile: Box<DeviceProfile>,
    },
    ReturnToAndroid {
        backup: Backup,
        zip: PathBuf,
    },
    InstallWindows(Box<InstallRequest>),
}

#[derive(Debug, Clone)]
pub struct OperationPlan {
    pub title: String,
    pub risk: Risk,
    pub binding: Binding,
    pub steps: Vec<Step>,
    pub warnings: Vec<String>,
    /// How the partition table changes.
    pub changes: Vec<GptChange>,
    /// The user has to type this text before a plan with high risk runs.
    pub confirm_text: Option<String>,
    created: Instant,
    pub(crate) action: Action,
}

/// A plan that the user has seen and accepted.
#[derive(Debug)]
pub struct ConfirmedPlan(pub(crate) OperationPlan);

impl ConfirmedPlan {
    pub fn title(&self) -> &str {
        &self.0.title
    }
}

impl OperationPlan {
    fn new(title: impl Into<String>, risk: Risk, binding: Binding, steps: Vec<Step>, action: Action) -> Self {
        Self {
            title: title.into(),
            risk,
            binding,
            steps,
            warnings: Vec::new(),
            changes: Vec::new(),
            confirm_text: None,
            created: Instant::now(),
            action,
        }
    }

    fn warn(mut self, text: impl Into<String>) -> Self {
        self.warnings.push(text.into());
        self
    }

    fn typed(mut self, text: impl Into<String>) -> Self {
        self.confirm_text = Some(text.into());
        self
    }

    /// Time until the plan has to be made again.
    pub fn remaining(&self) -> Duration {
        LIFETIME.saturating_sub(self.created.elapsed())
    }

    pub fn is_expired(&self) -> bool {
        self.remaining().is_zero()
    }

    /// Accepts the plan. `typed` is what the user entered; it only matters for plans with high risk.
    pub fn confirm(self, typed: &str) -> Result<ConfirmedPlan> {
        if self.is_expired() {
            return Err(Error::stale("計画の有効期限（10 分）が切れました"));
        }
        if let Some(wanted) = &self.confirm_text
            && typed.trim() != wanted
        {
            return Err(Error::blocked(format!("確認のため「{wanted}」と入力してください")));
        }
        Ok(ConfirmedPlan(self))
    }

    /// The preview as JSON, for the MCP server.
    pub fn to_json(&self) -> Value {
        json!({
            "title": self.title,
            "risk": self.risk.key(),
            "target": {
                "serial": self.binding.serial,
                "mode": self.binding.mode,
                "gpt_fingerprint": self.binding.gpt_fingerprint,
                "windows": self.binding.windows,
            },
            "steps": self.steps.iter().map(|s| json!({ "title": s.title, "commands": s.commands })).collect::<Vec<_>>(),
            "warnings": self.warnings,
            "partition_changes": self.changes,
            "expires_in_seconds": self.remaining().as_secs(),
            "requires_typed_confirmation": self.confirm_text.is_some(),
            "executed": false,
        })
    }
}

fn phone_binding(device: &Device, pair: Option<&GptPair>) -> Binding {
    Binding {
        serial: Some(device.serial.clone()),
        mode: Some(device.mode),
        gpt_fingerprint: pair.map(|p| p.primary.fingerprint()),
        windows: None,
    }
}

fn windows_binding(target: &WinTarget) -> Binding {
    Binding { windows: Some(target.label()), ..Binding::default() }
}

fn require_mode(device: &Device, wanted: DeviceMode) -> Result<()> {
    if device.mode == wanted {
        Ok(())
    } else {
        Err(Error::invalid(format!("端末を「{wanted}」にしてください（現在: 「{}」）", device.mode)))
    }
}

/// Builds the command lines shown in previews. Never runs anything.
fn preview_phone(device: &Device) -> Result<Phone> {
    Phone::new(std::sync::Arc::new(crate::runner::MockRunner::new()), &device.serial)
}

// ---------------------------------------------------------------------------------------------- phone

pub fn reboot(device: &Device, target: RebootTarget) -> Result<OperationPlan> {
    if !(device.mode.has_shell() || device.mode == DeviceMode::Fastboot) {
        return Err(Error::invalid(format!("「{}」の端末は再起動できません", device.mode)));
    }
    let command = preview_phone(device)?.reboot_spec(device.mode, target).preview();
    Ok(OperationPlan::new(
        format!("再起動（{}）", target.label()),
        Risk::Low,
        phone_binding(device, None),
        vec![Step::new("端末を再起動する", vec![command])],
        Action::Reboot { from: device.mode, target },
    ))
}

pub fn gadget_letters(
    device: &Device,
    pair: &GptPair,
    volumes: &crate::winrm::Volumes,
    mount: bool,
) -> Result<OperationPlan> {
    require_mode(device, DeviceMode::Recovery)?;
    let disk = volumes
        .gadget
        .as_ref()
        .filter(|d| volumes.gadget_disks == 1 && d.matches(pair))
        .ok_or_else(|| Error::blocked("選択端末と USB ディスクの GPT が一致しません"))?;
    let mut desired = [None; 2];
    if mount {
        let mut free = disk.free.iter().copied().filter(|l| {
            l.is_ascii_uppercase() && *l != crate::guard::host_system_drive() && !disk.letters.contains(&Some(*l))
        });
        for (out, old) in desired.iter_mut().zip(disk.letters) {
            *out = Some(old.or_else(|| free.next()).ok_or_else(|| Error::blocked("空きドライブ文字がありません"))?);
        }
    }
    if desired == disk.letters || (mount && desired[0] == desired[1]) {
        return Err(Error::invalid("ドライブ文字の変更対象がありません"));
    }
    let mut steps = Vec::new();
    for (i, name) in ["WIN", "ESP"].iter().enumerate() {
        if disk.letters[i] != desired[i] {
            let letter = desired[i].or(disk.letters[i]).unwrap();
            if !letter.is_ascii_uppercase() || letter == crate::guard::host_system_drive() {
                return Err(Error::blocked("不正なドライブ文字"));
            }
            let verb = if mount { "Add" } else { "Remove" };
            steps.push(Step::new(format!("{name}  {letter}:"), vec![format!("{verb}-PartitionAccessPath  {letter}:")]));
        }
    }
    Ok(OperationPlan::new(
        if mount { "WIN / ESP をマウント" } else { "マウント解除" },
        Risk::Medium,
        phone_binding(device, Some(pair)),
        steps,
        Action::Letters { disk: Box::new(disk.clone()), desired },
    )
    .warn(format!(
        "USB Gadget GPT {} ・ ドライブ文字のみ変更。取り外し前に Windows で安全に取り外してください。",
        disk.disk
    )))
}

pub fn online_gadget(device: Option<&Device>, volumes: &crate::winrm::Volumes) -> Result<OperationPlan> {
    if let Some(device) = device {
        require_mode(device, DeviceMode::Recovery)?;
    }
    if volumes.gadget.is_some() || volumes.gadget_disks != 0 {
        return Err(Error::invalid("USB Gadget はすでにオンラインです"));
    }
    if volumes.offline_gadget_disks == 0 {
        return Err(Error::blocked("オフラインの USB Gadget が検出されていません"));
    }
    if volumes.offline_gadget_disks > 1 {
        return Err(Error::blocked("オフラインの USB Gadget が複数接続されています"));
    }
    let disk_number = volumes
        .offline_gadget_disk
        .ok_or_else(|| Error::blocked("オフラインの USB Gadget のディスク番号を特定できません"))?;
    let mut binding = device.map(|d| phone_binding(d, None)).unwrap_or_default();
    binding.windows = Some(format!("USB Gadget ディスク {disk_number}"));
    Ok(OperationPlan::new(
        "USB Gadget をオンライン化",
        Risk::Medium,
        binding,
        vec![Step::new(
            format!("USB Gadget（ディスク {disk_number}）をオンラインにする"),
            vec![format!("Set-Disk -Number {disk_number} -IsOffline $false")],
        )],
        Action::OnlineGadget { disk_number },
    )
    .warn("対象が USB File-Stor Gadget かつ非システム・非ブートディスクであることを再確認してオンライン化します。")
    .warn("オンライン化後、Windows が「フォーマットしますか？」と表示しても必ずキャンセルしてください。"))
}
pub fn mass_storage(device: &Device) -> Result<OperationPlan> {
    mass_storage_with_profile(device, &DeviceProfile::spacewar())
}

pub fn mass_storage_with_profile(device: &Device, profile: &DeviceProfile) -> Result<OperationPlan> {
    if !profile.storage.mass_storage_supported {
        return Err(Error::blocked(format!(
            "プロファイル「{}」では Recovery USB Mass Storage は無効です",
            profile.display_name
        )));
    }
    require_mode(device, DeviceMode::Recovery)?;
    let script = MASS_STORAGE_SCRIPT
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let serial = &device.serial;
    Ok(OperationPlan::new(
        "USB Gadget (Mass Storage) を有効化",
        Risk::Medium,
        phone_binding(device, None),
        vec![
            Step::new("スクリプトを端末の RAM に送る", vec![format!("adb -s {serial} push ms_on.sh /tmp/woa_ms_on.sh")]),
            Step::new("実行する（sh /tmp/woa_ms_on.sh）", script),
            Step::new(
                "LUN と UDC を読み戻して確認する",
                vec![
                    format!("lun.0/file == /dev/block/{}", profile.storage.disk),
                    format!("g1/UDC == {}", profile.storage.udc),
                ],
            ),
        ],
        Action::MassStorage,
    )
    .warn("端末のディスク全体が PC に見えます。Windows が「フォーマットしますか？」と聞いてきても、必ずキャンセルしてください")
    .warn("終わったら、エクスプローラーで「取り出し」をしてからケーブルを抜いてください"))
}

/// Starts an image from the library from RAM.
pub fn fastboot_boot(device: &Device, entry: &uefi::Entry, path: &Path) -> Result<OperationPlan> {
    fastboot_boot_with_profile(device, entry, path, &DeviceProfile::spacewar())
}

pub fn fastboot_boot_with_profile(
    device: &Device,
    entry: &uefi::Entry,
    path: &Path,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    if !profile.uefi.fastboot_boot_supported {
        return Err(Error::blocked(format!(
            "プロファイル「{}」では fastboot boot (RAM 起動) はサポート対象外です",
            profile.display_name
        )));
    }
    require_mode(device, DeviceMode::Fastboot)?;
    let path = path.to_str().ok_or_else(|| Error::invalid("イメージのパスを扱えません"))?;
    let command = preview_phone(device)?.boot_spec(path).preview();
    let plan = OperationPlan::new(
        format!("RAM から起動: {}", entry.file),
        Risk::Low,
        phone_binding(device, None),
        vec![
            Step::new("イメージの SHA-256 を照合する", vec![format!("sha256 == {}", entry.info.sha256)]),
            Step::new("RAM から起動する（端末には書き込まない）", vec![command]),
        ],
        Action::Boot { sha256: entry.info.sha256.clone() },
    );
    let needs_fix_tag = profile.uefi.required_fix_tag.as_deref().filter(|t| !t.is_empty());
    let has_required_tag = needs_fix_tag.is_none_or(|tag| entry.tags.iter().any(|t| t == tag));
    Ok(if has_required_tag {
        plan
    } else {
        let label = profile.uefi.required_fix_label.as_deref().unwrap_or("IRM 修正");
        plan.warn(format!(
            "{label}入りと確認できていないイメージです。8 コアのままだと、バグチェック 0x101 で止まることがあります"
        ))
    })
}

pub fn partition_backup(device: &Device, pair: &GptPair, partitions: &[String]) -> Result<OperationPlan> {
    require_mode(device, DeviceMode::Recovery)?;
    backup::check_selection(&pair.primary, partitions)?;
    let phone = preview_phone(device)?;
    let table = &pair.primary;
    let sector = pair.geometry.sector_size;
    let mut total = 0;
    let mut commands = Vec::new();
    let mut read = |first, count| {
        total += count * u64::from(sector);
        let command = crate::device::DeviceShell::ReadBlocks { sector_size: sector, start: first, count };
        commands.push(phone.shell_spec(&command).preview());
    };
    for region in [table.primary_region(), table.backup_region(pair.geometry.total_lbas)] {
        read(region.start, region.end - region.start);
    }
    for p in partitions.iter().filter_map(|n| table.partition(n)) {
        read(p.first_lba, p.size_lbas());
    }
    let title = if partitions.is_empty() { "GPT".to_owned() } else { format!("GPT と {}", partitions.join("、")) };
    Ok(OperationPlan::new(
        format!("バックアップ: {title}"),
        Risk::Low,
        phone_binding(device, Some(pair)),
        vec![
            Step::new(format!("端末から読み出す（合計 {}）", human_size(total)), commands),
            Step::new("SHA-256 を計算し、manifest.json を書く", Vec::new()),
        ],
        Action::Backup { partitions: partitions.to_vec() },
    ))
}

pub fn restore_partition(device: &Device, pair: &GptPair, saved: &Backup, partition: &str) -> Result<OperationPlan> {
    restore_partition_with_profile(device, pair, saved, partition, &DeviceProfile::spacewar())
}

pub fn restore_partition_with_profile(
    device: &Device,
    pair: &GptPair,
    saved: &Backup,
    partition: &str,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    crate::guard::ensure_restorable_for(partition, profile)?;
    require_mode(device, DeviceMode::Recovery)?;
    let (window, file) = backup::check_partition_restore(&device.serial, pair, saved, partition)?;
    let phone = preview_phone(device)?;
    let write = phone.shell_spec(&crate::device::DeviceShell::write(&window)).preview();
    let mut plan = OperationPlan::new(
        format!("パーティションを書き戻す: {partition}"),
        Risk::High,
        phone_binding(device, Some(pair)),
        vec![
            Step::new("バックアップの SHA-256 を照合する", vec![format!("{} == {}", file.file_name, file.sha256)]),
            Step::new("現在の内容を PC に自動でバックアップする", Vec::new()),
            Step::new(format!("{} を 64 MiB ずつ書き込む", human_size(file.size_bytes)), vec![write]),
            Step::new("全体を読み戻して SHA-256 を照合する", Vec::new()),
        ],
        Action::RestorePartition { backup: saved.clone(), partition: partition.to_owned() },
    )
    .warn(format!("{partition} の現在の内容は上書きされます。途中でケーブルを抜かないでください"))
    .typed(partition);
    if saved.manifest.layout_fingerprint != pair.primary.fingerprint() {
        plan = plan.warn("バックアップしたときとパーティション構成が違います。大きさは一致しています");
    }
    if profile.support_tier != crate::profile::SupportTier::Verified {
        plan = plan.warn(format!("プロファイル「{}」は実機未検証（実験的/汎用）です", profile.display_name));
    }
    Ok(plan)
}

pub fn restore_table(device: &Device, pair: &GptPair, saved: &Backup) -> Result<OperationPlan> {
    restore_table_with_profile(device, pair, saved, &DeviceProfile::spacewar())
}

pub fn restore_table_with_profile(
    device: &Device,
    pair: &GptPair,
    saved: &Backup,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    require_mode(device, DeviceMode::Recovery)?;
    let table = backup::check_table_restore(&device.serial, pair, saved)?;
    let changes = gpt::diff(&pair.primary, &table.primary);
    if changes.is_empty() && pair.consistent() {
        return Err(Error::invalid("現在の GPT と同じ内容です。書き戻す必要はありません"));
    }
    for c in &changes {
        if crate::guard::is_frozen_for(&c.name, profile) {
            return Err(Error::blocked(format!("凍結パーティション {} の境界が変わるため拒否しました", c.name)));
        }
    }
    let mut plan = OperationPlan::new(
        "GPT を書き戻す",
        Risk::High,
        phone_binding(device, Some(pair)),
        table_steps(pair, &table.primary),
        Action::RestoreTable { backup: saved.clone() },
    )
    .warn("パーティションの境界が変わると、中のデータは読めなくなります")
    .warn("終わったら、リカバリを再起動してから次の操作に進んでください")
    .typed("GPT");
    if profile.support_tier != crate::profile::SupportTier::Verified {
        plan = plan.warn(format!(
            "プロファイル「{}」は実機未検証です。容量バリアント一致を必ず確認してください",
            profile.display_name
        ));
    }
    plan.changes = changes;
    Ok(plan)
}

fn table_steps(pair: &GptPair, table: &gpt::GptTable) -> Vec<Step> {
    let last = pair.geometry.total_lbas - 1;
    let tail = table.backup_region(pair.geometry.total_lbas);
    vec![
        Step::new("現在の GPT を PC に自動でバックアップする", Vec::new()),
        Step::new(
            "ディスク末尾の GPT を先に、先頭の GPT を後に書く",
            vec![
                format!("LBA {}–{}: バックアップのエントリ", tail.start, last - 1),
                format!("LBA {last}: バックアップのヘッダー"),
                format!(
                    "LBA {}–{}: プライマリのエントリ",
                    table.header.partition_entry_lba,
                    table.primary_region().end - 1
                ),
                "LBA 0–1: MBR とプライマリのヘッダー".into(),
            ],
        ),
        Step::new("両方を読み戻し、CRC と内容を照合する", Vec::new()),
    ]
}

// -------------------------------------------------------------------------------------------- Windows

fn op_lines(ops: &[SystemOp]) -> Vec<String> {
    ops.iter().map(SystemOp::describe).collect()
}

fn safety_step(target: &WinTarget) -> Step {
    let place = if target.is_offline() {
        "変更するハイブと BCD のコピーを、同じフォルダに .bak として残す"
    } else {
        "変更するキーと BCD を C:\\ProgramData\\WoAToolbox に書き出す"
    };
    Step::new(place, Vec::new())
}

fn windows_plan(title: String, target: &WinTarget, ops: &[SystemOp], action: Action) -> OperationPlan {
    let plan = OperationPlan::new(
        title,
        Risk::Medium,
        windows_binding(target),
        vec![
            safety_step(target),
            Step::new(format!("{} 件の変更を適用し、1 件ずつ読み戻す", ops.len()), op_lines(ops)),
        ],
        action,
    );
    if target.is_offline() {
        plan.warn("実行中は端末のケーブルを抜かないでください。終わったら「取り出し」をしてから抜いてください")
    } else {
        plan
    }
}

pub fn repair(
    target: &WinTarget,
    facts: &Snapshot,
    report: &Report,
    selected: &[String],
    config: Option<&ConfigBackup>,
) -> Result<OperationPlan> {
    repair_with_profile(target, facts, report, selected, config, &DeviceProfile::spacewar())
}

pub fn repair_with_profile(
    target: &WinTarget,
    facts: &Snapshot,
    report: &Report,
    selected: &[String],
    config: Option<&ConfigBackup>,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    if selected.is_empty() {
        return Err(Error::invalid("修復する項目を選んでください"));
    }
    let ops = doctor::repair_ops_with_profile(facts, report, selected, config, profile)?;
    Ok(windows_plan(
        format!("診断結果の修復（{} 項目）", selected.len()),
        target,
        &ops,
        Action::Repair {
            target: target.clone(),
            selected: selected.to_vec(),
            config: config.cloned(),
            ops: ops.clone(),
            profile: Box::new(profile.clone()),
        },
    ))
}

pub fn config_backup(target: &WinTarget) -> OperationPlan {
    config_backup_with_profile(target, &DeviceProfile::spacewar())
}

pub fn config_backup_with_profile(target: &WinTarget, profile: &DeviceProfile) -> OperationPlan {
    OperationPlan::new(
        "Wi-Fi・レジストリ構成のバックアップ",
        Risk::Low,
        windows_binding(target),
        vec![Step::new(
            "再インストールで失われるキーを PC に書き出す",
            vec![
                "reg export Services\\QcTrEE\\Parameters".into(),
                "reg export Enum\\ACPI\\QCOM06E0 (PILC)".into(),
                "reg export Enum\\ACPI\\QCOM0AE2 (WPSS)".into(),
                "reg export Enum\\ACPI\\QCOM0A20 (SSDD)".into(),
                "reg export Control\\Class\\{4d36e972-…}\\NNNN (WLAN)".into(),
                "bcdedit /enum all".into(),
            ],
        )],
        Action::ConfigBackup { target: target.clone(), profile: Box::new(profile.clone()) },
    )
}

pub fn config_restore(target: &WinTarget, facts: &Snapshot, config: &ConfigBackup) -> Result<OperationPlan> {
    config_restore_with_profile(target, facts, config, &DeviceProfile::spacewar())
}

pub fn config_restore_with_profile(
    target: &WinTarget,
    facts: &Snapshot,
    config: &ConfigBackup,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    let ops = config.restore_ops_with_profile(facts, profile)?;
    if ops.is_empty() {
        return Err(Error::invalid("書き戻せるファイルがありません"));
    }
    Ok(windows_plan(
        "Wi-Fi・レジストリ構成の復元".into(),
        target,
        &ops,
        Action::ConfigRestore {
            target: target.clone(),
            config: config.clone(),
            ops: ops.clone(),
            profile: Box::new(profile.clone()),
        },
    )
    .warn("必ずこの端末で作ったバックアップを使ってください"))
}

pub fn driver_change(target: &WinTarget, facts: &epinephrine::Facts, change: &Change) -> Result<OperationPlan> {
    driver_change_with_profile(target, facts, change, &DeviceProfile::spacewar())
}

pub fn driver_change_with_profile(
    target: &WinTarget,
    facts: &epinephrine::Facts,
    change: &Change,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    let ops = epinephrine::change_ops_with_profile(facts, change, profile)?;
    let mut plan = windows_plan(
        change.title(),
        target,
        &ops,
        Action::Driver {
            target: target.clone(),
            change: change.clone(),
            ops: ops.clone(),
            profile: Box::new(profile.clone()),
        },
    );
    plan.warnings.extend(change.warnings());
    Ok(plan)
}

// -------------------------------------------------------------------------------------------- wizards

/// Back to LineageOS: restore the Android partition table, then sideload.
pub fn return_to_android(device: &Device, pair: &GptPair, saved: &Backup, zip: &Path) -> Result<OperationPlan> {
    return_to_android_with_profile(device, pair, saved, zip, &DeviceProfile::spacewar())
}

pub fn return_to_android_with_profile(
    device: &Device,
    pair: &GptPair,
    saved: &Backup,
    zip: &Path,
    profile: &DeviceProfile,
) -> Result<OperationPlan> {
    require_mode(device, DeviceMode::Recovery)?;
    if pair.primary.layout() != Layout::Woa {
        return Err(Error::invalid(format!("現在の GPT は「{}」です。戻す必要はありません", pair.primary.layout())));
    }
    let table = backup::check_table_restore(&device.serial, pair, saved)?;
    if table.primary.layout() != Layout::Stock {
        return Err(Error::invalid("選んだバックアップは Android の構成ではありません"));
    }
    let changes = gpt::diff(&pair.primary, &table.primary);
    for c in &changes {
        if crate::guard::is_frozen_for(&c.name, profile) {
            return Err(Error::blocked(format!("凍結パーティション {} の境界が変わるため拒否しました", c.name)));
        }
    }
    let is_zip = zip.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !(is_zip && zip.is_file()) {
        return Err(Error::invalid(format!("LineageOS の zip が見つかりません: {}", zip.display())));
    }
    let mut steps = table_steps(pair, &table.primary);
    let serial = &device.serial;
    steps.push(Step::new("リカバリを再起動して待つ", vec![format!("adb -s {serial} reboot recovery")]));
    steps.push(Step::new("端末で「Apply update」→「Apply from ADB」を選ぶ（手作業）", Vec::new()));
    let phone = preview_phone(device)?;
    steps.push(Step::new("LineageOS を送る", vec![phone.sideload_spec(&zip.display().to_string()).preview()]));
    let mut plan = OperationPlan::new(
        "LineageOS に戻す",
        Risk::High,
        phone_binding(device, Some(pair)),
        steps,
        Action::ReturnToAndroid { backup: saved.clone(), zip: zip.to_owned() },
    )
    .warn("Windows と、その中のデータはすべて消えます")
    .warn("userdata の大きさが変わるため、LineageOS の起動前にリカバリで「Factory reset」が必要です")
    .typed("LINEAGE");
    if profile.support_tier != crate::profile::SupportTier::Verified {
        plan = plan.warn(format!("プロファイル「{}」は実機未検証です", profile.display_name));
    }
    plan.changes = changes;
    Ok(plan)
}

pub fn install_windows(request: &InstallRequest) -> Result<OperationPlan> {
    let steps = request.steps()?;
    let mut plan = OperationPlan::new(
        format!("Windows をインストール ({})", request.profile.display_name),
        Risk::High,
        Binding { windows: Some(request.target_label()), ..Binding::default() },
        steps.into_iter().map(|(title, commands)| Step::new(title, commands)).collect(),
        Action::InstallWindows(Box::new(request.clone())),
    )
    .warn(format!("{} に Windows を展開します。空の NTFS ボリュームであることを確認してください", request.win_drive()))
    .warn("イメージの展開には 30 分以上かかることがあります。途中でケーブルを抜かないでください")
    .typed(request.win_drive());
    if request.profile.support_tier != crate::profile::SupportTier::Verified {
        plan = plan.warn(format!(
            "プロファイル「{}」は実機未検証です。対象機種とドライバー構成を確認してください",
            request.profile.display_name
        ));
    }
    Ok(plan)
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
