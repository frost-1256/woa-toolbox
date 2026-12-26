//! Finding the phone, and the fixed set of commands that run on it.

use std::fmt;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::gpt::{DiskGeometry, GptPair, LbaReader, WriteWindow};
use crate::runner::{CommandRunner, CommandSpec};
use crate::{Error, Result, guard};

/// The UFS LUN with the user partitions. Boot firmware lives on other LUNs, which this app never opens.
const DISK: &str = "sda";
const REMOTE_CHUNK: &str = "/tmp/woa_chunk.bin";
const REMOTE_MS_SCRIPT: &str = "/tmp/woa_ms_on.sh";
/// The only files `adb push` may create.
pub const REMOTE_FILES: &[&str] = &[REMOTE_CHUNK, REMOTE_MS_SCRIPT];
const LUN_FILE: &str = "/config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/file";
const UDC_FILE: &str = "/config/usb_gadget/g1/UDC";
const UDC_NAME: &str = "a600000.dwc3";
/// The mass storage script, shown in the plan preview.
pub const MASS_STORAGE_SCRIPT: &str = include_str!("../assets/ms_on.sh");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceMode {
    Android,
    Recovery,
    Sideload,
    Fastboot,
    Unauthorized,
    Offline,
    Unknown,
}

impl DeviceMode {
    fn from_adb_state(state: &str) -> Self {
        match state {
            "device" => Self::Android,
            "recovery" => Self::Recovery,
            "sideload" => Self::Sideload,
            "unauthorized" => Self::Unauthorized,
            "offline" => Self::Offline,
            _ => Self::Unknown,
        }
    }

    /// Shell commands work.
    pub fn has_shell(self) -> bool {
        matches!(self, Self::Android | Self::Recovery)
    }
}

impl fmt::Display for DeviceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Android => "Android",
            Self::Recovery => "リカバリ",
            Self::Sideload => "サイドロード待ち",
            Self::Fastboot => "fastboot",
            Self::Unauthorized => "USB デバッグ未許可",
            Self::Offline => "オフライン",
            Self::Unknown => "不明",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    pub serial: String,
    pub mode: DeviceMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
}

/// Parses `adb devices -l`.
pub fn parse_adb_devices(text: &str) -> Vec<Device> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("List of devices") && !l.starts_with('*'))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next()?.to_owned();
            let mode = DeviceMode::from_adb_state(words.next()?);
            let product = words
                .clone()
                .find_map(|w| w.strip_prefix("device:"))
                .or_else(|| words.find_map(|w| w.strip_prefix("product:")))
                .map(str::to_owned);
            Some(Device { serial, mode, product })
        })
        .collect()
}

/// Parses `fastboot devices`.
pub fn parse_fastboot_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next()?.to_owned();
            (words.next()? == "fastboot").then_some(Device { serial, mode: DeviceMode::Fastboot, product: None })
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProbeResult {
    pub devices: Vec<Device>,
    pub adb_available: bool,
    pub fastboot_available: bool,
}

/// Lists devices from adb and fastboot. A missing tool is reported, not an error.
pub fn probe(runner: &dyn CommandRunner) -> ProbeResult {
    let limit = Duration::from_secs(15);
    let adb = runner.run(&CommandSpec::new("adb", ["devices", "-l"]).timeout(limit));
    let fastboot = runner.run(&CommandSpec::new("fastboot", ["devices"]).timeout(limit));
    let mut devices = adb.as_ref().map(|o| parse_adb_devices(&o.stdout_text())).unwrap_or_default();
    if let Ok(output) = &fastboot {
        // Some builds print the list to stderr.
        for device in parse_fastboot_devices(&format!("{}\n{}", output.stdout_text(), output.stderr_text())) {
            if !devices.iter().any(|d| d.serial == device.serial) {
                devices.push(device);
            }
        }
    }
    ProbeResult { devices, adb_available: adb.is_ok(), fastboot_available: fastboot.is_ok() }
}

/// Keeps one phone selected, also while it restarts and is not connected for a while.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DevicePin {
    serial: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinState {
    /// Nothing is connected and nothing was selected.
    Empty,
    /// Several devices: the user has to choose one.
    Choose(Vec<Device>),
    /// The selected phone is not connected now.
    Absent(String),
    Connected(Device),
}

