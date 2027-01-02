//! A simulated phone and PC. It answers the same commands as the real tools, keeps a disk, and applies
//! changes, so whole plans can run in tests and in the GUI's demo mode without any hardware.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use crate::device::{DeviceMode, DeviceShell};
use crate::gpt::GptTable;
use crate::gpt::image::{Part, backup_region_from_primary, regions};
use crate::logging::Secret;
use crate::runner::{CommandOutput, CommandRunner, CommandSpec, Sink};
use crate::uefi::{self, Http, Response};
use crate::{Error, Result, doctor, epinephrine, guard, winrm};

pub const SERIAL: &str = "SIM0000001";
const SECTOR: u32 = 4096;
const TOTAL: u64 = 29_644_800;
const STOCK_GPT: &[u8] = include_bytes!("../tests/fixtures/gpt_sda_stock.bin");

/// The partitions of a phone with Windows. Everything before `userdata` is the same as on a stock phone.
const WOA_PARTS: [Part; 12] = [
    Part { name: "ssd", first: 6, last: 7 },
    Part { name: "persist", first: 8, last: 8199 },
    Part { name: "misc", first: 8200, last: 8455 },
    Part { name: "keystore", first: 8456, last: 8583 },
    Part { name: "frp", first: 8584, last: 8711 },
    Part { name: "super", first: 8712, last: 1_581_575 },
    Part { name: "vbmeta_system_a", first: 1_581_576, last: 1_581_591 },
    Part { name: "vbmeta_system_b", first: 1_581_592, last: 1_581_607 },
    Part { name: "metadata", first: 1_581_608, last: 1_585_703 },
    Part { name: "userdata", first: 1_585_704, last: 12_605_434 },
    Part { name: "esp", first: 12_605_435, last: 12_867_578 },
    Part { name: "win", first: 12_867_579, last: 29_644_794 },
];

struct State {
    mode: Option<DeviceMode>,
    /// Blocks that were written. All others are zero.
    blocks: HashMap<u64, Vec<u8>>,
    /// `/tmp/woa_chunk.bin` on the phone.
    chunk: Vec<u8>,
    mass_storage: bool,
    offline_gadget_disks: u32,
    offline_gadget_disk: Option<u32>,
    elevated: bool,
    letters: Value,
    /// Facts for the doctor and for the driver page.
    doctor: Value,
    driver: Value,
    calls: Vec<String>,
}

pub struct SimPhone {
    state: Mutex<State>,
}

impl SimPhone {
    fn with_table(primary: &[u8], backup: &[u8]) -> Self {
        let mut state = State {
            mode: Some(DeviceMode::Recovery),
            blocks: HashMap::new(),
            chunk: Vec::new(),
            mass_storage: false,
            offline_gadget_disks: 0,
            offline_gadget_disk: None,
            elevated: true,
            letters: json!(["R", null]),
            doctor: doctor::healthy_example(true),
            driver: epinephrine::healthy_example(true),
            calls: Vec::new(),
        };
        state.write(0, primary);
        state.write(TOTAL - backup.len() as u64 / u64::from(SECTOR), backup);
        Self { state: Mutex::new(state) }
    }

    /// A phone with Windows, in Lineage Recovery.
    pub fn woa() -> Self {
        let (mut primary, _) = regions(SECTOR, TOTAL, &WOA_PARTS);
        let sector = SECTOR as usize;
        // Installing Windows keeps the GUID of the disk, and the GUIDs and flags of the old partitions.
        let mut keep = |at: usize, size: usize| primary[at..at + size].copy_from_slice(&STOCK_GPT[at..at + size]);
        keep(sector + 56, 16);
        for entry in (0..10).map(|i| 2 * sector + i * 128) {
            keep(entry, 32);
            keep(entry + 48, 8);
        }
        let entries_crc = crc32fast::hash(&primary[2 * sector..2 * sector + 32 * 128]);
        let header = &mut primary[sector..sector + 92];
        header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        header[16..20].fill(0);
        let crc = crc32fast::hash(header);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
        Self::from_primary(&primary)
    }

