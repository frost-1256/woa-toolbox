//! Device profiles: makes WoA Toolbox work across multiple Qualcomm Windows on ARM devices.
//!
//! Built-in profiles (`spacewar`, `vili`, `generic-qcom-woa`) are embedded in the binary.
//! Users can add or override profiles by placing `*.json` files in `<data_dir>/profiles/`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const BUILTIN_SPACEWAR: &str = include_str!("../profiles/spacewar.json");
const BUILTIN_SPACEWAR_8_256: &str = include_str!("../profiles/spacewar-8-256.json");
const BUILTIN_SPACEWAR_12_256: &str = include_str!("../profiles/spacewar-12-256.json");
const BUILTIN_VILI: &str = include_str!("../profiles/vili.json");
const BUILTIN_GENERIC: &str = include_str!("../profiles/generic-qcom-woa.json");

pub const SPACEWAR_ID: &str = "spacewar-8-128";
pub const SPACEWAR_8_256_ID: &str = "spacewar-8-256";
pub const SPACEWAR_12_256_ID: &str = "spacewar-12-256";
pub const VILI_ID: &str = "vili";
pub const GENERIC_ID: &str = "generic-qcom-woa";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportTier {
    /// Hardware-verified on a real unit of this exact variant.
    Verified,
    /// Configured from specs/community info; needs extra caution on real hardware.
    #[default]
    Experimental,
    /// Universal fallback with device-specific repairs and Epinephrine disabled.
    Generic,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareMetadata {
    /// Storage technology (e.g. "UFS 3.1", "UFS 2.2", "eMMC").
    pub storage_type: String,
    /// Whether the device uses A/B seamless slots.
    pub ab_slots: bool,
    /// Panel summary (e.g. "1080x2400 OLED 120Hz").
    pub display_panel: String,
    /// Button combos / recovery entry notes.
    pub bootloader_notes: Vec<String>,
    /// Optional driver repository or reference URL.
    pub driver_repo_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub display_name: String,
    pub soc: String,
    #[serde(default)]
    pub variant: String,
    #[serde(default)]
    pub support_tier: SupportTier,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_generic: bool,
    #[serde(default)]
    pub is_custom: bool,
    /// Critical device-specific "do not brick" cautions surfaced in UI and high-risk plans.
    #[serde(default)]
    pub cautions: Vec<String>,
    #[serde(default)]
    pub hardware: HardwareMetadata,
    #[serde(default)]
    pub match_rules: MatchRules,
    #[serde(default)]
    pub storage: StorageProfile,
    #[serde(default)]
    pub doctor: DoctorProfile,
    #[serde(default)]
    pub gpu: GpuProfile,
    #[serde(default)]
    pub uefi: UefiProfile,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchRules {
    /// Values matched against `ro.product.device` / `adb devices -l`.
    pub adb_products: Vec<String>,
    /// Regex fragments matched against `HKLM\SYSTEM\...\Enum\ACPI` subkey names.
    pub acpi_markers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageProfile {
    /// Block device name under `/dev/block/` and `/sys/block/` (e.g. `sda`).
    pub disk: String,
    /// Expected logical block size in bytes (e.g. 4096 for UFS, 512 for eMMC).
    pub expected_sector_size: Option<u32>,
    /// USB device controller under `/config/usb_gadget/g1/UDC` (e.g. `a600000.dwc3`).
    pub udc: String,
    /// Whether configfs USB Mass Storage in Recovery is supported on this device.
    pub mass_storage_supported: bool,
    /// Expected RAM capacity in GB for this hardware variant (informational / matching).
    pub ram_gb: Option<u32>,
    /// Expected UFS/storage capacity in GB for this hardware variant.
    pub storage_gb: Option<u32>,
    /// Minimum expected LUN 0 disk size in GiB (e.g. 100 for 128GB UFS, 200 for 256GB UFS).
    pub min_disk_gib: Option<u32>,
    /// Maximum expected LUN 0 disk size in GiB.
    pub max_disk_gib: Option<u32>,
    /// LUNs / block devices that must NEVER be written (e.g. `["sdf (LUN 5)"]`).
    pub forbidden_luns: Vec<String>,
    /// Critical device-unique partitions recommended for first backup (e.g. persist, modemst1/2, fsg).
    pub required_backup_partitions: Vec<String>,
    /// Additional partition names frozen on top of the global frozen list.
    pub extra_frozen_partitions: Vec<String>,
}

impl Default for StorageProfile {
    fn default() -> Self {
        Self {
            disk: "sda".into(),
            expected_sector_size: Some(4096),
            udc: "a600000.dwc3".into(),
            mass_storage_supported: true,
            ram_gb: None,
            storage_gb: None,
            min_disk_gib: None,
            max_disk_gib: None,
            forbidden_luns: Vec::new(),
            required_backup_partitions: vec!["persist".into(), "modemst1".into(), "modemst2".into(), "fsg".into()],
            extra_frozen_partitions: Vec::new(),
        }
    }
}

impl StorageProfile {
    /// Returns `true` when `disk_gib` fits this profile's expected capacity bounds (or no bounds are set).
    pub fn matches_disk_gib(&self, disk_gib: u64) -> bool {
        let min_ok = self.min_disk_gib.is_none_or(|min| disk_gib >= u64::from(min));
        let max_ok = self.max_disk_gib.is_none_or(|max| disk_gib <= u64::from(max));
        min_ok && max_ok
    }

    /// Returns `true` when `total_ram_mb` fits this profile's expected physical RAM (accounting for TZ/PIL reserve).
    pub fn matches_ram_mb(&self, total_ram_mb: u64) -> bool {
        match self.ram_gb {
            None => true,
            Some(expected_gb) => {
                let expected_mb = u64::from(expected_gb) * 1024;
                let min_ok = expected_mb.saturating_sub(2600);
                let max_ok = expected_mb + 512;
                total_ram_mb >= min_ok && total_ram_mb <= max_ok
            }
        }
    }

    /// Returns `true` if `name` is in this profile's extra frozen partition list (slot suffix ignored).
    pub fn is_extra_frozen(&self, name: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        let base = lower.strip_suffix("_a").or_else(|| lower.strip_suffix("_b")).unwrap_or(&lower);
        self.extra_frozen_partitions.iter().any(|f| {
            let fl = f.trim().to_ascii_lowercase();
            fl == lower || fl == base
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoctorProfile {
    pub expected_cpus: Option<u32>,
    pub toxic_bcd: Vec<String>,
    pub numproc_pass_note: Option<String>,
    pub numproc_warn_note: Option<String>,
    /// Whether to require `SleepStudyDisabled=1` (prevents 0xA0 on Qualcomm WoA).
    #[serde(default = "default_true")]
    pub require_sleep_study_disabled: bool,
    /// Check generic Display / Net / Battery PnP classes on online targets (for non-spacewar / generic devices).
    #[serde(default)]
    pub check_generic_classes: bool,
    /// Report unexpected Device Manager errors (excluding intentional CM_PROB_DISABLED) on online targets.
    #[serde(default = "default_true")]
    pub check_pnp_errors: bool,
    /// Guard against `Control\OSExtensionDatabase\VEN_QCOM&DEV_100B` (HalExtQCWdogTimer pre-display 0x124/0x11 SEA).
    #[serde(default)]
    pub check_wdog_guard: bool,
    /// Check UFS 3-layer host-side guards (`EpiUfsGuard` DiskDrive LowerFilter and `DisableDeleteNotify=1`).
    #[serde(default)]
    pub check_ufs_guard: bool,
    /// Check BitLocker auto-encryption prevention (`PreventDeviceEncryption=1`), `HibernateEnabled=0`, and `HiberbootEnabled=0`.
    #[serde(default)]
    pub check_power_safety: bool,
    /// Check `Services\EpiSensorRpc\Parameters\AutoAttach=1` when `EpiSensorRpc` is installed.
    #[serde(default)]
    pub check_sensor_rpc: bool,
    pub disabled_devices: Vec<DisabledDeviceRule>,
    pub services: Vec<ServiceRuleConfig>,
    pub qctree: Option<QcTreeProfile>,
    pub subsystems: Vec<SubsystemRule>,
    pub wlan: Option<WlanProfile>,
    pub pnp: Vec<PnpRule>,
    pub adsp_pnp_pattern: Option<String>,
    pub qup_services: Vec<String>,
    pub qup_label: String,
    pub fingerprint: Option<FingerprintProfile>,
    pub config_backup_prefix: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisabledDeviceRule {
    pub id: String,
    pub short_id: String,
    pub name: String,
    pub default_instance: String,
    #[serde(default)]
    pub allow_online_ok: bool,
    #[serde(default)]
    pub online_pnp_pattern: Option<String>,
    #[serde(default)]
    pub online_ok_note: Option<String>,
    #[serde(default)]
    pub offline_opt_in_note: Option<String>,
    #[serde(default)]
    pub disabled_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRuleConfig {
    pub name: String,
    pub wanted: u32,
    pub why: String,
    #[serde(default)]
    pub absent_ok: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QcTreeProfile {
    pub secure_services: Vec<String>,
    pub backup_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubsystemRule {
    pub check_id: String,
    pub title: String,
    pub device_id: String,
    pub subkeys: Vec<String>,
    pub backup_file: String,
    #[serde(default)]
    pub warn_only_on_missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WlanProfile {
    pub driver_match_regex: String,
    pub driver_label: String,
    /// Preferred `fwVersion` written by repair when the current value is missing or invalid.
    #[serde(default)]
    pub expected_fw_version: Option<String>,
    /// All accepted `fwVersion` values that pass diagnosis without triggering repair (e.g. `["00228", "00816"]`).
    #[serde(default)]
    pub accepted_fw_versions: Vec<String>,
}

impl WlanProfile {
    /// Returns every accepted `fwVersion` (`expected_fw_version` first, deduplicated).
    pub fn accepted_versions(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let Some(v) = self.expected_fw_version.as_deref().filter(|s| !s.is_empty()) {
            out.push(v);
        }
        for v in &self.accepted_fw_versions {
            if !v.is_empty() && !out.contains(&v.as_str()) {
                out.push(v.as_str());
            }
        }
        out
    }

    /// Preferred `fwVersion` used when repairing an invalid or missing value.
    pub fn preferred_fw_version(&self) -> Option<&str> {
        self.expected_fw_version
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.accepted_fw_versions.iter().map(String::as_str).find(|s| !s.is_empty()))
    }

    /// Returns `true` when `fw` matches any accepted firmware version.
    pub fn is_accepted_fw(&self, fw: Option<&str>) -> bool {
        let Some(fw) = fw else {
            return false;
        };
        self.accepted_versions().contains(&fw)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnpRule {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub name_pattern: Option<String>,
    #[serde(default)]
    pub gpu_expected_major: Option<String>,
    #[serde(default)]
    pub skip_if_ok_key: Option<String>,
    #[serde(default)]
    pub skip_hint: Option<String>,
    #[serde(default)]
    pub missing_is_warn: bool,
    #[serde(default)]
    pub missing_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintProfile {
    pub service: String,
    pub engine_adapter_dll: String,
    pub overlay_service: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuProfile {
    /// When `false`, the GPU (Epinephrine) tab is hidden and GPU changes are blocked.
    pub epinephrine_supported: bool,
    /// Human-readable GPU driver stack name (e.g. "Akatsuki Epinephrine", "Qualcomm qcdxkm").
    pub driver_stack: String,
    pub hardware_id: String,
    pub instance: String,
    pub expected_major: Option<String>,
    pub missing_hint: String,
    pub firmware: Vec<FirmwareRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareRule {
    pub title: String,
    pub path: String,
    #[serde(default)]
    pub alt_path: Option<String>,
    pub min_size: u64,
    pub max_size: u64,
    pub size_hint: String,
    #[serde(default)]
    pub alt_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UefiProfile {
    /// Whether `fastboot boot <uefi.img>` from RAM works on this bootloader.
    pub fastboot_boot_supported: bool,
    pub repository: String,
    pub main_branch: String,
    pub workflow: String,
    pub artifact: String,
    /// Fallback artifact names tried in order when `artifact` is absent for an older workflow run.
    #[serde(default)]
    pub fallback_artifacts: Vec<String>,
    pub image_prefix: String,
    pub required_fix_commit: Option<String>,
    pub required_fix_tag: Option<String>,
    pub required_fix_label: Option<String>,
    /// Optional newer recommended baseline commit (e.g. v38 26H2 KEP + UfsGuardDxe).
    #[serde(default)]
    pub recommended_commit: Option<String>,
    #[serde(default)]
    pub recommended_tag: Option<String>,
    #[serde(default)]
    pub recommended_label: Option<String>,
}

impl Default for UefiProfile {
    fn default() -> Self {
        Self {
            fastboot_boot_supported: true,
            repository: String::new(),
            main_branch: String::new(),
            workflow: String::new(),
            artifact: String::new(),
            fallback_artifacts: Vec::new(),
            image_prefix: String::new(),
            required_fix_commit: None,
            required_fix_tag: None,
            required_fix_label: None,
            recommended_commit: None,
            recommended_tag: None,
            recommended_label: None,
        }
    }
}

impl UefiProfile {
    pub fn has_github(&self) -> bool {
        !self.repository.trim().is_empty() && !self.workflow.trim().is_empty() && !self.artifact.trim().is_empty()
    }

    /// Primary artifact name followed by any unique fallback names.
    pub fn artifact_candidates(&self) -> Vec<&str> {
        let mut out = Vec::new();
        let primary = self.artifact.trim();
        if !primary.is_empty() {
            out.push(primary);
        }
        for name in &self.fallback_artifacts {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        out
    }
}

impl DeviceProfile {
    pub fn spacewar() -> Self {
        serde_json::from_str(BUILTIN_SPACEWAR).expect("built-in spacewar.json must be valid")
    }

    pub fn spacewar_8_256() -> Self {
        serde_json::from_str(BUILTIN_SPACEWAR_8_256).expect("built-in spacewar-8-256.json must be valid")
    }

    pub fn spacewar_12_256() -> Self {
        serde_json::from_str(BUILTIN_SPACEWAR_12_256).expect("built-in spacewar-12-256.json must be valid")
    }

    pub fn vili() -> Self {
        serde_json::from_str(BUILTIN_VILI).expect("built-in vili.json must be valid")
    }

    pub fn generic() -> Self {
        serde_json::from_str(BUILTIN_GENERIC).expect("built-in generic-qcom-woa.json must be valid")
    }

    pub fn matches_id(&self, wanted: &str) -> bool {
        self.id.eq_ignore_ascii_case(wanted) || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(wanted))
    }

    /// Validates fields that are passed into commands or file names.
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty() || !self.id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            return Err(Error::invalid(format!("プロファイル ID の形式が不正です: {}", self.id)));
        }
        if !is_safe_disk(&self.storage.disk) {
            return Err(Error::invalid(format!("ブロックデバイス名が不正です: {}", self.storage.disk)));
        }
        if !is_safe_udc(&self.storage.udc) {
            return Err(Error::invalid(format!("UDC 名が不正です: {}", self.storage.udc)));
        }
        Ok(())
    }

    /// Combined PowerShell regex for verifying target hardware in `Enum\ACPI`.
    pub fn acpi_match_regex(&self) -> String {
        if self.match_rules.acpi_markers.is_empty() {
            "QCOM|AKAT".into()
        } else {
            self.match_rules.acpi_markers.join("|")
        }
    }

    /// Config backup folder prefix.
    pub fn config_backup_prefix(&self) -> &str {
        if self.doctor.config_backup_prefix.trim().is_empty() {
            "woa-config"
        } else {
            self.doctor.config_backup_prefix.trim()
        }
    }

    /// Returns `true` when `product` (from `ro.product.device` or `adb devices -l`) matches this profile.
    pub fn matches_product(&self, product: &str) -> bool {
        let p = product.trim();
        !p.is_empty() && self.match_rules.adb_products.iter().any(|candidate| candidate.eq_ignore_ascii_case(p))
    }

    /// Returns `true` when any ACPI subkey name matches this profile's markers (excluding generic fallback).
    pub fn matches_acpi_names(&self, names: &[String]) -> bool {
        if self.is_generic || self.match_rules.acpi_markers.is_empty() {
            return false;
        }
        names.iter().any(|name| {
            let upper = name.to_ascii_uppercase();
            self.match_rules.acpi_markers.iter().any(|m| {
                let exact = m.starts_with('^') && m.ends_with('$');
                let core = m.trim_start_matches('^').trim_end_matches('$').to_ascii_uppercase();
                if exact { upper == core } else { upper.contains(&core) }
            })
        })
    }
}

pub fn is_safe_disk(name: &str) -> bool {
    let bytes = name.as_bytes();
    (bytes.len() == 3 && bytes[0] == b's' && bytes[1] == b'd' && bytes[2].is_ascii_lowercase())
        || (name.starts_with("mmcblk")
            && name.len() > 6
            && name.len() <= 8
            && name[6..].bytes().all(|b| b.is_ascii_digit()))
}

pub fn is_safe_udc(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Directory for user-provided custom JSON device profiles.
pub fn profiles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("profiles")
}

/// Options for generating a device profile from a known-good device snapshot.
#[derive(Debug, Clone, Default)]
pub struct GenerateProfileOptions {
    pub id: String,
    pub display_name: String,
    pub soc: String,
    pub product: Option<String>,
    pub disk_gib: Option<u64>,
    pub sector_size: Option<u32>,
    pub partition_names: Vec<String>,
    pub uefi_repository: Option<String>,
}

/// Synthesizes a validated [`DeviceProfile`] treating `snapshot` as the known-good baseline.
pub fn generate_from_snapshot(
    opts: &GenerateProfileOptions,
    snapshot: &crate::doctor::Snapshot,
) -> Result<DeviceProfile> {
    let raw_id = if !opts.id.trim().is_empty() {
        opts.id.trim().to_owned()
    } else if let Some(prod) = opts.product.as_deref().filter(|p| !p.trim().is_empty()) {
        sanitize_profile_id(prod)
    } else {
        "custom-woa-device".to_owned()
    };
    let id = sanitize_profile_id(&raw_id);
    if id.is_empty() {
        return Err(Error::invalid("プロファイル ID は英数字・ハイフン・アンダースコアで指定してください"));
    }

    let display_name = if !opts.display_name.trim().is_empty() {
        opts.display_name.trim().to_owned()
    } else if let Some(prod) = opts.product.as_deref().filter(|p| !p.trim().is_empty()) {
        prod.trim().to_owned()
    } else {
        id.clone()
    };
    let soc = if !opts.soc.trim().is_empty() { opts.soc.trim().to_owned() } else { "Qualcomm Snapdragon".to_owned() };

    // Infer RAM and storage capacity variants from live/offline measurements.
    let ram_mb = snapshot.online.as_ref().and_then(|o| o.total_ram_mb);
    let ram_gb = ram_mb.and_then(infer_ram_gb);
    let disk_gib = opts.disk_gib.or(snapshot.disk_gib);
    let (storage_gb, min_disk_gib, max_disk_gib) = disk_gib.map(infer_storage_bounds).unwrap_or((None, None, None));
    let variant = match (ram_gb, storage_gb) {
        (Some(r), Some(s)) => format!("RAM {r}GB / UFS {s}GB"),
        (Some(r), None) => format!("RAM {r}GB"),
        (None, Some(s)) => format!("UFS {s}GB"),
        (None, None) => "カスタムプロファイル".to_owned(),
    };

    // Extract device-specific ACPI markers (avoid generic Windows/PC ACPI names).
    let mut acpi_markers: Vec<String> = snapshot
        .acpi_names
        .iter()
        .filter(|name| is_distinctive_acpi_marker(name))
        .take(6)
        .map(|name| format!("^{name}$"))
        .collect();
    if acpi_markers.is_empty() {
        acpi_markers.push("QCOM".into());
    }

    let adb_products = opts
        .product
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| vec![p.to_owned()])
        .unwrap_or_default();

    // Detect Epinephrine vs stock GPU stack.
    let akat_acpi = snapshot.acpi_names.iter().find(|n| n.to_ascii_uppercase().contains("AKAT")).cloned();
    let online_displays = snapshot.online.as_ref().map(|o| o.display_adapters.as_slice()).unwrap_or(&[]);
    let epi_running =
        online_displays.iter().any(|d| d.service.as_deref().unwrap_or("").eq_ignore_ascii_case("Epinephrine"));
    let epinephrine_supported = akat_acpi.is_some() || epi_running;

    let gpu = if epinephrine_supported {
        let akat_key = akat_acpi.unwrap_or_else(|| "AKAT0001".into());
        let hwid = if akat_key.contains('&') {
            format!("ACPI\\{}", akat_key.split('&').next().unwrap_or(&akat_key))
        } else {
            format!("ACPI\\{akat_key}")
        };
        GpuProfile {
            epinephrine_supported: true,
            driver_stack: "Akatsuki Epinephrine".into(),
            hardware_id: hwid,
            instance: format!("ACPI\\{akat_key}\\0"),
            expected_major: Some("20.".into()),
            missing_hint: format!("ACPI\\{akat_key} が見つかりません"),
            firmware: Vec::new(),
        }
    } else {
        let stack = online_displays
            .first()
            .and_then(|d| match (d.name.as_deref(), d.service.as_deref()) {
                (Some(n), Some(s)) if !s.is_empty() => Some(format!("{n} ({s})")),
                (Some(n), _) => Some(n.to_owned()),
                _ => None,
            })
            .unwrap_or_else(|| "標準 / 純正 GPU ドライバー (Epinephrine 未使用)".into());
        GpuProfile { epinephrine_supported: false, driver_stack: stack, ..GpuProfile::default() }
    };

    // Capture currently disabled ACPI devices as baseline disabled_devices rules.
    let mut disabled_devices = Vec::new();
    let mut seen_disabled = std::collections::BTreeSet::new();
    for d in &snapshot.disabled_acpi {
        if !is_distinctive_acpi_marker(&d.id) {
            continue;
        }
        let key = d.id.to_ascii_uppercase();
        if !seen_disabled.insert(key) {
            continue;
        }
        let short_id = short_acpi_id(&d.id);
        disabled_devices.push(DisabledDeviceRule {
            id: d.id.clone(),
            short_id: short_id.clone(),
            name: short_id,
            default_instance: d.instance.clone(),
            allow_online_ok: false,
            online_pnp_pattern: None,
            online_ok_note: None,
            offline_opt_in_note: None,
            disabled_note: None,
        });
    }
    // Also honor disabled devices already reported in `snapshot.devices` (e.g. demo or legacy snapshots).
    for d in &snapshot.devices {
        let is_disabled = !d.instances.is_empty() && d.instances.iter().all(|i| i.config_flags.unwrap_or(0) & 1 != 0);
        if is_disabled && seen_disabled.insert(d.id.to_ascii_uppercase()) {
            let short_id = short_acpi_id(&d.id);
            disabled_devices.push(DisabledDeviceRule {
                id: d.id.clone(),
                short_id: short_id.clone(),
                name: short_id,
                default_instance: d.instances[0].id.clone(),
                allow_online_ok: false,
                online_pnp_pattern: None,
                online_ok_note: None,
                offline_opt_in_note: None,
                disabled_note: None,
            });
        }
    }

    // Capture baseline service Start values observed on the golden device.
    let mut services = Vec::new();
    for (svc_name, why) in [
        ("cnghwassist", "正常時の Start 値と一致していません"),
        ("qci2c", "正常時の Start 値と一致していません"),
        ("QcTrEE", "正常時の Start 値と一致していません"),
    ] {
        if let Some(Some(start)) = snapshot.services.get(svc_name) {
            services.push(ServiceRuleConfig {
                name: svc_name.into(),
                wanted: *start,
                why: why.into(),
                absent_ok: (svc_name == "qci2c" && *start == 4)
                    .then(|| "未導入 / 削除済み (OSS QUPv3 構成では正常)".into()),
            });
        }
    }

    // Capture QcTrEE SecureServices baseline if enabled & clean on the golden device.
    let qctree = if snapshot.qctree.exists
        && snapshot.qctree.fs_listener == Some(0)
        && snapshot.qctree.qsee_log_buffer == Some(0)
    {
        let guids: Vec<String> =
            snapshot.qctree.secure_services.iter().filter(|s| s.enabled == Some(1)).map(|s| s.guid.clone()).collect();
        (!guids.is_empty()).then(|| QcTreeProfile { secure_services: guids, backup_file: "qctree_params.reg".into() })
    } else {
        None
    };

    // Capture WLAN baseline from observed adapter.
    let wlan = snapshot.wlan.first().map(|w| {
        let label = w.desc.as_deref().filter(|s| !s.is_empty()).unwrap_or("Qualcomm WLAN").to_owned();
        let expected_fw = w.fw_version.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_owned);
        WlanProfile {
            driver_match_regex: "Qualcomm|FastConnect|WCN".into(),
            driver_label: label,
            expected_fw_version: expected_fw,
            accepted_fw_versions: Vec::new(),
        }
    });

    // Capture active OSS QUPv3 services if actually running on this device.
    let qup_services: Vec<String> = snapshot
        .online
        .as_ref()
        .map(|o| o.qup.iter().filter(|q| q.ok_count > 0).map(|q| q.service.clone()).collect())
        .unwrap_or_default();

    // Capture healthy PnP checks if Epinephrine is active.
    let mut pnp = Vec::new();
    if epinephrine_supported {
        pnp.push(PnpRule {
            key: "epinephrine".into(),
            title: "Akatsuki Epinephrine".into(),
            pattern: "ACPI\\*AKAT*".into(),
            service: None,
            name_pattern: None,
            gpu_expected_major: Some("20.".into()),
            skip_if_ok_key: None,
            skip_hint: None,
            missing_is_warn: true,
            missing_hint: Some("Akatsuki Epinephrine デバイスが見つかりません".into()),
        });
    }

    // Storage protection lists derived from observed GPT when available.
    let known_important = ["persist", "ssd", "metadata", "misc", "modemst1", "modemst2", "fsg"];
    let required_backup_partitions: Vec<String> = if opts.partition_names.is_empty() {
        vec!["persist".into(), "modemst1".into(), "modemst2".into(), "fsg".into()]
    } else {
        known_important
            .iter()
            .filter(|k| opts.partition_names.iter().any(|p| p.eq_ignore_ascii_case(k)))
            .map(|k| (*k).to_owned())
            .collect()
    };
    let mut extra_frozen_partitions = vec!["fsc".to_owned()];
    for vendor_ro in ["cust", "mi_ext", "odm", "opproduct", "my_product"] {
        if opts.partition_names.iter().any(|p| {
            let base = p.strip_suffix("_a").or_else(|| p.strip_suffix("_b")).unwrap_or(p);
            base.eq_ignore_ascii_case(vendor_ro)
        }) {
            extra_frozen_partitions.push(vendor_ro.to_owned());
        }
    }

    let expected_cpus = snapshot.online.as_ref().map(|o| o.cpus).filter(|c| *c > 0);
    let sector_size = opts.sector_size.or(Some(4096));

    let profile = DeviceProfile {
        id: id.clone(),
        aliases: Vec::new(),
        display_name: display_name.clone(),
        soc,
        variant,
        support_tier: SupportTier::Experimental,
        description: format!("{display_name} の実機スナップショットから自動生成されたプロファイル"),
        is_generic: false,
        is_custom: true,
        cautions: vec![
            "現在の実機状態を基準に自動生成されたプロファイルです。必要に応じて JSON を調整してください".into(),
            "パーティション操作前に必ず GPT と重要パーティション（persist / modemst1 / modemst2 / fsg）をバックアップしてください".into(),
        ],
        hardware: HardwareMetadata {
            storage_type: if sector_size == Some(512) { "eMMC".into() } else { "UFS".into() },
            ab_slots: opts.partition_names.iter().any(|p| p.ends_with("_a") || p.ends_with("_b")),
            display_panel: String::new(),
            bootloader_notes: Vec::new(),
            driver_repo_url: None,
        },
        match_rules: MatchRules { adb_products, acpi_markers },
        storage: StorageProfile {
            disk: "sda".into(),
            expected_sector_size: sector_size,
            udc: "a600000.dwc3".into(),
            mass_storage_supported: true,
            ram_gb,
            storage_gb,
            min_disk_gib,
            max_disk_gib,
            forbidden_luns: vec!["ブートファームウェア格納 LUN (xbl / abl / tz)".into()],
            required_backup_partitions,
            extra_frozen_partitions,
        },
        doctor: DoctorProfile {
            expected_cpus,
            toxic_bcd: vec!["isolatedcontext".into(), "flightsigning".into(), "allowedinmemorysettings".into()],
            numproc_pass_note: expected_cpus.map(|c| format!("制限なし（{c} コア）")),
            numproc_warn_note: Some("CPU コア数が制限されています".into()),
            require_sleep_study_disabled: snapshot.sleep_study_disabled == Some(1),
            check_generic_classes: true,
            check_pnp_errors: true,
            check_wdog_guard: false,
            check_ufs_guard: false,
            check_power_safety: false,
            check_sensor_rpc: false,
            disabled_devices,
            services,
            qctree,
            subsystems: Vec::new(),
            wlan,
            pnp,
            adsp_pnp_pattern: None,
            qup_services,
            qup_label: "OSS QUPv3".into(),
            fingerprint: None,
            config_backup_prefix: format!("{id}-config"),
        },
        gpu,
        uefi: UefiProfile {
            fastboot_boot_supported: true,
            repository: opts.uefi_repository.clone().unwrap_or_default(),
            main_branch: "main".into(),
            workflow: String::new(),
            artifact: String::new(),
            fallback_artifacts: Vec::new(),
            image_prefix: format!("Mu-{id}"),
            required_fix_commit: None,
            required_fix_tag: None,
            required_fix_label: None,
            recommended_commit: None,
            recommended_tag: None,
            recommended_label: None,
        },
    };
    profile.validate()?;
    Ok(profile)
}

/// Validates and atomically saves `profile` to `<data_dir>/profiles/<id>.json`.
pub fn save_custom_profile(data_dir: &Path, profile: &DeviceProfile) -> Result<PathBuf> {
    profile.validate()?;
    let dir = profiles_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;
    let path = dir.join(format!("{}.json", profile.id));
    let mut to_save = profile.clone();
    to_save.is_custom = true;
    let bytes = serde_json::to_vec_pretty(&to_save)?;
    crate::settings::write_atomic(&path, &bytes)?;
    Ok(path)
}

fn sanitize_profile_id(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if matches!(c, '-' | '_' | ' ' | '.') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

fn is_distinctive_acpi_marker(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    if u.starts_with("PNP")
        || u.starts_with("ACPI")
        || u.starts_with("INT")
        || u.starts_with("MSFT")
        || u.starts_with("THERMAL")
    {
        return false;
    }
    u.contains("QCOM")
        || u.contains("AKAT")
        || u.contains("IDP")
        || u.contains("FTSX")
        || u.contains("GDIX")
        || u.contains("NVT")
        || u.contains("SYNA")
}

fn short_acpi_id(id: &str) -> String {
    if let Some(dev) = id.split('&').find(|p| p.starts_with("DEV_")) {
        let code = dev.trim_start_matches("DEV_");
        if id.contains("QCOM") {
            return format!("QCOM{code}");
        }
        return code.to_owned();
    }
    id.to_owned()
}

fn infer_ram_gb(mb: u64) -> Option<u32> {
    match mb {
        2500..=4500 => Some(4),
        4501..=6400 => Some(6),
        6401..=8800 => Some(8),
        8801..=13000 => Some(12),
        13001..=17500 => Some(16),
        17501..=25500 => Some(24),
        _ => None,
    }
}

fn infer_storage_bounds(gib: u64) -> (Option<u32>, Option<u32>, Option<u32>) {
    match gib {
        45..=70 => (Some(64), Some(45), Some(75)),
        95..=145 => (Some(128), Some(100), Some(145)),
        190..=275 => (Some(256), Some(195), Some(275)),
        400..=550 => (Some(512), Some(410), Some(550)),
        800..=1100 => (Some(1024), Some(820), Some(1100)),
        other if other >= 20 => {
            let min = (other * 85 / 100) as u32;
            let max = (other * 115 / 100) as u32;
            (None, Some(min), Some(max))
        }
        _ => (None, None, None),
    }
}

/// Collection of built-in and user-defined device profiles.
#[derive(Debug, Clone)]
pub struct ProfileRegistry {
    profiles: Vec<DeviceProfile>,
    warnings: Vec<String>,
}

impl Default for ProfileRegistry {
    fn default() -> Self {
        Self::builtins()
    }
}

impl ProfileRegistry {
    pub fn builtins() -> Self {
        Self {
            profiles: vec![
                DeviceProfile::spacewar(),
                DeviceProfile::spacewar_8_256(),
                DeviceProfile::spacewar_12_256(),
                DeviceProfile::vili(),
                DeviceProfile::generic(),
            ],
            warnings: Vec::new(),
        }
    }

    /// Loads built-in profiles and merges any `*.json` files from `<data_dir>/profiles/`.
    /// Invalid user files are recorded in [`Self::warnings`] instead of crashing startup.
    pub fn load(data_dir: &Path) -> Self {
        let mut reg = Self::builtins();
        let dir = profiles_dir(data_dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return reg;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
            .collect();
        paths.sort();

        for path in paths {
            match std::fs::read(&path)
                .map_err(|e| Error::io(path.display(), e))
                .and_then(|bytes| serde_json::from_slice::<DeviceProfile>(&bytes).map_err(Error::from))
                .and_then(|mut profile| {
                    profile.is_custom = true;
                    profile.validate()?;
                    Ok(profile)
                }) {
                Ok(profile) => {
                    if let Some(existing) = reg.profiles.iter_mut().find(|p| p.id == profile.id) {
                        *existing = profile;
                    } else {
                        // Insert custom device profiles before generic fallback so auto-detect checks them first.
                        let pos = reg.profiles.iter().position(|p| p.is_generic).unwrap_or(reg.profiles.len());
                        reg.profiles.insert(pos, profile);
                    }
                }
                Err(err) => {
                    reg.warnings.push(format!("{}: {err}", path.display()));
                }
            }
        }
        reg
    }

    pub fn all(&self) -> &[DeviceProfile] {
        &self.profiles
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn by_id(&self, id: &str) -> Option<&DeviceProfile> {
        self.profiles.iter().find(|p| p.matches_id(id))
    }

    pub fn generic(&self) -> &DeviceProfile {
        self.profiles
            .iter()
            .find(|p| p.is_generic)
            .or_else(|| self.profiles.last())
            .expect("registry always has at least one profile")
    }

    /// Resolves a profile given an optional explicit `selected_id` (`""` or `"auto"` = auto-detect),
    /// an optional ADB/Fastboot product codename, and optional ACPI device names.
    pub fn resolve<'a>(
        &'a self,
        selected_id: Option<&str>,
        product: Option<&str>,
        acpi_names: Option<&[String]>,
    ) -> &'a DeviceProfile {
        self.resolve_with_disk(selected_id, product, None, acpi_names)
    }

    /// Resolves a profile, also considering LUN 0 disk size in GiB so capacity variants (e.g. 128GB vs 256GB)
    /// are distinguished automatically.
    pub fn resolve_with_disk<'a>(
        &'a self,
        selected_id: Option<&str>,
        product: Option<&str>,
        disk_gib: Option<u64>,
        acpi_names: Option<&[String]>,
    ) -> &'a DeviceProfile {
        self.resolve_device(selected_id, product, disk_gib, None, acpi_names)
    }

    /// Full auto-detection combining explicit selection, ADB/Fastboot product, LUN 0 capacity (GiB),
    /// usable physical RAM (MiB), and Windows `Enum\ACPI` subkey names.
    pub fn resolve_device<'a>(
        &'a self,
        selected_id: Option<&str>,
        product: Option<&str>,
        disk_gib: Option<u64>,
        total_ram_mb: Option<u64>,
        acpi_names: Option<&[String]>,
    ) -> &'a DeviceProfile {
        if let Some(id) = selected_id.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            && let Some(profile) = self.by_id(id)
        {
            return profile;
        }
        let pick_best = |candidates: Vec<&'a DeviceProfile>| -> Option<&'a DeviceProfile> {
            if candidates.is_empty() {
                return None;
            }
            // Prefer a candidate matching BOTH disk capacity AND RAM capacity.
            if let (Some(gib), Some(ram)) = (disk_gib, total_ram_mb)
                && let Some(hit) = candidates
                    .iter()
                    .copied()
                    .find(|p| p.storage.matches_disk_gib(gib) && p.storage.matches_ram_mb(ram))
            {
                return Some(hit);
            }
            if let Some(gib) = disk_gib
                && let Some(hit) = candidates.iter().copied().find(|p| p.storage.matches_disk_gib(gib))
            {
                return Some(hit);
            }
            if let Some(ram) = total_ram_mb
                && let Some(hit) = candidates.iter().copied().find(|p| p.storage.matches_ram_mb(ram))
            {
                return Some(hit);
            }
            candidates.into_iter().next()
        };

        if let Some(prod) = product {
            let matches: Vec<_> = self.profiles.iter().filter(|p| !p.is_generic && p.matches_product(prod)).collect();
            if let Some(best) = pick_best(matches) {
                return best;
            }
        }
        if let Some(names) = acpi_names {
            let matches: Vec<_> = self.profiles.iter().filter(|p| p.matches_acpi_names(names)).collect();
            if let Some(best) = pick_best(matches) {
                return best;
            }
        }
        self.generic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_parse_and_validate() {
        let reg = ProfileRegistry::builtins();
        assert_eq!(reg.all().len(), 5);
        for profile in reg.all() {
            profile.validate().unwrap();
        }
        assert_eq!(reg.resolve(None, Some("spacewar"), None).id, SPACEWAR_ID);
        assert_eq!(reg.resolve(Some("spacewar"), None, None).id, SPACEWAR_ID);
        assert_eq!(reg.resolve_with_disk(None, Some("spacewar"), Some(113), None).id, SPACEWAR_ID);
        assert_eq!(reg.resolve_with_disk(None, Some("spacewar"), Some(230), None).id, SPACEWAR_8_256_ID);
        assert_eq!(reg.resolve(Some("spacewar-12-256"), Some("spacewar"), None).id, SPACEWAR_12_256_ID);
        assert_eq!(reg.resolve(None, Some("vili"), None).id, VILI_ID);
        assert_eq!(reg.resolve(None, Some("unknown_phone"), None).id, GENERIC_ID);
        assert_eq!(reg.resolve(Some("vili"), Some("spacewar"), None).id, VILI_ID);
        assert_eq!(reg.resolve(Some("auto"), Some("spacewar"), None).id, SPACEWAR_ID);
    }

    #[test]
    fn acpi_auto_detect_picks_specific_profile() {
        let reg = ProfileRegistry::builtins();
        let sw = vec!["QCOM0A1B".to_owned(), "ACPI0007".to_owned()];
        assert_eq!(reg.resolve(None, None, Some(&sw)).id, SPACEWAR_ID);
        assert_eq!(reg.resolve_device(None, None, Some(230), Some(7100), Some(&sw)).id, SPACEWAR_8_256_ID);
        assert_eq!(reg.resolve_device(None, None, Some(230), Some(11200), Some(&sw)).id, SPACEWAR_12_256_ID);
        assert_eq!(reg.resolve_device(None, None, None, Some(11200), Some(&sw)).id, SPACEWAR_12_256_ID);
        let vili = vec!["AKAT8350".to_owned()];
        assert_eq!(reg.resolve(None, None, Some(&vili)).id, VILI_ID);
        let unknown = vec!["QCOM9999".to_owned()];
        assert_eq!(reg.resolve(None, None, Some(&unknown)).id, GENERIC_ID);
    }

    #[test]
    fn custom_profile_overrides_and_adds() {
        let dir = tempfile::tempdir().unwrap();
        let pdir = profiles_dir(dir.path());
        std::fs::create_dir_all(&pdir).unwrap();
        let mut custom = DeviceProfile::generic();
        custom.id = "pipa".into();
        custom.display_name = "Xiaomi Pad 6".into();
        custom.soc = "Snapdragon 870 (SM8250)".into();
        custom.is_generic = false;
        custom.match_rules.adb_products = vec!["pipa".into()];
        std::fs::write(pdir.join("pipa.json"), serde_json::to_vec_pretty(&custom).unwrap()).unwrap();
        std::fs::write(pdir.join("broken.json"), b"{").unwrap();

        let reg = ProfileRegistry::load(dir.path());
        assert_eq!(reg.warnings().len(), 1);
        assert_eq!(reg.resolve(None, Some("pipa"), None).id, "pipa");
        assert!(reg.by_id("pipa").unwrap().is_custom);
    }

    #[test]
    fn generate_profile_from_snapshot_captures_baseline_and_round_trips() {
        let mut raw = crate::doctor::healthy_example(false);
        raw["acpi_names"] = serde_json::json!(["ACPI0007", "PNP0C0A", "QCOM080D", "AKAT8350"]);
        raw["disk_gib"] = serde_json::json!(230);
        raw["online"]["total_ram_mb"] = serde_json::json!(7100);
        raw["disabled_acpi"] = serde_json::json!([{ "id": "QCOM0A1C", "instance": "0", "config_flags": 1 }]);
        let snap: crate::doctor::Snapshot = serde_json::from_value(raw).unwrap();

        let opts = GenerateProfileOptions {
            id: "vili-8-256".into(),
            display_name: "Xiaomi 11T Pro (8GB / 256GB)".into(),
            soc: "Snapdragon 888 (SM8350)".into(),
            product: Some("vili".into()),
            disk_gib: Some(230),
            sector_size: Some(4096),
            partition_names: vec!["persist".into(), "modemst1".into(), "cust".into(), "boot_a".into()],
            uefi_repository: None,
        };
        let generated = generate_from_snapshot(&opts, &snap).unwrap();
        assert_eq!(generated.id, "vili-8-256");
        assert_eq!(generated.storage.ram_gb, Some(8));
        assert_eq!(generated.storage.storage_gb, Some(256));
        assert!(generated.gpu.epinephrine_supported);
        assert!(generated.storage.extra_frozen_partitions.contains(&"cust".to_owned()));
        assert!(generated.doctor.disabled_devices.iter().any(|d| d.id == "QCOM0A1C"));
        assert!(generated.doctor.require_sleep_study_disabled);
        assert!(generated.doctor.check_generic_classes);

        let dir = tempfile::tempdir().unwrap();
        let saved_path = save_custom_profile(dir.path(), &generated).unwrap();
        assert!(saved_path.is_file());
        let reg = ProfileRegistry::load(dir.path());
        assert_eq!(reg.by_id("vili-8-256").unwrap().display_name, "Xiaomi 11T Pro (8GB / 256GB)");

        // When evaluated against the same snapshot, the generated profile reports 0 failures.
        let report = crate::doctor::evaluate_with_profile(&snap, &crate::winrm::WinTarget::Local, &generated);
        assert_eq!(report.count(crate::doctor::Status::Fail), 0);
    }
}
