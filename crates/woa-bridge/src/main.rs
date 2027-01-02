//! Local JSON-RPC 2.0 stdio bridge for the native WinUI 3 frontend.
//!
//! Keeps all business logic, safety allowlists (`guard::authorize`), Plan -> Confirm -> Execute
//! invariants, and `--demo` simulation inside `woa-core`, while exposing async progress events
//! to WinUI 3 over newline-delimited JSON-RPC 2.0.

use std::collections::HashMap;
use std::io::{BufRead as _, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use woa_core::backup::Backup;
use woa_core::device::{Device, DeviceMode, DevicePin, MassStorage, Phone, PinState, ProbeResult, RebootTarget, probe};
use woa_core::doctor::{self, ConfigBackup, Report, Snapshot};
use woa_core::epinephrine::{self, Change, VkApps};
use woa_core::execute::{self, Executor, Progress};
use woa_core::gpt::{GptPair, human_size};
use woa_core::logging::{AuditLog, Level, Secret};
use woa_core::plan::{OperationPlan, Risk};
use woa_core::profile::{
    DeviceProfile, GenerateProfileOptions, ProfileRegistry, generate_from_snapshot, profiles_dir, save_custom_profile,
};
use woa_core::runner::{CancelToken, CommandOutput, CommandRunner, CommandSpec, RealRunner, Sink};
use woa_core::settings::{Settings, data_dir, token_from_environment};
use woa_core::sim::{SimHttp, SimPhone};
use woa_core::uefi::{Build, Builds, GitHub, Http, Library, RealHttp};
use woa_core::winrm::{PowerShell, Volumes, WinTarget, is_elevated, restart_elevated};
use woa_core::wizard::InstallRequest;
use woa_core::{Error, Result, guard};

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const APP_ERROR: i64 = -32000;

/// Logs simulated commands just like `RealRunner`.
struct LoggedSim {
    sim: Arc<SimPhone>,
    log: Arc<AuditLog>,
}

impl CommandRunner for LoggedSim {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        self.log.push(Level::Command, &spec.preview());
        self.sim.run_streaming(spec, sink)
    }
}

struct CachedDoctor {
    target: WinTarget,
    facts: Snapshot,
    report: Report,
    profile: DeviceProfile,
}

struct CachedDriver {
    target: WinTarget,
    facts: epinephrine::Facts,
    profile: DeviceProfile,
}

struct CachedPhone {
    serial: String,
    product: Option<String>,
    gpt: Option<GptPair>,
    disk_gib: Option<u64>,
}

struct Bridge {
    demo: bool,
    data_dir: PathBuf,
    backups_dir: PathBuf,
    uefi_dir: PathBuf,
    settings: Settings,
    registry: ProfileRegistry,
    log: Arc<AuditLog>,
    runner: Arc<dyn CommandRunner>,
    http: Arc<dyn Http>,
    cancel: Option<CancelToken>,
    poll_interval: Duration,

    probe: ProbeResult,
    pin: DevicePin,
    pin_state: PinState,
    phone_info: Option<CachedPhone>,
    volumes: Option<Volumes>,
    doctor: Option<CachedDoctor>,
    driver: Option<CachedDriver>,
    config_backup: Option<ConfigBackup>,
    builds: Option<Builds>,
    last_acpi_names: Option<Vec<String>>,
    last_disk_gib: Option<u64>,
    last_ram_mb: Option<u64>,

    next_id: AtomicU64,
    pending_plans: HashMap<String, OperationPlan>,
    busy: Arc<AtomicBool>,
    out: Arc<Mutex<Box<dyn WriteSend>>>,
}

trait WriteSend: std::io::Write + Send {}
impl<T: std::io::Write + Send> WriteSend for T {}

impl Bridge {
    fn new(demo: bool, data_dir: PathBuf, out: Arc<Mutex<Box<dyn WriteSend>>>) -> Self {
        let log = Arc::new(if demo { AuditLog::new() } else { AuditLog::with_stderr() });
        let settings = if demo {
            Settings { win_drive: "R:".into(), esp_drive: "Y:".into(), ..Settings::default() }
        } else {
            Settings::load(&data_dir).unwrap_or_else(|e| {
                log.warn(format!("設定を読めないため既定値を使います: {e}"));
                Settings::default()
            })
        };
        let env_token = if demo { Secret::default() } else { token_from_environment() };
        log.register_secret(&env_token);
        log.register_secret(&settings.github_token);

        let (runner, http, cancel, poll_interval): (
            Arc<dyn CommandRunner>,
            Arc<dyn Http>,
            Option<CancelToken>,
            Duration,
        ) = if demo {
            let sim = Arc::new(SimPhone::woa().with_typical_problems());
            let runner: Arc<dyn CommandRunner> = Arc::new(LoggedSim { sim, log: log.clone() });
            (runner, Arc::new(SimHttp::default()), None, Duration::from_millis(50))
        } else {
            let real = RealRunner::new(log.clone())
                .with_program("adb", &settings.adb_path)
                .with_program("fastboot", &settings.fastboot_path);
            let cancel = Some(real.cancel_token());
            (Arc::new(real), Arc::new(RealHttp::default()), cancel, Duration::from_secs(1))
        };

        let backups_dir = resolve_dir(&settings.backup_dir, execute::backup_dir(&data_dir));
        let uefi_dir = resolve_dir(&settings.uefi_dir, execute::library_dir(&data_dir));
        let registry = ProfileRegistry::load(&data_dir);
        for w in registry.warnings() {
            log.warn(format!("プロファイル読み込み警告: {w}"));
        }
        let pin = DevicePin::new((!demo).then(|| settings.last_serial.clone()));

        Self {
            demo,
            data_dir,
            backups_dir,
            uefi_dir,
            settings,
            registry,
            log,
            runner,
            http,
            cancel,
            poll_interval,
            probe: ProbeResult::default(),
            pin,
            pin_state: PinState::Empty,
            phone_info: None,
            volumes: None,
            doctor: None,
            driver: None,
            config_backup: None,
            builds: None,
            last_acpi_names: None,
            last_disk_gib: None,
            last_ram_mb: None,
            next_id: AtomicU64::new(1),
            pending_plans: HashMap::new(),
            busy: Arc::new(AtomicBool::new(false)),
            out,
        }
    }

