//! The Akatsuki Epinephrine GPU driver: state, mode switches, `umd.cfg`, firmware and DLL permissions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::doctor::{Status, SystemOp};
use crate::profile::{DeviceProfile, FirmwareRule};
use crate::winrm::{PowerShell, Script, WinTarget};
use crate::{Error, Result, unhex};

pub const HARDWARE_ID: &str = "ACPI\\AKAT0001";
pub const INSTANCE: &str = "ACPI\\VEN_AKAT&DEV_0001&SUBSYS_IDP07325&REV_0118\\0";
const SERVICE_KEY: &str = "Services\\Epinephrine";
const UMD_CFG: &str = "ProgramData\\Epinephrine\\umd.cfg";
const DLLS: [&str; 2] = ["Windows\\System32\\epiumd_vk.dll", "Windows\\System32\\vulkan_freedreno.dll"];
/// ALL APPLICATION PACKAGES and ALL RESTRICTED APPLICATION PACKAGES.
const APP_PACKAGES: [(&str, &str); 2] =
    [("S-1-15-2-1", "ALL APPLICATION PACKAGES"), ("S-1-15-2-2", "ALL RESTRICTED APPLICATION PACKAGES")];
const FW_GMU: &str = "Epinephrine\\fw\\a660_gmu.bin";
const FW_SQE: &str = "Epinephrine\\fw\\a660_sqe.fw";
const FW_ZAP_MBN: &str = "Epinephrine\\fw\\a660_zap.mbn";
/// The name the driver really opens (`epi_gpu.cxx`); the install guide says `.mbn`.
const FW_ZAP_ELF: &str = "Epinephrine\\fw\\a660_zap.elf";
const TAIL_BYTES: u32 = 48 * 1024;

// ------------------------------------------------------------------------------------------- umd.cfg

/// The only value with which the driver draws; 2 and 3 give a black screen.
pub const UMD_VERSIONS: u32 = 4;
const STASH: &str = "; woa-toolbox: VkApps=";

/// `umd.cfg`. Unknown lines and comments survive editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UmdConfig {
    lines: Vec<String>,
}

impl UmdConfig {
    pub fn parse(text: &str) -> Self {
        let mut lines: Vec<String> = text.trim_start_matches('\u{feff}').lines().map(str::to_owned).collect();
        if !lines.iter().any(|l| is_section(l)) {
            lines.insert(0, "[umd]".into());
        }
        Self { lines }
    }

    pub fn render(&self) -> String {
        let mut text = self.lines.join("\r\n");
        text.push_str("\r\n");
        text
    }

    /// Lines of the `[umd]` section. Like Windows, only the first section with the name counts.
    fn section(&self) -> std::ops::Range<usize> {
        let start = self.lines.iter().position(|l| is_section(l)).map_or(0, |i| i + 1);
        let end = self.lines[start..]
            .iter()
            .position(|l| l.trim_start().starts_with('['))
            .map_or(self.lines.len(), |i| start + i);
        start..end
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.section().find(|i| split(&self.lines[*i]).is_some_and(|(k, _)| k.eq_ignore_ascii_case(key)))
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.find(key).and_then(|i| split(&self.lines[i])).map(|(_, v)| v)
    }

    /// A number in C notation, as the driver reads it.
    pub fn number(&self, key: &str) -> Option<u32> {
        parse_c_number(self.get(key)?)
    }

    fn set(&mut self, key: &str, value: &str) {
        let line = format!("{key}={value}");
        match self.find(key) {
            Some(i) => self.lines[i] = line,
            None => {
                let mut at = self.section().end;
                while at > self.section().start && self.lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                self.lines.insert(at, line);
            }
        }
    }

    pub fn apps(&self) -> VkApps {
        VkApps::parse(self.get("VkApps").unwrap_or_default())
    }

    pub fn set_apps(&mut self, apps: &VkApps) -> Result<()> {
        let text = apps.render()?;
        self.set("VkApps", &text);
        self.set("Versions", &UMD_VERSIONS.to_string());
        self.lines.retain(|l| !l.starts_with(STASH));
        Ok(())
    }