impl DevicePin {
    pub fn new(serial: Option<String>) -> Self {
        Self { serial: serial.filter(|s| !s.is_empty()) }
    }

    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    pub fn select(&mut self, serial: &str) {
        self.serial = Some(serial.to_owned());
    }

    pub fn clear(&mut self) {
        self.serial = None;
    }

    /// Selects the only connected phone the first time. Never moves to another one by itself.
    pub fn update(&mut self, devices: &[Device]) -> PinState {
        if let Some(serial) = &self.serial {
            return match devices.iter().find(|d| &d.serial == serial) {
                Some(device) => PinState::Connected(device.clone()),
                None => PinState::Absent(serial.clone()),
            };
        }
        match devices {
            [] => PinState::Empty,
            [only] => {
                self.serial = Some(only.serial.clone());
                PinState::Connected(only.clone())
            }
            several => PinState::Choose(several.to_vec()),
        }
    }
}

/// Everything that may run in the shell of the phone. There is no variant for free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceShell {
    ProductDevice,
    SectorSize,
    DiskSize,
    LunFile,
    Udc,
    StartMassStorage,
    ReadBlocks { sector_size: u32, start: u64, count: u64 },
    WriteBlocks { sector_size: u32, start: u64, count: u64 },
    Sync,
    RemoveChunk,
}

impl DeviceShell {
    /// The only way to build a write: from a range that was checked against the partition table.
    pub fn write(window: &WriteWindow) -> Self {
        Self::WriteBlocks { sector_size: window.sector_size(), start: window.first_lba(), count: window.count() }
    }

    pub fn render(&self) -> String {
        match self {
            Self::ProductDevice => "getprop ro.product.device".into(),
            Self::SectorSize => format!("cat /sys/block/{DISK}/queue/logical_block_size"),
            Self::DiskSize => format!("cat /sys/block/{DISK}/size"),
            Self::LunFile => format!("cat {LUN_FILE}"),
            Self::Udc => format!("cat {UDC_FILE}"),
            Self::StartMassStorage => format!("sh {REMOTE_MS_SCRIPT}"),
            Self::ReadBlocks { sector_size, start, count } => {
                format!("dd if=/dev/block/{DISK} bs={sector_size} skip={start} count={count} status=none")
            }
            Self::WriteBlocks { sector_size, start, count } => format!(
                "dd if={REMOTE_CHUNK} of=/dev/block/{DISK} bs={sector_size} seek={start} count={count} status=none"
            ),
            Self::Sync => "sync".into(),
            Self::RemoveChunk => format!("rm -f {REMOTE_CHUNK}"),
        }
    }

    /// Reads a command line back. Accepts exactly what [`Self::render`] produces.
    pub fn parse(text: &str) -> Option<Self> {
        let words: Vec<&str> = text.split(' ').collect();
        let number = |word: &str, key: &str| word.strip_prefix(key)?.parse::<u64>().ok();
        let parsed = match words.as_slice() {
            ["dd", _, bs, skip, count, _] if skip.starts_with("skip=") => Self::ReadBlocks {
                sector_size: u32::try_from(number(bs, "bs=")?).ok()?,
                start: number(skip, "skip=")?,
                count: number(count, "count=")?,
            },
            ["dd", _, _, bs, seek, count, _] => Self::WriteBlocks {
                sector_size: u32::try_from(number(bs, "bs=")?).ok()?,
                start: number(seek, "seek=")?,
                count: number(count, "count=")?,
            },
            _ => [
                Self::ProductDevice,
                Self::SectorSize,
                Self::DiskSize,
                Self::LunFile,
                Self::Udc,
                Self::StartMassStorage,
                Self::Sync,
                Self::RemoveChunk,
            ]
            .into_iter()
            .find(|c| c.render() == text)?,
        };
        (parsed.render() == text).then_some(parsed)
    }

