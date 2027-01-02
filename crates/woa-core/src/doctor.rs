//! Health checks for Windows on spacewar, and the repair of everything that has a known fix.
//!
//! PowerShell only collects facts ([`Snapshot`]). Judging them and building repairs happens here, without
//! any I/O, so every rule is covered by tests. The checks cover `spacewar-doctor.ps1` and the 2027-01-02
//! Windows 11 22H2 / 26H2 + v38 RELEASE UEFI + UFS 3-layer guard + full OSS driver baseline (ADSP/CDSP,
//! HalExtQCWdogTimer guard, SPI FT3680 touch, `spacewar-qup`, `spacewar-fingerprint`, and all 16 OSS drivers).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::profile::{DeviceProfile, DisabledDeviceRule};
use crate::winrm::{PowerShell, Script, WinTarget};
use crate::{Error, Result, sha256_hex};

/// Default spacewar disabled devices (used by test fixtures).
#[allow(dead_code)]
const DISABLED_DEVICES: [(&str, &str, &str); 5] = [
    ("QCOM0A1B", "ADSP", "2&daba3ff&0"),
    ("QCOM0A1C", "AMSS", "2&daba3ff&0"),
    ("QCOM0A1E", "QSM", "2&daba3ff&0"),
    ("QCOM0AB0", "CDSP", "2&daba3ff&0"),
    ("VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118", "旧 GPU (qcdxkm)", "0"),
];

const SECURE_SERVICES: [&str; 3] = [
    "{16A1AB50-7413-4875-893D-2E5AA0B79888}",
    "{AE865C08-4A07-404D-BE51-D9A0465E23E5}",
    "{EB3C7242-1B1A-4D51-AB55-F268F018F860}",
];

const PILC: &str = "QCOM06E0";
const WPSS: &str = "QCOM0AE2";
const SSDD: &str = "QCOM0A20";

const WLAN_FW: &str = "00228";
const NET_CLASS: &str = "Control\\Class\\{4d36e972-e325-11ce-bfc1-08002be10318}";
const QCTREE_PARAMS: &str = "Services\\QcTrEE\\Parameters";
const WDOG_EXT_PATH: &str = "Control\\OSExtensionDatabase\\VEN_QCOM&DEV_100B";

/// Check key, label, instance id pattern (used by test fixtures).
const PNP: [(&str, &str, &str); 5] = [
    ("epinephrine", "Akatsuki Epinephrine", "ACPI\\VEN_AKAT&DEV_0001*"),
    ("touch", "タッチ (FT3680)", "ACPI\\FTSX3680\\0"),
    ("tscp", "タッチ電源 (TSCP)", "ACPI\\QCOM0AF0\\0"),
    ("bluetooth", "Bluetooth UART", "ACPI\\QCOM0A6B\\*"),
    ("wifi", "Wi-Fi (WCN6750)", "WPSS\\VEN_QCOM&DEV_0A28*"),
];

/// Optional independent OSS drivers matching `spacewar-doctor.ps1` (used by test fixtures).
const OSS_PNP: [(&str, &str, &str); 16] = [
    ("oss_audio", "オーディオ (EpiAudio)", "ROOT\\EPIAUDIO\\0000"),
    ("oss_glyph", "Glyph LED (EpiGlyph)", "ROOT\\EPIGLYPH\\0000"),
    ("oss_sensor_rpc", "センサー RPC (EpiSensorRpc)", "ROOT\\EPISENSORRPC\\0000"),
    ("oss_sensors", "センサー (EpiSensors)", "ROOT\\SENSOR\\0000"),
    ("oss_haptics", "ハプティクス (EpiHaptics)", "ROOT\\EPIHAPTICS\\0000"),
    ("oss_pmic_glink", "PMIC GLINK (EpiPmicGlink)", "ACPI\\QCOM0A8E\\0"),
    ("oss_port", "USB-C / 充電 (EpiPort)", "ROOT\\EPIPORT\\0000"),
    ("oss_flash", "フラッシュ LED (EpiFlash)", "ROOT\\EPIFLASH\\0000"),
    ("oss_cam_avs", "カメラ (EpiCamAvs)", "ROOT\\EPICAMAVS\\0000"),
    ("oss_venus", "動画 VPU (EpiVenus)", "ACPI\\QCOM0A75\\0"),
    ("oss_cdsp", "CDSP (EpiCdsp)", "ACPI\\QCOM0AB0\\2&daba3ff&0"),
    ("oss_npu", "NPU (EpiNpu)", "ROOT\\EPINPU\\0000"),
    ("oss_gnss", "GNSS (EpiGnss)", "ACPI\\QCOM0A6C\\0"),
    ("oss_nfc", "NFC (EpiNfc)", "ACPI\\NXP1001\\0"),
    ("oss_ipa", "モデム IPA (EpiIpa)", "ROOT\\EPIIPA\\0000"),
    ("oss_mbb", "モデム MBB (EpiMbb)", "ROOT\\EPIMBB\\0000"),
];