    /// Everything is drawn by WARP on the CPU. The old list stays in a comment.
    pub fn enable_warp_fallback(&mut self) {
        let old = self.get("VkApps").unwrap_or_default().to_owned();
        self.set("Versions", &UMD_VERSIONS.to_string());
        if !old.is_empty() {
            self.lines.retain(|l| !l.starts_with(STASH));
            self.set("VkApps", "");
            let at = self.find("VkApps").map_or(self.lines.len(), |i| i + 1);
            self.lines.insert(at, format!("{STASH}{old}"));
        }
    }

    /// The list that [`Self::enable_warp_fallback`] put aside.
    pub fn stashed_apps(&self) -> Option<VkApps> {
        self.lines.iter().find_map(|l| l.strip_prefix(STASH)).map(VkApps::parse)
    }

    pub fn is_warp_only(&self) -> bool {
        self.apps() == VkApps::None
    }

    /// Things in the file that are known to cause trouble.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        match (self.get("Versions"), self.number("Versions")) {
            (None, _) | (_, Some(UMD_VERSIONS)) => {}
            (Some(text), _) => out.push(format!("Versions={text}: {UMD_VERSIONS} 以外では画面が真っ黒になります")),
        }
        if let Err(e) = self.apps().render() {
            out.push(e.to_string());
        }
        out
    }
}

fn is_section(line: &str) -> bool {
    line.trim().eq_ignore_ascii_case("[umd]")
}

fn split(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with([';', '[']) {
        return None;
    }
    line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
}

fn parse_c_number(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if text.len() > 1 && text.starts_with('0') {
        u32::from_str_radix(&text[1..], 8).ok()
    } else {
        text.parse().ok()
    }
}

/// Which programs draw on the Adreno GPU. All others use WARP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VkApps {
    None,
    All,
    List(Vec<String>),
}

