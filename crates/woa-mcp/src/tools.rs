//! The tools. All of them read or plan.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use woa_core::device::{Device, DeviceMode, Phone, probe};
use woa_core::doctor::{self, ConfigBackup};
use woa_core::logging::{AuditLog, redact};
use woa_core::profile::{DeviceProfile, ProfileRegistry};
use woa_core::runner::CommandRunner;
use woa_core::settings::Settings;
use woa_core::uefi::{Entry, Library};
use woa_core::winrm::{PowerShell, WinTarget};
use woa_core::{Error, Result, epinephrine, execute, plan};

pub struct Tools {
    runner: Arc<dyn CommandRunner>,
    log: Arc<AuditLog>,
    data_dir: PathBuf,
    settings: Settings,
}

pub fn definitions() -> Value {
    let tool = |name: &str, title: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name": name,
            "title": title,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
        })
    };
    let serial =
        json!({ "type": "string", "description": "Device serial. Only needed when several devices are connected." });
    let target = json!({
        "mode": {
            "type": "string",
            "enum": ["offline", "winrm", "local"],
            "description": "offline: the phone's disk is connected over USB. winrm: the running phone over the network. local: this server runs on the phone.",
        },
        "win_drive": { "type": "string", "description": "Drive of the phone's Windows, for example R: (offline)." },
        "esp_drive": { "type": "string", "description": "Drive of the phone's ESP, for example Y: (offline). Without it the BCD is not checked." },
        "computer": { "type": "string", "description": "Name or address of the phone (winrm). Default: the setting of the GUI." },
        "profile": { "type": "string", "description": "Device profile id (e.g. spacewar, vili, generic-qcom-woa). Default: auto/settings." },
    });
    let mut repair = target.clone();
    repair["checks"] = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": "Ids of the checks to repair, from run_doctor. Default: every recommended repair that needs no missing backup.",
    });
    repair["config_backup_dir"] = json!({ "type": "string", "description": "Folder with a saved Wi-Fi configuration, needed for the PILC, WPSS and SSDD keys." });
    json!([
        tool("list_profiles", "List device profiles", "Lists built-in and custom device profiles.", json!({}), &[]),
        tool("list_devices", "List devices", "Lists phones connected through adb and fastboot.", json!({}), &[]),
        tool(
            "get_device_status",
            "Device status",
            "Mode, product and USB mass storage state of one phone.",
            json!({ "serial": serial }),
            &[],
        ),
        tool(
            "get_gpt_layout",
            "Partition table",
            "Reads and checks both copies of the partition table. Needs the recovery mode.",
            json!({ "serial": serial }),
            &[],
        ),
        tool(
            "run_doctor",
            "Doctor",
            "Runs all health checks for Windows on the phone. Changes nothing.",
            target.clone(),
            &["mode"],
        ),
        tool(
            "get_epinephrine_status",
            "GPU driver status",
            "State of the Akatsuki Epinephrine GPU driver: version, mode, firmware, DLL permissions, diagnostics and logs.",
            target,
            &["mode"],
        ),
        tool("list_uefi_images", "UEFI images", "Lists the images in the local UEFI library.", json!({}), &[]),
        tool(
            "plan_repair",
            "Plan a repair",
            "Shows exactly what a repair would change. Does not run it.",
            repair,
            &["mode"],
        ),
        tool(
            "plan_fastboot_boot",
            "Plan a RAM boot",
            "Shows the command that starts a UEFI image from RAM. Does not run it.",
            json!({
                "image": { "type": "string", "description": "File name or SHA-256 from list_uefi_images." },
                "serial": serial,
            }),
            &["image"],
        ),
        tool(
            "plan_backup",
            "Plan a backup",
            "Shows how the partition table and partitions would be backed up. Does not run it.",
            json!({
                "partitions": { "type": "array", "items": { "type": "string" }, "description": "Partitions besides the partition table." },
                "serial": serial,
            }),
            &[],
        ),
        tool(
            "get_operation_log",
            "Operation log",
            "The last lines of the newest session log of WoA Toolbox. Secrets are removed.",
            json!({ "lines": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Default 100." } }),
            &[],
        ),
    ])
}

fn text<'a>(arguments: &'a Value, name: &str) -> Result<Option<&'a str>> {
    match &arguments[name] {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s)),
        _ => Err(Error::invalid(format!("{name} は文字列で指定してください"))),
    }
}