    fn rebuild_real_runner(&mut self) {
        if self.demo {
            return;
        }
        let real = RealRunner::new(self.log.clone())
            .with_program("adb", &self.settings.adb_path)
            .with_program("fastboot", &self.settings.fastboot_path);
        self.cancel = Some(real.cancel_token());
        self.runner = Arc::new(real);
        self.backups_dir = resolve_dir(&self.settings.backup_dir, execute::backup_dir(&self.data_dir));
        self.uefi_dir = resolve_dir(&self.settings.uefi_dir, execute::library_dir(&self.data_dir));
    }

    fn shell(&self) -> PowerShell {
        PowerShell::new(self.runner.clone())
    }

    fn library(&self) -> Library {
        Library::new(self.uefi_dir.clone())
    }

    fn active_profile(&self) -> DeviceProfile {
        let product = self
            .phone_info
            .as_ref()
            .and_then(|p| p.product.as_deref())
            .or_else(|| self.selected_device().and_then(|d| d.product.as_deref()));
        let disk_gib = self.phone_info.as_ref().and_then(|p| p.disk_gib).or(self.last_disk_gib);
        self.registry
            .resolve_device(
                Some(self.settings.profile_id.as_str()),
                product,
                disk_gib,
                self.last_ram_mb,
                self.last_acpi_names.as_deref(),
            )
            .clone()
    }

    fn selected_device(&self) -> Option<&Device> {
        match &self.pin_state {
            PinState::Connected(d) => Some(d),
            _ => None,
        }
    }

    fn require_selected_device(&self) -> Result<Device> {
        self.selected_device().cloned().ok_or_else(|| Error::invalid("端末が接続・選択されていません"))
    }

    fn make_target(&self, params: &Value) -> Result<WinTarget> {
        let mode = str_param(params, "mode").unwrap_or("offline");
        match mode {
            "offline" => {
                let win = str_param(params, "win_drive").unwrap_or(&self.settings.win_drive);
                let esp = str_param(params, "esp_drive").or_else(|| {
                    (!self.settings.esp_drive.trim().is_empty()).then_some(self.settings.esp_drive.as_str())
                });
                WinTarget::offline(win, esp)
            }
            "winrm" => {
                let computer = str_param(params, "computer").unwrap_or(&self.settings.winrm_computer);
                let cred = str_param(params, "credential_xml").unwrap_or(&self.settings.winrm_credential_xml).trim();
                WinTarget::winrm(computer, (!cred.is_empty()).then(|| PathBuf::from(cred)))
            }
            "local" => Ok(WinTarget::Local),
            other => Err(Error::invalid(format!("不明なターゲットモードです: {other}"))),
        }
    }

    fn github_token(&self, params: &Value) -> Secret {
        if let Some(t) = str_param(params, "token")
            && !t.trim().is_empty()
        {
            let s = Secret::new(t.trim());
            self.log.register_secret(&s);
            return s;
        }
        if !self.settings.github_token.is_empty() {
            return self.settings.github_token.clone();
        }
        if !self.demo {
            let env = token_from_environment();
            if !env.is_empty() {
                self.log.register_secret(&env);
                return env;
            }
        }
        Secret::default()
    }