impl VkApps {
    pub fn parse(text: &str) -> Self {
        let items: Vec<String> =
            text.split([';', ',']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        if items.is_empty() {
            Self::None
        } else if items.iter().any(|i| i == "*") {
            Self::All
        } else {
            Self::List(items)
        }
    }

    /// The value for the file. Checks the limits of the driver.
    pub fn render(&self) -> Result<String> {
        let items = match self {
            Self::None => return Ok(String::new()),
            Self::All => return Ok("*".into()),
            Self::List(items) => items,
        };
        for item in items {
            let ok = item.is_ascii()
                && item.len() < 128
                && item.to_ascii_lowercase().ends_with(".exe")
                && !item.contains(['\\', '/', ':', '"', '<', '>', '|', '?', '*', '=', '\r', '\n']);
            if !ok {
                return Err(Error::invalid(format!("アプリ名は dwm.exe のように書いてください: {item}")));
            }
        }
        let text = items.join(",");
        if text.len() > 255 {
            return Err(Error::invalid(format!("アプリの一覧が長すぎます（{} / 255 文字）", text.len())));
        }
        Ok(text)
    }
}

// --------------------------------------------------------------------------------------------- facts

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Facts {
    pub offline: bool,
    pub win_root: String,
    pub control_set: String,
    pub spacewar: bool,
    #[serde(default)]
    pub resolved_instance: Option<String>,
    pub service_exists: bool,
    pub device_exists: bool,
    #[serde(default)]
    pub service: BTreeMap<String, Value>,
    #[serde(default)]
    pub boot_state: BTreeMap<String, Value>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    #[serde(default)]
    pub diag: BTreeMap<String, Value>,
    #[serde(default)]
    pub driver: DriverFacts,
    #[serde(default)]
    pub packages: Vec<Package>,
    #[serde(default)]
    pub files: Vec<FileFacts>,
    #[serde(default)]
    pub acl: Vec<AclFacts>,
    #[serde(default)]
    pub umd_cfg: Option<String>,
    #[serde(default)]
    pub umd_log: Option<String>,
    #[serde(default)]
    pub umd_vk_log: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DriverFacts {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub inf: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Package {
    pub inf: String,
    pub version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FileFacts {
    pub path: String,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AclFacts {
    pub path: String,
    pub exists: bool,
    #[serde(default)]
    pub rules: Vec<AclRule>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AclRule {
    pub sid: String,
    pub allow: bool,
    pub rights: u32,
}

fn dword(map: &BTreeMap<String, Value>, name: &str) -> Option<u32> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.as_u64())
        .and_then(|v| u32::try_from(v).ok())
}

fn blob(map: &BTreeMap<String, Value>, name: &str) -> Option<Vec<u8>> {
    map.get(name)?.as_str()?.strip_prefix("hex:").and_then(unhex)
}

pub fn collect(shell: &PowerShell, target: &WinTarget) -> Result<Facts> {
    collect_with_profile(shell, target, &DeviceProfile::spacewar())
}

pub fn collect_with_profile(shell: &PowerShell, target: &WinTarget, profile: &DeviceProfile) -> Result<Facts> {
    shell.run(target, Script::Epinephrine, collect_params_for(profile))
}

#[cfg(test)]
pub(crate) fn collect_params() -> Value {
    collect_params_for(&DeviceProfile::spacewar())
}

pub(crate) fn collect_params_for(profile: &DeviceProfile) -> Value {
    let mut files: Vec<String> = Vec::new();
    for rule in &profile.gpu.firmware {
        files.push(rule.path.clone());
        if let Some(alt) = &rule.alt_path {
            files.push(alt.clone());
        }
    }
    if files.is_empty() {
        files = vec![FW_GMU.into(), FW_SQE.into(), FW_ZAP_ELF.into(), FW_ZAP_MBN.into()];
    }
    let instance = if profile.gpu.instance.is_empty() { INSTANCE } else { profile.gpu.instance.as_str() };
    json!({
        "instance": instance,
        "hw_pattern": profile.acpi_match_regex(),
        "files": files,
        "acl_files": DLLS,
        "tail_bytes": TAIL_BYTES,
    })
}

// -------------------------------------------------------------------------------------------- status

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WddmMode {
    DisplayOnly,
    Full,
    FullOnce,
    FullPersistent,
    Other(u32),
}

impl WddmMode {
    pub fn from_value(value: u32) -> Self {
        match value {
            0 => Self::DisplayOnly,
            1 => Self::Full,
            2 => Self::FullOnce,
            3 => Self::FullPersistent,
            other => Self::Other(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::DisplayOnly => "0: 表示専用（安全）".into(),
            Self::Full => "1: フル WDDM".into(),
            Self::FullOnce => "2: フル WDDM（次の 1 回だけ）".into(),
            Self::FullPersistent => "3: フル WDDM（常用、2 回失敗で自動的に 0）".into(),
            Self::Other(v) => format!("{v}: 不明な値"),
        }
    }
}

/// One line of a checklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub title: String,
    pub status: Status,
    pub detail: String,
}

fn item(title: impl Into<String>, status: Status, detail: impl Into<String>) -> Item {
    Item { title: title.into(), status, detail: detail.into() }
}

/// Everything the GUI and the MCP server show about the driver.
#[derive(Debug, Clone, Serialize)]
pub struct State {
    pub target: String,
    pub driver: Item,
    /// The value in the registry. It takes effect at the next cold boot.
    pub configured_mode: Option<WddmMode>,
    pub strikes: u32,
    pub settings: Vec<(String, String)>,
    pub gpu_started: Option<bool>,
    pub firmware: Vec<Item>,
    pub dll_access: Vec<Item>,
    pub diagnostics: Vec<Item>,
    pub packages: Vec<Package>,
    pub umd_cfg: Option<String>,
    pub warp_only: bool,
    pub cfg_problems: Vec<String>,
}

pub fn evaluate(facts: &Facts, target: &WinTarget) -> State {
    evaluate_with_profile(facts, target, &DeviceProfile::spacewar())
}

pub fn evaluate_with_profile(facts: &Facts, target: &WinTarget, profile: &DeviceProfile) -> State {
    let cfg = facts.umd_cfg.as_deref().map(UmdConfig::parse);
    State {
        target: target.label(),
        driver: driver_item(facts, profile),
        configured_mode: dword(&facts.service, "EpiWddmMode").map(WddmMode::from_value),
        strikes: dword(&facts.service, "EpiWddmBootStrikes").unwrap_or(0),
        settings: settings(facts),
        gpu_started: dword(&facts.boot_state, "GpuStarted").map(|v| v != 0),
        firmware: firmware_for(&facts.files, &profile.gpu.firmware),
        dll_access: facts.acl.iter().map(acl_item).collect(),
        diagnostics: diagnostics(&facts.diag),
        packages: facts.packages.clone(),
        warp_only: cfg.as_ref().is_none_or(UmdConfig::is_warp_only),
        cfg_problems: cfg.map(|c| c.problems()).unwrap_or_default(),
        umd_cfg: facts.umd_cfg.clone(),
    }
}

fn driver_item(facts: &Facts, profile: &DeviceProfile) -> Item {
    let title = "ドライバー";
    let driver = &facts.driver;
    if !facts.device_exists {
        let hint = if profile.gpu.missing_hint.is_empty() {
            format!("{HARDWARE_ID} がありません")
        } else {
            profile.gpu.missing_hint.clone()
        };
        return item(title, Status::Fail, hint);
    }
    let Some(version) = driver.version.as_deref().filter(|v| !v.is_empty()) else {
        return item(title, Status::Fail, "ドライバーが割り当てられていません");
    };
    let name = driver.name.as_deref().unwrap_or("Epinephrine");
    let mut detail = format!("{name} {version}");
    if let Some(inf) = &driver.inf {
        detail.push_str(&format!("（{inf}）"));
    }
    if let Some(major) = profile.gpu.expected_major.as_deref().filter(|m| !m.is_empty())
        && !version.starts_with(major)
    {
        detail.push_str(&format!(" — {major}x 以外は 0xC0000182 で起動に失敗します"));
        return item(title, Status::Fail, detail);
    }
    match driver.status.as_deref() {
        // Offline: only the registry is known.
        None => item(title, Status::Pass, detail),
        Some("OK") => item(title, Status::Pass, format!("{detail} — OK")),
        Some(other) => {
            let problem = driver.problem.as_deref().unwrap_or("");
            item(title, Status::Fail, format!("{detail} — {other} {problem}").trim_end().to_owned())
        }
    }
}

fn settings(facts: &Facts) -> Vec<(String, String)> {
    let show =
        |map, name: &str| (name.to_owned(), dword(map, name).map_or_else(|| "未設定".to_owned(), |v| v.to_string()));
    ["EpiWddmMode", "EpiWddmBootStrikes", "EpiWddmAutoFallback", "EpiWddmProfile", "EpiSoftVsync"]
        .iter()
        .map(|n| show(&facts.service, n))
        .chain(["EpiW4bFlip", "EpiGpuAuto", "EpiHwVsync", "EpiFastPresent"].iter().map(|n| show(&facts.parameters, n)))
        .collect()
}

fn firmware_for(files: &[FileFacts], rules: &[FirmwareRule]) -> Vec<Item> {
    let size = |path: &str| files.iter().find(|f| f.path.eq_ignore_ascii_case(path)).and_then(|f| f.size);
    rules
        .iter()
        .map(|rule| {
            if let Some(alt_path) = rule.alt_path.as_deref()
                && size(&rule.path).is_none()
                && let Some(n) = size(alt_path)
            {
                let note =
                    rule.alt_hint.as_deref().unwrap_or("代替ファイルだけがあります。ドライバーは主ファイルを開きます");
                return item(&rule.title, Status::Warn, format!("{n} バイト — {note}"));
            }
            match size(&rule.path) {
                None => item(&rule.title, Status::Fail, format!("C:\\{} がありません", rule.path)),
                Some(n) if n >= rule.min_size && n <= rule.max_size => {
                    item(&rule.title, Status::Pass, format!("{n} バイト"))
                }
                Some(n) => item(&rule.title, Status::Fail, format!("{n} バイト（{}）", rule.size_hint)),
            }
        })
        .collect()
}

/// Read and execute, or a generic right that includes both.
fn grants_rx(rights: u32) -> bool {
    const RX: u32 = 0x0002_00A9;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_RX: u32 = 0xA000_0000;
    rights & RX == RX || rights & GENERIC_ALL != 0 || rights & GENERIC_RX == GENERIC_RX
}

fn acl_item(acl: &AclFacts) -> Item {
    let title = acl.path.rsplit('\\').next().unwrap_or(&acl.path);
    if !acl.exists {
        return item(title, Status::Warn, "ファイルがありません（Adreno の UMD は未導入）");
    }
    let missing: Vec<&str> = APP_PACKAGES
        .iter()
        .filter(|(sid, _)| {
            let denied = acl.rules.iter().any(|r| !r.allow && r.sid == *sid);
            denied || !acl.rules.iter().any(|r| r.allow && r.sid == *sid && grants_rx(r.rights))
        })
        .map(|(_, name)| *name)
        .collect();
    if missing.is_empty() {
        item(title, Status::Pass, "AppContainer から読めます")
    } else {
        item(title, Status::Fail, format!("読み取りと実行の権限がありません: {}", missing.join(" / ")))
    }
}

// --------------------------------------------------------------------------------------- diagnostics

const GMU_STATUS: [&str; 16] = [
    "OK",
    "前提条件",
    "ファームウェア",
    "メモリ不足",
    "SMMU マップ",
    "SMMU 有効化",
    "TCM",
    "タイムアウト",
    "終了処理",
    "RSCC",
    "HFI",
    "GBIF",
    "クロック",
    "GX",
    "GPU メモリ",
    "CP",
];
const FW_STATUS: [&str; 10] =
    ["OK", "開けない", "サイズ違い", "壊れている", "CM3", "マップ", "読み戻し", "7", "8", "メモリ不足"];

fn u32s(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

/// A binary value of the driver: version and size come first, so another version is not misread.
fn record(
    diag: &BTreeMap<String, Value>,
    name: &str,
    version: u32,
    size: u32,
) -> Option<std::result::Result<Vec<u32>, String>> {
    let bytes = blob(diag, name)?;
    let words = u32s(&bytes);
    Some(if words.first() == Some(&version) && words.get(1) == Some(&size) && bytes.len() >= size as usize {
        Ok(words)
    } else {
        Err(format!("対応していない形式です（{} バイト）", bytes.len()))
    })
}

fn state_name(value: u32) -> &'static str {
    match value {
        0 => "停止",
        1 => "動作中",
        2 => "終了済み",
        3 => "前提条件を満たさず未開始",
        _ => "不明",
    }
}

/// Explains the `EpiDiag` key that the driver writes while it runs.
pub fn diagnostics(diag: &BTreeMap<String, Value>) -> Vec<Item> {
    let mut out = Vec::new();
    if let Some(mode) = dword(diag, "WddmMode") {
        out.push(item("起動時のモード", Status::Pass, WddmMode::from_value(mode).label()));
    }
    for (name, title) in [("WddmStartStatus", "WDDM の開始"), ("GpuWddmStartStatus", "GPU 描画の開始")] {
        if let Some(status) = dword(diag, name) {
            let ok = status == 0;
            out.push(item(title, if ok { Status::Pass } else { Status::Fail }, format!("0x{status:08X}")));
        }
    }
    if let Some(healthy) = dword(diag, "WddmBootHealthy") {
        let status = if healthy != 0 { Status::Pass } else { Status::Warn };
        out.push(item("起動の健全性", status, if healthy != 0 { "15 秒間の安定を確認済み" } else { "未確認" }));
    }
    if dword(diag, "GpuWddmAutoSkippedWarm") == Some(1) {
        out.push(item(
            "GPU の自動開始",
            Status::Warn,
            "再起動後のため見送りました。電源を切ってから起動すると GPU を使えます",
        ));
    }
    let named = |names: &[&str], value: u32| {
        names.get(value as usize).map_or_else(|| format!("コード {value}"), |n| format!("{value}: {n}"))
    };
    if let Some(value) = dword(diag, "GpuGmuStatus") {
        out.push(item("GMU", if value == 0 { Status::Pass } else { Status::Fail }, named(&GMU_STATUS, value)));
    }
    for (name, title) in [
        ("GpuFwStatus", "GMU ファームウェア"),
        ("GpuSqeFwStatus", "SQE ファームウェア"),
        ("GpuZapFwStatus", "ZAP ファームウェア"),
    ] {
        if let Some(value) = dword(diag, name) {
            out.push(item(title, if value == 0 { Status::Pass } else { Status::Fail }, named(&FW_STATUS, value)));
        }
    }
    if let Some(result) = record(diag, "GpuWddmRender", 1, 96) {
        out.push(match result {
            Err(e) => item("GPU 描画（GpuWddmRender）", Status::Warn, e),
            // state, stage, jobs, good, failed, total_dw, max_us, result, then 64-bit sum_us.
            Ok(w) => {
                let status = if w[2] == 1 && w[6] == 0 { Status::Pass } else { Status::Warn };
                let sum = u64::from(w[10]) | u64::from(w[11]) << 32;
                let average = sum.checked_div(u64::from(w[4])).unwrap_or(0);
                let mut detail = format!(
                    "{} — ジョブ {}（成功 {} / 失敗 {}）、平均 {average} µs、最大 {} µs",
                    state_name(w[2]),
                    w[4],
                    w[5],
                    w[6],
                    w[8]
                );
                let fault = u64::from(w[22]) | u64::from(w[23]) << 32;
                if w[21] != 0 {
                    detail.push_str(&format!("、SMMU フォルト 0x{fault:X}（FSR 0x{:08X}）", w[21]));
                }
                item("GPU 描画（GpuWddmRender）", status, detail)
            }
        });
    }
    if let Some(result) = record(diag, "WddmRenderGpu", 1, 32) {
        out.push(match result {
            Err(e) => item("描画の割り当て（WddmRenderGpu）", Status::Warn, e),
            Ok(w) => {
                let status = if w[7] == 0 && w[4] == 0 { Status::Pass } else { Status::Warn };
                let detail = format!(
                    "ジョブ {}（成功 {} / 失敗 {} / 省略 {}）、マップ失敗 {}{}",
                    w[2],
                    w[3],
                    w[4],
                    w[5],
                    w[6],
                    if w[7] != 0 { "、無効化済み" } else { "" }
                );
                item("描画の割り当て（WddmRenderGpu）", status, detail)
            }
        });
    }
    if let Some(result) = record(diag, "WddmFlipMdp", 1, 64) {
        out.push(match result {
            Err(e) => item("画面の切り替え（WddmFlipMdp）", Status::Warn, e),
            Ok(w) => {
                let status = if w[2] == 1 && w[9] == 0 { Status::Pass } else { Status::Warn };
                let detail = format!("{} — フリップ {}（成功 {} / 時間切れ {}）", state_name(w[2]), w[7], w[8], w[9]);
                item("画面の切り替え（WddmFlipMdp）", status, detail)
            }
        });
    }
    if let Some(words) = blob(diag, "WddmFrame").map(|b| u32s(&b)).filter(|w| w.len() >= 13) {
        let lit = words[11] > 0;
        let detail = format!("{}×{}、{} 点中 {} 点が黒以外", words[5], words[6], words[10], words[11]);
        out.push(item("画面の内容（WddmFrame）", if lit { Status::Pass } else { Status::Warn }, detail));
    }
    for (name, title) in [("PresentCount", "Present 回数"), ("VsyncNotifies", "VSync 通知")] {
        if let Some(value) = dword(diag, name) {
            out.push(item(title, Status::Pass, value.to_string()));
        }
    }
    out
}

/// The last lines of a driver log, newest last.
pub fn tail(log: &str, lines: usize) -> Vec<&str> {
    let all: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].to_vec()
}

// ------------------------------------------------------------------------------------------- changes

/// A change of the driver setup that the user can ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `true`: full WDDM with the GPU. `false`: display only.
    FullWddm(bool),
    WarpFallback,
    Apps(VkApps),
    GrantDllAccess,
    ForceBind {
        inf: String,
    },
}

impl Change {
    pub fn title(&self) -> String {
        match self {
            Self::FullWddm(true) => "フル WDDM モード（3）に切り替え".into(),
            Self::FullWddm(false) => "表示専用モード（0）に切り替え".into(),
            Self::WarpFallback => "WARP 緊急フォールバック".into(),
            Self::Apps(_) => "GPU で描画するアプリの変更".into(),
            Self::GrantDllAccess => "UMD の DLL に AppContainer の権限を付与".into(),
            Self::ForceBind { .. } => "Epinephrine を強制的に割り当て".into(),
        }
    }

    pub fn warnings(&self) -> Vec<String> {
        match self {
            Self::FullWddm(_) => vec![
                "次回の起動から有効になります。GPU は 1 回の起動につき 1 度しか開始できないため、再起動ではなく電源を切ってから起動してください".into(),
            ],
            Self::WarpFallback | Self::Apps(_) => {
                vec!["起動中のアプリには、アプリの再起動（dwm.exe は再サインイン）の後に反映されます".into()]
            }
            Self::GrantDllAccess => Vec::new(),
            Self::ForceBind { .. } => vec![
                "適用中に画面が数秒消えます。戻らない場合は電源を切って起動し直してください".into(),
                "PnP の処理が止まることがあります。ほかのドライバー更新と同時に実行しないでください".into(),
            ],
        }
    }
}

/// The operations for a change, checked against the current state.
pub fn change_ops(facts: &Facts, change: &Change) -> Result<Vec<SystemOp>> {
    change_ops_with_profile(facts, change, &DeviceProfile::spacewar())
}

/// Profile-aware operations for a GPU driver change.
pub fn change_ops_with_profile(facts: &Facts, change: &Change, profile: &DeviceProfile) -> Result<Vec<SystemOp>> {
    if !profile.gpu.epinephrine_supported {
        return Err(Error::blocked(format!(
            "プロファイル「{}」では Akatsuki Epinephrine GPU 管理は無効です",
            profile.display_name
        )));
    }
    if !facts.spacewar {
        return Err(Error::blocked(format!("対象が {} の Windows ではありません", profile.display_name)));
    }
    let set = |path: String, name: &str, value| SystemOp::Dword { path, name: name.into(), value, create: false };
    let service = format!("{}\\{SERVICE_KEY}", facts.control_set);
    let instance = facts
        .resolved_instance
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| (!profile.gpu.instance.is_empty()).then_some(profile.gpu.instance.as_str()))
        .unwrap_or(INSTANCE);
    let parameters = format!("{}\\Enum\\{instance}\\Device Parameters", facts.control_set);
    let config = || UmdConfig::parse(facts.umd_cfg.as_deref().unwrap_or_default());
    let write = |cfg: &UmdConfig| {
        vec![SystemOp::WriteText { path: format!("{}{UMD_CFG}", facts.win_root), text: cfg.render() }]
    };
    match change {
        Change::FullWddm(_) if !facts.service_exists => {
            Err(Error::invalid("Epinephrine のサービスがありません。先にドライバーを導入してください"))
        }
        Change::FullWddm(false) => Ok(vec![set(service, "EpiWddmMode", 0)]),
        Change::FullWddm(true) => {
            if let Some(bad) =
                firmware_for(&facts.files, &profile.gpu.firmware).into_iter().find(|i| i.status == Status::Fail)
            {
                return Err(Error::blocked(format!("GPU ファームウェアが使えません: {} {}", bad.title, bad.detail)));
            }
            let own = |name: &str, value| SystemOp::Dword {
                path: parameters.clone(),
                name: name.into(),
                value,
                create: false,
            };
            Ok(vec![
                own("EpiW4bFlip", 2),
                own("EpiGpuAuto", 1),
                set(service.clone(), "EpiWddmBootStrikes", 0),
                set(service, "EpiWddmMode", 3),
            ])
        }
        Change::WarpFallback => {
            let mut cfg = config();
            cfg.enable_warp_fallback();
            Ok(write(&cfg))
        }
        Change::Apps(apps) => {
            let mut cfg = config();
            cfg.set_apps(apps)?;
            Ok(write(&cfg))
        }
        Change::GrantDllAccess => {
            let ops: Vec<_> = facts
                .acl
                .iter()
                .filter(|a| a.exists)
                .map(|a| SystemOp::GrantAppPackages { path: format!("{}{}", facts.win_root, a.path) })
                .collect();
            if ops.is_empty() { Err(Error::invalid("UMD の DLL が System32 にありません")) } else { Ok(ops) }
        }
        Change::ForceBind { inf } => {
            if facts.offline {
                return Err(Error::invalid("強制割り当ては動作中の端末でだけ実行できます"));
            }
            let package = facts
                .packages
                .iter()
                .find(|p| p.inf == *inf)
                .ok_or_else(|| Error::invalid("指定した INF がドライバーストアにありません"))?;
            if let Some(major) = profile.gpu.expected_major.as_deref().filter(|m| !m.is_empty())
                && !package.version.starts_with(major)
            {
                return Err(Error::blocked(format!(
                    "DriverVer {} は割り当てません。{major}x 以外は 0xC0000182 で起動に失敗します",
                    package.version
                )));
            }
            let hwid = if !profile.gpu.hardware_id.is_empty() && !profile.gpu.hardware_id.contains('*') {
                profile.gpu.hardware_id.clone()
            } else {
                // Derive ACPI\<ID> from resolved_instance if generic wildcard was used.
                instance.split('\\').take(2).collect::<Vec<_>>().join("\\")
            };
            Ok(vec![SystemOp::ForceBind { hardware_id: hwid, inf: inf.clone() }])
        }
    }
}

/// A working driver, for the tests and the simulated phone.
pub fn healthy_example(offline: bool) -> Value {
    let words = |values: &[u32]| {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        format!("hex:{}", crate::hex(&bytes))
    };
    let mut render = vec![1, 96, 1, 9, 1200, 1200, 0, 54_000, 2_100, 0, 960_000, 0];
    render.resize(24, 0);
    let mut flip = vec![1, 64, 1, 0, 1, 0, 0, 3400, 3400, 0];
    flip.resize(16, 0);
    let mut frame = vec![1, 80, 10, 0, 0, 1080, 2400, 4352, 1, 1, 4096, 3900, 0xABCD];
    frame.resize(20, 0);
    let rx = |sid| json!({ "sid": sid, "allow": true, "rights": 0x0012_00A9 });
    let mut facts = json!({
        "offline": offline,
        "win_root": if offline { "R:\\" } else { "C:\\" },
        "control_set": if offline { "ControlSet001" } else { "CurrentControlSet" },
        "spacewar": true,
        "service_exists": true,
        "device_exists": true,
        "service": { "EpiWddmMode": 3, "EpiWddmBootStrikes": 0, "EpiWddmProfile": 2, "EpiSoftVsync": 1, "Start": 3 },
        "boot_state": {},
        "parameters": { "EpiW4bFlip": 2, "EpiGpuAuto": 1, "EpiHwVsync": 1 },
        "diag": {},
        "driver": {
            "version": "20.0.0.181",
            "inf": "oem42.inf",
            "status": null,
            "problem": null,
            "name": "Akatsuki Epinephrine Display Adapter",
        },
        "packages": [{
            "inf": "C:\\Windows\\System32\\DriverStore\\FileRepository\\epinephrine.inf_arm64_0123456789abcdef\\epinephrine.inf",
            "version": "20.0.0.181",
        }],
        "files": [
            { "path": FW_GMU, "size": 55_520 },
            { "path": FW_SQE, "size": 40_496 },
            { "path": FW_ZAP_ELF, "size": 14_264 },
            { "path": FW_ZAP_MBN, "size": null },
        ],
        "acl": DLLS.map(|p| json!({ "path": p, "exists": true, "rules": [rx("S-1-15-2-1"), rx("S-1-15-2-2")] })),
        "umd_cfg": "[umd]\r\nVersions=4\r\nVkApps=*\r\n",
        "umd_log": "12:00:00.100 1234 dwm.exe OpenAdapter12 Versions=4\r\n",
        "umd_vk_log": "12:00:00.120 1234 dwm.exe [vk] device created: Turnip Adreno (TM) 642L\r\n\
                       12:00:01.004 1234 dwm.exe [vk] first present 1080x2400\r\n",
    });
    if !offline {
        facts["driver"]["status"] = json!("OK");
        facts["driver"]["problem"] = json!("CM_PROB_NONE");
        facts["boot_state"] = json!({ "GpuStarted": 1 });
        facts["diag"] = json!({
            "WddmMode": 3,
            "WddmStartStatus": 0,
            "WddmBootHealthy": 1,
            "GpuWddmStartStatus": 0,
            "GpuGmuStatus": 0,
            "GpuFwStatus": 0,
            "GpuSqeFwStatus": 0,
            "GpuZapFwStatus": 0,
            "GpuWddmRender": words(&render),
            "WddmRenderGpu": words(&[1, 32, 1200, 1200, 0, 0, 0, 0]),
            "WddmFlipMdp": words(&flip),
            "WddmFrame": words(&frame),
            "PresentCount": 3400,
            "VsyncNotifies": 9000,
        });
    }
    facts
}

#[cfg(test)]
#[path = "epinephrine_tests.rs"]
mod tests;
