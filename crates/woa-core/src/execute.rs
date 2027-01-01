//! Running confirmed plans. Every action checks again that the target is what the plan was made for.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::backup;
use crate::device::{DeviceMode, Phone};
use crate::doctor::{self, Applied, ConfigBackup, Status, SystemOp};
use crate::epinephrine;
use crate::logging::AuditLog;
use crate::plan::{Action, Binding, ConfirmedPlan};
use crate::profile::DeviceProfile;
use crate::runner::CommandRunner;
use crate::uefi::Library;
use crate::winrm::{PowerShell, WinTarget};
use crate::{Error, Result, wizard};

/// What the user sees while a plan runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub message: String,
    /// Bytes or steps done, and the total.
    pub amount: Option<(u64, u64)>,
}

impl Progress {
    pub fn note(message: impl Into<String>) -> Self {
        Self { message: message.into(), amount: None }
    }
}

pub type Report<'a> = dyn FnMut(Progress) + 'a;

/// What came out, in sentences for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub lines: Vec<String>,
    /// A folder that was made.
    pub folder: Option<PathBuf>,
}

impl Outcome {
    pub(crate) fn line(text: impl Into<String>) -> Self {
        Self { lines: vec![text.into()], folder: None }
    }
}

pub struct Executor {
    runner: Arc<dyn CommandRunner>,
    log: Arc<AuditLog>,
    /// Backups and the image library live here.
    data_dir: PathBuf,
    backups: PathBuf,
    images: PathBuf,
    poll: Duration,
}

/// Where partition backups go.
pub fn backup_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

pub fn config_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("config-backups")
}

pub fn library_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("uefi")
}

impl Executor {
    pub fn new(runner: Arc<dyn CommandRunner>, log: Arc<AuditLog>, data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Self {
            runner,
            log,
            backups: backup_dir(&data_dir),
            images: library_dir(&data_dir),
            data_dir,
            poll: Duration::from_secs(1),
        }
    }

