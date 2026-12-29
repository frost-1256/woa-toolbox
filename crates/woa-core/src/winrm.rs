//! Running the embedded PowerShell scripts on this PC or on the phone over WinRM.
//!
//! The scripts are fixed; only typed parameters change, and they travel as a JSON file. The credential is a
//! file made by `Export-Clixml`: its path is passed on, its content is never read or logged here.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::runner::{CommandRunner, CommandSpec};
use crate::{Error, Result, guard};

pub const HOST_SCRIPT_NAME: &str = "woa_host.ps1";
const HOST: &str = include_str!("../assets/ps/woa_host.ps1");
const COMMON: &str = include_str!("../assets/ps/common.ps1");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    /// Facts for the doctor.
    Collect,
    /// The only script that changes Windows.
    Apply,
    ConfigBackup,
    Epinephrine,
    Volumes,
    Elevate,
}

impl Script {
    pub const ALL: [Self; 6] =
        [Self::Collect, Self::Apply, Self::ConfigBackup, Self::Epinephrine, Self::Volumes, Self::Elevate];

    pub fn name(self) -> &'static str {
        match self {
            Self::Collect => "collect.ps1",
            Self::Apply => "apply.ps1",
            Self::ConfigBackup => "config_backup.ps1",
            Self::Epinephrine => "epinephrine.ps1",
            Self::Volumes => "volumes.ps1",
            Self::Elevate => "elevate.ps1",
        }
    }

    fn source(self) -> String {
        let body = match self {
            Self::Collect => include_str!("../assets/ps/collect.ps1"),
            Self::Apply => include_str!("../assets/ps/apply.ps1"),
            Self::ConfigBackup => include_str!("../assets/ps/config_backup.ps1"),
            Self::Epinephrine => include_str!("../assets/ps/epinephrine.ps1"),
            Self::Volumes => include_str!("../assets/ps/volumes.ps1"),
            Self::Elevate => include_str!("../assets/ps/elevate.ps1"),
        };
        format!("{COMMON}\n{body}")
    }
}

/// The Windows installation an operation works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WinTarget {
    /// The phone's disk is connected as a USB drive. Letters without colon.
    Offline {
        win: char,
        esp: Option<char>,
    },
    /// This program runs on the phone.
    Local,
    WinRm {
        computer: String,
        credential_xml: Option<PathBuf>,
    },
}

impl WinTarget {
    /// Refuses the system drive of this PC and a drive used for both volumes.
    pub fn offline(win: &str, esp: Option<&str>) -> Result<Self> {
        let win = guard::foreign_drive_letter(win)?;
        let esp = esp.filter(|e| !e.trim().is_empty()).map(guard::foreign_drive_letter).transpose()?;
        if esp == Some(win) {
            return Err(Error::invalid("Windows と ESP に同じドライブが指定されています"));
        }
        Ok(Self::Offline { win, esp })
    }

    pub fn winrm(computer: &str, credential_xml: Option<PathBuf>) -> Result<Self> {
        guard::ensure_computer_name(computer.trim())?;
        Ok(Self::WinRm {
            computer: computer.trim().to_owned(),
            credential_xml: credential_xml.filter(|p| !p.as_os_str().is_empty()),
        })
    }

    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Offline { .. })
    }

    pub fn label(&self) -> String {
        match self {
            Self::Offline { win, esp: Some(esp) } => format!("オフライン（Windows {win}: / ESP {esp}:）"),
            Self::Offline { win, esp: None } => format!("オフライン（Windows {win}: / ESP 未指定）"),
            Self::Local => "この端末の Windows".into(),
            Self::WinRm { computer, .. } => format!("WinRM（{computer}）"),
        }
    }

    pub fn win_root(&self) -> Option<String> {
        match self {
            Self::Offline { win, .. } => Some(format!("{win}:\\")),
            _ => None,
        }
    }

    /// Where the scripts find the hives and the BCD.
    pub fn params(&self) -> serde_json::Map<String, Value> {
        let value = match self {
            Self::Offline { win, esp } => json!({
                "mode": "offline",
                "win_root": format!("{win}:\\"),
                "sys_hive": format!("{win}:\\Windows\\System32\\config\\SYSTEM"),
                "sam_hive": format!("{win}:\\Windows\\System32\\config\\SAM"),
                "bcd_store": esp.map(|e| format!("{e}:\\EFI\\Microsoft\\Boot\\BCD")),
            }),
            _ => json!({ "mode": "online" }),
        };
        match value {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        }
    }
}