    /// A stock phone, with the partition table of a real one.
    pub fn stock() -> Self {
        Self::from_primary(&STOCK_GPT[..3 * SECTOR as usize])
    }

    fn from_primary(primary: &[u8]) -> Self {
        // Both tables are constants, so parsing them cannot fail at run time.
        let backup = GptTable::parse_primary(primary, SECTOR)
            .map(|t| backup_region_from_primary(primary, &t, TOTAL))
            .unwrap_or_default();
        Self::with_table(primary, &backup)
    }

    /// A phone with the problems that a Windows reinstall leaves behind.
    pub fn with_typical_problems(self) -> Self {
        self.edit(|doctor, driver| {
            doctor["bcd"]["text"] = json!(
                "identifier              {default}\ntestsigning             Yes\nnointegritychecks       Yes\n\
                 numproc                 4\ndebug                   No\n"
            );
            doctor["services"]["qci2c"] = json!(0);
            doctor["sleep_study_disabled"] = Value::Null;
            doctor["devices"][1]["instances"][0]["config_flags"] = json!(0);
            doctor["wlan"][0]["fw_version"] = json!("00512");
            doctor["subsystems"][0]["missing"] = json!(["PilConfig", "SubsystemLoad\\WPSS"]);
            if doctor["sam"].is_object() {
                doctor["sam"]["bases"][0]["users"][1]["pwd_last_set"] = json!("0000000000000000");
            }
            driver["acl"][1]["rules"] = json!([]);
        });
        self
    }

    /// Uses the facts of a running phone instead of an offline volume.
    pub fn online(self) -> Self {
        self.edit(|doctor, driver| {
            *doctor = doctor::healthy_example(false);
            *driver = epinephrine::healthy_example(false);
        });
        self
    }

