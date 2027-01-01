//! The two long procedures: installing Windows from the PC, and going back to LineageOS.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::backup::{self, Backup};
use crate::device::{DeviceMode, Phone, RebootTarget};
use crate::doctor::{self, ConfigBackup};
use crate::execute::{self, Outcome, Progress, Report};
use crate::profile::{DeviceProfile, SupportTier};
use crate::runner::{CommandRunner, CommandSpec};
use crate::winrm::{PowerShell, Volumes, WinTarget};
use crate::{Error, Result};

const RECOVERY_LIMIT: Duration = Duration::from_secs(180);
/// The user has to pick two menu entries on the phone.
const SIDELOAD_LIMIT: Duration = Duration::from_secs(600);

pub(crate) fn return_to_android(
    phone: &Phone,
    backup: &Backup,
    zip: &Path,
    safety: &Path,
    report: &mut Report<'_>,
) -> Result<Outcome> {
    let zip = zip.to_str().ok_or_else(|| Error::invalid("zip のパスを扱えません"))?;
    let before = backup::restore_table(phone, backup, safety, &mut execute::bytes(report))?;
    let saved = format!("GPT は書き換え済みです。書き込み前の GPT: {}", before.dir.display());
    let after = (|| {
        report(Progress::note("リカバリを再起動しています"));
        phone.reboot(DeviceMode::Recovery, RebootTarget::Recovery)?;
        if phone.wait_for(execute::is_recovery, RECOVERY_LIMIT)? != DeviceMode::Sideload {
            report(Progress::note("端末で「Apply update」→「Apply from ADB」を選んでください"));
            phone.wait_for(|m| m == DeviceMode::Sideload, SIDELOAD_LIMIT)?;
        }
        report(Progress::note("LineageOS を送っています（数分かかります）"));
        phone.sideload(zip)
    })();
    match after {
        Ok(()) => Ok(Outcome {
            lines: vec!["LineageOS を送りました。リカバリで「Factory reset」をしてから起動してください".into(), saved],
            folder: Some(before.dir),
        }),
        Err(e) => Err(Error::Io(format!("{e}（{saved}）"))),
    }
}

/// What to install and where. Paths of the volumes are separate from the letters so that tests can use folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRequest {
    win: char,
    esp: char,
    win_root: PathBuf,
    esp_root: PathBuf,
    pub wim: PathBuf,
    pub index: u32,
    pub drivers: Option<PathBuf>,
    pub unattend: Option<PathBuf>,
    pub config: Option<ConfigBackup>,
    pub profile: DeviceProfile,
}

impl InstallRequest {
    pub fn new(win: &str, esp: &str, wim: impl Into<PathBuf>, index: u32) -> Result<Self> {
        let WinTarget::Offline { win, esp: Some(esp) } = WinTarget::offline(win, Some(esp))? else {
            return Err(Error::invalid("ESP のドライブを指定してください"));
        };
        Ok(Self {
            win,
            esp,
            win_root: format!("{win}:\\").into(),
            esp_root: format!("{esp}:\\").into(),
            wim: wim.into(),
            index: index.max(1),
            drivers: None,
            unattend: None,
            config: None,
            profile: DeviceProfile::spacewar(),
        })
    }

    pub fn with_profile(mut self, profile: DeviceProfile) -> Self {
        self.profile = profile;
        self
    }

    /// Uses folders instead of the drives. For tests and the simulated phone.
    pub fn with_roots(mut self, win_root: impl Into<PathBuf>, esp_root: impl Into<PathBuf>) -> Self {
        self.win_root = win_root.into();
        self.esp_root = esp_root.into();
        self
    }

    pub fn win_drive(&self) -> String {
        format!("{}:", self.win)
    }

    pub fn target_label(&self) -> String {
        self.target().label()
    }

    fn target(&self) -> WinTarget {
        WinTarget::Offline { win: self.win, esp: Some(self.esp) }
    }