fn list(arguments: &Value, name: &str) -> Result<Option<Vec<String>>> {
    match &arguments[name] {
        Value::Null => Ok(None),
        Value::Array(items) => items
            .iter()
            .map(|i| i.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or_else(|| Error::invalid(format!("{name} は文字列の配列で指定してください"))),
        _ => Err(Error::invalid(format!("{name} は文字列の配列で指定してください"))),
    }
}

/// Every plan says how to run it, because this server cannot.
fn planned(plan: &plan::OperationPlan) -> Value {
    let mut value = plan.to_json();
    value["note"] = "計画だけです。まだ何も変更していません。実行するには WoA Toolbox の画面で同じ操作を選び、内容を確認してください".into();
    value
}

impl Tools {
    pub fn new(runner: Arc<dyn CommandRunner>, log: Arc<AuditLog>, data_dir: PathBuf, settings: Settings) -> Self {
        Self { runner, log, data_dir, settings }
    }

    /// `None` for an unknown tool.
    pub fn call(&self, name: &str, arguments: &Value) -> Option<Result<Value>> {
        Some(match name {
            "list_profiles" => self.list_profiles(),
            "list_devices" => self.list_devices(),
            "get_device_status" => self.device_status(arguments),
            "get_gpt_layout" => self.gpt_layout(arguments),
            "run_doctor" => self.run_doctor(arguments),
            "get_epinephrine_status" => self.epinephrine_status(arguments),
            "list_uefi_images" => self.uefi_images(),
            "plan_repair" => self.plan_repair(arguments),
            "plan_fastboot_boot" => self.plan_boot(arguments),
            "plan_backup" => self.plan_backup(arguments),
            "get_operation_log" => self.operation_log(arguments),
            _ => return None,
        })
    }

    fn shell(&self) -> PowerShell {
        PowerShell::new(self.runner.clone())
    }

    fn library(&self) -> Library {
        Library::new(execute::library_dir(&self.data_dir))
    }

    /// The named device, or the only one.
    fn device(&self, arguments: &Value) -> Result<Device> {
        let found = probe(self.runner.as_ref()).devices;
        match (text(arguments, "serial")?, found.as_slice()) {
            (Some(serial), _) => found
                .iter()
                .find(|d| d.serial == serial)
                .cloned()
                .ok_or_else(|| Error::invalid(format!("端末 {serial} が接続されていません"))),
            (None, [only]) => Ok(only.clone()),
            (None, []) => Err(Error::invalid("端末が接続されていません")),
            (None, _) => Err(Error::invalid("端末が複数あります。serial を指定してください")),
        }
    }

    fn phone(&self, device: &Device) -> Result<Phone> {
        Phone::new(self.runner.clone(), &device.serial)
    }

    fn target(&self, arguments: &Value) -> Result<WinTarget> {
        match text(arguments, "mode")? {
            Some("offline") => {
                let win = text(arguments, "win_drive")?.unwrap_or(&self.settings.win_drive);
                // The ESP is only used when it is named: a wrong default would read a foreign BCD.
                WinTarget::offline(win, text(arguments, "esp_drive")?)
            }
            Some("local") => Ok(WinTarget::Local),
            Some("winrm") => {
                let computer = text(arguments, "computer")?.unwrap_or(&self.settings.winrm_computer);
                let xml = &self.settings.winrm_credential_xml;
                WinTarget::winrm(computer, (!xml.is_empty()).then(|| xml.into()))
            }
            _ => Err(Error::invalid("mode は offline、winrm、local のどれかを指定してください")),
        }
    }

    fn profile(&self, arguments: &Value) -> Result<DeviceProfile> {
        let reg = ProfileRegistry::load(&self.data_dir);
        if let Some(id) = text(arguments, "profile")? {
            return reg
                .by_id(id)
                .cloned()
                .ok_or_else(|| Error::invalid(format!("不明なデバイスプロファイルです: {id}")));
        }
        if !self.settings.profile_id.trim().is_empty()
            && !self.settings.profile_id.eq_ignore_ascii_case("auto")
            && let Some(p) = reg.by_id(&self.settings.profile_id)
        {
            return Ok(p.clone());
        }
        Ok(DeviceProfile::spacewar())
    }

    fn list_profiles(&self) -> Result<Value> {
        let reg = ProfileRegistry::load(&self.data_dir);
        Ok(json!({
            "profiles": reg.all(),
            "warnings": reg.warnings(),
        }))
    }

    fn list_devices(&self) -> Result<Value> {
        Ok(serde_json::to_value(probe(self.runner.as_ref()))?)
    }

    fn device_status(&self, arguments: &Value) -> Result<Value> {
        let device = self.device(arguments)?;
        let mut status = serde_json::to_value(&device)?;
        if device.mode.has_shell() {
            let phone = self.phone(&device)?;
            status["product"] = phone.product().ok().into();
            if device.mode == DeviceMode::Recovery {
                status["mass_storage"] = match phone.mass_storage()? {
                    woa_core::device::MassStorage::On(disk) => json!({ "enabled": true, "disk": disk }),
                    woa_core::device::MassStorage::Off => json!({ "enabled": false }),
                };
            }
        }
        Ok(status)
    }

    fn gpt_layout(&self, arguments: &Value) -> Result<Value> {
        let device = self.device(arguments)?;
        require_recovery(&device)?;
        let pair = self.phone(&device)?.gpt()?;
        let sector = pair.geometry.sector_size;
        Ok(json!({
            "serial": device.serial,
            "geometry": pair.geometry,
            "layout": pair.primary.layout(),
            "fingerprint": pair.primary.fingerprint(),
            "copies_match": pair.consistent(),
            "backup_error": pair.backup.as_ref().err(),
            "partitions": pair.primary.partitions.iter().map(|p| json!({
                "name": p.name,
                "first_lba": p.first_lba,
                "last_lba": p.last_lba,
                "size_bytes": p.size_bytes(sector),
                "write_protected": woa_core::guard::ensure_restorable(&p.name).is_err(),
            })).collect::<Vec<_>>(),
        }))
    }

    fn run_doctor(&self, arguments: &Value) -> Result<Value> {
        let profile = self.profile(arguments)?;
        let (_, report) = doctor::diagnose_with_profile(&self.shell(), &self.target(arguments)?, &profile)?;
        let mut value = serde_json::to_value(&report)?;
        value["summary"] = json!({
            "pass": report.count(doctor::Status::Pass),
            "warn": report.count(doctor::Status::Warn),
            "fail": report.count(doctor::Status::Fail),
            "skip": report.count(doctor::Status::Skip),
        });
        Ok(value)
    }

    fn epinephrine_status(&self, arguments: &Value) -> Result<Value> {
        let target = self.target(arguments)?;
        let profile = self.profile(arguments)?;
        let facts = epinephrine::collect_with_profile(&self.shell(), &target, &profile)?;
        let mut value = serde_json::to_value(epinephrine::evaluate_with_profile(&facts, &target, &profile))?;
        for (name, log) in [("umd_log_tail", &facts.umd_log), ("umd_vk_log_tail", &facts.umd_vk_log)] {
            value[name] = log.as_deref().map(|l| epinephrine::tail(l, 40)).into();
        }
        Ok(value)
    }

    fn uefi_images(&self) -> Result<Value> {
        let images: Vec<Value> = self
            .library()
            .list()?
            .iter()
            .map(|e| {
                let mut value = serde_json::to_value(e)?;
                value["contains_irm_fix"] = e.has_irm_fix().into();
                Ok(value)
            })
            .collect::<Result<_>>()?;
        Ok(json!({ "images": images }))
    }

    fn plan_repair(&self, arguments: &Value) -> Result<Value> {
        let target = self.target(arguments)?;
        let profile = self.profile(arguments)?;
        let config = text(arguments, "config_backup_dir")?.map(|d| ConfigBackup::load(Path::new(d))).transpose()?;
        let (facts, report) = doctor::diagnose_with_profile(&self.shell(), &target, &profile)?;
        let mut left_out = Vec::new();
        let selected = match list(arguments, "checks")? {
            Some(ids) => ids,
            None => {
                let has = |file: &str| config.as_ref().is_some_and(|c| c.files.contains_key(file));
                let (ready, waiting): (Vec<_>, Vec<_>) = report.recommended().into_iter().partition(|id| {
                    let needs =
                        report.check(id).and_then(|c| c.repair.as_ref()).and_then(|r| r.needs_backup.as_deref());
                    needs.is_none_or(has)
                });
                left_out = waiting;
                ready
            }
        };
        if selected.is_empty() && left_out.is_empty() {
            return Ok(json!({ "message": "修復が必要な項目はありません", "executed": false }));
        }
        let plan = plan::repair_with_profile(&target, &facts, &report, &selected, config.as_ref(), &profile)?;
        let mut value = planned(&plan);
        value["checks"] = json!(selected);
        value["needs_config_backup"] = json!(left_out);
        Ok(value)
    }

    fn plan_boot(&self, arguments: &Value) -> Result<Value> {
        let wanted = text(arguments, "image")?.ok_or_else(|| Error::invalid("image を指定してください"))?;
        let library = self.library();
        let entry: Entry = library
            .list()?
            .into_iter()
            .find(|e| e.file == wanted || e.info.sha256.eq_ignore_ascii_case(wanted))
            .ok_or_else(|| Error::invalid(format!("ライブラリにありません: {wanted}")))?;
        let path = library.verified_path(&entry.info.sha256)?;
        Ok(planned(&plan::fastboot_boot(&self.device(arguments)?, &entry, &path)?))
    }

    fn plan_backup(&self, arguments: &Value) -> Result<Value> {
        let device = self.device(arguments)?;
        require_recovery(&device)?;
        let partitions = list(arguments, "partitions")?.unwrap_or_default();
        let pair = self.phone(&device)?.gpt()?;
        Ok(planned(&plan::partition_backup(&device, &pair, &partitions)?))
    }

    fn operation_log(&self, arguments: &Value) -> Result<Value> {
        let count = match &arguments["lines"] {
            Value::Null => 100,
            n => {
                n.as_u64().filter(|n| (1..=1000).contains(n)).ok_or_else(|| Error::invalid("lines は 1〜1000 です"))?
            }
        } as usize;
        // File names carry the time, so the last one is the newest.
        let newest = std::fs::read_dir(self.data_dir.join("logs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "log"))
            .max();
        let (source, all) = match newest {
            Some(path) => (path.display().to_string(), String::from_utf8_lossy(&std::fs::read(&path)?).into_owned()),
            None => {
                let own: Vec<String> = self.log.entries().iter().map(woa_core::logging::Entry::line).collect();
                ("this server".to_owned(), own.join("\n"))
            }
        };
        let lines: Vec<&str> = all.lines().collect();
        let tail = lines[lines.len().saturating_sub(count)..].join("\n");
        Ok(json!({ "source": source, "log": redact(&tail) }))
    }
}

fn require_recovery(device: &Device) -> Result<()> {
    if device.mode == DeviceMode::Recovery {
        Ok(())
    } else {
        Err(Error::invalid(format!("リカバリモードで接続してください（現在: 「{}」）", device.mode)))
    }
}
