use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;
use crate::doctor::{self, Applied, ConfigBackup, Snapshot, Status, SystemOp};
use crate::epinephrine::{self, Change};
use crate::logging::AuditLog;
use crate::runner::RealRunner;

/// Replaces what needs administrator rights or would touch this PC: the root of the registry, mounting of
/// hives, and bcdedit. Everything else in the scripts runs as it is.
const HARNESS: &str = r#"
$TestRoot = $P.test_root
$Hklm = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($TestRoot)
function Mount-Hive([string]$Name, [string]$File) { if (-not (Test-Path -LiteralPath $File)) { throw "no hive $File" } }
function Dismount-Hive([string]$Name) { }
function New-HiveCopy([string[]]$Files) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ('woa_hive_' + [guid]::NewGuid().ToString('N'))
    $null = [IO.Directory]::CreateDirectory($dir)
    foreach ($file in $Files) { [IO.File]::Copy($file, (Join-Path $dir ([IO.Path]::GetFileName($file)))) }
    $dir
}
$RealTool = ${function:Invoke-Tool}
function Invoke-Tool([string]$Exe, [string[]]$Arguments) {
    if ($Exe -eq 'icacls.exe') { return & $RealTool $Exe $Arguments }
    if ($Exe -eq 'reg.exe' -and $Arguments[0] -eq 'export') {
        $r = & $RealTool $Exe @('export', ($Arguments[1] -replace '^HKLM', "HKCU\$TestRoot"), $Arguments[2], '/y')
        $text = [IO.File]::ReadAllText($Arguments[2]).Replace("HKEY_CURRENT_USER\$TestRoot", 'HKEY_LOCAL_MACHINE')
        [IO.File]::WriteAllText($Arguments[2], $text, [Text.Encoding]::Unicode)
        return $r
    }
    if ($Exe -eq 'reg.exe' -and $Arguments[0] -eq 'import') {
        $text = [IO.File]::ReadAllText($Arguments[1]).Replace('HKEY_LOCAL_MACHINE', "HKEY_CURRENT_USER\$TestRoot")
        [IO.File]::WriteAllText($Arguments[1], $text, [Text.Encoding]::Unicode)
        return & $RealTool $Exe $Arguments
    }
    if ($Exe -eq 'bcdedit.exe' -and $Arguments[0] -eq '/store') {
        $store = $Arguments[1]
        $lines = @([IO.File]::ReadAllLines($store))
        switch ($Arguments[2]) {
            '/enum' { return [pscustomobject]@{ Code = 0; Text = $lines -join "`n" } }
            '/set' {
                $value = if ($Arguments[5] -eq 'on') { 'Yes' } elseif ($Arguments[5] -eq 'off') { 'No' } else { $Arguments[5] }
                $lines = @($lines | Where-Object { $_ -notmatch "^$($Arguments[4])\s" }) + "$($Arguments[4])    $value"
            }
            '/deletevalue' { $lines = @($lines | Where-Object { $_ -notmatch "^$($Arguments[4])\s" }) }
        }
        [IO.File]::WriteAllLines($store, [string[]]$lines)
        return [pscustomobject]@{ Code = 0; Text = '' }
    }
    throw "The test does not allow: $Exe $Arguments"
}
"#;