    fn store(&self) -> PathBuf {
        self.esp_root.join("EFI").join("Microsoft").join("Boot").join("BCD")
    }

    fn info_spec(&self) -> CommandSpec {
        CommandSpec::new(
            "dism",
            ["/Get-WimInfo".to_owned(), format!("/WimFile:{}", self.wim.display()), format!("/Index:{}", self.index)],
        )
        .timeout(Duration::from_secs(300))
    }

    fn apply_spec(&self) -> CommandSpec {
        CommandSpec::new(
            "dism",
            [
                "/Apply-Image".to_owned(),
                format!("/ImageFile:{}", self.wim.display()),
                format!("/Index:{}", self.index),
                format!("/ApplyDir:{}:\\", self.win),
            ],
        )
        .no_timeout()
        .uninterruptible()
    }

    fn driver_spec(&self, drivers: &Path) -> CommandSpec {
        CommandSpec::new(
            "dism",
            [
                format!("/Image:{}:\\", self.win),
                "/Add-Driver".to_owned(),
                format!("/Driver:{}", drivers.display()),
                "/Recurse".into(),
                "/ForceUnsigned".into(),
            ],
        )
        .no_timeout()
        .uninterruptible()
    }

    fn bcdboot_spec(&self, source: &str) -> CommandSpec {
        CommandSpec::new("bcdboot", [source, "/s", &format!("{}:", self.esp), "/f", "UEFI"])
    }

    fn bcdedit_spec(&self, args: &[&str]) -> CommandSpec {
        let store = format!("{}:\\EFI\\Microsoft\\Boot\\BCD", self.esp);
        CommandSpec::new("bcdedit", ["/store", store.as_str()].iter().chain(args).copied())
    }

    fn boot_entries(&self) -> Vec<[String; 3]> {
        let win = format!("partition={}:", self.win);
        let esp = format!("partition={}:", self.esp);
        [
            ["{bootmgr}", "device", esp.as_str()],
            ["{default}", "device", win.as_str()],
            ["{default}", "osdevice", win.as_str()],
            ["{default}", "path", "\\Windows\\System32\\winload.efi"],
            ["{default}", "systemroot", "\\Windows"],
            ["{default}", "detecthal", "Yes"],
            ["{default}", "nx", "OptIn"],
            ["{default}", "testsigning", "on"],
            ["{default}", "nointegritychecks", "on"],
            ["{default}", "recoveryenabled", "No"],
            ["{default}", "bootstatuspolicy", "IgnoreAllFailures"],
        ]
        .map(|e| e.map(str::to_owned))
        .to_vec()
    }

    /// Checks files and folders on this PC.
    fn check(&self) -> Result<()> {
        if self.win_root.join("Windows").exists() {
            return Err(Error::blocked(format!("{} に Windows がもうあります。上書きはしません", self.win_drive())));
        }
        if !self.wim.is_file() {
            return Err(Error::invalid(format!("install.wim が見つかりません: {}", self.wim.display())));
        }
        if let Some(dir) = self.drivers.as_ref().filter(|d| !d.is_dir()) {
            return Err(Error::invalid(format!("ドライバーのフォルダがありません: {}", dir.display())));
        }
        if let Some(file) = self.unattend.as_ref().filter(|f| !f.is_file()) {
            return Err(Error::invalid(format!("unattend.xml がありません: {}", file.display())));
        }
        Ok(())
    }