#[derive(Clone)]
pub struct PowerShell {
    runner: Arc<dyn CommandRunner>,
}

#[derive(Deserialize)]
struct Envelope {
    ok: bool,
    text: String,
}

impl PowerShell {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner }
    }

    /// Runs `script` where `target` points: on this PC for offline and local targets.
    pub fn run<T: DeserializeOwned>(&self, target: &WinTarget, script: Script, extra: impl Serialize) -> Result<T> {
        self.run_source(target, script, &script.source(), extra)
    }

    fn run_source<T: DeserializeOwned>(
        &self,
        target: &WinTarget,
        script: Script,
        source: &str,
        extra: impl Serialize,
    ) -> Result<T> {
        let mut params = target.params();
        params.insert("script".into(), script.name().into());
        if let Value::Object(more) = serde_json::to_value(extra)? {
            params.extend(more);
        }
        let dir = tempfile::Builder::new().prefix("woa-toolbox-").tempdir()?;
        let (host, body, json) =
            (dir.path().join(HOST_SCRIPT_NAME), dir.path().join(script.name()), dir.path().join("params.json"));
        std::fs::write(&host, HOST)?;
        std::fs::write(&body, source)?;
        std::fs::write(&json, serde_json::to_vec(&params)?)?;
        let output = self.runner.run(&host_spec(target, script, &host, &body, &json)?)?;
        let text = decode(&output.stdout_text()).map_err(|e| match first_line(output.stderr_text().trim()) {
            "" => e,
            detail => Error::Io(format!("{e}（{}）", crate::logging::redact(detail))),
        })?;
        serde_json::from_str(&text)
            .map_err(|e| Error::invalid(format!("{} の結果を解釈できません: {e}", script.name())))
    }
}

fn host_spec(target: &WinTarget, script: Script, host: &Path, body: &Path, json: &Path) -> Result<CommandSpec> {
    let text = |p: &Path| {
        p.to_str().map(str::to_owned).ok_or_else(|| Error::invalid(format!("パスを扱えません: {}", p.display())))
    };
    let mut args = vec![
        "-NoProfile".to_owned(),
        "-NonInteractive".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-File".into(),
        text(host)?,
        "-BodyFile".into(),
        text(body)?,
        "-ParamFile".into(),
        text(json)?,
    ];
    if let WinTarget::WinRm { computer, credential_xml } = target {
        args.extend(["-ComputerName".into(), computer.clone()]);
        if let Some(xml) = credential_xml {
            args.extend(["-CredentialXml".into(), text(xml)?]);
        }
    }
    let spec = CommandSpec::new("powershell", args);
    Ok(if script == Script::Apply {
        // Killing it half way could leave a hive loaded or a value half written.
        spec.no_timeout().uninterruptible()
    } else {
        spec.timeout(Duration::from_secs(300))
    })
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// Finds the marked result in the output of the host script.
fn decode(stdout: &str) -> Result<String> {
    let data = stdout
        .split_once("<<<WOA:")
        .and_then(|(_, rest)| rest.split_once(":WOA>>>"))
        .map(|(data, _)| data)
        .ok_or_else(|| Error::Io("PowerShell から結果が返ってきませんでした".into()))?;
    let bytes = base64_decode(data).ok_or_else(|| Error::invalid("PowerShell の結果が壊れています"))?;
    let envelope: Envelope = serde_json::from_slice(&bytes)?;
    if envelope.ok { Ok(envelope.text) } else { Err(Error::Io(crate::logging::redact(&envelope.text))) }
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The answer the host script would print. For tests and the simulated phone.
pub fn encode_reply(result: std::result::Result<&Value, &str>) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let envelope = match result {
        Ok(value) => json!({ "ok": true, "text": value.to_string() }),
        Err(message) => json!({ "ok": false, "text": message }),
    };
    let mut out = b"<<<WOA:".to_vec();
    for chunk in envelope.to_string().as_bytes().chunks(3) {
        let word = chunk.iter().fold(0u32, |a, b| a << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() { TABLE[(word >> (18 - 6 * i)) as usize & 63] } else { b'=' });
        }
    }
    out.extend_from_slice(b":WOA>>>\r\n");
    out
}