/// A phone after a reinstall: some values are wrong, and some keys hold values that must survive a repair.
const SETUP: &str = r#"
function Add([string]$Path, [hashtable]$Values = @{}) {
    $key = $Hklm.CreateSubKey($Path)
    foreach ($n in $Values.Keys) {
        $v = $Values[$n]
        $kind = if ($v -is [int]) { 'DWord' } elseif ($v -is [byte[]]) { 'Binary' } elseif ($v -is [string[]]) { 'MultiString' } else { 'String' }
        $key.SetValue($n, $v, $kind)
    }
    $key.Dispose()
}
Add 'WOA_TB_SYS\Select' @{ Default = 1; Current = 2 }
foreach ($cs in 'WOA_TB_SYS\ControlSet001', 'SYSTEM\CurrentControlSet') {
    $acpi = "$cs\Enum\ACPI"
    Add "$acpi\QCOM0A1E\2&daba3ff&0" @{ DeviceDesc = 'no flags at all' }
    foreach ($id in 'QCOM0A1C', 'QCOM0AB0') { Add "$acpi\$id\2&daba3ff&0" @{ ConfigFlags = 1; DeviceDesc = 'x' } }
    Add "$acpi\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118\0" @{ ConfigFlags = 0x40; DeviceDesc = 'gpu' }
    Add "$cs\Control\OSExtensionDatabase\VEN_QCOM&DEV_100B" @{ ImagePath = 'HalExtQCWdogTimer7325.dll' }
    Add "$cs\Services\qci2c" @{ Start = 0; ImagePath = 'system32\drivers\qci2c.sys' }
    Add "$cs\Services\qci2c\Parameters" @{ Keep = 7 }
    Add "$cs\Services\cnghwassist" @{ Start = 4 }
    Add "$cs\Services\QcTrEE" @{ Start = 3 }
    Add "$cs\Services\QcTrEE\Parameters" @{ FSListener = 1; QseeLogBuffer = 0; SmbSizeInMB = 20 }
    Add "$cs\Services\QcTrEE\Parameters\SecureServices\{16a1ab50-7413-4875-893d-2e5aa0b79888}" @{ Enabled = 1; Keep = 1 }
    Add "$cs\Services\QcTrEE\Parameters\SecureServices\{AE865C08-4A07-404D-BE51-D9A0465E23E5}" @{ Enabled = 0 }
    Add "$cs\Services\QcTrEE\Parameters\SecureServices\{00000000-0000-0000-0000-00000000000A}" @{ Enabled = 1 }
    Add "$cs\Services\EpiSensorRpc" @{ Start = 3 }
    foreach ($s in 'IMEM', 'PGCM', 'PilConfig', 'SubsystemLoad\WPSS') { Add "$acpi\QCOM06E0\2&daba3ff&0\Device Parameters\$s" @{ Value = 1 } }
    foreach ($s in 'Desktop\0', 'Mappings', 'PDInfo') { Add "$acpi\QCOM0AE2\2&daba3ff&0\Device Parameters\$s" }
    $net = "$cs\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}"
    Add "$net\0001" @{ DriverDesc = 'Microsoft Kernel Debug Network Adapter' }
    Add "$net\0010" @{ DriverDesc = 'Qualcomm WCN6750 Wi-Fi 6E WiFiCx Network Adapter'; fwVersion = '00512'; GlobalDebugLogOutput = 1 }
    Add "$net\Properties"
    Add "$cs\Control\Class\{4d36e967-e325-11ce-bfc1-08002be10318}" @{ LowerFilters = [string[]]@('EpiUfsGuard') }
    Add "$cs\Control\Power" @{ HibernateEnabled = 0 }
    Add "$cs\Services\Epinephrine" @{ EpiWddmMode = 0; EpiWddmBootStrikes = 2 }
    $gpu = "$cs\Enum\ACPI\VEN_AKAT&DEV_0001&SUBSYS_IDP07325&REV_0118\0"
    Add $gpu @{ Driver = '{4d36e968-e325-11ce-bfc1-08002be10318}\0001' }
    Add "$gpu\Device Parameters" @{ EpiGpuAuto = 0 }
    Add "$cs\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0001" @{ DriverVersion = '20.0.0.181'; InfPath = 'oem42.inf'; DriverDesc = 'Epinephrine' }
}
Add 'WOA_TB_SYS\Setup' @{ SystemSetupInProgress = 0 }
Add 'WOA_TB_SYS\Setup\Status\SysprepStatus' @{ GeneralizationState = 6; CleanupState = 1 }
Add 'WOA_TB_SYS\Setup\Status\ChildCompletion' @{ 'setup.exe' = 3 }
$f = New-Object byte[] 80
foreach ($i in 0..79) { if ($i -lt 0x18 -or $i -gt 0x1F) { $f[$i] = $i + 1 } }
Add 'WOA_TB_SAM\SAM\Domains\Account\Users\000001F4' @{ F = $f }
Add 'WOA_TB_SAM\SAM\Domains\Account\Users\000003E9' @{ F = $f }
Add 'WOA_TB_SAM\SAM\Domains\Account\Users\Names'
'{}'
"#;

struct Lab {
    shell: PowerShell,
    root: String,
    dir: tempfile::TempDir,
    target: WinTarget,
}

impl Lab {
    fn new(name: &str, target: WinTarget) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let lab = Self {
            shell: PowerShell::new(Arc::new(RealRunner::new(Arc::new(AuditLog::new())))),
            root: format!("Software\\WoaToolboxTest-{}-{name}", std::process::id()),
            dir,
            target,
        };
        for (path, text) in [
            ("Windows\\System32\\config\\SYSTEM", "system hive"),
            ("Windows\\System32\\config\\SAM", "sam hive"),
            ("Windows\\System32\\epiumd_vk.dll", "dll"),
            ("Windows\\System32\\vulkan_freedreno.dll", "dll"),
            ("ProgramData\\Epinephrine\\umd.cfg", "[umd]\r\nVersions=4\r\nVkApps=*\r\n"),
            (
                "ProgramData\\Epinephrine\\umd_vk.log",
                "12:00:00.000 1 dwm.exe [vk] first\r\n12:00:01.000 1 dwm.exe [vk] last\r\n",
            ),
            ("BCD", "testsigning             No\r\nnumproc                 4\r\nflightsigning           Yes\r\n"),
        ] {
            let path = lab.dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let _: Value = lab.run(Script::Collect, Some(SETUP), json!({}));
        lab
    }