    fn handle_line(&mut self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(rpc_error(&Value::Null, PARSE_ERROR, &format!("Parse error: {e}"))),
        };
        let id = msg.get("id").cloned();
        let valid_id = matches!(id, None | Some(Value::String(_) | Value::Number(_)));
        let method = msg.get("method").and_then(Value::as_str);
        let (true, Some("2.0"), Some(method)) = (valid_id, msg.get("jsonrpc").and_then(Value::as_str), method) else {
            let id = id.filter(|_| valid_id).unwrap_or(Value::Null);
            return Some(rpc_error(&id, INVALID_REQUEST, "Invalid Request"));
        };
        let id = id?;
        let empty = json!({});
        let params = msg.get("params").unwrap_or(&empty);
        Some(match self.dispatch(method, params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => rpc_error(&id, code, &message),
        })
    }

    fn dispatch(&mut self, method: &str, params: &Value) -> std::result::Result<Value, (i64, String)> {
        let map_err = |e: Error| (APP_ERROR, e.to_string());
        match method {
            "ping" => Ok(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") })),
            "app.init" => self.m_init().map_err(map_err),
            "app.elevate" => self.m_elevate().map_err(map_err),
            "profiles.list" => Ok(self.m_profiles_list()),
            "profiles.select" => self.m_profiles_select(params).map_err(map_err),
            "profiles.reload" => {
                self.registry = ProfileRegistry::load(&self.data_dir);
                Ok(self.m_profiles_list())
            }
            "profiles.generate" => self.m_profiles_generate(params).map_err(map_err),
            "settings.get" => Ok(json!({ "settings": self.settings })),
            "settings.save" => self.m_settings_save(params).map_err(map_err),
            "device.probe" => Ok(self.m_device_probe()),
            "device.select" => self.m_device_select(params).map_err(map_err),
            "device.unpin" => {
                self.pin.clear();
                self.pin_state = self.pin.update(&self.probe.devices);
                self.phone_info = None;
                Ok(self.device_state_json())
            }
            "device.info" => self.m_device_info().map_err(map_err),
            "device.volumes" => self.m_device_volumes().map_err(map_err),
            "doctor.run" => self.m_doctor_run(params).map_err(map_err),
            "doctor.load_config" => self.m_doctor_load_config(params).map_err(map_err),
            "gpu.status" => self.m_gpu_status(params).map_err(map_err),
            "uefi.list" => self.m_uefi_list().map_err(map_err),
            "uefi.import" => self.m_uefi_import(params).map_err(map_err),
            "uefi.annotate" => self.m_uefi_annotate(params).map_err(map_err),
            "uefi.builds" => self.m_uefi_builds(params).map_err(map_err),
            "uefi.download" => self.m_uefi_download(params).map_err(map_err),
            "backups.list" => self.m_backups_list().map_err(map_err),
            "plan.create" => self.m_plan_create(params).map_err(map_err),
            "plan.cancel" => {
                if let Some(pid) = str_param(params, "plan_id") {
                    self.pending_plans.remove(pid);
                }
                Ok(json!({ "ok": true }))
            }
            "plan.execute" => self.m_plan_execute(params).map_err(map_err),
            "operation.cancel" => {
                if let Some(c) = &self.cancel {
                    c.cancel();
                }
                Ok(json!({ "ok": true }))
            }
            "logs.list" => Ok(self.m_logs_list(params)),
            "logs.export" => self.m_logs_export(params).map_err(map_err),
            other => Err((METHOD_NOT_FOUND, format!("Unknown method: {other}"))),
        }
    }

    fn m_init(&mut self) -> Result<Value> {
        let elevated = if self.demo { true } else { is_elevated(self.runner.as_ref()) };
        let active = self.active_profile();
        let images = self.library().list().unwrap_or_default();
        let backups = Backup::find_all(&self.backups_dir);
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "demo": self.demo,
            "elevated": elevated,
            "data_dir": self.data_dir,
            "profiles_dir": profiles_dir(&self.data_dir),
            "backup_dir": self.backups_dir,
            "uefi_dir": self.uefi_dir,
            "settings": self.settings,
            "profiles": self.registry.all(),
            "profile_warnings": self.registry.warnings(),
            "selected_profile_id": self.settings.profile_id,
            "active_profile": active,
            "images": images,
            "backups": backups.iter().map(backup_json).collect::<Vec<_>>(),
            "has_env_github_token": !self.demo && !token_from_environment().is_empty(),
        }))
    }

    fn m_elevate(&self) -> Result<Value> {
        if self.demo {
            return Ok(json!({ "restarted": false, "note": "デモモードでは既に権限ありとして動作します" }));
        }
        restart_elevated(&self.shell())?;
        Ok(json!({ "restarted": true }))
    }

    fn m_profiles_list(&self) -> Value {
        let active = self.active_profile();
        json!({
            "profiles": self.registry.all(),
            "warnings": self.registry.warnings(),
            "selected_profile_id": self.settings.profile_id,
            "active_profile": active,
            "profiles_dir": profiles_dir(&self.data_dir),
        })
    }

    fn m_profiles_select(&mut self, params: &Value) -> Result<Value> {
        let id = str_param(params, "profile_id").unwrap_or("").trim().to_owned();
        if !id.is_empty() && !id.eq_ignore_ascii_case("auto") && self.registry.by_id(&id).is_none() {
            return Err(Error::invalid(format!("不明なプロファイルです: {id}")));
        }
        self.settings.profile_id = if id.eq_ignore_ascii_case("auto") { String::new() } else { id };
        if !self.demo {
            let _ = self.settings.save(&self.data_dir);
        }
        Ok(self.m_profiles_list())
    }

    fn m_profiles_generate(&mut self, params: &Value) -> Result<Value> {
        let use_cached = params["use_cached"].as_bool().unwrap_or(false);
        let snapshot = if use_cached {
            self.doctor
                .as_ref()
                .map(|d| d.facts.clone())
                .ok_or_else(|| Error::invalid("先にドクターの診断を実行するか、ターゲットを指定して収集してください"))?
        } else {
            let target = self.make_target(params)?;
            let probe_profile = self.active_profile();
            doctor::collect_with_profile(&self.shell(), &target, &probe_profile)?
        };

        let product = self
            .phone_info
            .as_ref()
            .and_then(|p| p.product.clone())
            .or_else(|| self.selected_device().and_then(|d| d.product.clone()));
        let disk_gib = self.phone_info.as_ref().and_then(|p| p.disk_gib).or(snapshot.disk_gib);
        let sector_size = self.phone_info.as_ref().and_then(|p| p.gpt.as_ref().map(|g| g.geometry.sector_size));
        let partition_names: Vec<String> = self
            .phone_info
            .as_ref()
            .and_then(|p| p.gpt.as_ref())
            .map(|g| g.primary.partitions.iter().map(|part| part.name.clone()).collect())
            .unwrap_or_default();

        let opts = GenerateProfileOptions {
            id: str_param(params, "id").unwrap_or("").to_owned(),
            display_name: str_param(params, "display_name").unwrap_or("").to_owned(),
            soc: str_param(params, "soc").unwrap_or("").to_owned(),
            product,
            disk_gib,
            sector_size,
            partition_names,
            uefi_repository: str_param(params, "uefi_repository")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        };
        let profile = generate_from_snapshot(&opts, &snapshot)?;
        let saved_path = save_custom_profile(&self.data_dir, &profile)?;
        self.registry = ProfileRegistry::load(&self.data_dir);
        self.settings.profile_id = profile.id.clone();
        if !self.demo {
            let _ = self.settings.save(&self.data_dir);
        }
        let mut out = self.m_profiles_list();
        out["saved_path"] = json!(saved_path);
        out["generated_profile"] = json!(profile);
        Ok(out)
    }

    fn m_settings_save(&mut self, params: &Value) -> Result<Value> {
        let next: Settings = serde_json::from_value(params["settings"].clone())
            .map_err(|e| Error::invalid(format!("設定の形式が不正です: {e}")))?;
        self.log.register_secret(&next.github_token);
        self.settings = next;
        if !self.demo {
            self.settings.save(&self.data_dir)?;
        }
        self.rebuild_real_runner();
        Ok(json!({
            "settings": self.settings,
            "backup_dir": self.backups_dir,
            "uefi_dir": self.uefi_dir,
            "active_profile": self.active_profile(),
        }))
    }

    fn device_state_json(&self) -> Value {
        let (pin_kind, pin_serial, candidates) = match &self.pin_state {
            PinState::Empty => ("empty", None, Vec::new()),
            PinState::Absent(s) => ("absent", Some(s.clone()), Vec::new()),
            PinState::Connected(d) => ("connected", Some(d.serial.clone()), Vec::new()),
            PinState::Choose(list) => ("choose", None, list.clone()),
        };
        json!({
            "probe": self.probe,
            "pin_state": pin_kind,
            "pinned_serial": pin_serial,
            "candidates": candidates,
            "selected_device": self.selected_device(),
            "active_profile": self.active_profile(),
        })
    }

    fn m_device_probe(&mut self) -> Value {
        self.probe = probe(self.runner.as_ref());
        self.pin_state = self.pin.update(&self.probe.devices);
        if let Some(d) = self.selected_device()
            && self.phone_info.as_ref().is_some_and(|p| p.serial != d.serial)
        {
            self.phone_info = None;
        }
        self.device_state_json()
    }

    fn m_device_select(&mut self, params: &Value) -> Result<Value> {
        let serial = req_str(params, "serial")?;
        guard::ensure_serial(serial)?;
        self.pin.select(serial);
        self.pin_state = self.pin.update(&self.probe.devices);
        self.phone_info = None;
        self.settings.last_serial = serial.to_owned();
        if !self.demo {
            let _ = self.settings.save(&self.data_dir);
        }
        Ok(self.device_state_json())
    }

    fn m_device_info(&mut self) -> Result<Value> {
        let device = self.require_selected_device()?;
        let phone = Phone::new(self.runner.clone(), &device.serial)?.with_poll_interval(self.poll_interval);
        let product = if device.mode.has_shell() {
            phone.product().ok().or_else(|| device.product.clone())
        } else {
            device.product.clone()
        };
        let (gpt, mass_storage, disk_gib) = if device.mode == DeviceMode::Recovery {
            let pair = phone.gpt()?;
            let ms = phone.mass_storage()?;
            let total_bytes = pair.geometry.total_lbas * u64::from(pair.geometry.sector_size);
            let gib = total_bytes / (1024 * 1024 * 1024);
            (Some(pair), Some(ms), Some(gib))
        } else {
            (None, None, None)
        };
        self.phone_info =
            Some(CachedPhone { serial: device.serial.clone(), product: product.clone(), gpt: gpt.clone(), disk_gib });
        let profile = self.active_profile();
        let mut mismatch_notes = Vec::new();
        if let Some(gib) = disk_gib
            && !profile.storage.matches_disk_gib(gib)
        {
            mismatch_notes.push(format!(
                "ディスク容量 ({gib} GiB) がプロファイル「{}」の想定範囲と一致しません",
                profile.display_name
            ));
        }
        if let Some(pair) = &gpt
            && let Some(expected_sector) = profile.storage.expected_sector_size
            && pair.geometry.sector_size != expected_sector
        {
            mismatch_notes.push(format!(
                "セクタサイズ ({} B) がプロファイル想定 ({expected_sector} B) と一致しません",
                pair.geometry.sector_size
            ));
        }
        let variant_warning = (!mismatch_notes.is_empty()).then(|| mismatch_notes.join(" / "));
        let gpt_json = gpt.as_ref().map(|pair| gpt_to_json(pair, &profile));
        let ms_json = mass_storage.as_ref().map(|ms| match ms {
            MassStorage::Off => json!({ "enabled": false, "disk": null }),
            MassStorage::On(d) => json!({ "enabled": true, "disk": d }),
        });
        Ok(json!({
            "serial": device.serial,
            "mode": device.mode,
            "mode_label": device.mode.to_string(),
            "product": product,
            "disk_gib": disk_gib,
            "variant_warning": variant_warning,
            "mass_storage": ms_json,
            "gpt": gpt_json,
            "active_profile": profile,
        }))
    }

    fn m_device_volumes(&mut self) -> Result<Value> {
        let volumes = Volumes::read(&self.shell())?;
        let gadget_matches =
            self.phone_info.as_ref().and_then(|p| p.gpt.as_ref()).is_some_and(|pair| {
                volumes.gadget.as_ref().is_some_and(|g| volumes.gadget_disks == 1 && g.matches(pair))
            });
        let suggested = volumes.suggestion();
        self.volumes = Some(volumes.clone());
        Ok(json!({
            "volumes": volumes.volumes,
            "gadget": volumes.gadget,
            "gadget_disks": volumes.gadget_disks,
            "offline_gadget_disks": volumes.offline_gadget_disks,
            "offline_gadget_disk": volumes.offline_gadget_disk,
            "gadget_matches_phone": gadget_matches,
            "suggested_win": suggested.0,
            "suggested_esp": suggested.1,
        }))
    }

    fn m_doctor_run(&mut self, params: &Value) -> Result<Value> {
        let target = self.make_target(params)?;
        let initial_profile = self.active_profile();
        let facts = doctor::collect_with_profile(&self.shell(), &target, &initial_profile)?;
        if !facts.acpi_names.is_empty() {
            self.last_acpi_names = Some(facts.acpi_names.clone());
        }
        if let Some(gib) = facts.disk_gib {
            self.last_disk_gib = Some(gib);
        }
        if let Some(ram) = facts.online.as_ref().and_then(|o| o.total_ram_mb) {
            self.last_ram_mb = Some(ram);
        }
        // In auto mode, if ACPI / LUN 0 capacity / RAM revealed a more specific device or variant,
        // re-collect once with the exact matched profile so every diagnostic check fits this device.
        let resolved = self.active_profile();
        let (facts, profile) = if self.settings.profile_id.trim().is_empty() && resolved.id != initial_profile.id {
            let refreshed = doctor::collect_with_profile(&self.shell(), &target, &resolved)?;
            (refreshed, resolved)
        } else {
            (facts, initial_profile)
        };
        let report = doctor::evaluate_with_profile(&facts, &target, &profile);
        let summary = json!({
            "pass": report.count(doctor::Status::Pass),
            "warn": report.count(doctor::Status::Warn),
            "fail": report.count(doctor::Status::Fail),
            "skip": report.count(doctor::Status::Skip),
        });
        let recommended = report.recommended();
        let out = json!({
            "target": target.label(),
            "profile": profile,
            "report": report,
            "summary": summary,
            "recommended": recommended,
            "hw_matched": facts.spacewar,
        });
        self.doctor = Some(CachedDoctor { target, facts, report, profile });
        Ok(out)
    }

    fn m_doctor_load_config(&mut self, params: &Value) -> Result<Value> {
        let dir = req_str(params, "dir")?;
        let backup = ConfigBackup::load(Path::new(dir))?;
        let files: Vec<String> = backup.files.keys().cloned().collect();
        self.config_backup = Some(backup);
        Ok(json!({ "dir": dir, "files": files }))
    }

    fn m_gpu_status(&mut self, params: &Value) -> Result<Value> {
        let profile = self.active_profile();
        if !profile.gpu.epinephrine_supported {
            return Err(Error::blocked(format!(
                "プロファイル「{}」では Akatsuki Epinephrine GPU 管理は無効です",
                profile.display_name
            )));
        }
        let target = self.make_target(params)?;
        let facts = epinephrine::collect_with_profile(&self.shell(), &target, &profile)?;
        let state = epinephrine::evaluate_with_profile(&facts, &target, &profile);
        let apps_text = facts
            .umd_cfg
            .as_deref()
            .map(epinephrine::UmdConfig::parse)
            .map(|c| match c.apps() {
                VkApps::None => String::new(),
                VkApps::All => "*".into(),
                VkApps::List(list) => list.join(", "),
            })
            .unwrap_or_default();
        let umd_log_tail = facts.umd_log.as_deref().map(|l| epinephrine::tail(l, 120)).unwrap_or_default();
        let umd_vk_log_tail = facts.umd_vk_log.as_deref().map(|l| epinephrine::tail(l, 120)).unwrap_or_default();
        let out = json!({
            "target": target.label(),
            "profile": profile,
            "state": state,
            "apps_text": apps_text,
            "umd_log_tail": umd_log_tail,
            "umd_vk_log_tail": umd_vk_log_tail,
            "resolved_instance": facts.resolved_instance,
            "hw_matched": facts.spacewar,
        });
        self.driver = Some(CachedDriver { target, facts, profile });
        Ok(out)
    }

    fn m_uefi_list(&self) -> Result<Value> {
        let profile = self.active_profile();
        let images = self.library().list()?;
        Ok(json!({
            "images": images,
            "profile_uefi": profile.uefi,
            "has_github": profile.uefi.has_github(),
        }))
    }

    fn m_uefi_import(&self, params: &Value) -> Result<Value> {
        let path = req_str(params, "path")?;
        let entry = self.library().import(Path::new(path))?;
        let images = self.library().list()?;
        Ok(json!({ "entry": entry, "images": images }))
    }

    fn m_uefi_annotate(&self, params: &Value) -> Result<Value> {
        let sha256 = req_str(params, "sha256")?;
        let note = str_param(params, "note").unwrap_or("");
        let tags = string_list_param(params, "tags").unwrap_or_default();
        self.library().annotate(sha256, note, tags)?;
        let images = self.library().list()?;
        Ok(json!({ "images": images }))
    }

    fn m_uefi_builds(&mut self, params: &Value) -> Result<Value> {
        let profile = self.active_profile();
        let token = self.github_token(params);
        let gh = GitHub::for_profile(self.http.as_ref(), token, profile.uefi.clone());
        let builds = gh.builds()?;
        let recommended_run = builds.recommended().map(|b| b.run_number);
        let warning = builds.warning();
        let out = json!({
            "builds": builds.builds.iter().map(build_json).collect::<Vec<_>>(),
            "main_head": builds.main_head,
            "recommended_run": recommended_run,
            "warning": warning,
            "profile_uefi": profile.uefi,
        });
        self.builds = Some(builds);
        Ok(out)
    }

    fn m_uefi_download(&self, params: &Value) -> Result<Value> {
        let run_number =
            params["run_number"].as_u64().ok_or_else(|| Error::invalid("run_number を指定してください"))?;
        let builds = self.builds.as_ref().ok_or_else(|| Error::invalid("先にビルド一覧を取得してください"))?;
        let build = builds
            .builds
            .iter()
            .find(|b| b.run_number == run_number)
            .ok_or_else(|| Error::invalid(format!("ビルド #{run_number} が見つかりません")))?;
        let profile = self.active_profile();
        let token = self.github_token(params);
        let gh = GitHub::for_profile(self.http.as_ref(), token, profile.uefi.clone());
        let bytes = gh.download(build)?;
        let mut tags = Vec::new();
        if build.irm_fix == Some(true)
            && let Some(tag) = profile.uefi.required_fix_tag.as_deref().filter(|t| !t.is_empty())
        {
            tags.push(tag.to_owned());
        }
        if build.recommended_fix == Some(true)
            && let Some(tag) = profile.uefi.recommended_tag.as_deref().filter(|t| !t.is_empty())
            && !tags.iter().any(|t| t == tag)
        {
            tags.push(tag.to_owned());
        }
        let source = format!("{} #{} ({})", profile.uefi.repository, build.run_number, build.branch);
        let entry = self.library().add(&build.image_name(), &bytes, tags, Some(source))?;
        let images = self.library().list()?;
        Ok(json!({ "entry": entry, "images": images }))
    }

    fn m_backups_list(&self) -> Result<Value> {
        let backups = Backup::find_all(&self.backups_dir);
        Ok(json!({ "backups": backups.iter().map(backup_json).collect::<Vec<_>>() }))
    }

    fn m_plan_create(&mut self, params: &Value) -> Result<Value> {
        let kind = req_str(params, "kind")?;
        let profile = self.active_profile();
        let plan = match kind {
            "reboot" => {
                let device = self.require_selected_device()?;
                let target = match str_param(params, "target").unwrap_or("system") {
                    "system" => RebootTarget::System,
                    "recovery" => RebootTarget::Recovery,
                    "bootloader" => RebootTarget::Bootloader,
                    other => return Err(Error::invalid(format!("不明な再起動先です: {other}"))),
                };
                woa_core::plan::reboot(&device, target)?
            }
            "mass_storage" => {
                let device = self.require_selected_device()?;
                woa_core::plan::mass_storage_with_profile(&device, &profile)?
            }
            "gadget_letters" => {
                let device = self.require_selected_device()?;
                let pair = self.require_gpt()?;
                let volumes =
                    self.volumes.as_ref().ok_or_else(|| Error::invalid("先にボリューム情報を取得してください"))?;
                let mount = params["mount"].as_bool().unwrap_or(true);
                woa_core::plan::gadget_letters(&device, &pair, volumes, mount)?
            }
            "online_gadget" => {
                let device = self.selected_device().cloned();
                let volumes =
                    self.volumes.as_ref().ok_or_else(|| Error::invalid("先にボリューム情報を取得してください"))?;
                woa_core::plan::online_gadget(device.as_ref(), volumes)?
            }
            "boot_uefi" => {
                let device = self.require_selected_device()?;
                let sha256 = req_str(params, "sha256")?;
                let library = self.library();
                let entry = library.find(sha256)?;
                let path = library.verified_path(sha256)?;
                woa_core::plan::fastboot_boot_with_profile(&device, &entry, &path, &profile)?
            }
            "backup" => {
                let device = self.require_selected_device()?;
                let pair = self.require_gpt()?;
                let partitions = string_list_param(params, "partitions").unwrap_or_default();
                woa_core::plan::partition_backup(&device, &pair, &partitions)?
            }
            "restore_partition" => {
                let device = self.require_selected_device()?;
                let pair = self.require_gpt()?;
                let backup_dir = req_str(params, "backup_dir")?;
                let partition = req_str(params, "partition")?;
                let saved = Backup::load(Path::new(backup_dir))?;
                woa_core::plan::restore_partition_with_profile(&device, &pair, &saved, partition, &profile)?
            }
            "restore_table" => {
                let device = self.require_selected_device()?;
                let pair = self.require_gpt()?;
                let backup_dir = req_str(params, "backup_dir")?;
                let saved = Backup::load(Path::new(backup_dir))?;
                woa_core::plan::restore_table_with_profile(&device, &pair, &saved, &profile)?
            }
            "repair" => {
                let cached =
                    self.doctor.as_ref().ok_or_else(|| Error::invalid("先にドクターの診断を実行してください"))?;
                let checks = string_list_param(params, "checks").unwrap_or_default();
                woa_core::plan::repair_with_profile(
                    &cached.target,
                    &cached.facts,
                    &cached.report,
                    &checks,
                    self.config_backup.as_ref(),
                    &cached.profile,
                )?
            }
            "config_backup" => {
                let target = self.make_target(params)?;
                woa_core::plan::config_backup_with_profile(&target, &profile)
            }
            "config_restore" => {
                let cached =
                    self.doctor.as_ref().ok_or_else(|| Error::invalid("先にドクターの診断を実行してください"))?;
                let config = self
                    .config_backup
                    .as_ref()
                    .ok_or_else(|| Error::invalid("先に構成バックアップを読み込んでください"))?;
                woa_core::plan::config_restore_with_profile(&cached.target, &cached.facts, config, &cached.profile)?
            }
            "gpu_change" => {
                let cached = self
                    .driver
                    .as_ref()
                    .ok_or_else(|| Error::invalid("先に GPU ドライバーの状態を取得してください"))?;
                let change = match req_str(params, "change")? {
                    "full_wddm" => Change::FullWddm(true),
                    "display_only" => Change::FullWddm(false),
                    "warp_fallback" => Change::WarpFallback,
                    "apps" => {
                        let raw = str_param(params, "apps").unwrap_or("");
                        Change::Apps(VkApps::parse(raw))
                    }
                    "grant_dll_access" => Change::GrantDllAccess,
                    "force_bind" => Change::ForceBind { inf: req_str(params, "inf")?.to_owned() },
                    other => return Err(Error::invalid(format!("不明な GPU 変更種別です: {other}"))),
                };
                woa_core::plan::driver_change_with_profile(&cached.target, &cached.facts, &change, &cached.profile)?
            }
            "return_to_android" => {
                let device = self.require_selected_device()?;
                let pair = self.require_gpt()?;
                let backup_dir = req_str(params, "backup_dir")?;
                let zip_path = req_str(params, "zip_path")?;
                let saved = Backup::load(Path::new(backup_dir))?;
                woa_core::plan::return_to_android_with_profile(&device, &pair, &saved, Path::new(zip_path), &profile)?
            }
            "install_windows" => {
                let win_drive = req_str(params, "win_drive")?;
                let esp_drive = req_str(params, "esp_drive")?;
                let wim = PathBuf::from(req_str(params, "wim_path")?);
                let index = params["index"].as_u64().unwrap_or(1) as u32;
                let drivers = str_param(params, "drivers_dir").filter(|s| !s.trim().is_empty()).map(PathBuf::from);
                let unattend = str_param(params, "unattend_path").filter(|s| !s.trim().is_empty()).map(PathBuf::from);
                let use_cfg = params["use_loaded_config"].as_bool().unwrap_or(false);
                let config = if use_cfg { self.config_backup.clone() } else { None };
                let mut req = InstallRequest::new(win_drive, esp_drive, wim, index)?.with_profile(profile);
                req.drivers = drivers;
                req.unattend = unattend;
                req.config = config;
                woa_core::plan::install_windows(&req)?
            }
            other => return Err(Error::invalid(format!("不明な計画種別です: {other}"))),
        };

        let plan_id = format!("plan-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let preview = plan_to_json(&plan);
        self.pending_plans.insert(plan_id.clone(), plan);
        Ok(json!({ "plan_id": plan_id, "plan": preview }))
    }

    fn m_plan_execute(&mut self, params: &Value) -> Result<Value> {
        if self.busy.load(Ordering::SeqCst) {
            return Err(Error::invalid("別の操作が実行中です"));
        }
        let plan_id = req_str(params, "plan_id")?;
        let typed = str_param(params, "typed_confirmation").unwrap_or("");
        let plan = self
            .pending_plans
            .remove(plan_id)
            .ok_or_else(|| Error::stale("計画が見つかりません。もう一度作成してください"))?;
        let backup_plan = plan.clone();
        let confirmed = match plan.confirm(typed) {
            Ok(c) => c,
            Err(e) => {
                if !backup_plan.is_expired() {
                    self.pending_plans.insert(plan_id.to_owned(), backup_plan);
                }
                return Err(e);
            }
        };
        let title = confirmed.title().to_owned();
        let op_id = format!("op-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.busy.store(true, Ordering::SeqCst);

        let runner = self.runner.clone();
        let log = self.log.clone();
        let data_dir = self.data_dir.clone();
        let backups_dir = self.backups_dir.clone();
        let uefi_dir = self.uefi_dir.clone();
        let poll = self.poll_interval;
        let out = self.out.clone();
        let busy = self.busy.clone();
        let op_id_bg = op_id.clone();
        let title_bg = title.clone();

        std::thread::spawn(move || {
            let executor =
                Executor::new(runner, log, data_dir).with_folders(backups_dir, uefi_dir).with_poll_interval(poll);
            let mut report = |p: Progress| {
                let (done, total) = p.amount.map_or((Value::Null, Value::Null), |(d, t)| (json!(d), json!(t)));
                emit_notification(
                    &out,
                    "event/progress",
                    json!({
                        "op_id": op_id_bg,
                        "message": p.message,
                        "done": done,
                        "total": total,
                    }),
                );
            };
            let result = executor.run(confirmed, &mut report);
            busy.store(false, Ordering::SeqCst);
            match result {
                Ok(outcome) => emit_notification(
                    &out,
                    "event/completed",
                    json!({
                        "op_id": op_id_bg,
                        "title": title_bg,
                        "ok": true,
                        "outcome": {
                            "lines": outcome.lines,
                            "folder": outcome.folder,
                        },
                        "error": Value::Null,
                    }),
                ),
                Err(e) => emit_notification(
                    &out,
                    "event/completed",
                    json!({
                        "op_id": op_id_bg,
                        "title": title_bg,
                        "ok": false,
                        "outcome": Value::Null,
                        "error": e.to_string(),
                    }),
                ),
            }
        });

        Ok(json!({ "op_id": op_id, "title": title }))
    }

    fn m_logs_list(&self, params: &Value) -> Value {
        let filter = str_param(params, "filter").unwrap_or("").to_ascii_lowercase();
        let entries: Vec<Value> = self
            .log
            .entries()
            .into_iter()
            .filter(|e| filter.is_empty() || e.text.to_ascii_lowercase().contains(&filter))
            .map(|e| {
                json!({
                    "at": e.time,
                    "level": format!("{:?}", e.level).to_ascii_lowercase(),
                    "text": e.text,
                    "line": e.line(),
                })
            })
            .collect();
        json!({ "entries": entries })
    }

    fn m_logs_export(&self, params: &Value) -> Result<Value> {
        let path = req_str(params, "path")?;
        let text = self.log.export(&[]);
        std::fs::write(Path::new(path), text).map_err(|e| Error::io(path, e))?;
        Ok(json!({ "path": path }))
    }

    fn require_gpt(&self) -> Result<GptPair> {
        self.phone_info
            .as_ref()
            .and_then(|p| p.gpt.clone())
            .ok_or_else(|| Error::invalid("先にリカバリ状態の端末情報を取得してください"))
    }
}

fn emit_notification(out: &Arc<Mutex<Box<dyn WriteSend>>>, method: &str, params: Value) {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if let Ok(mut w) = out.lock() {
        let _ = writeln!(w, "{msg}");
        let _ = w.flush();
    }
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn resolve_dir(custom: &str, default: PathBuf) -> PathBuf {
    if custom.trim().is_empty() { default } else { PathBuf::from(custom.trim()) }
}

fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    str_param(params, key)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::invalid(format!("{key} を指定してください")))
}