    /// Goes through `adb exec-out`, which does not change line ends.
    pub fn is_binary_read(&self) -> bool {
        matches!(self, Self::ReadBlocks { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RebootTarget {
    System,
    Recovery,
    Bootloader,
}

impl RebootTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "通常起動",
            Self::Recovery => "リカバリ",
            Self::Bootloader => "fastboot",
        }
    }

    fn arg(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Recovery => Some("recovery"),
            Self::Bootloader => Some("bootloader"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MassStorage {
    Off,
    /// The LUN points at this block device and the controller is bound.
    On(String),
}

/// adb and fastboot for one phone. Every command names its serial.
#[derive(Clone)]
pub struct Phone {
    runner: Arc<dyn CommandRunner>,
    serial: String,
    /// Time between two checks while waiting for the phone.
    poll: Duration,
}

impl Phone {
    pub fn new(runner: Arc<dyn CommandRunner>, serial: &str) -> Result<Self> {
        guard::ensure_serial(serial)?;
        Ok(Self { runner, serial: serial.to_owned(), poll: Duration::from_secs(1) })
    }

    /// For tests and the simulated phone.
    pub fn with_poll_interval(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    fn spec(&self, program: &str, args: &[&str]) -> CommandSpec {
        CommandSpec::new(program, ["-s", self.serial.as_str()].iter().chain(args).copied())
    }

    pub fn shell_spec(&self, command: &DeviceShell) -> CommandSpec {
        let verb = if command.is_binary_read() { "exec-out" } else { "shell" };
        let spec = self.spec("adb", &[verb, &command.render()]);
        match command {
            DeviceShell::ReadBlocks { .. } => spec.no_timeout(),
            DeviceShell::WriteBlocks { .. } | DeviceShell::Sync => spec.no_timeout().uninterruptible(),
            _ => spec,
        }
    }

    fn shell(&self, command: &DeviceShell) -> Result<String> {
        let output = self.runner.run(&self.shell_spec(command))?.check("adb shell")?;
        Ok(output.stdout_text().trim().to_owned())
    }

    /// The mode the phone is in now, or `None` when it is not connected.
    pub fn mode(&self) -> Option<DeviceMode> {
        self.find().map(|d| d.mode)
    }

    fn find(&self) -> Option<Device> {
        probe(self.runner.as_ref()).devices.into_iter().find(|d| d.serial == self.serial)
    }

    /// Fails when the phone is missing or in another mode.
    pub fn require_mode(&self, wanted: DeviceMode) -> Result<()> {
        match self.mode() {
            Some(mode) if mode == wanted => Ok(()),
            Some(mode) => Err(Error::stale(format!("端末は「{mode}」です（必要: 「{wanted}」）"))),
            None => Err(Error::stale(format!("端末 {} が接続されていません", self.serial))),
        }
    }

    pub fn wait_for(&self, accept: impl Fn(DeviceMode) -> bool, limit: Duration) -> Result<DeviceMode> {
        let started = Instant::now();
        loop {
            if let Some(mode) = self.mode().filter(|m| accept(*m)) {
                return Ok(mode);
            }
            if started.elapsed() > limit {
                return Err(Error::Timeout(format!("端末 {} が戻ってきません", self.serial)));
            }
            thread::sleep(self.poll);
        }
    }

    pub fn product(&self) -> Result<String> {
        self.shell(&DeviceShell::ProductDevice)
    }

    pub fn geometry(&self) -> Result<DiskGeometry> {
        let sector = self.shell(&DeviceShell::SectorSize)?;
        let size = self.shell(&DeviceShell::DiskSize)?;
        match (sector.parse(), size.parse()) {
            (Ok(sector), Ok(size)) => DiskGeometry::from_sysfs(sector, size),
            _ => Err(Error::invalid(format!("ディスク情報を解釈できません（{sector} / {size}）"))),
        }
    }

    pub fn disk(&self) -> Result<PhoneDisk> {
        Ok(PhoneDisk { geometry: self.geometry()?, phone: self.clone() })
    }

    pub fn gpt(&self) -> Result<GptPair> {
        GptPair::read(&self.disk()?)
    }

    pub fn reboot_spec(&self, from: DeviceMode, target: RebootTarget) -> CommandSpec {
        let program = if from == DeviceMode::Fastboot { "fastboot" } else { "adb" };
        let args: Vec<&str> = std::iter::once("reboot").chain(target.arg()).collect();
        self.spec(program, &args)
    }

    pub fn reboot(&self, from: DeviceMode, target: RebootTarget) -> Result<()> {
        let spec = self.reboot_spec(from, target);
        self.runner.run(&spec)?.check(&spec.program).map(drop)
    }

    /// Starts an image from RAM. Nothing on the phone is changed.
    pub fn boot_spec(&self, image: &str) -> CommandSpec {
        self.spec("fastboot", &["boot", image]).timeout(Duration::from_secs(120))
    }

    pub fn boot(&self, image: &str) -> Result<String> {
        let output = self.runner.run(&self.boot_spec(image))?.check("fastboot boot")?;
        Ok(output.stderr_text().trim().to_owned())
    }

    pub fn sideload_spec(&self, zip: &str) -> CommandSpec {
        self.spec("adb", &["sideload", zip]).no_timeout().uninterruptible()
    }

    pub fn sideload(&self, zip: &str) -> Result<()> {
        self.runner.run(&self.sideload_spec(zip))?.check("adb sideload").map(drop)
    }

    fn push(&self, local: &std::path::Path, remote: &str) -> Result<()> {
        let local = local.to_str().ok_or_else(|| Error::invalid("一時フォルダのパスを扱えません"))?;
        let spec = self.spec("adb", &["push", local, remote]).no_timeout();
        self.runner.run(&spec)?.check("adb push").map(drop)
    }

    /// Writes `data` to `window`. The size must match exactly.
    pub fn write_blocks(&self, window: &WriteWindow, data: &[u8]) -> Result<()> {
        if data.len() as u64 != window.bytes() {
            return Err(Error::blocked(format!(
                "{}: 書き込むデータ（{} バイト）と範囲（{} バイト）が一致しません",
                window.label(),
                data.len(),
                window.bytes()
            )));
        }
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("chunk.bin");
        std::fs::write(&file, data)?;
        self.push(&file, REMOTE_CHUNK)?;
        self.shell(&DeviceShell::write(window)).map(drop)
    }

    /// Flushes the phone and removes the transfer file.
    pub fn finish_writes(&self) -> Result<()> {
        self.shell(&DeviceShell::Sync)?;
        self.shell(&DeviceShell::RemoveChunk).map(drop)
    }

    pub fn mass_storage(&self) -> Result<MassStorage> {
        let lun = match self.shell(&DeviceShell::LunFile) {
            Ok(lun) => lun,
            Err(e) if e.to_string().contains("No such file or directory") => return Ok(MassStorage::Off),
            Err(e) => return Err(e),
        };
        if lun.is_empty() {
            return Ok(MassStorage::Off);
        }
        let udc = self.shell(&DeviceShell::Udc)?;
        Ok(if udc == UDC_NAME { MassStorage::On(lun) } else { MassStorage::Off })
    }

    /// Shows the disk of the phone to the PC as a USB drive. Lineage Recovery only.
    pub fn enable_mass_storage(&self) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("ms_on.sh");
        // The recovery shell cannot run a script with CRLF line ends.
        std::fs::write(&file, MASS_STORAGE_SCRIPT.replace("\r\n", "\n"))?;
        self.push(&file, REMOTE_MS_SCRIPT)?;
        // Binding the controller again cuts this very connection (exit code 255). Only the read-back counts.
        let started = self.runner.run(&self.shell_spec(&DeviceShell::StartMassStorage));
        let wanted = MassStorage::On(format!("/dev/block/{DISK}"));
        let mut last = started.map(|o| o.detail()).unwrap_or_else(|e| e.to_string());
        for _ in 0..8 {
            thread::sleep(self.poll);
            match self.mass_storage() {
                Ok(state) if state == wanted => return Ok(()),
                Ok(state) => last = format!("{state:?}"),
                Err(e) => last = e.to_string(),
            }
        }
        Err(Error::Io(format!("Mass Storage の有効化を読み戻しで確認できませんでした（LUN / UDC）: {last}")))
    }
}

/// `sda` of the connected phone.
pub struct PhoneDisk {
    phone: Phone,
    geometry: DiskGeometry,
}

impl LbaReader for PhoneDisk {
    fn geometry(&self) -> DiskGeometry {
        self.geometry
    }

    fn stream(&self, start: u64, count: u64, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let sector = u64::from(self.geometry.sector_size);
        if start.checked_add(count).is_none_or(|end| end > self.geometry.total_lbas) {
            return Err(Error::invalid(format!("LBA が範囲外です: {start} +{count}")));
        }
        let command = DeviceShell::ReadBlocks { sector_size: self.geometry.sector_size, start, count };
        let expected = count * sector;
        let mut received = 0u64;
        let output = self.phone.runner.run_streaming(&self.phone.shell_spec(&command), &mut |chunk| {
            received += chunk.len() as u64;
            if received > expected {
                return Err(Error::Io("端末から想定より多いデータが届きました".into()));
            }
            sink(chunk)
        })?;
        output.check("adb exec-out")?;
        // exec-out does not pass on the exit code of dd, so the byte count is what proves success.
        if received != expected {
            return Err(Error::Io(format!(
                "受信バイト数が一致しません（期待 {expected} / 実際 {received}、LBA {start} +{count}）"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{CommandOutput, MockRunner};

    fn phone(mock: MockRunner) -> (Arc<MockRunner>, Phone) {
        let mock = Arc::new(mock);
        let phone = Phone::new(mock.clone(), "S1").unwrap().with_poll_interval(Duration::ZERO);
        (mock, phone)
    }

    #[test]
    fn adb_list_with_every_state() {
        let text = "* daemon started successfully\nList of devices attached\n\
                    A1  device product:Spacewar model:A063 device:Spacewar transport_id:1\n\
                    B2\trecovery product:lineage_Spacewar\nC3 unauthorized usb:1-1\nD4 offline\nE5 sideload\nF6 host\n";
        let devices = parse_adb_devices(text);
        let modes: Vec<_> = devices.iter().map(|d| d.mode).collect();
        assert_eq!(
            modes,
            [
                DeviceMode::Android,
                DeviceMode::Recovery,
                DeviceMode::Unauthorized,
                DeviceMode::Offline,
                DeviceMode::Sideload,
                DeviceMode::Unknown
            ]
        );
        assert_eq!(devices[0].product.as_deref(), Some("Spacewar"));
        assert_eq!(devices[1].product.as_deref(), Some("lineage_Spacewar"));
        assert!(parse_adb_devices("List of devices attached\n\n").is_empty());
    }

    #[test]
    fn probe_merges_both_tools_and_survives_a_missing_one() {
        let mock = MockRunner::new()
            .on("adb devices", CommandOutput::ok("List of devices attached\n"))
            .on("fastboot devices", CommandOutput { stderr: b"S1\tfastboot\n".to_vec(), ..CommandOutput::default() });
        let result = probe(&mock);
        assert_eq!(result.devices, [Device { serial: "S1".into(), mode: DeviceMode::Fastboot, product: None }]);

        let none = probe(&MockRunner::new());
        assert!(none.devices.is_empty() && !none.adb_available && !none.fastboot_available);
    }

    #[test]
    fn pin_takes_the_only_phone_and_keeps_it() {
        let dev = |serial: &str, mode| Device { serial: serial.into(), mode, product: None };
        let mut pin = DevicePin::default();
        assert_eq!(pin.update(&[]), PinState::Empty);
        let two = [dev("A", DeviceMode::Android), dev("B", DeviceMode::Android)];
        assert!(matches!(pin.update(&two), PinState::Choose(d) if d.len() == 2));
        assert_eq!(pin.serial(), None, "several phones are never chosen automatically");
        assert_eq!(pin.update(&two[..1]), PinState::Connected(two[0].clone()));
        // The phone restarts and another one shows up meanwhile.
        assert_eq!(pin.update(&two[1..]), PinState::Absent("A".into()));
        assert_eq!(pin.update(&[]), PinState::Absent("A".into()));
        pin.select("B");
        assert_eq!(pin.update(&two), PinState::Connected(two[1].clone()));
    }

    #[test]
    fn shell_templates_round_trip_and_reject_anything_else() {
        let all = [
            DeviceShell::ProductDevice,
            DeviceShell::SectorSize,
            DeviceShell::DiskSize,
            DeviceShell::LunFile,
            DeviceShell::Udc,
            DeviceShell::StartMassStorage,
            DeviceShell::ReadBlocks { sector_size: 4096, start: 8, count: 8192 },
            DeviceShell::WriteBlocks { sector_size: 512, start: 0, count: 1 },
            DeviceShell::Sync,
            DeviceShell::RemoveChunk,
        ];
        for command in all {
            assert_eq!(DeviceShell::parse(&command.render()), Some(command.clone()), "{command:?}");
            for extra in [" ; id", "\nid", " ", "|id", "`id`", "$(id)"] {
                assert_eq!(DeviceShell::parse(&format!("{}{extra}", command.render())), None);
            }
        }
        assert_eq!(DeviceShell::parse("dd if=/dev/block/sdb bs=4096 skip=0 count=1 status=none"), None);
        assert_eq!(DeviceShell::parse("dd if=/dev/block/sda bs=04096 skip=0 count=1 status=none"), None);
    }

    #[test]
    fn geometry_uses_the_values_of_the_device() {
        let (mock, phone) = phone(
            MockRunner::new()
                .on("adb -s S1 shell cat /sys/block/sda/queue", CommandOutput::ok("4096\n"))
                .on("adb -s S1 shell cat /sys/block/sda/size", CommandOutput::ok("237158400\n")),
        );
        assert_eq!(phone.geometry().unwrap().total_lbas, 29_644_800);
        assert!(mock.calls().iter().all(|c| c.contains("-s S1")));
    }

    #[test]
    fn short_reads_are_an_error() {
        let (_, phone) = phone(
            MockRunner::new()
                .on("adb -s S1 shell cat /sys/block/sda/queue", CommandOutput::ok("4096"))
                .on("adb -s S1 shell cat /sys/block/sda/size", CommandOutput::ok("8000"))
                .on("adb -s S1 exec-out dd", CommandOutput::ok(vec![0u8; 100])),
        );
        let disk = phone.disk().unwrap();
        assert!(disk.read(0, 1).unwrap_err().to_string().contains("受信バイト数"));
        assert!(disk.read(999, 2).unwrap_err().to_string().contains("範囲外"));
    }

    #[test]
    fn mass_storage_success_is_decided_by_the_read_back() {
        let base = || {
            MockRunner::new()
                .on("adb -s S1 push", CommandOutput::ok(""))
                .on("adb -s S1 shell sh /tmp/woa_ms_on.sh", CommandOutput::failed(255, ""))
                .on("adb -s S1 shell cat /config/usb_gadget/g1/UDC", CommandOutput::ok("a600000.dwc3\n"))
        };
        let lun = "adb -s S1 shell cat /config/usb_gadget/g1/configs";
        let (_, ok) =
            phone(base().on_sequence(
                lun,
                vec![CommandOutput::failed(1, "device offline"), CommandOutput::ok("/dev/block/sda\n")],
            ));
        ok.enable_mass_storage().unwrap();
        let (_, empty) = phone(base().on(lun, CommandOutput::ok("\n")));
        assert!(empty.enable_mass_storage().is_err());
        let (_, other) = phone(base().on(lun, CommandOutput::ok("/dev/block/sde\n")));
        assert!(other.enable_mass_storage().is_err(), "another LUN must not count as success");
    }

    #[test]
    fn mass_storage_script_keeps_the_proven_steps() {
        assert!(!MASS_STORAGE_SCRIPT.contains('\r'), "the recovery shell needs LF line ends");
        let order = [
            "setenforce 0",
            "mkdir -p /config/usb_gadget/g1/functions/mass_storage.0",
            "bDeviceClass",
            "ln -s ",
            "echo /dev/block/sda > /config/usb_gadget/g1/configs/b.1/mass_storage.0/lun.0/file",
            "lun.0/ro",
            "echo a600000.dwc3 > /config/usb_gadget/g1/UDC",
        ];
        let positions: Vec<_> = order.iter().map(|s| MASS_STORAGE_SCRIPT.find(s).expect(s)).collect();
        assert!(positions.is_sorted(), "{positions:?}");
    }

    #[test]
    fn reboot_uses_the_tool_of_the_current_mode() {
        let (_, phone) = phone(MockRunner::new());
        let line = |from, to| phone.reboot_spec(from, to).preview();
        assert_eq!(line(DeviceMode::Recovery, RebootTarget::Bootloader), "adb -s S1 reboot bootloader");
        assert_eq!(line(DeviceMode::Fastboot, RebootTarget::Recovery), "fastboot -s S1 reboot recovery");
        assert_eq!(line(DeviceMode::Fastboot, RebootTarget::System), "fastboot -s S1 reboot");
    }

    #[test]
    fn malformed_serials_are_refused() {
        for bad in ["", "-s", "a b", "a;b", "a\nb"] {
            assert!(Phone::new(Arc::new(MockRunner::new()), bad).is_err(), "{bad:?}");
        }
    }
}