    fn path(&self, rest: &str) -> PathBuf {
        self.dir.path().join(rest)
    }

    /// Runs a script with the harness between the common part and its body, or another body.
    fn run<T: DeserializeOwned>(&self, script: Script, body: Option<&str>, params: Value) -> T {
        let source = script.source();
        let body = body.unwrap_or_else(|| source.strip_prefix(COMMON).unwrap());
        let mut params = params;
        params["test_root"] = self.root.as_str().into();
        if self.target.is_offline() {
            params["win_root"] = format!("{}\\", self.dir.path().display()).into();
            params["sys_hive"] = self.path("Windows\\System32\\config\\SYSTEM").display().to_string().into();
            params["sam_hive"] = self.path("Windows\\System32\\config\\SAM").display().to_string().into();
            params["bcd_store"] = self.path("BCD").display().to_string().into();
        }
        self.shell
            .run_source(&self.target, script, &format!("{COMMON}\n{HARNESS}\n{body}"), params)
            .unwrap_or_else(|e| panic!("{}: {e}", script.name()))
    }

    fn collect(&self) -> Snapshot {
        self.run(Script::Collect, None, doctor::collect_params())
    }

    fn apply(&self, control_set: &str, ops: &[SystemOp]) -> Applied {
        self.run(Script::Apply, None, doctor::apply_params(control_set, ops).unwrap())
    }

    /// Reads one value below the test key, as text.
    fn value(&self, path: &str, name: &str) -> String {
        let body =
            "$v = Get-Raw $P.path $P.name; if ($v -is [byte[]]) { $v = ConvertTo-Hex $v }; ConvertTo-Json ([string]$v)";
        self.run(Script::Collect, Some(body), json!({ "path": path, "name": name }))
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        // The key was made by this test and has a unique name.
        let _ = std::process::Command::new("reg").args(["delete", &format!("HKCU\\{}", self.root), "/f"]).output();
    }
}