fn string_list_param(params: &Value, key: &str) -> Option<Vec<String>> {
    params.get(key)?.as_array().map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn plan_to_json(plan: &OperationPlan) -> Value {
    let mut v = plan.to_json();
    v["risk_label"] = json!(plan.risk.label());
    v["risk_level"] = json!(match plan.risk {
        Risk::Low => 0,
        Risk::Medium => 1,
        Risk::High => 2,
    });
    v["confirm_text"] = json!(plan.confirm_text);
    v
}

fn build_json(b: &Build) -> Value {
    let mut v = serde_json::to_value(b).unwrap_or(Value::Null);
    v["is_main"] = json!(b.is_main());
    v["image_name"] = json!(b.image_name());
    v
}

fn backup_json(b: &Backup) -> Value {
    json!({
        "dir": b.dir,
        "folder_name": b.dir.file_name().and_then(|n| n.to_str()).unwrap_or(""),
        "serial": b.manifest.device_serial,
        "product": b.manifest.product_device,
        "created_at": b.manifest.created_at,
        "layout_fingerprint": b.manifest.layout_fingerprint,
        "sector_size": b.manifest.sector_size,
        "total_lbas": b.manifest.total_lbas,
        "has_gpt": b.manifest.has_gpt(),
        "files": b.manifest.files.iter().map(|f| json!({
            "name": f.partition_name,
            "file_name": f.file_name,
            "size_bytes": f.size_bytes,
            "size_human": human_size(f.size_bytes),
            "sha256": f.sha256,
            "restorable": guard::ensure_restorable(&f.partition_name).is_ok(),
        })).collect::<Vec<_>>(),
    })
}

fn gpt_to_json(pair: &GptPair, profile: &DeviceProfile) -> Value {
    let sector = pair.geometry.sector_size;
    let total_bytes = pair.geometry.total_lbas * u64::from(sector);
    json!({
        "sector_size": sector,
        "total_lbas": pair.geometry.total_lbas,
        "total_bytes": total_bytes,
        "total_human": human_size(total_bytes),
        "layout": pair.primary.layout(),
        "layout_label": pair.primary.layout().to_string(),
        "fingerprint": pair.primary.fingerprint(),
        "copies_match": pair.consistent(),
        "backup_error": pair.backup.as_ref().err(),
        "partitions": pair.primary.partitions.iter().map(|p| {
            let bytes = p.size_bytes(sector);
            let recommended = profile
                .storage
                .required_backup_partitions
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&p.name));
            json!({
                "name": p.name,
                "first_lba": p.first_lba,
                "last_lba": p.last_lba,
                "size_bytes": bytes,
                "size_human": human_size(bytes),
                "frozen": guard::is_frozen_for(&p.name, profile),
                "restorable": guard::ensure_restorable_for(&p.name, profile).is_ok(),
                "recommended_backup": recommended,
            })
        }).collect::<Vec<_>>(),
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let demo = args.iter().any(|a| a == "--demo");
    let custom_dir = args.windows(2).find(|w| w[0] == "--data-dir").map(|w| PathBuf::from(&w[1]));
    let temp_demo = (demo && custom_dir.is_none()).then(|| tempfile::tempdir().ok()).flatten();
    let dir = custom_dir.or_else(|| temp_demo.as_ref().map(|t| t.path().to_owned())).unwrap_or_else(data_dir);

    let out: Arc<Mutex<Box<dyn WriteSend>>> = Arc::new(Mutex::new(Box::new(BufWriter::new(std::io::stdout()))));
    let mut bridge = Bridge::new(demo, dir, out.clone());
    bridge.log.info(format!("woa-toolbox-bridge を開始しました（demo={demo}）"));

    for line in std::io::stdin().lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = bridge.handle_line(&line) {
            let ok = if let Ok(mut w) = out.lock() {
                writeln!(w, "{answer}").and_then(|()| w.flush()).is_ok()
            } else {
                false
            };
            if !ok {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn demo_bridge() -> (Bridge, Arc<Mutex<Vec<u8>>>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let buf = Arc::new(Mutex::new(Vec::new()));
        let out: Arc<Mutex<Box<dyn WriteSend>>> = Arc::new(Mutex::new(Box::new(SharedBuf(buf.clone()))));
        let b = Bridge::new(true, dir.path().to_owned(), out);
        (b, buf, dir)
    }

    fn call(b: &mut Bridge, method: &str, params: Value) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
        b.handle_line(&line).expect("response")
    }

    #[test]
    fn demo_init_probe_doctor_gpu_uefi_and_plan_execute() {
        let (mut b, buf, _dir) = demo_bridge();
        let init = call(&mut b, "app.init", json!({}));
        assert_eq!(init["result"]["demo"], true);
        assert_eq!(init["result"]["profiles"].as_array().unwrap().len(), 5);

        let probe = call(&mut b, "device.probe", json!({}));
        assert_eq!(probe["result"]["pin_state"], "connected");

        let info = call(&mut b, "device.info", json!({}));
        assert_eq!(info["result"]["product"], "Spacewar");
        assert_eq!(info["result"]["active_profile"]["id"], "spacewar-8-128");
        assert!(info["result"]["variant_warning"].is_null());

        let doc = call(&mut b, "doctor.run", json!({ "mode": "offline", "win_drive": "R:", "esp_drive": "Y:" }));
        assert_eq!(doc["result"]["report"]["checks"].as_array().unwrap().len(), 54);

        let gpu = call(&mut b, "gpu.status", json!({ "mode": "offline", "win_drive": "R:" }));
        assert_eq!(gpu["result"]["state"]["driver"]["status"], "PASS");

        let builds = call(&mut b, "uefi.builds", json!({}));
        assert_eq!(builds["result"]["recommended_run"], 86);

        // Plan -> Execute a safe repair in demo mode
        let plan = call(&mut b, "plan.create", json!({ "kind": "repair", "checks": ["service_qci2c"] }));
        let plan_id = plan["result"]["plan_id"].as_str().unwrap().to_owned();
        let exec = call(&mut b, "plan.execute", json!({ "plan_id": plan_id, "typed_confirmation": "" }));
        assert!(exec["result"]["op_id"].is_string());

        // Wait briefly for the demo worker thread to finish
        for _ in 0..50 {
            if !b.busy.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let events = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(events.contains("event/completed") && events.contains("\"ok\":true"), "{events}");
    }

    #[test]
    fn switching_to_vili_and_generic_profiles_works() {
        let (mut b, _buf, _dir) = demo_bridge();
        let res = call(&mut b, "profiles.select", json!({ "profile_id": "vili" }));
        assert_eq!(res["result"]["active_profile"]["id"], "vili");
        let doc = call(&mut b, "doctor.run", json!({ "mode": "offline", "win_drive": "R:", "esp_drive": "Y:" }));
        assert_eq!(doc["result"]["profile"]["id"], "vili");
        // vili profile does not emit spacewar-only PILC/WPSS/SSDD checks
        let ids: Vec<&str> =
            doc["result"]["report"]["checks"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert!(!ids.contains(&"wifi_pilc"));
        assert!(!ids.contains(&"disable_QCOM0A1B"));
        assert!(ids.contains(&"bcd_testsigning"));

        // generic-qcom-woa has epinephrine_supported=false and blocks gpu.status cleanly
        let generic_res = call(&mut b, "profiles.select", json!({ "profile_id": "generic-qcom-woa" }));
        assert_eq!(generic_res["result"]["active_profile"]["gpu"]["epinephrine_supported"], false);
        let gpu_err = call(&mut b, "gpu.status", json!({ "mode": "offline", "win_drive": "R:" }));
        assert!(gpu_err["error"]["message"].as_str().unwrap().contains("Epinephrine"));

        // Generating a profile from the current device snapshot saves JSON and activates it
        let gen_prof = call(
            &mut b,
            "profiles.generate",
            json!({
                "id": "my-custom-phone",
                "display_name": "My Custom Phone",
                "soc": "Snapdragon 8 Gen 1",
                "mode": "offline",
                "win_drive": "R:",
                "esp_drive": "Y:",
            }),
        );
        assert_eq!(gen_prof["result"]["active_profile"]["id"], "my-custom-phone");
        assert!(gen_prof["result"]["saved_path"].as_str().unwrap().ends_with("my-custom-phone.json"));
    }
}