/// Reads the parameters of a host script command. For tests and the simulated phone.
pub fn params_of(spec: &CommandSpec) -> Option<Value> {
    let at = spec.args.iter().position(|a| a == "-ParamFile")?;
    serde_json::from_slice(&std::fs::read(spec.args.get(at + 1)?).ok()?).ok()
}

/// A drive of this PC that may belong to the phone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Volume {
    pub letter: char,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub file_system: Option<String>,
    pub size: u64,
    /// On the USB disk that the recovery gadget shows.
    pub gadget: bool,
    pub windows: bool,
    pub esp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct GadgetDisk {
    pub disk: String,
    pub win: String,
    pub esp: String,
    pub letters: [Option<char>; 2],
    pub free: Vec<char>,
}
impl GadgetDisk {
    pub fn matches(&self, pair: &crate::gpt::GptPair) -> bool {
        let table = &pair.primary;
        pair.consistent()
            && self.disk == table.header.disk_guid
            && self.win != self.esp
            && [("win", &self.win), ("esp", &self.esp)]
                .iter()
                .all(|(name, id)| table.partition(name).is_some_and(|p| p.unique_guid == **id))
    }
    pub(crate) fn change(&self, shell: &PowerShell, desired: [Option<char>; 2]) -> Result<()> {
        let _: bool = shell.run(&WinTarget::Local, Script::Volumes, json!({"expected":self,"desired":desired}))?;
        Ok(())
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Volumes {
    #[serde(default)]
    pub gadget: Option<GadgetDisk>,
    pub gadget_disks: u32,
    #[serde(default)]
    pub offline_gadget_disks: u32,
    #[serde(default)]
    pub offline_gadget_disk: Option<u32>,
    pub esp_without_letter: u32,
    pub volumes: Vec<Volume>,
}

impl Volumes {
    pub fn read(shell: &PowerShell) -> Result<Self> {
        shell.run(&WinTarget::Local, Script::Volumes, json!({}))
    }

    pub(crate) fn bring_online(shell: &PowerShell, disk_number: u32) -> Result<()> {
        let _: bool = shell.run(&WinTarget::Local, Script::Volumes, json!({ "online_disk": disk_number }))?;
        Ok(())
    }

    /// The Windows and ESP drives of the phone, only when there is exactly one candidate each.
    pub fn suggestion(&self) -> (Option<char>, Option<char>) {
        if self.gadget_disks != 1 {
            return (None, None);
        }
        if let Some(d) = &self.gadget {
            return (d.letters[0], d.letters[1]);
        }
        let only = |wanted: fn(&Volume) -> bool| {
            let mut hits = self.volumes.iter().filter(|v| v.gadget && wanted(v));
            hits.next().filter(|_| hits.next().is_none()).map(|v| v.letter)
        };
        (only(|v| v.windows), only(|v| v.esp))
    }
}

/// The process has administrator rights. Always true where that question makes no sense.
pub fn is_elevated(runner: &dyn CommandRunner) -> bool {
    if !cfg!(windows) {
        return true;
    }
    const HIGH_INTEGRITY: [&str; 2] = ["S-1-16-12288", "S-1-16-16384"];
    runner
        .run(&CommandSpec::new("whoami", ["/groups"]))
        .is_ok_and(|o| HIGH_INTEGRITY.iter().any(|sid| o.stdout_text().contains(sid)))
}

/// Starts this program again with administrator rights. Fails when the user declines.
pub fn restart_elevated(shell: &PowerShell) -> Result<()> {
    let exe = std::env::current_exe()?;
    let _: Value = shell.run(&WinTarget::Local, Script::Elevate, json!({ "exe": exe.display().to_string() }))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{CommandOutput, MockRunner};

    fn mock(reply: Vec<u8>) -> PowerShell {
        PowerShell::new(Arc::new(MockRunner::new().on("powershell", CommandOutput::ok(reply))))
    }

    #[test]
    fn replies_round_trip_with_japanese_text() {
        for value in [json!({"a": "漢字かな"}), json!([1, 2]), json!("x"), json!({"b": "日本"})] {
            let got: Value = mock(encode_reply(Ok(&value))).run(&WinTarget::Local, Script::Volumes, json!({})).unwrap();
            assert_eq!(got, value);
        }
        let failed = mock(encode_reply(Err("Access denied")))
            .run::<Value>(&WinTarget::Local, Script::Volumes, json!({}))
            .unwrap_err();
        assert_eq!(failed.to_string(), "Access denied");
        assert!(mock(b"garbage".to_vec()).run::<Value>(&WinTarget::Local, Script::Volumes, json!({})).is_err());
    }

    #[test]
    fn parameters_travel_as_a_file_and_the_credential_path_stays_out_of_previews() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let runner = MockRunner::new().on_fn(move |spec| {
            sink.lock().unwrap().push((params_of(spec), spec.args.clone(), spec.preview()));
            Some(CommandOutput::ok(encode_reply(Ok(&json!({})))))
        });
        let target = WinTarget::winrm("192.0.2.7", Some("C:\\secret\\cred.xml".into())).unwrap();
        let _: Value =
            PowerShell::new(Arc::new(runner)).run(&target, Script::Collect, json!({"devices": ["A;B"]})).unwrap();
        let (params, args, preview) = seen.lock().unwrap()[0].clone();
        let params = params.unwrap();
        assert_eq!(params["devices"][0], "A;B");
        assert_eq!((&params["script"], &params["mode"]), (&json!("collect.ps1"), &json!("online")));
        assert!(!args.iter().any(|a| a.contains("A;B")), "values never reach the command line");
        assert!(args.contains(&"C:\\secret\\cred.xml".to_owned()));
        assert!(!preview.contains("secret"), "{preview}");
    }

    #[test]
    fn offline_targets_never_point_at_this_pc() {
        let own = guard::host_system_drive().to_string();
        assert!(matches!(WinTarget::offline(&own, None), Err(Error::Blocked(_))));
        assert!(matches!(WinTarget::offline("R:", Some(&own)), Err(Error::Blocked(_))));
        assert!(WinTarget::offline("R:", Some("R:")).is_err());
        let params = WinTarget::offline("r:\\", None).unwrap().params();
        assert_eq!(params["sys_hive"], "R:\\Windows\\System32\\config\\SYSTEM");
        assert!(params["bcd_store"].is_null(), "no ESP means no BCD access at all");
        let params = WinTarget::offline("R", Some("Y")).unwrap().params();
        assert_eq!(params["bcd_store"], "Y:\\EFI\\Microsoft\\Boot\\BCD");
    }

    #[test]
    fn computer_names_are_checked() {
        for bad in ["", "-x", "a b", "a;b", "$(x)"] {
            assert!(WinTarget::winrm(bad, None).is_err(), "{bad}");
        }
        assert!(WinTarget::winrm(" phone.local ", None).is_ok());
    }

    #[test]
    fn volume_suggestion_needs_one_clear_candidate() {
        let volume = |letter, gadget, windows, esp| Volume {
            letter,
            label: None,
            file_system: None,
            size: 1,
            gadget,
            windows,
            esp,
        };
        let mut list = Volumes {
            gadget_disks: 1,
            gadget: None,
            offline_gadget_disks: 0,
            offline_gadget_disk: None,
            esp_without_letter: 0,
            volumes: vec![
                volume('R', true, true, false),
                volume('Y', true, false, true),
                volume('D', false, true, false),
            ],
        };
        assert_eq!(list.suggestion(), (Some('R'), Some('Y')));
        list.volumes.push(volume('S', true, true, false));
        assert_eq!(list.suggestion(), (None, Some('Y')));
    }

    #[test]
    fn volumes_json_defaults_and_offline_fields() {
        let legacy: Volumes = serde_json::from_value(json!({
            "gadget": null,
            "gadget_disks": 0,
            "esp_without_letter": 0,
            "volumes": [],
        }))
        .unwrap();
        assert_eq!((legacy.offline_gadget_disks, legacy.offline_gadget_disk), (0, None));
        assert_eq!(legacy.suggestion(), (None, None));

        let offline: Volumes = serde_json::from_value(json!({
            "gadget": null,
            "gadget_disks": 0,
            "offline_gadget_disks": 1,
            "offline_gadget_disk": 3,
            "esp_without_letter": 0,
            "volumes": [],
        }))
        .unwrap();
        assert_eq!((offline.offline_gadget_disks, offline.offline_gadget_disk), (1, Some(3)));
        assert_eq!(offline.suggestion(), (None, None));
    }

    #[test]
    fn scripts_are_ascii_and_never_recreate_keys() {
        for script in Script::ALL {
            let source = script.source();
            assert!(source.is_ascii(), "{}", script.name());
            assert!(source.starts_with("param("), "{}", script.name());
            for line in source.lines().filter(|l| !l.trim_start().starts_with('#')) {
                assert!(!line.contains("New-Item"), "{}: {line}", script.name());
                assert!(!line.contains("Invoke-Expression"), "{}: {line}", script.name());
            }
        }
        assert!(HOST.is_ascii());
    }

    #[test]
    fn only_the_apply_script_writes() {
        for script in Script::ALL.into_iter().filter(|s| *s != Script::Apply) {
            let source = script.source();
            for verb in
                ["SetValue", "CreateSubKey", "DeleteValue", "WriteAllText", "'import'", "'/set'", "'/deletevalue'"]
            {
                assert!(!source.contains(verb), "{} contains {verb}", script.name());
            }
        }
    }

    /// Runs the host script for real with a script that only lists drives.
    #[cfg(windows)]
    #[test]
    fn host_script_runs_for_real() {
        let log = Arc::new(crate::logging::AuditLog::new());
        let shell = PowerShell::new(Arc::new(crate::runner::RealRunner::new(log.clone())));
        let volumes = Volumes::read(&shell).unwrap();
        assert!(volumes.volumes.iter().all(|v| v.letter != guard::host_system_drive()));
        assert!(log.entries().iter().all(|e| !e.text.contains("<<<WOA:")), "encoded results are not logged");
    }

    /// Every script must parse. Nothing is executed.
    #[cfg(windows)]
    #[test]
    fn scripts_parse_in_windows_powershell() {
        let dir = tempfile::tempdir().unwrap();
        for script in Script::ALL {
            std::fs::write(dir.path().join(script.name()), script.source()).unwrap();
        }
        std::fs::write(dir.path().join(HOST_SCRIPT_NAME), HOST).unwrap();
        let check = "$bad = 0; Get-ChildItem -LiteralPath $env:WOA_DIR -Filter *.ps1 | ForEach-Object { $e = $null; \
                     $null = [Management.Automation.Language.Parser]::ParseFile($_.FullName, [ref]$null, [ref]$e); \
                     if ($e) { $bad++; Write-Output ($_.Name + ': ' + $e[0].Message) } }; exit $bad";
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", check])
            .env("WOA_DIR", dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    }
}

/// Runs the scripts in the real Windows PowerShell on a real registry, below a throw-away key.
#[cfg(all(test, windows))]
#[path = "script_tests.rs"]
mod script_tests;