#[test]
fn offline_diagnosis_repair_and_second_diagnosis() {
    let lab = Lab::new("offline", WinTarget::Offline { win: 'R', esp: Some('Y') });
    let facts = lab.collect();
    assert!(facts.offline && facts.spacewar);
    assert_eq!(facts.control_set, "ControlSet001", "the default set, not the current one");
    let report = doctor::evaluate(&facts, &lab.target);
    let status = |id: &str| report.check(id).unwrap().status;
    for id in [
        "bcd_testsigning",
        "bcd_toxic",
        "disable_QCOM0A36",
        "disable_QCOM0A1E",
        "wdog_ext_guard",
        "service_qci2c",
        "qctree_parameters",
        "wifi_wpss",
        "wifi_ssdd",
        "wlan_fw_version",
        "sleep_study",
        "sam_pwd_last_set",
        "sysprep_state",
    ] {
        assert_eq!(status(id), Status::Fail, "{id}: {}", report.check(id).unwrap().detail);
    }
    for id in [
        "bcd_nointegritychecks",
        "bcd_numproc",
        "disable_QCOM0A1B",
        "sensor_rpc_auto_attach",
        "wlan_debug_log",
        "bitlocker_prevent_enc",
        "hiberboot_disabled",
        "ufs_disable_delete_notify",
    ] {
        assert_eq!(status(id), Status::Warn, "{id}: {}", report.check(id).unwrap().detail);
    }
    for id in [
        "bcd_debug",
        "disable_QCOM0A1C",
        "disable_QCOM0AB0",
        "service_cnghwassist",
        "service_QcTrEE",
        "wifi_pilc",
        "ufs_guard",
        "hibernate_disabled",
        "oobe_completion",
    ] {
        assert_eq!(status(id), Status::Pass, "{id}: {}", report.check(id).unwrap().detail);
    }

    // The missing Wi-Fi keys come back from a configuration backup.
    let reg = |key: &str| {
        format!(
            "Windows Registry Editor Version 5.00\r\n\r\n\
             [HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Enum\\ACPI\\{key}]\r\n\"Restored\"=dword:00000005\r\n"
        )
    };
    let config = ConfigBackup {
        dir: PathBuf::new(),
        files: [
            ("wpss_qcom0ae2.reg".to_owned(), reg("QCOM0AE2\\2&daba3ff&0\\Device Parameters\\Resources")),
            ("ssdd_qcom0a20.reg".to_owned(), reg("QCOM0A20\\2&daba3ff&0\\Device Parameters\\PDInfo")),
        ]
        .into(),
    };
    // ADSP (QCOM0A1B) is opt-in so modern DSDT v35+ users are not forced to disable it; select it explicitly
    // here to also exercise creating a missing device key.
    assert!(!report.recommended().iter().any(|id| id == "disable_QCOM0A1B"));
    let mut selected = report.recommended();
    selected.push("disable_QCOM0A1B".into());
    let ops = doctor::repair_ops(&facts, &report, &selected, Some(&config)).unwrap();
    let applied = lab.apply(&facts.control_set, &ops);
    assert_eq!(applied.error, "");
    assert_eq!(applied.done.iter().filter(|l| l.starts_with("backup: ")).count(), 3, "SYSTEM, SAM and BCD");
    assert_eq!(applied.done.len(), ops.len() + 3);

    let after = doctor::evaluate(&lab.collect(), &lab.target);
    let left: Vec<_> = after
        .checks
        .iter()
        .filter(|c| matches!(c.status, Status::Warn | Status::Fail))
        .map(|c| format!("{}: {}", c.id, c.detail))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A repair must never lose other values: `New-Item -Force` in the old kit deleted whole keys.
    let cs = "WOA_TB_SYS\\ControlSet001";
    for (path, name, wanted) in [
        ("Services\\qci2c", "ImagePath", "system32\\drivers\\qci2c.sys"),
        ("Services\\qci2c\\Parameters", "Keep", "7"),
        ("Services\\QcTrEE\\Parameters", "SmbSizeInMB", "20"),
        ("Services\\QcTrEE\\Parameters", "RegisterShmBridge", "1"),
        ("Services\\QcTrEE\\Parameters\\SecureServices\\{16A1AB50-7413-4875-893D-2E5AA0B79888}", "Keep", "1"),
        ("Services\\EpiSensorRpc\\Parameters", "AutoAttach", "1"),
        ("Control\\BitLocker", "PreventDeviceEncryption", "1"),
        ("Control\\Session Manager\\Power", "HiberbootEnabled", "0"),
        ("Control\\FileSystem", "DisableDeleteNotify", "1"),
        ("Control\\Class\\{4d36e972-e325-11ce-bfc1-08002be10318}\\0010", "fwVersion", "00228"),
        ("Enum\\ACPI\\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118\\0", "DeviceDesc", "gpu"),
        ("Enum\\ACPI\\VEN_QCOM&DEV_0A36&SUBSYS_IDP07325&REV_0118\\0", "ConfigFlags", "65"),
        ("Enum\\ACPI\\QCOM0AE2\\2&daba3ff&0\\Device Parameters\\Resources", "Restored", "5"),
        ("Control\\Power", "HibernateEnabled", "0"),
    ] {
        assert_eq!(lab.value(&format!("{cs}\\{path}"), name), wanted, "{path}\\{name}");
    }
    // Only the eight time bytes of the normal account changed.
    let f = |rid: &str| lab.value(&format!("WOA_TB_SAM\\SAM\\Domains\\Account\\Users\\{rid}"), "F");
    let (builtin, account) = (f("000001F4"), f("000003E9"));
    assert_eq!((&builtin[..48], &builtin[64..]), (&account[..48], &account[64..]));
    assert_eq!(&builtin[48..64], "0000000000000000");
    assert_ne!(&account[48..64], "0000000000000000");
    let saved = std::fs::read_dir(lab.path("Windows\\System32\\config")).unwrap().flatten().count();
    assert_eq!(saved, 4, "two hives and their copies");
}

#[test]
fn absent_qci2c_passes_and_repair_does_not_create_service_key() {
    let lab = Lab::new("qci2c_absent", WinTarget::Offline { win: 'R', esp: Some('Y') });
    let _: Value = lab.run(
        Script::Collect,
        Some("$Hklm.DeleteSubKeyTree('WOA_TB_SYS\\ControlSet001\\Services\\qci2c', $false); '{}'"),
        json!({}),
    );

    let facts = lab.collect();
    assert_eq!(facts.services.get("qci2c"), Some(&None));
    let report = doctor::evaluate(&facts, &lab.target);
    let qci2c = report.check("service_qci2c").unwrap();
    assert_eq!(qci2c.status, Status::Pass, "{}", qci2c.detail);
    assert!(qci2c.detail.contains("OSS QUPv3"), "{}", qci2c.detail);
    assert!(qci2c.repair.is_none());
    assert!(!report.recommended().iter().any(|id| id == "service_qci2c"));

    // Repairing other items must not create Services\qci2c.
    let ops = doctor::repair_ops(&facts, &report, &["sleep_study".into()], None).unwrap();
    let applied = lab.apply(&facts.control_set, &ops);
    assert_eq!(applied.error, "");
    let exists: bool = lab.run(
        Script::Collect,
        Some("ConvertTo-Json ([bool](Test-Key 'WOA_TB_SYS\\ControlSet001\\Services\\qci2c'))"),
        json!({}),
    );
    assert!(!exists, "repair must not create Services\\qci2c");

    // Re-adding qci2c with Start=3 must fail and repair cleanly to Start=4.
    let _: Value = lab.run(
        Script::Collect,
        Some(
            "$k = $Hklm.CreateSubKey('WOA_TB_SYS\\ControlSet001\\Services\\qci2c'); \
             $k.SetValue('Start', 3, 'DWord'); $k.Dispose(); '{}'",
        ),
        json!({}),
    );
    let facts = lab.collect();
    assert_eq!(facts.services.get("qci2c"), Some(&Some(3)));
    let report = doctor::evaluate(&facts, &lab.target);
    assert_eq!(report.check("service_qci2c").unwrap().status, Status::Fail);
    let ops = doctor::repair_ops(&facts, &report, &["service_qci2c".into()], None).unwrap();
    assert_eq!(lab.apply(&facts.control_set, &ops).error, "");
    assert_eq!(lab.value("WOA_TB_SYS\\ControlSet001\\Services\\qci2c", "Start"), "4");
    assert_eq!(doctor::evaluate(&lab.collect(), &lab.target).check("service_qci2c").unwrap().status, Status::Pass);
}