    /// Changes the facts that the scripts report.
    pub fn edit(&self, change: impl FnOnce(&mut Value, &mut Value)) {
        let state = &mut *self.lock();
        change(&mut state.doctor, &mut state.driver);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` unplugs the phone.
    pub fn set_mode(&self, mode: Option<DeviceMode>) {
        self.lock().mode = mode;
    }

    pub fn mode(&self) -> Option<DeviceMode> {
        self.lock().mode
    }

    pub fn set_mass_storage(&self, on: bool) {
        self.lock().mass_storage = on;
    }

    pub fn set_offline_gadget(&self, count: u32, disk_number: Option<u32>) {
        let mut state = self.lock();
        state.offline_gadget_disks = count;
        state.offline_gadget_disk = disk_number;
    }

    pub fn set_elevated(&self, elevated: bool) {
        self.lock().elevated = elevated;
    }

    /// Changes one byte on the disk.
    pub fn damage(&self, lba: u64, offset: usize) {
        let state = &mut *self.lock();
        state.blocks.entry(lba).or_insert_with(|| vec![0; SECTOR as usize])[offset] ^= 0xFF;
    }

    pub fn block(&self, lba: u64) -> Vec<u8> {
        self.lock().read(lba)
    }

    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }
}

impl State {
    fn read(&self, lba: u64) -> Vec<u8> {
        self.blocks.get(&lba).cloned().unwrap_or_else(|| vec![0; SECTOR as usize])
    }

    fn write(&mut self, lba: u64, data: &[u8]) {
        for (at, block) in (lba..).zip(data.chunks(SECTOR as usize)) {
            let mut block = block.to_vec();
            block.resize(SECTOR as usize, 0);
            if block.iter().all(|b| *b == 0) {
                self.blocks.remove(&at);
            } else {
                self.blocks.insert(at, block);
            }
        }
    }

    fn adb(&mut self, args: &[&str], sink: &mut Sink<'_>) -> Result<CommandOutput> {
        if let ["devices", ..] = args {
            let state = match self.mode {
                Some(DeviceMode::Android) => "device",
                Some(DeviceMode::Recovery) => "recovery",
                Some(DeviceMode::Sideload) => "sideload",
                Some(DeviceMode::Unauthorized) => "unauthorized",
                _ => return Ok(CommandOutput::ok("List of devices attached\n\n")),
            };
            return Ok(CommandOutput::ok(format!(
                "List of devices attached\n{SERIAL}  {state} product:lineage_Spacewar model:A063 device:Spacewar\n\n"
            )));
        }
        let ["-s", serial, rest @ ..] = args else {
            return Ok(CommandOutput::failed(1, "no serial"));
        };
        if *serial != SERIAL || matches!(self.mode, None | Some(DeviceMode::Fastboot)) {
            return Ok(CommandOutput::failed(1, format!("adb: device '{serial}' not found")));
        }
        match rest {
            ["reboot", target @ ..] => {
                self.mode = Some(match target {
                    ["bootloader"] => DeviceMode::Fastboot,
                    ["recovery"] => DeviceMode::Recovery,
                    _ => DeviceMode::Android,
                });
                self.mass_storage = false;
                Ok(CommandOutput::default())
            }
            ["push", local, remote] => {
                let data = std::fs::read(Path::new(local))?;
                if remote.ends_with(".bin") {
                    self.chunk = data;
                }
                Ok(CommandOutput::ok("1 file pushed\n"))
            }
            ["sideload", _] if self.mode == Some(DeviceMode::Sideload) => Ok(CommandOutput::ok("Total xfer: 1.00x\n")),
            ["shell" | "exec-out", command] => self.shell(command, sink),
            _ => Ok(CommandOutput::failed(1, "adb: unsupported in the simulation")),
        }
    }

    fn shell(&mut self, command: &str, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        let Some(command) = DeviceShell::parse(command) else {
            return Ok(CommandOutput::failed(127, "not found"));
        };
        let text = |s: &str| Ok(CommandOutput::ok(format!("{s}\n")));
        match command {
            DeviceShell::ProductDevice => text("Spacewar"),
            DeviceShell::SectorSize => text(&SECTOR.to_string()),
            DeviceShell::DiskSize => text(&(TOTAL * u64::from(SECTOR) / 512).to_string()),
            DeviceShell::LunFile if self.mass_storage => text("/dev/block/sda"),
            DeviceShell::LunFile => Ok(CommandOutput::failed(1, "No such file or directory")),
            DeviceShell::Udc => text("a600000.dwc3"),
            DeviceShell::StartMassStorage => {
                self.mass_storage = true;
                Ok(CommandOutput::failed(255, ""))
            }
            DeviceShell::ReadBlocks { start, count, .. } => {
                let mut chunk = Vec::with_capacity(1 << 20);
                for lba in start..start + count {
                    match self.blocks.get(&lba) {
                        Some(block) => chunk.extend_from_slice(block),
                        None => chunk.resize(chunk.len() + SECTOR as usize, 0),
                    }
                    if chunk.len() >= 1 << 20 {
                        sink(&chunk)?;
                        chunk.clear();
                    }
                }
                sink(&chunk)?;
                Ok(CommandOutput::default())
            }
            DeviceShell::WriteBlocks { start, count, .. } => {
                if self.chunk.len() as u64 != count * u64::from(SECTOR) {
                    return Ok(CommandOutput::failed(1, "short file"));
                }
                let data = std::mem::take(&mut self.chunk);
                self.write(start, &data);
                Ok(CommandOutput::default())
            }
            DeviceShell::Sync | DeviceShell::RemoveChunk => Ok(CommandOutput::default()),
        }
    }

    fn fastboot(&mut self, args: &[&str]) -> CommandOutput {
        let here = self.mode == Some(DeviceMode::Fastboot);
        match args {
            ["devices"] if here => CommandOutput::ok(format!("{SERIAL}\tfastboot\n")),
            ["devices"] => CommandOutput::ok(""),
            ["-s", serial, ..] if *serial != SERIAL || !here => CommandOutput::failed(1, "no such device"),
            [_, _, "boot", _] => {
                self.mode = None;
                CommandOutput {
                    stderr: b"Sending 'boot.img' OKAY\nBooting OKAY\nFinished.\n".to_vec(),
                    ..CommandOutput::default()
                }
            }
            [_, _, "reboot", target @ ..] => {
                self.mode = Some(match target {
                    ["recovery"] => DeviceMode::Recovery,
                    ["bootloader"] => DeviceMode::Fastboot,
                    _ => DeviceMode::Android,
                });
                CommandOutput::default()
            }
            _ => CommandOutput::ok(""),
        }
    }

    fn powershell(&mut self, spec: &CommandSpec) -> CommandOutput {
        let Some(params) = winrm::params_of(spec) else {
            return CommandOutput::failed(1, "no parameters");
        };
        let offline = params["mode"] == "offline";
        let reply = match params["script"].as_str().unwrap_or_default() {
            "collect.ps1" => {
                let mut facts = self.doctor.clone();
                if offline && params["bcd_store"].is_null() {
                    facts["bcd"] = json!({ "available": false, "text": "", "error": "no_esp" });
                }
                Ok(facts)
            }
            "epinephrine.ps1" => Ok(self.driver.clone()),
            "apply.ps1" => Ok(self.apply(&params)),
            "config_backup.ps1" => Ok(config_files(&params)),
            "volumes.ps1" if params["online_disk"].is_u64() => {
                let wanted = params["online_disk"].as_u64().unwrap() as u32;
                if self.offline_gadget_disks == 1 && self.offline_gadget_disk == Some(wanted) {
                    self.offline_gadget_disks = 0;
                    self.offline_gadget_disk = None;
                    Ok(json!(true))
                } else {
                    Err("Offline USB Gadget state changed. Refresh disks.".to_owned())
                }
            }
            "volumes.ps1" if self.offline_gadget_disks > 0 => Ok(json!({
                "gadget": null,
                "gadget_disks": 0,
                "offline_gadget_disks": self.offline_gadget_disks,
                "offline_gadget_disk": if self.offline_gadget_disks == 1 { self.offline_gadget_disk } else { None },
                "esp_without_letter": 0,
                "volumes": [],
            })),
            "volumes.ps1" if self.mass_storage => {
                let raw: Vec<u8> = (0..3).flat_map(|lba| self.read(lba)).collect();
                let disk=GptTable::parse_primary(&raw,SECTOR).ok().and_then(|table|{
                    let win=&table.partition("win")?.unique_guid;
                    let esp=&table.partition("esp")?.unique_guid;
                    Some(json!({"disk":table.header.disk_guid,"win":win,"esp":esp,"letters":self.letters,"free":["R","Y"]}))
                });
                if params["expected"].is_object() {
                    if disk.as_ref() == Some(&params["expected"]) {
                        self.letters = params["desired"].clone();
                        Ok(json!(true))
                    } else {
                        Err("Gadget changed".to_owned())
                    }
                } else {
                    Ok(
                        json!({"gadget_disks":1,"offline_gadget_disks":0,"offline_gadget_disk":null,"esp_without_letter":u32::from(self.letters[1].is_null()),"gadget":disk,"volumes":[]}),
                    )
                }
            }
            "volumes.ps1" => Ok(
                json!({ "gadget_disks": 1, "offline_gadget_disks": 0, "offline_gadget_disk": null, "esp_without_letter": 0, "volumes": [
                    { "letter": "R", "label": "Windows", "file_system": "NTFS", "size": 68_719_476_736_u64, "gadget": true, "windows": true, "esp": false },
                    { "letter": "Y", "label": "ESP", "file_system": "FAT32", "size": 1_073_741_824_u64, "gadget": true, "windows": false, "esp": true },
                    { "letter": "D", "label": "Data", "file_system": "NTFS", "size": 1_000_204_886_016_u64, "gadget": false, "windows": false, "esp": false },
                ]}),
            ),
            "elevate.ps1" => Ok(json!(true)),
            other => Err(format!("unknown script {other}")),
        };
        CommandOutput::ok(winrm::encode_reply(reply.as_ref().map_err(String::as_str)))
    }

    fn apply(&mut self, params: &Value) -> Value {
        let mut done = vec![json!("backup: (simulated)")];
        let mut error = String::new();
        for op in params["ops"].as_array().into_iter().flatten() {
            if self.apply_one(op) {
                done.push(op["label"].clone());
            } else {
                error = format!("unknown target: {}", op["label"]);
                break;
            }
        }
        json!({ "done": done, "error": error })
    }

    /// Changes the facts in the way the real change would.
    fn apply_one(&mut self, op: &Value) -> bool {
        let text = |name: &str| op[name].as_str().unwrap_or_default().to_owned();
        let (path, name, value) = (text("path"), text("name"), op["value"].clone());
        let doctor = &mut self.doctor;
        let parts: Vec<&str> = path.split('\\').collect();
        match op["op"].as_str().unwrap_or_default() {
            "bcd_set" | "bcd_delete" => {
                let old = doctor["bcd"]["text"].as_str().unwrap_or_default();
                let mut lines: Vec<String> =
                    old.lines().filter(|l| l.split_whitespace().next() != Some(&name)).map(str::to_owned).collect();
                if let Some(value) = value.as_str() {
                    lines.push(format!("{name}  {}", if value == "on" { "Yes" } else { "No" }));
                }
                doctor["bcd"]["text"] = json!(lines.join("\n"));
                true
            }
            "sam_time" => {
                let rid = parts.last().copied().unwrap_or_default();
                let users = doctor["sam"]["bases"].as_array_mut().into_iter().flatten();
                users
                    .filter_map(|b| b["users"].as_array_mut())
                    .flatten()
                    .filter(|u| u["rid"] == rid)
                    .map(|u| u["pwd_last_set"] = json!("00c0d5a1b273dc01"))
                    .count()
                    > 0
            }
            "import" => {
                let id = [("pilc", "QCOM06E0"), ("wpss", "QCOM0AE2"), ("ssdd", "QCOM0A20")]
                    .iter()
                    .find(|(k, _)| text("file").starts_with(k))
                    .map_or("", |(_, id)| id);
                for s in doctor["subsystems"].as_array_mut().into_iter().flatten().filter(|s| s["id"] == id) {
                    s["instance"] = json!("2&daba3ff&0");
                    s["missing"] = json!([]);
                }
                true
            }
            "write_text" => {
                self.driver["umd_cfg"] = op["text"].clone();
                true
            }
            "grant_app_packages" => {
                let rx = |sid| json!({ "sid": sid, "allow": true, "rights": 0x0002_00A9 });
                for acl in self.driver["acl"].as_array_mut().into_iter().flatten() {
                    if path.ends_with(acl["path"].as_str().unwrap_or("?")) {
                        acl["rules"] = json!([rx("S-1-15-2-1"), rx("S-1-15-2-2")]);
                    }
                }
                true
            }
            "force_bind" => true,
            "delete_key" => {
                match parts.as_slice() {
                    [_, "Control", "OSExtensionDatabase", "VEN_QCOM&DEV_100B"] => {
                        doctor["wdog_ext_present"] = json!(false);
                    }
                    _ => return false,
                }
                true
            }
            "dword" | "string" => {
                match parts.as_slice() {
                    [_, "Services", "Epinephrine"] => self.driver["service"][&name] = value,
                    [.., "Device Parameters"] => self.driver["parameters"][&name] = value,
                    [_, "Services", "QcTrEE", "Parameters"] => {
                        doctor["qctree"]["exists"] = json!(true);
                        let key = match name.as_str() {
                            "FSListener" => "fs_listener",
                            "QseeLogBuffer" => "qsee_log_buffer",
                            "RegisterShmBridge" => "register_shm_bridge",
                            _ => return false,
                        };
                        doctor["qctree"][key] = value;
                    }
                    [_, "Services", "EpiSensorRpc", "Parameters"] if name == "AutoAttach" => {
                        doctor["epi_sensor_rpc_exists"] = json!(true);
                        doctor["epi_sensor_rpc_auto_attach"] = value;
                    }
                    [.., "SecureServices", guid] => {
                        let list = &mut doctor["qctree"]["secure_services"];
                        if list.is_null() {
                            *list = json!([]);
                        }
                        let list = list.as_array_mut().into_iter().next();
                        if let Some(list) = list {
                            list.retain(|s| !s["guid"].as_str().unwrap_or_default().eq_ignore_ascii_case(guid));
                            list.push(json!({ "guid": guid, "enabled": value }));
                        }
                    }
                    [_, "Services", service] => doctor["services"][service] = value,
                    [_, "Enum", "ACPI", id, instance] => {
                        let wanted = json!({ "id": instance, "config_flags": value });
                        for d in doctor["devices"].as_array_mut().into_iter().flatten().filter(|d| d["id"] == *id) {
                            d["present"] = json!(true);
                            d["instances"] = json!([wanted.clone()]);
                        }
                    }
                    [_, "Control", "Power"] if name == "SleepStudyDisabled" => doctor["sleep_study_disabled"] = value,
                    [_, "Control", "Power"] if name == "HibernateEnabled" => doctor["hibernate_enabled"] = value,
                    [_, "Control", "BitLocker"] if name == "PreventDeviceEncryption" => {
                        doctor["prevent_device_encryption"] = value;
                    }
                    [_, "Control", "Session Manager", "Power"] if name == "HiberbootEnabled" => {
                        doctor["hiberboot_enabled"] = value;
                    }
                    [_, "Control", "FileSystem"] if name == "DisableDeleteNotify" => {
                        doctor["disable_delete_notify"] = value;
                    }
                    [_, "Control", "Class", _, _] => {
                        let key = if name == "fwVersion" { "fw_version" } else { "debug_log" };
                        for w in doctor["wlan"].as_array_mut().into_iter().flatten() {
                            w[key] = value.clone();
                        }
                    }
                    ["Setup", "Status", "SysprepStatus"] if name == "GeneralizationState" => {
                        doctor["setup"]["generalization_state"] = value;
                    }
                    ["Setup"] if name == "SystemSetupInProgress" => doctor["setup"]["in_progress"] = value,
                    ["Setup", ..] => {}
                    _ => return false,
                }
                true
            }
            _ => false,
        }
    }
}

fn config_files(params: &Value) -> Value {
    let mut files = serde_json::Map::new();
    for key in params["keys"].as_array().into_iter().flatten() {
        let (file, path) = (key["file"].as_str().unwrap_or_default(), key["path"].as_str().unwrap_or_default());
        let text = format!(
            "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\{path}]\r\n\"Sim\"=dword:00000001\r\n"
        );
        files.insert(file.to_owned(), text.into());
    }
    files.insert("bcd_enum.txt".into(), "identifier {default}\r\nkey 1.2.3.4\r\n".into());
    json!({ "files": files, "skipped": ["wlan_net_class.reg"] })
}

impl CommandRunner for SimPhone {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        guard::authorize(spec)?;
        let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
        let mut state = self.lock();
        state.calls.push(spec.preview());
        let mut output = match spec.program.as_str() {
            "adb" => state.adb(&args, sink)?,
            "fastboot" => state.fastboot(&args),
            "powershell" => state.powershell(spec),
            "whoami" => CommandOutput::ok(if state.elevated {
                "Mandatory Label\\High Mandatory Level  S-1-16-12288\n"
            } else {
                "Mandatory Label\\Medium Mandatory Level  S-1-16-8192\n"
            }),
            other => return Err(Error::Io(format!("{other} は模擬環境にありません"))),
        };
        sink(&output.stdout)?;
        output.stdout = Vec::new();
        Ok(output)
    }
}

/// Answers like GitHub on 2026-12-26: `main` has no build with the IRM fix yet.
pub struct SimHttp {
    zip: Vec<u8>,
    digest: Option<String>,
    requests: Mutex<Vec<(String, bool)>>,
}

impl Default for SimHttp {
    fn default() -> Self {
        Self::new(zip_with(&[("Mu-spacewar.img", uefi::example_image(86))]), None)
    }
}

impl SimHttp {
    /// `zip` is the artifact, `digest` what GitHub claims about it.
    pub fn new(zip: Vec<u8>, digest: Option<String>) -> Self {
        Self { zip, digest, requests: Mutex::default() }
    }

    /// Every address that was requested, and whether the token went with it.
    pub fn requests(&self) -> Vec<(String, bool)> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Http for SimHttp {
    fn get(&self, url: &str, token: Option<&Secret>) -> Result<Response> {
        const OLD: &str = "d3e98b51d3e98b51d3e98b51d3e98b51d3e98b51";
        const FIX: &str = uefi::IRM_FIX_COMMIT;
        let with_token = token.is_some_and(|t| !t.is_empty());
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).push((url.to_owned(), with_token));
        let run = |id: u64, number: u64, branch: &str, sha: &str, day: &str| json!({ "id": id, "run_number": number, "head_branch": branch, "head_sha": sha, "created_at": format!("{day}T09:00:00Z") });
        let artifact = |id: u64, run: u64, expired: bool| json!({ "id": id, "size_in_bytes": 1_244_053, "expired": expired, "digest": self.digest, "workflow_run": { "id": run } });
        let body = if url.contains("/workflows/spacewar.yml/runs") {
            json!({ "workflow_runs": [
                run(3, 86, "test/v34b-akat-irm-fix", FIX, "2026-12-25"),
                run(2, 82, "main", OLD, "2026-11-07"),
                run(1, 70, "main", OLD, "2026-08-01"),
            ]})
        } else if url.contains("/actions/artifacts?name=uefi-spacewar-RELEASE") {
            // Simulates pre-v36 runs that only uploaded legacy `uefi-spacewar`, exercising fallback lookup.
            json!({ "artifacts": [] })
        } else if url.contains("/actions/artifacts?") {
            json!({ "artifacts": [artifact(30, 3, false), artifact(20, 2, false), artifact(10, 1, true)] })
        } else if url.ends_with(&format!("/compare/{FIX}...{FIX}")) {
            json!({ "status": "identical" })
        } else if url.contains("/compare/") {
            json!({ "status": "behind" })
        } else if url.ends_with("/branches/main") {
            json!({ "commit": { "sha": "9f69c8359f69c8359f69c8359f69c8359f69c835" } })
        } else if url.ends_with("/zip") {
            return Ok(Response {
                status: 302,
                location: Some("https://storage.example/zip?sig=1".into()),
                body: Vec::new(),
            });
        } else if url.starts_with("https://storage.example/") {
            return Ok(Response { status: 200, location: None, body: self.zip.clone() });
        } else {
            return Ok(Response { status: 404, ..Response::default() });
        };
        Ok(Response { status: 200, location: None, body: body.to_string().into_bytes() })
    }
}

/// A zip archive in memory. Empty when it cannot be made.
pub fn zip_with(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        if writer.start_file(*name, zip::write::SimpleFileOptions::default()).is_err()
            || writer.write_all(data).is_err()
        {
            return Vec::new();
        }
    }
    writer.finish().map(std::io::Cursor::into_inner).unwrap_or_default()
}