    /// Titles and commands for the preview.
    pub(crate) fn steps(&self) -> Result<Vec<(String, Vec<String>)>> {
        self.check()?;
        let step = |title: &str, commands: Vec<String>| (title.to_owned(), commands);
        let mut boot = vec![self.bcdboot_spec(&format!("{}:\\Windows", self.win)).preview()];
        for [id, name, value] in self.boot_entries() {
            boot.push(self.bcdedit_spec(&["/set", &id, &name, &value]).preview());
        }
        let mut steps = vec![
            step(&format!("{}: と {}: が端末のディスクにあることを確認する", self.win, self.esp), Vec::new()),
            step("イメージが ARM64 であることを確認する", vec![self.info_spec().preview()]),
            step("イメージを展開する", vec![self.apply_spec().preview()]),
            step("ブート構成を作る（古い BCD は .bak に残す）", boot),
        ];
        if let Some(drivers) = &self.drivers {
            steps.push(step("ドライバーを組み込む", vec![self.driver_spec(drivers).preview()]));
        }
        let fixes = if self.config.is_some() {
            format!("{} 向けの既知の問題を直し、構成バックアップを書き戻す", self.profile.display_name)
        } else {
            format!(
                "{} 向けの既知の問題を先に直す（BCD・サービス・SleepStudy・Sysprep など）",
                self.profile.display_name
            )
        };
        steps.push(step(&fixes, Vec::new()));
        if self.unattend.is_some() {
            steps.push(step("unattend.xml を Windows\\Panther に置く", Vec::new()));
        }
        steps.push(step("winload.efi、BCD、bootaa64.efi がそろっているか確認する", Vec::new()));
        Ok(steps)
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to).map(drop).map_err(|e| Error::io(to.display(), e))
}

pub(crate) fn install_windows(
    runner: &Arc<dyn CommandRunner>,
    request: &InstallRequest,
    report: &mut Report<'_>,
) -> Result<Outcome> {
    let shell = PowerShell::new(runner.clone());
    let mut lines = Vec::new();
    report(Progress::note("前提を確認しています"));
    request.check()?;
    let volumes = Volumes::read(&shell)?;
    for letter in [request.win, request.esp] {
        // Only the disk that the phone shows over USB is ever written.
        if !volumes.volumes.iter().any(|v| v.letter == letter && v.gadget) {
            return Err(Error::blocked(format!(
                "{letter}: は端末のディスク（File-Stor Gadget）ではありません。Mass Storage を有効にしてください"
            )));
        }
    }
    let info = runner.run(&request.info_spec())?.check("dism")?;
    if !info.stdout_text().to_ascii_uppercase().contains("ARM64") {
        return Err(Error::invalid("ARM64 の Windows イメージではありません"));
    }

    report(Progress::note("イメージを展開しています（30 分以上かかることがあります）"));
    runner.run(&request.apply_spec())?.check("dism")?;

    report(Progress::note("ブート構成を作っています"));
    build_boot(runner, request, &mut lines)?;

    if let Some(drivers) = &request.drivers {
        report(Progress::note("ドライバーを組み込んでいます"));
        runner.run(&request.driver_spec(drivers))?.check("dism")?;
    }

    report(Progress::note("既知の問題を直しています"));
    let target = request.target();
    let profile = &request.profile;
    let mut facts = doctor::collect_with_profile(&shell, &target, profile)?;
    // A new installation knows no hardware yet. That the volume is the phone was checked above.
    facts.spacewar = true;
    let before = doctor::evaluate_with_profile(&facts, &target, profile);
    let selected: Vec<String> = before
        .checks
        .iter()
        .filter(|c| {
            c.repair.as_ref().is_some_and(|r| {
                r.recommended
                    && match r.needs_backup.as_deref() {
                        Some(file) => request.config.as_ref().is_some_and(|b| b.files.contains_key(file)),
                        None => true,
                    }
            })
        })
        .map(|c| c.id.clone())
        .collect();
    let ops = doctor::repair_ops_with_profile(&facts, &before, &selected, request.config.as_ref(), profile)?;
    if !ops.is_empty() {
        execute::apply_checked_with_profile(&shell, &target, &facts.control_set, &ops, profile, None)?;
    }
    lines.push(format!("{} 向けの既知の問題 {} 項目を先に直しました", profile.display_name, selected.len()));
    if !profile.doctor.subsystems.is_empty() && request.config.is_none() {
        lines.push("Wi-Fi の構成バックアップが無いため、初回起動の後にドクターで復元してください".into());
    }

    if let Some(unattend) = &request.unattend {
        let panther = request.win_root.join("Windows").join("Panther");
        std::fs::create_dir_all(&panther)?;
        copy(unattend, &panther.join("unattend.xml"))?;
    }

    report(Progress::note("結果を確認しています"));
    let missing: Vec<String> = [
        request.win_root.join("Windows").join("System32").join("winload.efi"),
        request.store(),
        request.esp_root.join("EFI").join("Boot").join("bootaa64.efi"),
    ]
    .iter()
    .filter(|p| !p.is_file())
    .map(|p| p.display().to_string())
    .collect();
    if !missing.is_empty() {
        return Err(Error::Io(format!("必要なファイルがありません: {}", missing.join(", "))));
    }
    let boot_hint = match profile.uefi.required_fix_label.as_deref().filter(|s| !s.is_empty()) {
        Some(label) => format!("{label}入りの UEFI で起動してください"),
        None => format!("{} 対応の UEFI で起動してください", profile.display_name),
    };
    lines.insert(0, format!("Windows を展開しました。「取り出し」をしてから、{boot_hint}"));
    if profile.support_tier != SupportTier::Verified {
        lines.push(format!(
            "注意: 「{}」は実機未検証プロファイルです。初回起動後にドクターで状態を確認してください",
            profile.display_name
        ));
    }
    Ok(Outcome { lines, folder: None })
}