#[test]
fn online_collect_script_reads_adsp_qup_and_fingerprint() {
    let lab = Lab::new("online_oss", WinTarget::Local);
    let _: Value = lab.run(
        Script::Collect,
        Some(
            "$k = $Hklm.CreateSubKey('SYSTEM\\CurrentControlSet\\Enum\\ACPI\\QCOM0A1B\\2&daba3ff&0'); \
             $k.SetValue('ConfigFlags', 0, 'DWord'); $k.Dispose(); \
             $k2 = $Hklm.CreateSubKey('SYSTEM\\CurrentControlSet\\Enum\\ACPI\\QCOM0AB0\\2&daba3ff&0'); \
             $k2.SetValue('ConfigFlags', 0, 'DWord'); $k2.Dispose(); '{}'",
        ),
        json!({}),
    );
    let mock = r#"
function Get-CimInstance($ClassName) { [pscustomobject]@{ NumberOfLogicalProcessors = 8 } }
function Get-PnpDevice {
    @(
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A1B\2&daba3ff&0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'Qualcomm(R) Audio DSP Subsystem Device'; Service = 'qcadsp' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0AB0\2&daba3ff&0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiCdsp Compute DSP Device'; Service = 'EpiCdsp' }
        [pscustomobject]@{ InstanceId = 'ACPI\VEN_AKAT&DEV_0001\0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'Akatsuki Epinephrine'; Service = 'Epinephrine' }
        [pscustomobject]@{ InstanceId = 'ACPI\FTSX3680\0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'FT3680 Touch'; Service = 'FT3680Touch' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A6B\0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'Bluetooth UART'; Service = 'EpiUart' }
        [pscustomobject]@{ InstanceId = 'WPSS\VEN_QCOM&DEV_0A28\0'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'WCN6750'; Service = 'qcwlan' }
        [pscustomobject]@{ InstanceId = 'ROOT\EPIAUDIO\0000'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiAudio'; Service = 'EpiAudio' }
        [pscustomobject]@{ InstanceId = 'ROOT\EPINPU\0000'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiNpu'; Service = 'EpiNpu' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\1'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiI2c'; Service = 'EpiI2c' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\2'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiI2cSpb 2'; Service = 'EpiI2cSpb' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\A'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiI2cSpb A'; Service = 'EpiI2cSpb' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\4'; Status = 'Error'; Problem = 'CM_PROB_DISABLED'; FriendlyName = 'EpiI2cSpb 4'; Service = 'EpiI2cSpb' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\9'; Status = 'Error'; Problem = 'CM_PROB_DISABLED'; FriendlyName = 'EpiI2cSpb 9'; Service = 'EpiI2cSpb' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\B'; Status = 'Error'; Problem = 'CM_PROB_DISABLED'; FriendlyName = 'EpiI2cSpb B'; Service = 'EpiI2cSpb' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\5'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiGpi'; Service = 'EpiGpi' }
        [pscustomobject]@{ InstanceId = 'ACPI\QCOM0A10\6'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'EpiSpi'; Service = 'EpiSpi' }
        [pscustomobject]@{ InstanceId = 'ROOT\BIOMETRIC\0000'; Status = 'OK'; Problem = 'CM_PROB_NONE'; FriendlyName = 'Spacewar Fingerprint'; Service = 'SpacewarFpWbdi' }
    )
}
function Get-PnpDeviceProperty($InstanceId, $KeyName) {
    $ver = switch -Wildcard ($InstanceId) {
        'ACPI\VEN_AKAT*' { '20.0.0.181' }
        'ACPI\QCOM0A10\1' { '1.0.0.7' }
        'ACPI\QCOM0A10\2' { '1.0.0.5' }
        'ACPI\QCOM0A6B\*' { '1.0.0.9' }
        'ACPI\QCOM0A10\5' { '1.0.0.5' }
        'ACPI\QCOM0A10\6' { '1.0.0.6' }
        'ROOT\BIOMETRIC\0000' { '1.0.0.3' }
        default { '1.0.0.0' }
    }
    [pscustomobject]@{ Data = $ver }
}
function Get-Service($Name) {
    if ($Name -in 'WbioSrvc', 'SpacewarFodOverlay') { [pscustomobject]@{ Status = 'Running' } }
}
function Test-Path($Path) { $Path -like '*SpacewarEngineAdapter.dll' }
"#;
    let body = format!("{mock}\n{}", Script::Collect.source().strip_prefix(COMMON).unwrap());
    let facts: Snapshot = lab.run(Script::Collect, Some(&body), doctor::collect_params());
    let online = facts.online.as_ref().expect("online facts");
    assert_eq!(online.adsp.as_ref().unwrap().status.as_deref(), Some("OK"));
    let spb = online.qup.iter().find(|q| q.service == "EpiI2cSpb").unwrap();
    assert_eq!((spb.ok_count, spb.disabled_count, spb.fault_count), (2, 3, 0));
    assert_eq!(spb.version.as_deref(), Some("1.0.0.5"));
    let fp = online.fingerprint.as_ref().unwrap();
    assert!(fp.present && fp.engine_adapter);
    assert_eq!(fp.version.as_deref(), Some("1.0.0.3"));
    assert_eq!((fp.wbio_srvc.as_deref(), fp.fod_overlay.as_deref()), (Some("Running"), Some("Running")));

    let report = doctor::evaluate(&facts, &WinTarget::Local);
    assert_eq!(report.check("disable_QCOM0A1B").unwrap().status, Status::Pass);
    assert_eq!(report.check("disable_QCOM0AB0").unwrap().status, Status::Pass);
    assert_eq!(report.check("tscp").unwrap().status, Status::Skip);
    assert_eq!(report.check("qup_oss").unwrap().status, Status::Pass);
    assert_eq!(report.check("fingerprint").unwrap().status, Status::Pass);
    assert_eq!(report.check("oss_audio").unwrap().status, Status::Pass);
    assert_eq!(report.check("oss_cdsp").unwrap().status, Status::Pass);
    assert_eq!(report.check("oss_npu").unwrap().status, Status::Pass);
    assert_eq!(report.check("oss_mbb").unwrap().status, Status::Warn);
}

#[test]
fn configuration_export_is_portable() {
    let lab = Lab::new("export", WinTarget::Offline { win: 'R', esp: Some('Y') });
    let exported: Value = lab.run(Script::ConfigBackup, None, doctor::backup_params());
    let files = exported["files"].as_object().unwrap();
    let mut names: Vec<_> = files.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["bcd_enum.txt", "pilc_qcom06e0.reg", "qctree_params.reg", "wlan_net_class.reg", "wpss_qcom0ae2.reg"]
    );
    assert_eq!(exported["skipped"], json!(["ssdd_qcom0a20.reg"]));
    let wlan = files["wlan_net_class.reg"].as_str().unwrap();
    assert!(wlan.contains("[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e972-e325-11ce-bfc1-08002be10318}\\0010]"), "{wlan}");
    // What was exported can be restored: every key passes the check.
    let config = ConfigBackup {
        dir: PathBuf::new(),
        files: files
            .iter()
            .filter(|(n, _)| n.ends_with(".reg"))
            .map(|(n, t)| (n.clone(), t.as_str().unwrap().to_owned()))
            .collect(),
    };
    let ops = config.restore_ops(&lab.collect()).unwrap();
    assert_eq!(ops.len(), 3);
    assert_eq!(lab.apply("ControlSet001", &ops).error, "");
}

#[test]
fn driver_state_and_changes() {
    let lab = Lab::new("driver", WinTarget::Offline { win: 'R', esp: Some('Y') });
    let read = || -> epinephrine::Facts { lab.run(Script::Epinephrine, None, epinephrine::collect_params()) };
    let mut facts = read();
    let state = epinephrine::evaluate(&facts, &lab.target);
    assert_eq!((state.driver.status, state.strikes), (Status::Pass, 2));
    assert_eq!(state.configured_mode, Some(epinephrine::WddmMode::DisplayOnly));
    assert!(state.firmware.iter().all(|i| i.status == Status::Fail), "no firmware yet");
    assert_eq!(epinephrine::tail(facts.umd_vk_log.as_deref().unwrap(), 1), ["12:00:01.000 1 dwm.exe [vk] last"]);
    assert!(facts.umd_log.is_none());

    std::fs::create_dir_all(lab.path("Epinephrine\\fw")).unwrap();
    for (name, size) in [("a660_gmu.bin", 55_520), ("a660_sqe.fw", 40_496), ("a660_zap.elf", 14_264)] {
        std::fs::write(lab.path("Epinephrine\\fw").join(name), vec![0u8; size]).unwrap();
    }
    facts = read();
    for change in [Change::GrantDllAccess, Change::FullWddm(true), Change::WarpFallback] {
        let ops = epinephrine::change_ops(&facts, &change).unwrap();
        assert_eq!(lab.apply(&facts.control_set, &ops).error, "", "{change:?}");
    }
    let state = epinephrine::evaluate(&read(), &lab.target);
    assert!(state.dll_access.iter().all(|i| i.status == Status::Pass), "{:?}", state.dll_access);
    assert!(state.firmware.iter().all(|i| i.status == Status::Pass), "{:?}", state.firmware);
    assert_eq!((state.configured_mode, state.strikes), (Some(epinephrine::WddmMode::FullPersistent), 0));
    assert!(state.warp_only && state.umd_cfg.unwrap().contains("; woa-toolbox: VkApps=*"));
    let bytes = std::fs::read(lab.path("ProgramData\\Epinephrine\\umd.cfg")).unwrap();
    assert!(bytes.starts_with(b"[umd]"), "a BOM would hide the section from the driver");
}

#[test]
fn failed_operations_stop_and_are_reported() {
    let lab = Lab::new("failure", WinTarget::Offline { win: 'R', esp: Some('Y') });
    let dword = |path: &str, value| SystemOp::Dword { path: path.into(), name: "Start".into(), value, create: false };
    let ops = [
        dword("ControlSet001\\Services\\qci2c", 4),
        dword("ControlSet001\\Services\\NoSuchService", 4),
        dword("ControlSet001\\Services\\cnghwassist", 0),
    ];
    let applied = lab.apply("ControlSet001", &ops);
    assert!(applied.error.contains("NoSuchService"), "{}", applied.error);
    assert_eq!(applied.done.len(), 2, "one backup and one change: {:?}", applied.done);
    assert_eq!(lab.value("WOA_TB_SYS\\ControlSet001\\Services\\cnghwassist", "Start"), "4", "later changes do not run");
    // The plan was made for another control set.
    let applied = lab.apply("ControlSet002", &ops[..1]);
    assert!(applied.error.contains("control set"), "{}", applied.error);
    let applied =
        lab.apply("ControlSet001", &[SystemOp::ForceBind { hardware_id: "X".into(), inf: "C:\\x.inf".into() }]);
    assert!(applied.error.contains("running phone"), "{}", applied.error);
}

/// The unchanged script on this PC: it has to notice that this is not the phone, before anything else.
#[test]
fn the_real_apply_script_refuses_this_pc() {
    let shell = PowerShell::new(Arc::new(RealRunner::new(Arc::new(AuditLog::new()))));
    let ops = [SystemOp::Dword {
        path: "CurrentControlSet\\Services\\WoaToolboxNoSuchService".into(),
        name: "Start".into(),
        value: 4,
        create: false,
    }];
    let applied = doctor::apply(&shell, &WinTarget::Local, "CurrentControlSet", &ops).unwrap();
    assert!(applied.error.contains("not running on a Nothing Phone (1)"), "{}", applied.error);
    assert!(applied.done.is_empty());
}

#[test]
fn drive_letters_only_change_on_the_expected_usb_gadget() {
    let mock = r#"
$disk = [pscustomobject]@{Number=9;BusType=$P.bus;FriendlyName='Linux File-Stor Gadget';PartitionStyle='GPT';IsBoot=$P.boot;IsSystem=$false;Guid=$P.expected.disk}
$win = [pscustomobject]@{Guid=$P.expected.win;GptType='{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}';DriveLetter=[char]0;FileSystem='NTFS'}
$esp = [pscustomobject]@{Guid=$P.expected.esp;GptType='{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}';DriveLetter=[char]0;FileSystem='FAT32'}
function Get-Disk { $disk }
function Get-Partition($DiskNumber) { $win; $esp }
function Get-Volume { process { $_ } }
function Add-PartitionAccessPath($InputObject,$AccessPath) { $InputObject.DriveLetter=$AccessPath[0] }
function Remove-PartitionAccessPath($InputObject,$AccessPath) { throw 'Unexpected removal' }
"#;
    let source = format!("{COMMON}\n{mock}\n{}", include_str!("../assets/ps/volumes.ps1"))
        .replace("$free = @('RY", "$used = @(); $free = @('RY");
    let shell = PowerShell::new(Arc::new(RealRunner::new(Arc::new(AuditLog::new()))));
    for (bus, boot, allowed) in [("USB", false, true), ("NVMe", false, false), ("USB", true, false)] {
        let params = json!({"bus":bus,"boot":boot,"expected":{"disk":"11111111-1111-1111-1111-111111111111","win":"22222222-2222-2222-2222-222222222222","esp":"33333333-3333-3333-3333-333333333333","letters":[null,null]},"desired":["R","Y"]});
        let result = shell.run_source::<bool>(&WinTarget::Local, Script::Volumes, &source, params);
        assert_eq!(result.is_ok(), allowed, "{result:?}");
    }
}

#[test]
fn offline_gadget_detection_and_online_guards() {
    let mock = r#"
$script:disks = @($P.mock_disks | ForEach-Object {
    [pscustomobject]@{
        Number = [int]$_.number
        BusType = [string]$_.bus
        FriendlyName = [string]$_.name
        PartitionStyle = [string]$_.style
        IsBoot = [bool]$_.boot
        IsSystem = [bool]$_.system
        IsOffline = [bool]$_.offline
        IsReadOnly = [bool]$_.readonly
        Guid = $_.guid
    }
})
function Get-Disk { $script:disks }
function Get-Partition { param($DiskNumber) @() }
function Update-HostStorageCache { }
function Set-Disk {
    param([int]$Number, [bool]$IsOffline)
    $d = @($script:disks | Where-Object { $_.Number -eq $Number })[0]
    if (-not $d) { throw "No disk $Number" }
    if ($d.BusType -ne 'USB' -or $d.IsBoot -or $d.IsSystem) { throw 'Unsafe Set-Disk' }
    $d.IsOffline = $IsOffline
    $d.PartitionStyle = 'GPT'
    $d.Guid = '11111111-1111-1111-1111-111111111111'
}
"#;
    let source = format!("{COMMON}\n{mock}\n{}", include_str!("../assets/ps/volumes.ps1"));
    let shell = PowerShell::new(Arc::new(RealRunner::new(Arc::new(AuditLog::new()))));
    let disk = |number: u32, bus: &str, name: &str, style: &str, boot: bool, system: bool, offline: bool| {
        json!({
            "number": number,
            "bus": bus,
            "name": name,
            "style": style,
            "boot": boot,
            "system": system,
            "offline": offline,
            "readonly": false,
            "guid": null,
        })
    };

    // Offline USB File-Stor Gadget with RAW partition style and null GUID is detected.
    let single = vec![
        disk(0, "NVMe", "Samsung SSD", "GPT", true, true, false),
        disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", false, false, true),
    ];
    let scan: Volumes =
        shell.run_source(&WinTarget::Local, Script::Volumes, &source, json!({ "mock_disks": single })).unwrap();
    assert_eq!((scan.gadget_disks, scan.offline_gadget_disks, scan.offline_gadget_disk), (0, 1, Some(4)));
    assert!(scan.gadget.is_none());

    // Multiple offline gadgets are reported without selecting a single disk number.
    let multi = vec![
        disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", false, false, true),
        disk(5, "USB", "File-Stor Gadget", "GPT", false, false, true),
    ];
    let scan: Volumes =
        shell.run_source(&WinTarget::Local, Script::Volumes, &source, json!({ "mock_disks": multi })).unwrap();
    assert_eq!((scan.gadget_disks, scan.offline_gadget_disks, scan.offline_gadget_disk), (0, 2, None));

    // Bringing online succeeds ONLY when one matching, safe offline USB Gadget exists.
    let cases = [
        ("ok", vec![disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", false, false, true)], 4, true),
        (
            "wrong_number",
            vec![disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", false, false, true)],
            5,
            false,
        ),
        ("nvme_bus", vec![disk(4, "NVMe", "Linux File-Stor Gadget USB Device", "RAW", false, false, true)], 4, false),
        ("wrong_name", vec![disk(4, "USB", "Generic USB Flash Disk", "RAW", false, false, true)], 4, false),
        ("boot_disk", vec![disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", true, false, true)], 4, false),
        ("system_disk", vec![disk(4, "USB", "Linux File-Stor Gadget USB Device", "RAW", false, true, true)], 4, false),
        (
            "already_online",
            vec![disk(4, "USB", "Linux File-Stor Gadget USB Device", "GPT", false, false, false)],
            4,
            false,
        ),
        ("multiple_offline", multi, 4, false),
    ];
    for (label, disks, target, allowed) in cases {
        let result = shell.run_source::<bool>(
            &WinTarget::Local,
            Script::Volumes,
            &source,
            json!({ "mock_disks": disks, "online_disk": target }),
        );
        assert_eq!(result.is_ok(), allowed, "{label}: {result:?}");
    }
}