    pub fn with_folders(mut self, backups: PathBuf, images: PathBuf) -> Self {
        self.backups = backups;
        self.images = images;
        self
    }
    /// Shorter waits, for the tests and the simulated phone.
    pub fn with_poll_interval(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    fn shell(&self) -> PowerShell {
        PowerShell::new(self.runner.clone())
    }

    /// The phone of the plan, after checking mode and partition table.
    fn phone(&self, binding: &Binding) -> Result<Phone> {
        let serial = binding.serial.as_deref().ok_or_else(|| Error::invalid("計画に端末がありません"))?;
        let phone = Phone::new(self.runner.clone(), serial)?.with_poll_interval(self.poll);
        if let Some(mode) = binding.mode {
            phone.require_mode(mode)?;
        }
        if let Some(wanted) = &binding.gpt_fingerprint
            && phone.gpt()?.primary.fingerprint() != *wanted
        {
            return Err(Error::stale("端末の GPT が計画を作ったときから変わっています"));
        }
        Ok(phone)
    }

    /// Runs a plan. Stops at the first error.
    pub fn run(&self, plan: ConfirmedPlan, report: &mut Report<'_>) -> Result<Outcome> {
        let ConfirmedPlan(plan) = plan;
        // Time may have passed between the confirmation and the start.
        if plan.is_expired() {
            return Err(Error::stale("計画の有効期限（10 分）が切れました"));
        }
        self.log.info(format!("実行開始: {}", plan.title));
        let result = self.dispatch(&plan.binding, plan.action, report);
        match &result {
            Ok(outcome) => {
                self.log.info(format!("完了: {}\n{}", plan.title, outcome.lines.join("\n")));
            }
            Err(e) => self.log.error(format!("失敗: {} — {e}", plan.title)),
        }
        result
    }

    fn dispatch(&self, binding: &Binding, action: Action, report: &mut Report<'_>) -> Result<Outcome> {
        let backups = self.backups.clone();
        match action {
            Action::Reboot { from, target } => {
                self.phone(binding)?.reboot(from, target)?;
                Ok(Outcome::line(format!("再起動しました（{}）", target.label())))
            }
            Action::Letters { disk, desired } => {
                let phone = self.phone(binding)?;
                if !matches!(phone.mass_storage()?,crate::device::MassStorage::On(ref path) if path=="/dev/block/sda")
                    || !disk.matches(&phone.gpt()?)
                {
                    return Err(Error::stale("Recovery USB Gadget の構成が変わりました"));
                }
                disk.change(&self.shell(), desired)?;
                Ok(Outcome::line("ドライブ文字を変更しました"))
            }
            Action::OnlineGadget { disk_number } => {
                if binding.serial.is_some() {
                    let phone = self.phone(binding)?;
                    if !matches!(phone.mass_storage()?, crate::device::MassStorage::On(ref path) if path == "/dev/block/sda")
                    {
                        return Err(Error::stale("Recovery USB Gadget の構成が変わりました"));
                    }
                }
                report(Progress::note(format!("ディスク {disk_number} をオンラインにしています")));
                crate::winrm::Volumes::bring_online(&self.shell(), disk_number)?;
                Ok(Outcome::line(format!("USB Gadget（ディスク {disk_number}）をオンラインにしました")))
            }
            Action::MassStorage => {
                let phone = self.phone(binding)?;
                report(Progress::note("Mass Storage を有効にしています"));
                phone.enable_mass_storage()?;
                Ok(Outcome::line("PC に端末のディスクを接続しました（LUN と UDC を確認済み）"))
            }
            Action::Boot { sha256 } => {
                let path = Library::new(self.images.clone()).verified_path(&sha256)?;
                let phone = self.phone(binding)?;
                report(Progress::note("イメージを送っています"));
                let path = path.to_str().ok_or_else(|| Error::invalid("イメージのパスを扱えません"))?;
                phone.boot(path)?;
                Ok(Outcome::line("RAM から起動しました。端末には何も書き込んでいません"))
            }
            Action::Backup { partitions } => {
                let phone = self.phone(binding)?;
                let made = backup::create(&phone, &backups, "backup", &partitions, &mut bytes(report))?;
                Ok(Outcome {
                    lines: vec![format!(
                        "{} 個のファイルを {} に保存しました",
                        made.manifest.files.len(),
                        made.dir.display()
                    )],
                    folder: Some(made.dir),
                })
            }
            Action::RestorePartition { backup, partition } => {
                let phone = self.phone(binding)?;
                let before = backup::restore_partition(&phone, &backup, &partition, &backups, &mut bytes(report))?;
                Ok(Outcome {
                    lines: vec![
                        format!("{partition} を書き戻し、全体の読み戻しも一致しました"),
                        format!("書き込み前の内容: {}", before.dir.display()),
                    ],
                    folder: Some(before.dir),
                })
            }
            Action::RestoreTable { backup } => {
                let phone = self.phone(binding)?;
                let before = backup::restore_table(&phone, &backup, &backups, &mut bytes(report))?;
                Ok(Outcome {
                    lines: vec![
                        "GPT を書き戻し、両方の写しが一致することを確認しました。リカバリを再起動してください".into(),
                        format!("書き込み前の GPT: {}", before.dir.display()),
                    ],
                    folder: Some(before.dir),
                })
            }
            Action::Repair { target, selected, config, ops, profile } => {
                report(Progress::note("現在の状態を確認しています"));
                let (facts, before) = doctor::diagnose_with_profile(&self.shell(), &target, &profile)?;
                let now = doctor::repair_ops_with_profile(&facts, &before, &selected, config.as_ref(), &profile)
                    .map_err(|e| Error::stale(e.to_string()))?;
                self.apply(&target, &facts.control_set, &ops, &now, &profile, report)?;
                report(Progress::note("もう一度診断しています"));
                let (_, after) = doctor::diagnose_with_profile(&self.shell(), &target, &profile)?;
                let left: Vec<String> = selected
                    .iter()
                    .filter_map(|id| after.check(id))
                    .filter(|c| matches!(c.status, Status::Warn | Status::Fail))
                    .map(|c| format!("{}: {}", c.title, c.detail))
                    .collect();
                if left.is_empty() {
                    Ok(Outcome::line(format!("{} 項目を修復し、再診断でも正常でした", selected.len())))
                } else {
                    Err(Error::Io(format!("適用しましたが、再診断でまだ正常ではありません: {}", left.join(" / "))))
                }
            }
            Action::ConfigBackup { target, profile } => {
                report(Progress::note("レジストリを書き出しています"));
                let (saved, skipped) =
                    ConfigBackup::create_with_profile(&self.shell(), &target, &config_dir(&self.data_dir), &profile)?;
                let mut lines =
                    vec![format!("{} 個のキーを {} に保存しました", saved.files.len(), saved.dir.display())];
                if !skipped.is_empty() {
                    lines.push(format!("端末に無かったもの: {}", skipped.join(", ")));
                }
                Ok(Outcome { lines, folder: Some(saved.dir) })
            }
            Action::ConfigRestore { target, config, ops, profile } => {
                report(Progress::note("現在の状態を確認しています"));
                let facts = doctor::collect_with_profile(&self.shell(), &target, &profile)?;
                let now = config.restore_ops_with_profile(&facts, &profile)?;
                self.apply(&target, &facts.control_set, &ops, &now, &profile, report)?;
                Ok(Outcome::line("構成を書き戻しました。端末を再起動すると反映されます"))
            }
            Action::Driver { target, change, ops, profile } => {
                report(Progress::note("現在の状態を確認しています"));
                let facts = epinephrine::collect_with_profile(&self.shell(), &target, &profile)?;
                let now = epinephrine::change_ops_with_profile(&facts, &change, &profile)?;
                let applied = self.apply(&target, &facts.control_set, &ops, &now, &profile, report)?;
                let mut outcome = Outcome::line(format!("{}: 完了しました", change.title()));
                if applied.done.iter().any(|l| l == "restart required") {
                    outcome.lines.push("Windows の再起動が必要です".into());
                }
                Ok(outcome)
            }
            Action::ReturnToAndroid { backup, zip } => {
                let phone = self.phone(binding)?;
                wizard::return_to_android(&phone, &backup, &zip, &backups, report)
            }
            Action::InstallWindows(request) => wizard::install_windows(&self.runner, &request, report),
        }
    }

    /// Applies `planned` when the current state still leads to the same changes.
    fn apply(
        &self,
        target: &WinTarget,
        control_set: &str,
        planned: &[SystemOp],
        now: &[SystemOp],
        profile: &DeviceProfile,
        report: &mut Report<'_>,
    ) -> Result<Applied> {
        if planned != now {
            return Err(Error::stale("Windows の状態が計画を作ったときから変わっています"));
        }
        report(Progress::note(format!("{} 件の変更を適用しています", planned.len())));
        apply_checked_with_profile(&self.shell(), target, control_set, planned, profile, Some(&self.log))
    }
}

pub(crate) fn apply_checked_with_profile(
    shell: &PowerShell,
    target: &WinTarget,
    control_set: &str,
    ops: &[SystemOp],
    profile: &DeviceProfile,
    log: Option<&AuditLog>,
) -> Result<Applied> {
    let applied = doctor::apply_with_profile(shell, target, control_set, ops, profile)?;
    if let Some(log) = log {
        log.info(format!("適用した変更:\n{}", applied.done.join("\n")));
    }
    if applied.error.is_empty() {
        Ok(applied)
    } else {
        let done = applied.done.iter().filter(|l| !l.starts_with("backup: ")).count();
        Err(Error::Io(format!("{} 件中 {done} 件で止まりました: {}", ops.len(), applied.error)))
    }
}

/// Adapts byte counts of the backup code. Reports once per percent, not once per block.
pub(crate) fn bytes<'a>(report: &'a mut Report<'_>) -> impl FnMut(&str, u64, u64) + 'a {
    let mut last = (String::new(), u64::MAX);
    move |name, done, total| {
        let percent = (done * 100).checked_div(total).unwrap_or(100);
        if last.0 != name || last.1 != percent {
            last = (name.to_owned(), percent);
            report(Progress { message: name.to_owned(), amount: Some((done, total)) });
        }
    }
}

/// Modes in which the recovery has come back after a restart.
pub(crate) fn is_recovery(mode: DeviceMode) -> bool {
    matches!(mode, DeviceMode::Recovery | DeviceMode::Sideload)
}

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;