fn build_boot(runner: &Arc<dyn CommandRunner>, request: &InstallRequest, lines: &mut Vec<String>) -> Result<()> {
    let bootmgfw = request.win_root.join("Windows").join("Boot").join("EFI").join("bootmgfw.efi");
    if !bootmgfw.is_file() {
        return Err(Error::invalid("展開したイメージに bootmgfw.efi がありません"));
    }
    let store = request.store();
    let old = store.with_file_name(format!("BCD.bak-{}", crate::logging::stamp()));
    let had_store = store.is_file();
    if had_store {
        std::fs::rename(&store, &old).map_err(|e| Error::io(store.display(), e))?;
        lines.push(format!("古い BCD: {}", old.display()));
    }
    let built = (|| {
        // bcdboot of an x64 PC cannot always read an ARM64 image. Then the files of this PC serve as a template
        // and the boot manager is replaced below.
        let first = runner.run(&request.bcdboot_spec(&format!("{}:\\Windows", request.win)))?;
        if !first.success() {
            let host = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            runner.run(&request.bcdboot_spec(&host))?.check("bcdboot")?;
        }
        let boot = request.esp_root.join("EFI").join("Boot");
        std::fs::create_dir_all(&boot).map_err(|e| Error::io(boot.display(), e))?;
        copy(&bootmgfw, &store.with_file_name("bootmgfw.efi"))?;
        copy(&bootmgfw, &boot.join("bootaa64.efi"))?;
        for [id, name, value] in request.boot_entries() {
            runner.run(&request.bcdedit_spec(&["/set", &id, &name, &value]))?.check("bcdedit")?;
        }
        let toxic: Vec<&str> = if request.profile.doctor.toxic_bcd.is_empty() {
            vec!["isolatedcontext", "flightsigning", "allowedinmemorysettings"]
        } else {
            request.profile.doctor.toxic_bcd.iter().map(String::as_str).collect()
        };
        for name in toxic {
            // Fails when the value does not exist, which is the wanted state.
            runner.run(&request.bcdedit_spec(&["/deletevalue", "{default}", name]))?;
        }
        Ok(())
    })();
    if built.is_err() && had_store {
        // Without its BCD the phone could not start any more.
        let _ = std::fs::remove_file(&store);
        std::fs::rename(&old, &store).map_err(|e| Error::io("古い BCD を元に戻せません", e))?;
    }
    built
}