// ---------------------------------------------------------------------------------------------- facts

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Snapshot {
    pub offline: bool,
    pub control_set: String,
    /// The registry has hardware matching the active device profile.
    pub spacewar: bool,
    /// Enum\ACPI subkey names collected for automatic profile detection.
    #[serde(default)]
    pub acpi_names: Vec<String>,
    /// Physical size (GiB) of the target's LUN 0 / OS disk for automatic capacity-variant detection.
    #[serde(default)]
    pub disk_gib: Option<u64>,
    /// All ACPI device instances currently disabled (`ConfigFlags & 1 != 0`), for profile generation.
    #[serde(default)]
    pub disabled_acpi: Vec<DisabledAcpiFact>,
    pub bcd: BcdFacts,
    #[serde(default)]
    pub devices: Vec<DeviceFacts>,
    #[serde(default)]
    pub wdog_ext_present: bool,
    #[serde(default)]
    pub services: BTreeMap<String, Option<u32>>,
    #[serde(default)]
    pub qctree: QcTreeFacts,
    #[serde(default)]
    pub subsystems: Vec<SubsystemFacts>,
    #[serde(default)]
    pub wlan: Vec<WlanFacts>,
    #[serde(default)]
    pub sleep_study_disabled: Option<u32>,
    #[serde(default)]
    pub prevent_device_encryption: Option<u32>,
    #[serde(default)]
    pub hibernate_enabled: Option<u32>,
    #[serde(default)]
    pub hiberboot_enabled: Option<u32>,
    #[serde(default)]
    pub disable_delete_notify: Option<u32>,
    #[serde(default)]
    pub disk_lower_filters: Vec<String>,
    #[serde(default)]
    pub epi_sensor_rpc_exists: bool,
    #[serde(default)]
    pub epi_sensor_rpc_auto_attach: Option<u32>,
    #[serde(default)]
    pub setup: SetupFacts,
    #[serde(default)]
    pub sam: Option<SamFacts>,
    #[serde(default)]
    pub online: Option<OnlineFacts>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DisabledAcpiFact {
    pub id: String,
    pub instance: String,
    #[serde(default)]
    pub config_flags: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BcdFacts {
    pub available: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceFacts {
    pub id: String,
    pub present: bool,
    #[serde(default)]
    pub instances: Vec<InstanceFacts>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct InstanceFacts {
    pub id: String,
    #[serde(default)]
    pub config_flags: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct QcTreeFacts {
    pub exists: bool,
    #[serde(default)]
    pub fs_listener: Option<u32>,
    #[serde(default)]
    pub qsee_log_buffer: Option<u32>,
    #[serde(default)]
    pub register_shm_bridge: Option<u32>,
    #[serde(default)]
    pub secure_services: Vec<SecureService>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SecureService {
    pub guid: String,
    #[serde(default)]
    pub enabled: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SubsystemFacts {
    pub id: String,
    #[serde(default)]
    pub instance: Option<String>,
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct WlanFacts {
    pub key: String,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default)]
    pub fw_version: Option<String>,
    #[serde(default)]
    pub debug_log: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SetupFacts {
    #[serde(default)]
    pub generalization_state: Option<u32>,
    #[serde(default)]
    pub cleanup_state: Option<u32>,
    #[serde(default)]
    pub in_progress: Option<u32>,
    #[serde(default)]
    pub child_completion_exists: bool,
    #[serde(default)]
    pub child_setup_exe: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SamFacts {
    #[serde(default)]
    pub error: String,
    /// The hive of the phone keeps everything below another `SAM` key; both forms are looked up.
    #[serde(default)]
    pub bases: Vec<SamBase>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SamBase {
    pub path: String,
    pub users: Vec<SamUser>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SamUser {
    pub rid: String,
    /// The FILETIME bytes as stored, in hexadecimal.
    #[serde(default)]
    pub pwd_last_set: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OnlineFacts {
    pub cpus: u32,
    /// Usable physical memory in MiB reported by `Win32_ComputerSystem.TotalPhysicalMemory`.
    #[serde(default)]
    pub total_ram_mb: Option<u64>,
    #[serde(default)]
    pub pnp: Vec<PnpFacts>,
    #[serde(default)]
    pub adsp: Option<AdspPnpFacts>,
    /// Live PnP status for `allow_online_ok` devices keyed by ACPI device ID (e.g. `QCOM0A1B`, `QCOM0AB0`).
    #[serde(default)]
    pub opt_in_pnp: BTreeMap<String, AdspPnpFacts>,
    #[serde(default)]
    pub qup: Vec<QupFacts>,
    #[serde(default)]
    pub fingerprint: Option<FingerprintFacts>,
    #[serde(default)]
    pub display_adapters: Vec<ClassDeviceFacts>,
    #[serde(default)]
    pub net_adapters: Vec<ClassDeviceFacts>,
    #[serde(default)]
    pub batteries: Vec<ClassDeviceFacts>,
    #[serde(default)]
    pub pnp_errors: Vec<PnpErrorFacts>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClassDeviceFacts {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PnpErrorFacts {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdspPnpFacts {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct QupFacts {
    pub service: String,
    #[serde(default)]
    pub ok_count: u32,
    #[serde(default)]
    pub disabled_count: u32,
    #[serde(default)]
    pub fault_count: u32,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FingerprintFacts {
    #[serde(default)]
    pub present: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub engine_adapter: bool,
    #[serde(default)]
    pub wbio_srvc: Option<String>,
    #[serde(default)]
    pub fod_overlay: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PnpFacts {
    pub key: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// Reads the facts. Changes nothing.
pub fn collect(shell: &PowerShell, target: &WinTarget) -> Result<Snapshot> {
    collect_with_profile(shell, target, &DeviceProfile::spacewar())
}

/// Reads the facts according to `profile`. Changes nothing.
pub fn collect_with_profile(shell: &PowerShell, target: &WinTarget, profile: &DeviceProfile) -> Result<Snapshot> {
    let snapshot: Snapshot = shell.run(target, Script::Collect, collect_params_for(profile))?;
    if !is_control_set(&snapshot.control_set) {
        return Err(Error::invalid(format!("ControlSet の名前が不正です: {}", snapshot.control_set)));
    }
    Ok(snapshot)
}

#[cfg(test)]
pub(crate) fn collect_params() -> serde_json::Value {
    collect_params_for(&DeviceProfile::spacewar())
}

pub(crate) fn collect_params_for(profile: &DeviceProfile) -> serde_json::Value {
    let devices: Vec<&str> = profile.doctor.disabled_devices.iter().map(|d| d.id.as_str()).collect();
    let services: Vec<&str> = profile.doctor.services.iter().map(|s| s.name.as_str()).collect();
    let subsystems: Vec<serde_json::Value> =
        profile.doctor.subsystems.iter().map(|s| json!({ "id": s.device_id, "subkeys": s.subkeys })).collect();
    let pnp: Vec<serde_json::Value> = profile
        .doctor
        .pnp
        .iter()
        .map(|p| {
            json!({
                "key": p.key,
                "match": if p.pattern.is_empty() { serde_json::Value::Null } else { json!(p.pattern) },
                "service": p.service,
                "name_match": p.name_pattern,
            })
        })
        .collect();
    let opt_in_devices: Vec<serde_json::Value> = profile
        .doctor
        .disabled_devices
        .iter()
        .filter(|d| d.allow_online_ok)
        .map(|d| {
            let pattern =
                d.online_pnp_pattern.clone().unwrap_or_else(|| format!("ACPI\\{}\\*", d.id));
            json!({ "id": d.id, "match": pattern })
        })
        .collect();
    let wlan_pattern =
        profile.doctor.wlan.as_ref().map(|w| w.driver_match_regex.as_str()).unwrap_or("Qualcomm|FastConnect");
    let fingerprint = profile.doctor.fingerprint.as_ref().map(|fp| {
        json!({
            "service": fp.service,
            "engine_adapter_dll": fp.engine_adapter_dll,
            "overlay_service": fp.overlay_service,
        })
    });
    json!({
        "hw_pattern": profile.acpi_match_regex(),
        "wlan_pattern": wlan_pattern,
        "devices": devices,
        "opt_in_devices": opt_in_devices,
        "services": services,
        "subsystems": subsystems,
        "pnp": pnp,
        "adsp_pattern": profile.doctor.adsp_pnp_pattern,
        "qup_services": profile.doctor.qup_services,
        "fingerprint": fingerprint,
    })
}

fn is_control_set(name: &str) -> bool {
    name == "CurrentControlSet"
        || name.strip_prefix("ControlSet").is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

// -------------------------------------------------------------------------------------------- report

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Status {
    Pass,
    Warn,
    Fail,
    /// Could not or need not be checked for this target.
    Skip,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
            Self::Skip => "SKIP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Boot,
    Devices,
    Services,
    Wifi,
    System,
    Hardware,
}

impl Group {
    pub const ALL: [Self; 6] = [Self::Boot, Self::Devices, Self::Services, Self::Wifi, Self::System, Self::Hardware];
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Boot => "ブート構成 (BCD)",
            Self::Devices => "無効化するデバイス",
            Self::Services => "サービス",
            Self::Wifi => "Wi-Fi の連鎖",
            Self::System => "システム・アカウント",
            Self::Hardware => "動作中のハードウェア",
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: String,
    pub group: Group,
    pub title: String,
    pub status: Status,
    pub detail: String,
    /// What the repair does. `None` when there is no automatic repair.
    pub repair: Option<Repair>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Repair {
    pub summary: String,
    /// Selected unless the user decides otherwise.
    pub recommended: bool,
    #[serde(skip)]
    ops: Vec<SystemOp>,
    /// The repair needs this file of a configuration backup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_backup: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub target: String,
    pub offline: bool,
    pub control_set: String,
    #[serde(default)]
    pub profile_id: String,
    pub checks: Vec<Check>,
}

impl Report {
    pub fn count(&self, status: Status) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    pub fn check(&self, id: &str) -> Option<&Check> {
        self.checks.iter().find(|c| c.id == id)
    }

    /// Everything that can be repaired and is switched on by default.
    pub fn recommended(&self) -> Vec<String> {
        self.checks.iter().filter(|c| c.repair.as_ref().is_some_and(|r| r.recommended)).map(|c| c.id.clone()).collect()
    }
}

// ----------------------------------------------------------------------------------------- operations

/// One change to Windows. `apply.ps1` knows exactly these. Registry paths are relative to the SYSTEM hive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SystemOp {
    Dword {
        path: String,
        name: String,
        value: u32,
        /// Make the key when it is missing.
        create: bool,
    },
    String {
        path: String,
        name: String,
        value: String,
    },
    /// Deletes a registry subkey tree below the SYSTEM hive (e.g. toxic `OSExtensionDatabase\VEN_QCOM&DEV_100B`).
    DeleteKey {
        path: String,
    },
    /// Loads a saved `.reg` file whose keys were checked and mapped to the target.
    Import {
        file: String,
        text: String,
    },
    /// Sets `PwdLastSet` of an account to the current time. The path is relative to the SAM hive.
    SamTime {
        path: String,
    },
    BcdSet {
        name: String,
        value: String,
    },
    BcdDelete {
        name: String,
    },
    WriteText {
        path: String,
        text: String,
    },
    /// Lets app containers load a DLL.
    GrantAppPackages {
        path: String,
    },
    ForceBind {
        hardware_id: String,
        inf: String,
    },
}

impl SystemOp {
    /// What runs, for the preview and the log.
    pub fn describe(&self) -> String {
        match self {
            Self::Dword { path, name, value, create } => {
                let note = if *create { "（キーが無ければ作成）" } else { "" };
                format!("SYSTEM\\{path}  {name} = dword:{value:08x}{note}")
            }
            Self::String { path, name, value } => format!("SYSTEM\\{path}  {name} = \"{value}\""),
            Self::DeleteKey { path } => format!("SYSTEM\\{path} を削除"),
            Self::Import { file, text } => {
                let keys = text.lines().filter(|l| l.starts_with('[')).count();
                format!("reg import {file}（{keys} キー）")
            }
            Self::SamTime { path } => format!("SAM\\{path}  F[0x18..0x20] = 現在時刻 (FILETIME)"),
            Self::BcdSet { name, value } => format!("bcdedit /set {name} {value}"),
            Self::BcdDelete { name } => format!("bcdedit /deletevalue {name}"),
            Self::WriteText { path, text } => {
                format!("{path} を書き換え（{} バイト、元のファイルは .bak に保存）", text.len())
            }
            Self::GrantAppPackages { path } => {
                format!("icacls {path} /grant *S-1-15-2-1:(RX) *S-1-15-2-2:(RX)")
            }
            Self::ForceBind { hardware_id, inf } => {
                format!("UpdateDriverForPlugAndPlayDevicesW(\"{hardware_id}\", \"{inf}\", INSTALLFLAG_FORCE)")
            }
        }
    }

    fn dword(path: String, name: &str, value: u32) -> Self {
        Self::Dword { path, name: name.to_owned(), value, create: false }
    }

    fn bcd_set(name: &str, value: &str) -> Self {
        Self::BcdSet { name: name.to_owned(), value: value.to_owned() }
    }

    fn bcd_delete(name: &str) -> Self {
        Self::BcdDelete { name: name.to_owned() }
    }
}

/// Result of `apply.ps1`.
#[derive(Debug, Clone, Deserialize)]
pub struct Applied {
    pub done: Vec<String>,
    #[serde(default)]
    pub error: String,
}

/// Applies `ops`. Backups are made first and every value is read back. The caller holds a confirmed plan.
#[cfg(test)]
pub(crate) fn apply(shell: &PowerShell, target: &WinTarget, control_set: &str, ops: &[SystemOp]) -> Result<Applied> {
    apply_with_profile(shell, target, control_set, ops, &DeviceProfile::spacewar())
}

pub(crate) fn apply_with_profile(
    shell: &PowerShell,
    target: &WinTarget,
    control_set: &str,
    ops: &[SystemOp],
    profile: &DeviceProfile,
) -> Result<Applied> {
    shell.run(target, Script::Apply, apply_params_for(control_set, ops, profile)?)
}

#[cfg(test)]
pub(crate) fn apply_params(control_set: &str, ops: &[SystemOp]) -> Result<serde_json::Value> {
    apply_params_for(control_set, ops, &DeviceProfile::spacewar())
}

pub(crate) fn apply_params_for(
    control_set: &str,
    ops: &[SystemOp],
    profile: &DeviceProfile,
) -> Result<serde_json::Value> {
    let labelled: Vec<serde_json::Value> = ops
        .iter()
        .map(|op| {
            let mut value = serde_json::to_value(op)?;
            value["label"] = op.describe().into();
            Ok(value)
        })
        .collect::<Result<_>>()?;
    let imported: Vec<String> = ops
        .iter()
        .filter_map(|op| match op {
            SystemOp::Import { file, .. } => ConfigFile::by_name(file),
            _ => None,
        })
        .map(|file| format!("{control_set}\\{}", file.key))
        .collect();
    Ok(json!({
        "ops": labelled,
        "control_set": control_set,
        "online_backup_keys": imported,
        "stamp": crate::logging::stamp(),
        "hw_pattern": profile.acpi_match_regex(),
        "device_name": profile.display_name,
    }))
}

// -------------------------------------------------------------------------------------- the 31 checks

/// Reads one element from the output of `bcdedit /enum`.
fn bcd_value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (key, value) = line.trim_end().split_once(char::is_whitespace)?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn is_yes(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("on") || v == "はい")
}

struct Builder<'a> {
    facts: &'a Snapshot,
    profile: &'a DeviceProfile,
    checks: Vec<Check>,
}

impl Builder<'_> {
    fn add(&mut self, id: &str, group: Group, title: impl Into<String>, status: Status, detail: impl Into<String>) {
        self.checks.push(Check {
            id: id.to_owned(),
            group,
            title: title.into(),
            status,
            detail: detail.into(),
            repair: None,
        });
    }

    /// Attaches a repair to the check that was added last.
    fn repair(&mut self, summary: &str, ops: Vec<SystemOp>) {
        if let Some(check) = self.checks.last_mut() {
            check.repair = Some(Repair { summary: summary.to_owned(), recommended: true, ops, needs_backup: None });
        }
    }

    /// Marks the repair of the last check as opt-in (not selected by default).
    fn optional_repair(&mut self) {
        if let Some(repair) = self.checks.last_mut().and_then(|c| c.repair.as_mut()) {
            repair.recommended = false;
        }
    }

    fn cs(&self, rest: &str) -> String {
        format!("{}\\{rest}", self.facts.control_set)
    }

    fn bcd(&mut self) {
        let facts = &self.facts.bcd;
        let group = Group::Boot;
        const ALL: [(&str, &str); 5] = [
            ("bcd_testsigning", "testsigning"),
            ("bcd_nointegritychecks", "nointegritychecks"),
            ("bcd_debug", "debug"),
            ("bcd_numproc", "numproc（CPU 数の制限）"),
            ("bcd_toxic", "起動を妨げる値"),
        ];
        if !facts.available {
            let (status, detail) = match facts.error.as_str() {
                // bcdedit without /store would show the settings of this PC.
                "no_esp" => (Status::Skip, "ESP のドライブを指定すると確認できます".to_owned()),
                "not_admin" => (Status::Skip, "確認には管理者の権限が必要です".to_owned()),
                error => (Status::Fail, format!("bcdedit で読めません: {}", crate::logging::redact(error.trim()))),
            };
            for (id, title) in ALL {
                self.add(id, group, title, status, detail.clone());
            }
            return;
        }
        let value = |name| bcd_value(&facts.text, name);

        let [(ts, ts_title), (ni, ni_title), (dbg, dbg_title), (np, np_title), (toxic, toxic_title)] = ALL;
        if is_yes(value("testsigning")) {
            self.add(ts, group, ts_title, Status::Pass, "Yes");
        } else {
            self.add(ts, group, ts_title, Status::Fail, "Yes ではありません。テスト署名のドライバーが読み込まれません");
            self.repair("testsigning を on にする", vec![SystemOp::bcd_set("testsigning", "on")]);
        }

        if is_yes(value("nointegritychecks")) {
            self.add(ni, group, ni_title, Status::Pass, "Yes");
        } else {
            self.add(ni, group, ni_title, Status::Warn, "Yes ではありません");
            self.repair("nointegritychecks を on にする", vec![SystemOp::bcd_set("nointegritychecks", "on")]);
        }

        if is_yes(value("debug")) {
            self.add(dbg, group, dbg_title, Status::Warn, "Yes です。デバッガーが無いと起動が止まることがあります");
            self.repair("debug を off にする", vec![SystemOp::bcd_set("debug", "off")]);
        } else {
            self.add(dbg, group, dbg_title, Status::Pass, "No");
        }

        match value("numproc") {
            None => {
                let note = self.profile.doctor.numproc_pass_note.as_deref().unwrap_or("制限なし");
                self.add(np, group, np_title, Status::Pass, note);
            }
            Some(n) => {
                let note = self.profile.doctor.numproc_warn_note.as_deref().unwrap_or("CPU コア数が制限されています");
                self.add(np, group, np_title, Status::Warn, format!("numproc={n}。{note}"));
                let fix_label = match self.profile.doctor.expected_cpus {
                    Some(c) => format!("numproc を削除して {c} コアに戻す"),
                    None => "numproc を削除する".to_owned(),
                };
                self.repair(&fix_label, vec![SystemOp::bcd_delete("numproc")]);
            }
        }

        let found: Vec<&str> =
            self.profile.doctor.toxic_bcd.iter().map(String::as_str).filter(|n| value(n).is_some()).collect();
        if found.is_empty() {
            self.add(toxic, group, toxic_title, Status::Pass, "ありません");
        } else {
            self.add(toxic, group, toxic_title, Status::Fail, format!("ホスト PC 由来の値: {}", found.join(", ")));
            self.repair("該当する値を削除する", found.into_iter().map(SystemOp::bcd_delete).collect());
        }
    }

    fn devices(&mut self) {
        let rules = self.profile.doctor.disabled_devices.clone();
        for rule in &rules {
            let check = format!("disable_{}", rule.short_id);
            let title = format!("{} ({})", rule.name, rule.short_id);
            let base = format!("Enum\\ACPI\\{}", rule.id);
            let facts = self.facts.devices.iter().find(|d| d.id.eq_ignore_ascii_case(&rule.id));
            let instances = facts.filter(|d| d.present).map_or(&[][..], |d| &d.instances);
            if rule.allow_online_ok {
                self.opt_in_device(&check, title, &base, rule, instances);
                continue;
            }
            if instances.is_empty() {
                self.add(
                    &check,
                    Group::Devices,
                    title,
                    Status::Warn,
                    "デバイスのキーがまだありません。初回起動の前に無効化しておくと安全です",
                );
                // Only in an offline hive: on a running system the PnP manager owns these keys.
                if self.facts.offline {
                    let op = SystemOp::Dword {
                        path: self.cs(&format!("{base}\\{}", rule.default_instance)),
                        name: "ConfigFlags".into(),
                        value: 1,
                        create: true,
                    };
                    self.repair("ConfigFlags=1 を先に作っておく", vec![op]);
                }
                continue;
            }
            let bad: Vec<_> = instances.iter().filter(|i| i.config_flags.unwrap_or(0) & 1 == 0).collect();
            if bad.is_empty() {
                self.add(&check, Group::Devices, title, Status::Pass, "無効（ConfigFlags=1）");
                continue;
            }
            let list: Vec<_> = bad.iter().map(|i| i.id.as_str()).collect();
            let ops = bad
                .iter()
                .map(|i| {
                    let path = self.cs(&format!("{base}\\{}", i.id));
                    SystemOp::dword(path, "ConfigFlags", i.config_flags.unwrap_or(0) | 1)
                })
                .collect();
            self.add(&check, Group::Devices, title, Status::Fail, format!("有効のままです: {}", list.join(", ")));
            self.repair("ConfigFlags の bit 0 を立てて無効にする", ops);
        }
        if self.profile.doctor.check_wdog_guard {
            self.wdog_ext_guard();
        }
    }

    fn wdog_ext_guard(&mut self) {
        let (id, title) = ("wdog_ext_guard", "HalExtQCWdogTimer 保護");
        if !self.facts.wdog_ext_present {
            self.add(id, Group::Devices, title, Status::Pass, "OSExtensionDatabase\\VEN_QCOM&DEV_100B なし");
            return;
        }
        let op = SystemOp::DeleteKey { path: self.cs(WDOG_EXT_PATH) };
        self.add(
            id,
            Group::Devices,
            title,
            Status::Fail,
            "OSExtensionDatabase\\VEN_QCOM&DEV_100B が存在します（起動前に APSS_WDOG_CTL で BugCheck 0x124 / 0x11 SEA の原因）",
        );
        self.repair("VEN_QCOM&DEV_100B キーを削除する", vec![op]);
    }

    fn opt_in_device(
        &mut self,
        check: &str,
        title: String,
        base: &str,
        rule: &DisabledDeviceRule,
        instances: &[InstanceFacts],
    ) {
        if instances.is_empty() {
            let detail = match rule.offline_opt_in_note.as_deref() {
                Some(note) => format!("デバイスのキーがまだありません。{note}"),
                None => "デバイスのキーがまだありません。環境によっては初回起動の前に無効化してください".to_owned(),
            };
            self.add(check, Group::Devices, title, Status::Warn, detail);
            if self.facts.offline {
                let op = SystemOp::Dword {
                    path: self.cs(&format!("{base}\\{}", rule.default_instance)),
                    name: "ConfigFlags".into(),
                    value: 1,
                    create: true,
                };
                self.repair("ConfigFlags=1 を先に作っておく（無効化が必要な構成向け）", vec![op]);
                self.optional_repair();
            }
            return;
        }
        let bad: Vec<_> = instances.iter().filter(|i| i.config_flags.unwrap_or(0) & 1 == 0).collect();
        if bad.is_empty() {
            let note = rule
                .disabled_note
                .as_deref()
                .unwrap_or("無効（ConfigFlags=1）。対応 DSDT・ファームウェア導入時は有効化できます");
            self.add(check, Group::Devices, title, Status::Pass, note);
            return;
        }
        let ops = bad
            .iter()
            .map(|i| {
                let path = self.cs(&format!("{base}\\{}", i.id));
                SystemOp::dword(path, "ConfigFlags", i.config_flags.unwrap_or(0) | 1)
            })
            .collect();
        if let Some(online) = &self.facts.online {
            let live = online
                .opt_in_pnp
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&rule.id))
                .map(|(_, v)| v)
                .or_else(|| rule.id.eq_ignore_ascii_case("QCOM0A1B").then_some(online.adsp.as_ref()).flatten());
            if live.is_some_and(|a| a.status.as_deref() == Some("OK")) {
                let note = rule.online_ok_note.as_deref().unwrap_or("有効（ConfigFlags=0、動作中）");
                self.add(check, Group::Devices, title, Status::Pass, note);
                return;
            }
            let detail = match live {
                Some(pnp) => {
                    let state = pnp.status.as_deref().unwrap_or("不明");
                    match pnp.problem.as_deref().filter(|p| !p.is_empty()) {
                        Some(problem) => format!(
                            "有効（ConfigFlags=0）ですが動作していません（{state} / {problem}）。未対応環境では無効化が必要です"
                        ),
                        None => format!(
                            "有効（ConfigFlags=0）ですが動作していません（{state}）。未対応環境では無効化が必要です"
                        ),
                    }
                }
                None => "有効（ConfigFlags=0）ですが PnP デバイスが動作していません。未対応環境では無効化が必要です"
                    .to_owned(),
            };
            self.add(check, Group::Devices, title, Status::Warn, detail);
            self.repair("ConfigFlags の bit 0 を立てて無効にする", ops);
            self.optional_repair();
            return;
        }
        let note =
            rule.offline_opt_in_note.as_deref().unwrap_or("有効（ConfigFlags=0）。環境によっては無効化が必要です");
        self.add(check, Group::Devices, title, Status::Warn, format!("有効（ConfigFlags=0）。{note}"));
        self.repair("ConfigFlags の bit 0 を立てて無効にする", ops);
        self.optional_repair();
    }

    fn services(&mut self) {
        let rules = self.profile.doctor.services.clone();
        for rule in &rules {
            let id = format!("service_{}", rule.name);
            let title = format!("{} の Start", rule.name);
            match self.facts.services.get(&rule.name).copied().flatten() {
                None => match rule.absent_ok.as_deref() {
                    Some(detail) => self.add(&id, Group::Services, title, Status::Pass, detail),
                    None => self.add(
                        &id,
                        Group::Services,
                        title,
                        Status::Warn,
                        "サービスがありません（ドライバー未導入？）",
                    ),
                },
                Some(start) if start == rule.wanted => {
                    self.add(&id, Group::Services, title, Status::Pass, format!("Start={start}"));
                }
                Some(start) => {
                    let op = SystemOp::dword(self.cs(&format!("Services\\{}", rule.name)), "Start", rule.wanted);
                    self.add(
                        &id,
                        Group::Services,
                        title,
                        Status::Fail,
                        format!("Start={start}（正: {}）。{}", rule.wanted, rule.why),
                    );
                    self.repair(&format!("Start を {} にする", rule.wanted), vec![op]);
                }
            }
        }
        if self.profile.doctor.qctree.is_some() {
            self.qctree_parameters();
        }
        if self.profile.doctor.check_sensor_rpc {
            self.sensor_rpc_auto_attach();
        }
    }

    fn sensor_rpc_auto_attach(&mut self) {
        let (id, title) = ("sensor_rpc_auto_attach", "EpiSensorRpc AutoAttach");
        if !self.facts.epi_sensor_rpc_exists {
            self.add(id, Group::Services, title, Status::Skip, "EpiSensorRpc 未導入（任意 OSS ドライバー）");
            return;
        }
        if self.facts.epi_sensor_rpc_auto_attach == Some(1) {
            self.add(id, Group::Services, title, Status::Pass, "AutoAttach=1（ADSP センサー・画面自動回転有効）");
            return;
        }
        let found = self.facts.epi_sensor_rpc_auto_attach.map_or("なし".to_owned(), |v| v.to_string());
        let op = SystemOp::Dword {
            path: self.cs("Services\\EpiSensorRpc\\Parameters"),
            name: "AutoAttach".into(),
            value: 1,
            create: true,
        };
        self.add(
            id,
            Group::Services,
            title,
            Status::Warn,
            format!("AutoAttach={found}（推奨: 1）。加速度センサー・画面自動回転の有効化に必要です"),
        );
        self.repair("AutoAttach を 1 にする", vec![op]);
    }

    fn qctree_parameters(&mut self) {
        let Some(cfg) = self.profile.doctor.qctree.clone() else {
            return;
        };
        let facts = &self.facts.qctree;
        let (id, title) = ("qctree_parameters", "QcTrEE の Parameters");
        let wanted = |guid: &str| cfg.secure_services.iter().any(|w| w.eq_ignore_ascii_case(guid));
        let enabled = |guid: &str| {
            facts.secure_services.iter().any(|s| s.guid.eq_ignore_ascii_case(guid) && s.enabled == Some(1))
        };
        let missing: Vec<&str> = cfg.secure_services.iter().map(String::as_str).filter(|w| !enabled(w)).collect();
        let extra: Vec<&SecureService> =
            facts.secure_services.iter().filter(|s| s.enabled == Some(1) && !wanted(&s.guid)).collect();
        let mut problems = Vec::new();
        if !facts.exists {
            problems.push("キーがありません".to_owned());
        } else {
            let show = |v: Option<u32>| v.map_or("なし".to_owned(), |v| v.to_string());
            if facts.fs_listener != Some(0) {
                problems.push(format!("FSListener={}", show(facts.fs_listener)));
            }
            if facts.qsee_log_buffer != Some(0) {
                problems.push(format!("QseeLogBuffer={}", show(facts.qsee_log_buffer)));
            }
            if facts.register_shm_bridge != Some(1) {
                problems.push(format!("RegisterShmBridge={}", show(facts.register_shm_bridge)));
            }
            if !missing.is_empty() {
                problems.push(format!("有効でない SecureServices {} 件", missing.len()));
            }
            if !extra.is_empty() {
                problems.push(format!("余分な SecureServices {} 件", extra.len()));
            }
        }
        if problems.is_empty() {
            let detail = format!(
                "FSListener=0、QseeLogBuffer=0、RegisterShmBridge=1、SecureServices は検証済みの {} 件だけ",
                cfg.secure_services.len()
            );
            self.add(id, Group::Services, title, Status::Pass, detail);
            return;
        }
        let base = self.cs(QCTREE_PARAMS);
        let set = |path: String, name: &str, value| SystemOp::Dword { path, name: name.into(), value, create: true };
        let mut ops = vec![
            set(base.clone(), "FSListener", 0),
            set(base.clone(), "QseeLogBuffer", 0),
            set(base.clone(), "RegisterShmBridge", 1),
        ];
        ops.extend(missing.iter().map(|g| set(format!("{base}\\SecureServices\\{g}"), "Enabled", 1)));
        ops.extend(extra.iter().map(|s| set(format!("{base}\\SecureServices\\{}", s.guid), "Enabled", 0)));
        let no_key = !facts.exists;
        self.add(
            id,
            Group::Services,
            title,
            Status::Fail,
            format!("{}。起動が止まる原因になります", problems.join("、")),
        );
        self.repair("検証済みの値に戻す", ops);
        if no_key {
            // Other values under this key are needed as well; they come from the saved configuration.
            self.needs_backup(cfg.backup_file);
        }
    }

    fn needs_backup(&mut self, file: impl Into<String>) {
        if let Some(repair) = self.checks.last_mut().and_then(|c| c.repair.as_mut()) {
            repair.needs_backup = Some(file.into());
        }
    }

    fn wifi(&mut self) {
        let subsystems = self.profile.doctor.subsystems.clone();
        for sub in &subsystems {
            let facts = self.facts.subsystems.iter().find(|s| s.id == sub.device_id);
            let (status, detail) = match facts {
                Some(SubsystemFacts { instance: Some(_), missing, .. }) if missing.is_empty() => {
                    (Status::Pass, "必要なキーがそろっています".to_owned())
                }
                Some(SubsystemFacts { instance: Some(_), missing, .. }) => {
                    let status = if sub.warn_only_on_missing { Status::Warn } else { Status::Fail };
                    (status, format!("Device Parameters に足りないキー: {}", missing.join(", ")))
                }
                _ => (Status::Fail, "デバイスのキーがありません".to_owned()),
            };
            self.add(&sub.check_id, Group::Wifi, &sub.title, status, detail);
            if status != Status::Pass {
                self.repair(&format!("構成バックアップの {} を書き戻す", sub.backup_file), Vec::new());
                self.needs_backup(sub.backup_file.clone());
            }
        }
        if self.profile.doctor.wlan.is_some() {
            self.wlan_class();
        }
    }

    fn wlan_class(&mut self) {
        let Some(wlan_cfg) = self.profile.doctor.wlan.clone() else {
            return;
        };
        let (id, title) = ("wlan_fw_version", "WLAN fwVersion");
        let (log_id, log_title) = ("wlan_debug_log", "WLAN デバッグログ");
        let accepted = wlan_cfg.accepted_versions();
        if self.facts.wlan.is_empty() {
            let absent = format!("{} のドライバーがまだ登録されていません", wlan_cfg.driver_label);
            if !accepted.is_empty() {
                self.add(id, Group::Wifi, title, Status::Warn, absent.clone());
            }
            self.add(log_id, Group::Wifi, log_title, Status::Skip, absent);
            return;
        }
        let keys = |bad: &[&WlanFacts]| bad.iter().map(|w| w.key.as_str()).collect::<Vec<_>>().join(", ");
        if let Some(preferred_fw) = wlan_cfg.preferred_fw_version() {
            let wrong: Vec<&WlanFacts> =
                self.facts.wlan.iter().filter(|w| !wlan_cfg.is_accepted_fw(w.fw_version.as_deref())).collect();
            if wrong.is_empty() {
                let mut seen: Vec<&str> = Vec::new();
                for v in self.facts.wlan.iter().filter_map(|w| w.fw_version.as_deref()) {
                    if !seen.contains(&v) {
                        seen.push(v);
                    }
                }
                self.add(id, Group::Wifi, title, Status::Pass, seen.join(", "));
            } else {
                let found = wrong[0].fw_version.as_deref().unwrap_or("なし");
                let expected_label = accepted.join(" または ");
                let detail = format!("{}: {found}（正: {expected_label}）", keys(&wrong));
                let ops = wrong
                    .iter()
                    .map(|w| SystemOp::String {
                        path: self.cs(&format!("{NET_CLASS}\\{}", w.key)),
                        name: "fwVersion".into(),
                        value: preferred_fw.into(),
                    })
                    .collect();
                self.add(id, Group::Wifi, title, Status::Fail, detail);
                self.repair(&format!("fwVersion を {preferred_fw} にする"), ops);
            }
        }
        let noisy: Vec<&WlanFacts> = self.facts.wlan.iter().filter(|w| w.debug_log.unwrap_or(0) != 0).collect();
        if noisy.is_empty() {
            self.add(log_id, Group::Wifi, log_title, Status::Pass, "GlobalDebugLogOutput は無効");
        } else {
            let ops = noisy
                .iter()
                .map(|w| SystemOp::dword(self.cs(&format!("{NET_CLASS}\\{}", w.key)), "GlobalDebugLogOutput", 0))
                .collect();
            let detail = format!("{}: GlobalDebugLogOutput が有効で、Wi-Fi が遅くなります", keys(&noisy));
            self.add(log_id, Group::Wifi, log_title, Status::Warn, detail);
            self.repair("GlobalDebugLogOutput を 0 にする", ops);
        }
    }

    fn system(&mut self) {
        let group = Group::System;
        if self.profile.doctor.require_sleep_study_disabled {
            let (id, title) = ("sleep_study", "SleepStudyDisabled");
            if self.facts.sleep_study_disabled == Some(1) {
                self.add(id, group, title, Status::Pass, "1（0xA0 を防止）");
            } else {
                let found = self.facts.sleep_study_disabled.map_or("なし".to_owned(), |v| v.to_string());
                let op = SystemOp::dword(self.cs("Control\\Power"), "SleepStudyDisabled", 1);
                self.add(
                    id,
                    group,
                    title,
                    Status::Fail,
                    format!("{found}（正: 1）。バグチェック 0xA0 の原因になります"),
                );
                self.repair("SleepStudyDisabled を 1 にする", vec![op]);
            }
        }
        if self.profile.doctor.check_ufs_guard {
            self.ufs_guard();
            self.ufs_disable_delete_notify();
        }
        if self.profile.doctor.check_power_safety {
            self.bitlocker_prevent_enc();
            self.hibernate_disabled();
            self.hiberboot_disabled();
        }
        self.sam();
        self.sysprep();
        self.oobe();
    }

    fn ufs_guard(&mut self) {
        let (id, title) = ("ufs_guard", "UFS 保護フィルター (EpiUfsGuard)");
        if self.facts.disk_lower_filters.iter().any(|f| f.eq_ignore_ascii_case("EpiUfsGuard")) {
            self.add(
                id,
                Group::System,
                title,
                Status::Pass,
                format!("DiskDrive LowerFilters={}", self.facts.disk_lower_filters.join(", ")),
            );
        } else {
            self.add(
                id,
                Group::System,
                title,
                Status::Warn,
                "DiskDrive LowerFilters に EpiUfsGuard がありません（LUN 1-5 書き込み・UNMAP 保護のため導入を推奨）",
            );
        }
    }

    fn ufs_disable_delete_notify(&mut self) {
        let (id, title) = ("ufs_disable_delete_notify", "UFS DisableDeleteNotify");
        if self.facts.disable_delete_notify == Some(1) {
            self.add(id, Group::System, title, Status::Pass, "1（OS からの SCSI UNMAP/TRIM を抑止）");
            return;
        }
        let found = self.facts.disable_delete_notify.map_or("なし".to_owned(), |v| v.to_string());
        let op = SystemOp::Dword {
            path: self.cs("Control\\FileSystem"),
            name: "DisableDeleteNotify".into(),
            value: 1,
            create: true,
        };
        self.add(
            id,
            Group::System,
            title,
            Status::Warn,
            format!("{found}（推奨: 1）。UFS 保護のため OS からの SCSI UNMAP/TRIM 抑止を推奨します"),
        );
        self.repair("DisableDeleteNotify を 1 にする", vec![op]);
    }

    fn bitlocker_prevent_enc(&mut self) {
        let (id, title) = ("bitlocker_prevent_enc", "BitLocker 自動暗号化の抑止");
        if self.facts.prevent_device_encryption == Some(1) {
            self.add(id, Group::System, title, Status::Pass, "PreventDeviceEncryption=1");
            return;
        }
        let found = self.facts.prevent_device_encryption.map_or("なし".to_owned(), |v| v.to_string());
        let op = SystemOp::Dword {
            path: self.cs("Control\\BitLocker"),
            name: "PreventDeviceEncryption".into(),
            value: 1,
            create: true,
        };
        self.add(
            id,
            Group::System,
            title,
            Status::Warn,
            format!("PreventDeviceEncryption={found}（推奨: 1）。26H2 での自動 BitLocker 暗号化を防ぎます"),
        );
        self.repair("PreventDeviceEncryption を 1 にする", vec![op]);
    }

    fn hibernate_disabled(&mut self) {
        let (id, title) = ("hibernate_disabled", "HibernateEnabled");
        if self.facts.hibernate_enabled == Some(0) {
            self.add(id, Group::System, title, Status::Pass, "0（低バッテリー S4 移行時の 0x124 を防止）");
            return;
        }
        let found = self.facts.hibernate_enabled.map_or("なし".to_owned(), |v| v.to_string());
        let op = SystemOp::Dword {
            path: self.cs("Control\\Power"),
            name: "HibernateEnabled".into(),
            value: 0,
            create: true,
        };
        self.add(
            id,
            Group::System,
            title,
            Status::Warn,
            format!("{found}（推奨: 0）。低バッテリー S4 移行時の BugCheck 0x124 を防ぐため無効化を推奨します"),
        );
        self.repair("HibernateEnabled を 0 にする", vec![op]);
    }

    fn hiberboot_disabled(&mut self) {
        let (id, title) = ("hiberboot_disabled", "HiberbootEnabled（高速スタートアップ）");
        if self.facts.hiberboot_enabled == Some(0) {
            self.add(id, Group::System, title, Status::Pass, "0（高速スタートアップ無効・UFS 安全終了）");
            return;
        }
        let found = self.facts.hiberboot_enabled.map_or("なし".to_owned(), |v| v.to_string());
        let op = SystemOp::Dword {
            path: self.cs("Control\\Session Manager\\Power"),
            name: "HiberbootEnabled".into(),
            value: 0,
            create: true,
        };
        self.add(
            id,
            Group::System,
            title,
            Status::Warn,
            format!("{found}（推奨: 0）。UFS キャッシュ保護のため高速スタートアップ無効化を推奨します"),
        );
        self.repair("HiberbootEnabled を 0 にする", vec![op]);
    }

    fn sam(&mut self) {
        let (id, title) = ("sam_pwd_last_set", "SAM PwdLastSet");
        let group = Group::System;
        let Some(sam) = &self.facts.sam else {
            let detail = if self.facts.offline {
                "SAM ハイブがありません"
            } else {
                "オフライン診断で確認できます"
            };
            self.add(id, group, title, Status::Skip, detail);
            return;
        };
        let is_account = |u: &&SamUser| u32::from_str_radix(&u.rid, 16).is_ok_and(|rid| rid >= 1000);
        // The first form with accounts wins: `Domains\…`, then the nested `SAM\Domains\…`.
        let Some(base) = sam.bases.iter().find(|b| b.users.iter().any(|u| is_account(&u))) else {
            let reason = if sam.error.is_empty() { "ユーザーが見つかりません" } else { sam.error.as_str() };
            self.add(id, group, title, Status::Warn, format!("確認できません: {reason}"));
            return;
        };
        let users: Vec<&SamUser> = base.users.iter().filter(is_account).collect();
        let zero = |u: &&&SamUser| u.pwd_last_set.as_deref().is_some_and(|t| t.bytes().all(|b| b == b'0'));
        let bad: Vec<&&SamUser> = users.iter().filter(zero).collect();
        if bad.is_empty() {
            self.add(id, group, title, Status::Pass, format!("{} アカウントすべて設定済み", users.len()));
            return;
        }
        let rids: Vec<_> = bad.iter().map(|u| u.rid.as_str()).collect();
        let ops = bad.iter().map(|u| SystemOp::SamTime { path: format!("{}\\{}", base.path, u.rid) }).collect();
        let detail = format!("RID {}: 0 のため、自動サインインと WinRM が止まります", rids.join(", "));
        self.add(id, group, title, Status::Fail, detail);
        self.repair("PwdLastSet に現在時刻を書く", ops);
    }

    fn sysprep(&mut self) {
        let (id, title) = ("sysprep_state", "Sysprep の一般化状態");
        let group = Group::System;
        match self.facts.setup.generalization_state {
            Some(7) => self.add(id, group, title, Status::Pass, "GeneralizationState=7"),
            None => self.add(id, group, title, Status::Skip, "記録がありません"),
            Some(state) => {
                let path = "Setup\\Status\\SysprepStatus".to_owned();
                let ops = vec![
                    SystemOp::dword(path.clone(), "GeneralizationState", 7),
                    SystemOp::Dword { path, name: "CleanupState".into(), value: 2, create: false },
                ];
                let status = if state == 6 { Status::Fail } else { Status::Warn };
                self.add(
                    id,
                    group,
                    title,
                    status,
                    format!("GeneralizationState={state}（正: 7）。初回セットアップが止まります"),
                );
                self.repair("GeneralizationState=7、CleanupState=2 にする", ops);
            }
        }
    }

    fn oobe(&mut self) {
        let (id, title) = ("oobe_completion", "OOBE の完了状態");
        let group = Group::System;
        let setup = &self.facts.setup;
        let running = setup.in_progress.unwrap_or(0) != 0;
        let unfinished = setup.child_completion_exists && setup.child_setup_exe != Some(3);
        if !running {
            self.add(id, group, title, Status::Pass, "セットアップは終わっています");
            return;
        }
        let child = setup.child_setup_exe.map_or("なし".to_owned(), |v| v.to_string());
        let detail =
            format!("SystemSetupInProgress=1、ChildCompletion setup.exe={child}。新規インストール直後なら正常です");
        self.add(id, group, title, if unfinished { Status::Fail } else { Status::Warn }, detail);
        let set = |path: &str, name: &str, value| SystemOp::Dword {
            path: path.into(),
            name: name.into(),
            value,
            create: path.contains("ChildCompletion"),
        };
        self.repair(
            "OOBE を完了扱いにする（セットアップが途中で止まった場合だけ）",
            vec![
                set("Setup\\Status\\ChildCompletion", "setup.exe", 3),
                set("Setup", "SystemSetupInProgress", 0),
                set("Setup", "SetupType", 0),
                SystemOp::String { path: "Setup".into(), name: "CmdLine".into(), value: String::new() },
            ],
        );
        // A fresh installation must run its setup, so this is never selected by default.
        self.optional_repair();
    }

    fn hardware(&mut self) {
        let group = Group::Hardware;
        let pnp_rules: Vec<_> = self
            .profile
            .doctor
            .pnp
            .iter()
            .filter(|r| self.profile.gpu.epinephrine_supported || r.key != "epinephrine")
            .cloned()
            .collect();
        let has_qup = !self.profile.doctor.qup_services.is_empty();
        let qup_label = if self.profile.doctor.qup_label.is_empty() {
            "OSS QUPv3".to_owned()
        } else {
            self.profile.doctor.qup_label.clone()
        };
        let fp_cfg = self.profile.doctor.fingerprint.clone();
        let generic_classes = self.profile.doctor.check_generic_classes;

        let Some(online) = &self.facts.online else {
            self.add("cpu_cores", group, "CPU コア数", Status::Skip, "動作中の端末でだけ確認できます");
            if generic_classes {
                self.add(
                    "display_adapter",
                    group,
                    "ディスプレイ / GPU",
                    Status::Skip,
                    "動作中の端末でだけ確認できます",
                );
                self.add(
                    "net_adapter",
                    group,
                    "ネットワークアダプター",
                    Status::Skip,
                    "動作中の端末でだけ確認できます",
                );
                self.add("battery", group, "バッテリー", Status::Skip, "動作中の端末でだけ確認できます");
            }
            for rule in &pnp_rules {
                self.add(&rule.key, group, &rule.title, Status::Skip, "動作中の端末でだけ確認できます");
            }
            if has_qup {
                self.add("qup_oss", group, &qup_label, Status::Skip, "動作中の端末でだけ確認できます");
            }
            if let Some(fp) = &fp_cfg {
                self.add("fingerprint", group, &fp.label, Status::Skip, "動作中の端末でだけ確認できます");
            }
            return;
        };
        let cpu_status = match self.profile.doctor.expected_cpus {
            Some(expected) if online.cpus != expected => Status::Warn,
            _ => Status::Pass,
        };
        let mut cpu_detail = format!("{} コア", online.cpus);
        if let Some(mb) = online.total_ram_mb {
            let gib = mb as f64 / 1024.0;
            cpu_detail.push_str(&format!(" / 利用可能 RAM {gib:.1} GiB"));
        }
        self.add("cpu_cores", group, "CPU コア数", cpu_status, cpu_detail);
        if let (Some(mb), Some(expected_gb)) = (online.total_ram_mb, self.profile.storage.ram_gb) {
            // Qualcomm TZ/HYP/PIL typically reserves ~1.0-1.6 GiB on WoA.
            let expected_mb = u64::from(expected_gb) * 1024;
            let min_ok = expected_mb.saturating_sub(2600);
            let max_ok = expected_mb + 512;
            if mb < min_ok || mb > max_ok {
                let gib = mb as f64 / 1024.0;
                self.add(
                    "ram_variant",
                    group,
                    "RAM 容量バリアント",
                    Status::Warn,
                    format!(
                        "利用可能 RAM {gib:.1} GiB（選択プロファイル想定: {expected_gb}GB モデル）。別容量バリアントのプロファイルを確認してください"
                    ),
                );
            }
        }
        for rule in &pnp_rules {
            let found = online.pnp.iter().find(|p| p.key == rule.key).filter(|p| p.id.is_some());
            let Some(device) = found else {
                if let Some(other_key) = rule.skip_if_ok_key.as_deref()
                    && online
                        .pnp
                        .iter()
                        .find(|p| p.key == other_key)
                        .is_some_and(|p| p.id.is_some() && p.status.as_deref() == Some("OK"))
                {
                    let hint = rule.skip_hint.as_deref().unwrap_or("未検出（別デバイスが動作中のため不要）");
                    self.add(&rule.key, group, &rule.title, Status::Skip, hint);
                } else if rule.missing_is_warn {
                    let hint =
                        rule.missing_hint.clone().unwrap_or_else(|| format!("見つかりません（{}）", rule.pattern));
                    self.add(&rule.key, group, &rule.title, Status::Warn, hint);
                } else {
                    let hint =
                        rule.missing_hint.clone().unwrap_or_else(|| format!("見つかりません（{}）", rule.pattern));
                    self.add(&rule.key, group, &rule.title, Status::Fail, hint);
                }
                continue;
            };
            let state = device.status.as_deref().unwrap_or("不明");
            let version = device.version.as_deref().unwrap_or("");
            let mut detail = format!("{state} / {}", device.name.as_deref().unwrap_or("名前なし"));
            if !version.is_empty() {
                detail.push_str(&format!(" / {version}"));
            }
            let mut status = if state == "OK" { Status::Pass } else { Status::Fail };
            if status == Status::Fail
                && let Some(problem) = device.problem.as_deref().filter(|p| !p.is_empty())
            {
                detail.push_str(&format!(" / {problem}"));
            }
            if let Some(major) = rule.gpu_expected_major.as_deref().filter(|m| !m.is_empty())
                && !version.starts_with(major)
            {
                status = Status::Fail;
                detail.push_str(&format!("（{major}x が必要）"));
            }
            self.add(&rule.key, group, &rule.title, status, detail);
        }
        if generic_classes {
            self.generic_classes(online);
        }
        if has_qup {
            self.qup_oss(online, &qup_label);
        }
        if let Some(fp) = &fp_cfg {
            self.fingerprint(online, fp);
        }
        if self.profile.doctor.check_pnp_errors && (generic_classes || !online.pnp_errors.is_empty()) {
            self.pnp_errors(online);
        }
    }

    fn generic_classes(&mut self, online: &OnlineFacts) {
        let group = Group::Hardware;
        // Display / GPU
        if online.display_adapters.is_empty() {
            self.add(
                "display_adapter",
                group,
                "ディスプレイ / GPU",
                Status::Warn,
                "Display クラスのデバイスが見つかりません",
            );
        } else if let Some(ok_gpu) = online.display_adapters.iter().find(|d| {
            d.status.as_deref() == Some("OK")
                && !d.service.as_deref().unwrap_or("").eq_ignore_ascii_case("BasicDisplay")
        }) {
            let name = ok_gpu.name.as_deref().unwrap_or("GPU");
            let ver = ok_gpu.version.as_deref().filter(|v| !v.is_empty());
            let detail = match ver {
                Some(v) => format!("OK / {name} / {v}"),
                None => format!("OK / {name}"),
            };
            self.add("display_adapter", group, "ディスプレイ / GPU", Status::Pass, detail);
        } else if let Some(basic) = online
            .display_adapters
            .iter()
            .find(|d| d.service.as_deref().unwrap_or("").eq_ignore_ascii_case("BasicDisplay"))
        {
            self.add(
                "display_adapter",
                group,
                "ディスプレイ / GPU",
                Status::Warn,
                format!(
                    "{} で動作中（GPU ドライバー未導入）",
                    basic.name.as_deref().unwrap_or("Microsoft Basic Display")
                ),
            );
        } else {
            let first = &online.display_adapters[0];
            let detail = format!(
                "{} / {} / {}",
                first.status.as_deref().unwrap_or("不明"),
                first.name.as_deref().unwrap_or("Display"),
                first.problem.as_deref().unwrap_or("")
            );
            self.add("display_adapter", group, "ディスプレイ / GPU", Status::Fail, detail.trim_end_matches(" / "));
        }

        // Physical Network adapters
        if online.net_adapters.is_empty() {
            self.add(
                "net_adapter",
                group,
                "ネットワークアダプター",
                Status::Warn,
                "物理ネットワークアダプターが検出されていません",
            );
        } else if let Some(ok_net) = online.net_adapters.iter().find(|d| d.status.as_deref() == Some("OK")) {
            let name = ok_net.name.as_deref().unwrap_or("Network");
            let ver = ok_net.version.as_deref().filter(|v| !v.is_empty());
            let detail = match ver {
                Some(v) => format!("OK / {name} / {v}"),
                None => format!("OK / {name}"),
            };
            self.add("net_adapter", group, "ネットワークアダプター", Status::Pass, detail);
        } else {
            let first = &online.net_adapters[0];
            self.add(
                "net_adapter",
                group,
                "ネットワークアダプター",
                Status::Fail,
                format!(
                    "{} / {}",
                    first.name.as_deref().unwrap_or("Network"),
                    first.problem.as_deref().unwrap_or(first.status.as_deref().unwrap_or("Error"))
                ),
            );
        }

        // Battery
        if online.batteries.is_empty() {
            self.add("battery", group, "バッテリー", Status::Warn, "バッテリーデバイスが検出されていません");
        } else if let Some(bad) = online.batteries.iter().find(|d| d.status.as_deref() != Some("OK")) {
            self.add(
                "battery",
                group,
                "バッテリー",
                Status::Fail,
                format!(
                    "{} / {}",
                    bad.name.as_deref().unwrap_or("Battery"),
                    bad.problem.as_deref().unwrap_or(bad.status.as_deref().unwrap_or("Error"))
                ),
            );
        } else {
            let names: Vec<&str> = online.batteries.iter().filter_map(|b| b.name.as_deref()).collect();
            let detail = if names.is_empty() { "OK".to_owned() } else { format!("OK / {}", names.join(" / ")) };
            self.add("battery", group, "バッテリー", Status::Pass, detail);
        }
    }

    fn pnp_errors(&mut self, online: &OnlineFacts) {
        let (id, title, group) = ("pnp_errors", "デバイスマネージャー異常", Group::Hardware);
        if online.pnp_errors.is_empty() {
            self.add(id, group, title, Status::Pass, "異常デバイスなし");
            return;
        }
        let items: Vec<String> = online
            .pnp_errors
            .iter()
            .take(5)
            .map(|e| {
                let name = e.name.as_deref().or(e.id.as_deref()).unwrap_or("不明");
                match e.problem.as_deref().filter(|p| !p.is_empty()) {
                    Some(p) => format!("{name} ({p})"),
                    None => name.to_owned(),
                }
            })
            .collect();
        let more = if online.pnp_errors.len() > 5 {
            format!(" 他 {} 件", online.pnp_errors.len() - 5)
        } else {
            String::new()
        };
        self.add(
            id,
            group,
            title,
            Status::Warn,
            format!("{} 件: {}{more}", online.pnp_errors.len(), items.join(" / ")),
        );
    }

    fn qup_oss(&mut self, online: &OnlineFacts, title: &str) {
        let (id, group) = ("qup_oss", Group::Hardware);
        let installed: Vec<&QupFacts> =
            online.qup.iter().filter(|q| q.ok_count + q.disabled_count + q.fault_count > 0).collect();
        if installed.is_empty() {
            self.add(id, group, title, Status::Skip, "未導入（任意 OSS ドライバー）");
            return;
        }
        let faulty: Vec<String> = installed
            .iter()
            .filter(|q| q.fault_count > 0)
            .map(|q| format!("{} (異常 {} 件)", q.service, q.fault_count))
            .collect();
        if !faulty.is_empty() {
            self.add(id, group, title, Status::Fail, format!("異常あり: {}", faulty.join(" / ")));
            return;
        }
        if installed.iter().all(|q| q.ok_count > 0) {
            let summary: Vec<String> = installed
                .iter()
                .map(|q| match q.version.as_deref().filter(|v| !v.is_empty()) {
                    Some(ver) => format!("{} {ver}", q.service),
                    None => q.service.clone(),
                })
                .collect();
            self.add(id, group, title, Status::Pass, summary.join(" / "));
            return;
        }
        let inactive: Vec<&str> = installed.iter().filter(|q| q.ok_count == 0).map(|q| q.service.as_str()).collect();
        self.add(id, group, title, Status::Warn, format!("動作中のインスタンスがありません: {}", inactive.join(", ")));
    }

    fn fingerprint(&mut self, online: &OnlineFacts, cfg: &crate::profile::FingerprintProfile) {
        let (id, group) = ("fingerprint", Group::Hardware);
        let Some(fp) = online.fingerprint.as_ref().filter(|f| f.present) else {
            self.add(id, group, &cfg.label, Status::Skip, "未導入（任意 OSS ドライバー）");
            return;
        };
        let state = fp.status.as_deref().unwrap_or("不明");
        if state != "OK" {
            let mut detail = format!("{state} / {}", fp.name.as_deref().unwrap_or(&cfg.service));
            if let Some(ver) = fp.version.as_deref().filter(|v| !v.is_empty()) {
                detail.push_str(&format!(" / {ver}"));
            }
            if let Some(problem) = fp.problem.as_deref().filter(|p| !p.is_empty()) {
                detail.push_str(&format!(" / {problem}"));
            }
            self.add(id, group, &cfg.label, Status::Fail, detail);
            return;
        }
        if !fp.engine_adapter {
            self.add(id, group, &cfg.label, Status::Fail, format!("{} が見つかりません", cfg.engine_adapter_dll));
            return;
        }
        let wbio_ok = fp.wbio_srvc.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Running"));
        let fod_ok = fp.fod_overlay.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("Running"));
        if !wbio_ok || !fod_ok {
            let mut stopped = Vec::new();
            if !wbio_ok {
                let s = fp.wbio_srvc.as_deref().filter(|s| !s.is_empty()).unwrap_or("未検出");
                stopped.push(format!("WbioSrvc ({s})"));
            }
            if !fod_ok {
                let s = fp.fod_overlay.as_deref().filter(|s| !s.is_empty()).unwrap_or("未検出");
                stopped.push(format!("{} ({s})", cfg.overlay_service));
            }
            self.add(id, group, &cfg.label, Status::Warn, format!("サービスが停止しています: {}", stopped.join("、")));
            return;
        }
        let drv = match fp.version.as_deref().filter(|v| !v.is_empty()) {
            Some(ver) => format!("{} {ver}", cfg.service),
            None => cfg.service.clone(),
        };
        self.add(id, group, &cfg.label, Status::Pass, format!("OK / {drv} / WbioSrvc・FOD オーバーレイ動作中"));
    }
}

/// Judges the facts.
pub fn evaluate(facts: &Snapshot, target: &WinTarget) -> Report {
    evaluate_with_profile(facts, target, &DeviceProfile::spacewar())
}

/// Judges the facts against `profile`.
pub fn evaluate_with_profile(facts: &Snapshot, target: &WinTarget, profile: &DeviceProfile) -> Report {
    let mut builder = Builder { facts, profile, checks: Vec::new() };
    builder.bcd();
    builder.devices();
    builder.services();
    builder.wifi();
    builder.system();
    builder.hardware();
    Report {
        target: target.label(),
        offline: facts.offline,
        control_set: facts.control_set.clone(),
        profile_id: profile.id.clone(),
        checks: builder.checks,
    }
}

/// Reads and judges in one step.
pub fn diagnose(shell: &PowerShell, target: &WinTarget) -> Result<(Snapshot, Report)> {
    diagnose_with_profile(shell, target, &DeviceProfile::spacewar())
}

/// Reads and judges in one step for `profile`.
pub fn diagnose_with_profile(
    shell: &PowerShell,
    target: &WinTarget,
    profile: &DeviceProfile,
) -> Result<(Snapshot, Report)> {
    let facts = collect_with_profile(shell, target, profile)?;
    let report = evaluate_with_profile(&facts, target, profile);
    Ok((facts, report))
}

/// The changes for the selected checks, imports first so that the enforced values win.
pub fn repair_ops(
    facts: &Snapshot,
    report: &Report,
    selected: &[String],
    backup: Option<&ConfigBackup>,
) -> Result<Vec<SystemOp>> {
    repair_ops_with_profile(facts, report, selected, backup, &DeviceProfile::spacewar())
}

pub fn repair_ops_with_profile(
    facts: &Snapshot,
    report: &Report,
    selected: &[String],
    backup: Option<&ConfigBackup>,
    profile: &DeviceProfile,
) -> Result<Vec<SystemOp>> {
    if !facts.spacewar {
        return Err(Error::blocked(format!(
            "この Windows に {} のハードウェアが見つかりません。別の PC の可能性があるため変更しません",
            profile.display_name
        )));
    }
    let (mut imports, mut ops) = (Vec::new(), Vec::new());
    for id in selected {
        let check = report.check(id).ok_or_else(|| Error::invalid(format!("診断項目がありません: {id}")))?;
        let repair =
            check.repair.as_ref().ok_or_else(|| Error::invalid(format!("{} には自動修復がありません", check.title)))?;
        if let Some(name) = repair.needs_backup.as_deref() {
            match backup.and_then(|b| b.files.get(name)) {
                Some(text) => {
                    imports.push(SystemOp::Import { file: name.to_owned(), text: map_reg_file(name, text, facts)? })
                }
                None if repair.ops.is_empty() => {
                    return Err(Error::invalid(format!(
                        "{} の修復には構成バックアップの {name} が必要です",
                        check.title
                    )));
                }
                None => {}
            }
        }
        ops.extend(repair.ops.iter().cloned());
    }
    imports.extend(ops);
    Ok(imports)
}

// ------------------------------------------------------------------------------- configuration backup

struct ConfigFile {
    name: &'static str,
    /// Relative to the control set. Every key in the file must be this one or below it.
    key: &'static str,
}

impl ConfigFile {
    const ALL: [Self; 5] = [
        Self { name: "qctree_params.reg", key: QCTREE_PARAMS },
        Self { name: "pilc_qcom06e0.reg", key: "Enum\\ACPI\\QCOM06E0" },
        Self { name: "wpss_qcom0ae2.reg", key: "Enum\\ACPI\\QCOM0AE2" },
        Self { name: "ssdd_qcom0a20.reg", key: "Enum\\ACPI\\QCOM0A20" },
        Self { name: "wlan_net_class.reg", key: NET_CLASS },
    ];

    fn by_name(name: &str) -> Option<&'static Self> {
        Self::ALL.iter().find(|f| f.name == name)
    }
}

const PORTABLE_ROOT: &str = "HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet";

/// Checks every key of a saved `.reg` file and maps it to the hive that is being repaired.
fn map_reg_file(name: &str, text: &str, facts: &Snapshot) -> Result<String> {
    let file = ConfigFile::by_name(name).ok_or_else(|| Error::blocked(format!("{name} は復元の対象外です")))?;
    let allowed = format!("{PORTABLE_ROOT}\\{}", file.key);
    if !text.trim_start_matches('\u{feff}').starts_with("Windows Registry Editor Version 5.00") {
        return Err(Error::invalid(format!("{name} はレジストリファイルではありません")));
    }
    let root = if facts.offline {
        format!("HKEY_LOCAL_MACHINE\\WOA_TB_SYS\\{}", facts.control_set)
    } else {
        PORTABLE_ROOT.to_owned()
    };
    let mut out = String::with_capacity(text.len());
    let mut keys = 0;
    for line in text.trim_start_matches('\u{feff}').lines() {
        if let Some(key) = line.trim_start().strip_prefix('[') {
            let key = key.trim_end().strip_suffix(']').unwrap_or_default();
            let inside = key.get(..allowed.len()).is_some_and(|k| k.eq_ignore_ascii_case(&allowed))
                && matches!(key.as_bytes().get(allowed.len()), None | Some(b'\\'));
            // `[-HKEY…]` deletes a key: it fails this test as well.
            if !inside {
                return Err(Error::blocked(format!("{name} に想定外のキーがあります: {key}")));
            }
            keys += 1;
            out.push_str(&format!("[{root}{}]", &key[PORTABLE_ROOT.len()..]));
        } else {
            out.push_str(line);
        }
        out.push_str("\r\n");
    }
    if keys == 0 {
        return Err(Error::invalid(format!("{name} にキーがありません")));
    }
    Ok(out)
}

/// The registry keys that a reinstall loses, as saved by this app or by `spacewar-backup.ps1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigBackup {
    pub dir: PathBuf,
    pub files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Exported {
    files: BTreeMap<String, String>,
    #[serde(default)]
    skipped: Vec<String>,
}

impl ConfigBackup {
    /// Reads the known `.reg` files of a folder. Other files are ignored.
    pub fn load(dir: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        for file in &ConfigFile::ALL {
            let path = dir.join(file.name);
            if path.is_file() {
                let bytes = std::fs::read(&path).map_err(|e| Error::io(path.display(), e))?;
                files.insert(file.name.to_owned(), decode_text(&bytes)?);
            }
        }
        if files.is_empty() {
            return Err(Error::invalid(format!("{} に構成バックアップがありません", dir.display())));
        }
        Ok(Self { dir: dir.to_owned(), files })
    }

    /// Everything the backup can restore, whatever the diagnosis says.
    pub fn restore_ops(&self, facts: &Snapshot) -> Result<Vec<SystemOp>> {
        self.restore_ops_with_profile(facts, &DeviceProfile::spacewar())
    }

    pub fn restore_ops_with_profile(&self, facts: &Snapshot, profile: &DeviceProfile) -> Result<Vec<SystemOp>> {
        if !facts.spacewar {
            return Err(Error::blocked(format!(
                "この Windows に {} のハードウェアが見つかりません",
                profile.display_name
            )));
        }
        self.files
            .iter()
            // The number of the network class key differs between installations.
            .filter(|(name, _)| name.as_str() != "wlan_net_class.reg")
            .map(|(name, text)| Ok(SystemOp::Import { file: name.clone(), text: map_reg_file(name, text, facts)? }))
            .collect()
    }

    /// Reads the keys from the target and saves them in a new folder below `parent`.
    pub(crate) fn create_with_profile(
        shell: &PowerShell,
        target: &WinTarget,
        parent: &Path,
        profile: &DeviceProfile,
    ) -> Result<(Self, Vec<String>)> {
        let exported: Exported = shell.run(target, Script::ConfigBackup, backup_params_for(profile))?;
        let dir = parent.join(format!("{}-{}", profile.config_backup_prefix(), crate::logging::stamp()));
        std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
        let mut hashes = BTreeMap::new();
        let mut files = BTreeMap::new();
        for (name, text) in exported.files {
            let reg = ConfigFile::by_name(&name).is_some();
            if !reg && !matches!(name.as_str(), "bcd_enum.txt" | "pnputil_drivers.txt") {
                return Err(Error::invalid(format!("想定外のファイル名です: {name}")));
            }
            // The list of boot entries can hold the key of a kernel debugging session.
            let text = if reg { text } else { crate::logging::redact(&text) };
            let bytes = if reg { encode_utf16(&text) } else { text.clone().into_bytes() };
            std::fs::write(dir.join(&name), &bytes).map_err(|e| Error::io(&name, e))?;
            hashes.insert(name.clone(), sha256_hex(&bytes));
            if reg {
                files.insert(name, text);
            }
        }
        let manifest = json!({
            "captured_at": crate::backup::timestamp(),
            "source": target.label(),
            "sha256": hashes,
            "skipped": exported.skipped,
        });
        std::fs::write(dir.join("manifest.json"), serde_json::to_vec_pretty(&manifest)?)?;
        Ok((Self { dir, files }, exported.skipped))
    }
}

#[cfg(test)]
pub(crate) fn backup_params() -> serde_json::Value {
    backup_params_for(&DeviceProfile::spacewar())
}

pub(crate) fn backup_params_for(profile: &DeviceProfile) -> serde_json::Value {
    // The script looks for the network class key itself: its number differs between installations.
    let keys: Vec<_> = ConfigFile::ALL
        .iter()
        .filter(|f| f.name != "wlan_net_class.reg")
        .map(|f| json!({ "file": f.name, "path": f.key }))
        .collect();
    let wlan_pattern =
        profile.doctor.wlan.as_ref().map(|w| w.driver_match_regex.as_str()).unwrap_or("Qualcomm|FastConnect");
    json!({ "keys": keys, "wlan_pattern": wlan_pattern })
}

fn encode_utf16(text: &str) -> Vec<u8> {
    std::iter::once(0xFEFF)
        .chain(text.trim_start_matches('\u{feff}').encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// `.reg` files are UTF-16 with a BOM; hand-made ones may be UTF-8.
fn decode_text(bytes: &[u8]) -> Result<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16(&units).map_err(|_| Error::invalid("UTF-16 のファイルが壊れています"));
    }
    String::from_utf8(bytes.to_vec())
        .map(|s| s.trim_start_matches('\u{feff}').to_owned())
        .map_err(|_| Error::invalid("ファイルの文字コードを判別できません"))
}

/// A healthy phone, for the tests and the simulated phone.
pub fn healthy_example(offline: bool) -> serde_json::Value {
    let devices: Vec<_> = DISABLED_DEVICES
        .iter()
        .map(|(id, _, instance)| {
            // Online models 2027-01-02 full OSS baseline with ADSP + CDSP enabled; offline cannot verify live PnP.
            let flags = u32::from(offline || !matches!(*id, "QCOM0A1B" | "QCOM0AB0"));
            json!({ "id": id, "present": true, "instances": [{ "id": instance, "config_flags": flags }] })
        })
        .collect();
    let subsystem = |id| json!({ "id": id, "instance": "2&daba3ff&0", "missing": [] });
    let mut pnp: Vec<_> = PNP
        .iter()
        .map(|(key, title, pattern)| {
            // Modern DSDT (v36+ + SPI FT3680) has no TSCP device (ACPI\QCOM0AF0\0).
            if *key == "tscp" {
                json!({
                    "key": key,
                    "id": null,
                    "status": null,
                    "problem": null,
                    "name": null,
                    "version": null,
                })
            } else {
                json!({
                    "key": key,
                    "id": pattern.replace('*', "0"),
                    "status": "OK",
                    "problem": "CM_PROB_NONE",
                    "name": title,
                    "version": if *key == "epinephrine" { "20.0.0.181" } else { "1.0.0.0" },
                })
            }
        })
        .collect();
    pnp.extend(OSS_PNP.iter().map(|(key, title, id)| {
        json!({
            "key": key,
            "id": id,
            "status": "OK",
            "problem": "CM_PROB_NONE",
            "name": title,
            "version": "1.0.0.0",
        })
    }));
    let mut facts = json!({
        "offline": offline,
        "control_set": if offline { "ControlSet001" } else { "CurrentControlSet" },
        "spacewar": true,
        "bcd": {
            "available": true,
            "text": "Windows Boot Loader\n-------------------\nidentifier              {default}\n\
                     device                  partition=R:\npath                    \\Windows\\System32\\winload.efi\n\
                     testsigning             Yes\nnointegritychecks       Yes\nrecoveryenabled         Yes\n\
                     bootstatuspolicy        IgnoreAllFailures\ndebug                   No\n",
            "error": "",
        },
        "devices": devices,
        "wdog_ext_present": false,
        "services": { "qci2c": 4, "cnghwassist": 4, "QcTrEE": 3 },
        "qctree": {
            "exists": true,
            "fs_listener": 0,
            "qsee_log_buffer": 0,
            "register_shm_bridge": 1,
            "secure_services": SECURE_SERVICES
                .iter()
                .map(|g| json!({ "guid": g.to_ascii_lowercase(), "enabled": 1 }))
                .chain([json!({ "guid": "{00000000-0000-0000-0000-000000000001}", "enabled": 0 })])
                .collect::<Vec<_>>(),
        },
        "subsystems": [subsystem(PILC), subsystem(WPSS), subsystem(SSDD)],
        "wlan": [{
            "key": "0010",
            "desc": "Qualcomm WCN6750 Wi-Fi 6E WiFiCx Network Adapter",
            "fw_version": WLAN_FW,
            "debug_log": 0,
        }],
        "sleep_study_disabled": 1,
        "prevent_device_encryption": 1,
        "hibernate_enabled": 0,
        "hiberboot_enabled": 0,
        "disable_delete_notify": 1,
        "disk_lower_filters": ["EpiUfsGuard"],
        "epi_sensor_rpc_exists": true,
        "epi_sensor_rpc_auto_attach": 1,
        "setup": {
            "generalization_state": 7,
            "cleanup_state": 2,
            "in_progress": 0,
            "child_completion_exists": true,
            "child_setup_exe": 3,
        },
    });
    if offline {
        facts["sam"] = json!({
            "error": "",
            "bases": [{
                "path": "SAM\\Domains\\Account\\Users",
                "users": [
                    { "rid": "000001F4", "pwd_last_set": "0000000000000000" },
                    { "rid": "000003E9", "pwd_last_set": "00c0d5a1b273dc01" },
                ],
            }],
        });
    } else {
        facts["online"] = json!({
            "cpus": 8,
            "pnp": pnp,
            "adsp": {
                "status": "OK",
                "problem": "CM_PROB_NONE",
                "name": "Qualcomm(R) Audio DSP Subsystem Device",
            },
            "opt_in_pnp": {
                "QCOM0A1B": {
                    "status": "OK",
                    "problem": "CM_PROB_NONE",
                    "name": "Qualcomm(R) Audio DSP Subsystem Device",
                },
                "QCOM0AB0": {
                    "status": "OK",
                    "problem": "CM_PROB_NONE",
                    "name": "EpiCdsp Compute DSP Device",
                },
            },
            "qup": [
                { "service": "EpiI2c", "ok_count": 1, "disabled_count": 0, "fault_count": 0, "version": "1.0.0.7" },
                { "service": "EpiI2cSpb", "ok_count": 2, "disabled_count": 3, "fault_count": 0, "version": "1.0.0.5" },
                { "service": "EpiUart", "ok_count": 1, "disabled_count": 0, "fault_count": 0, "version": "1.0.0.9" },
                { "service": "EpiGpi", "ok_count": 1, "disabled_count": 0, "fault_count": 0, "version": "1.0.0.5" },
                { "service": "EpiSpi", "ok_count": 1, "disabled_count": 0, "fault_count": 0, "version": "1.0.0.6" },
            ],
            "fingerprint": {
                "present": true,
                "status": "OK",
                "problem": "CM_PROB_NONE",
                "name": "Spacewar Fingerprint Sensor (WBDI)",
                "version": "1.0.0.3",
                "engine_adapter": true,
                "wbio_srvc": "Running",
                "fod_overlay": "Running",
            },
        });
    }
    facts
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
mod tests;
