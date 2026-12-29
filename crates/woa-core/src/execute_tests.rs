use serde_json::json;

use super::*;
use crate::device::{Device, RebootTarget};
use crate::doctor::{Report as DoctorReport, Snapshot};
use crate::epinephrine::{Change, UmdConfig, VkApps};
use crate::gpt::Layout;
use crate::plan::{self, OperationPlan};
use crate::runner::{CommandOutput, CommandSpec, Sink};
use crate::sim::{SERIAL, SimPhone};
use crate::wizard::InstallRequest;
use crate::{backup::Backup, uefi};

struct Bench {
    sim: Arc<SimPhone>,
    log: Arc<AuditLog>,
    dir: tempfile::TempDir,
}

impl Bench {
    fn new(sim: SimPhone) -> Self {
        Self { sim: Arc::new(sim), log: Arc::new(AuditLog::new()), dir: tempfile::tempdir().unwrap() }
    }

    fn device(&self) -> Device {
        Device { serial: SERIAL.into(), mode: self.sim.mode().unwrap(), product: None }
    }

    fn phone(&self) -> Phone {
        Phone::new(self.sim.clone(), SERIAL).unwrap().with_poll_interval(Duration::ZERO)
    }

    fn run(&self, plan: OperationPlan) -> Result<Outcome> {
        let typed = plan.confirm_text.clone().unwrap_or_default();
        Executor::new(self.sim.clone(), self.log.clone(), self.dir.path())
            .with_poll_interval(Duration::ZERO)
            .run(plan.confirm(&typed)?, &mut |_| {})
    }

    fn backup(&self, partitions: &[&str]) -> Backup {
        let names: Vec<String> = partitions.iter().map(|p| (*p).to_owned()).collect();
        let plan = plan::partition_backup(&self.device(), &self.phone().gpt().unwrap(), &names).unwrap();
        Backup::load(&self.run(plan).unwrap().folder.unwrap()).unwrap()
    }

    fn diagnose(&self, target: &WinTarget) -> (Snapshot, DoctorReport) {
        doctor::diagnose(&PowerShell::new(self.sim.clone()), target).unwrap()
    }

    fn driver(&self, target: &WinTarget) -> epinephrine::Facts {
        epinephrine::collect(&PowerShell::new(self.sim.clone()), target).unwrap()
    }
}

fn offline() -> WinTarget {
    WinTarget::offline("R", Some("Y")).unwrap()
}

#[test]
fn backup_and_restore_of_a_partition() {
    let bench = Bench::new(SimPhone::woa());
    let table = bench.phone().gpt().unwrap().primary;
    let first = table.partition("persist").unwrap().first_lba;
    bench.sim.damage(first + 5, 17);
    let original = bench.sim.block(first + 5);

    let backup = bench.backup(&["persist"]);
    assert_eq!(backup.manifest.files.len(), 3);
    assert_eq!(backup.manifest.device_serial, SERIAL);
    for file in &backup.manifest.files {
        backup.verify(file, &mut |_, _, _| {}).unwrap();
    }
    assert!(
        std::fs::read_dir(&backup.dir).unwrap().flatten().all(|e| !e.path().to_string_lossy().ends_with(".partial"))
    );

    bench.sim.damage(first + 5, 99);
    assert_ne!(bench.sim.block(first + 5), original);
    let outcome = bench
        .run(plan::restore_partition(&bench.device(), &bench.phone().gpt().unwrap(), &backup, "persist").unwrap())
        .unwrap();
    assert_eq!(bench.sim.block(first + 5), original);
    // The damaged content was saved first.
    let before = Backup::load(&outcome.folder.unwrap()).unwrap();
    assert_ne!(before.manifest.file("persist").unwrap().sha256, backup.manifest.file("persist").unwrap().sha256);
    // Neighbours are untouched.
    assert!(bench.sim.block(table.partition("super").unwrap().first_lba).iter().all(|b| *b == 0));
}

#[test]
fn a_changed_backup_file_is_never_written() {
    let bench = Bench::new(SimPhone::woa());
    let backup = bench.backup(&["frp"]);
    let plan = plan::restore_partition(&bench.device(), &bench.phone().gpt().unwrap(), &backup, "frp").unwrap();
    let path = backup.dir.join("frp.bin");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] = 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(matches!(bench.run(plan), Err(Error::Blocked(_))));
    assert!(!bench.sim.calls().iter().any(|c| c.contains("of=/dev/block")), "nothing was written");
}

#[test]
fn partition_table_round_trip() {
    let bench = Bench::new(SimPhone::stock());
    let stock = bench.backup(&[]);
    let other = Bench::new(SimPhone::woa());
    let plan = plan::restore_table(&other.device(), &other.phone().gpt().unwrap(), &stock).unwrap();
    let outcome = other.run(plan).unwrap();
    let after = other.phone().gpt().unwrap();
    assert!(after.consistent());
    assert_eq!(after.primary.layout(), Layout::Stock);
    assert_eq!(after.primary.fingerprint(), stock.manifest.layout_fingerprint);
    // And back again with the automatic backup.
    let before = Backup::load(&outcome.folder.unwrap()).unwrap();
    other.run(plan::restore_table(&other.device(), &after, &before).unwrap()).unwrap();
    assert_eq!(other.phone().gpt().unwrap().primary.layout(), Layout::Woa);
}

#[test]
fn a_broken_backup_table_blocks_partition_writes_and_can_be_repaired() {
    let bench = Bench::new(SimPhone::woa());
    let good = bench.backup(&["frp"]);
    bench.sim.damage(29_644_799, 20);
    let pair = bench.phone().gpt().unwrap();
    assert!(!pair.consistent());
    assert!(plan::restore_partition(&bench.device(), &pair, &good, "frp").is_err());
    bench.run(plan::restore_table(&bench.device(), &pair, &good).unwrap()).unwrap();
    assert!(bench.phone().gpt().unwrap().consistent());
}

#[test]
fn plans_stop_when_the_phone_changed() {
    let bench = Bench::new(SimPhone::woa());
    let backup = bench.backup(&["frp"]);
    let make = || plan::restore_partition(&bench.device(), &bench.phone().gpt().unwrap(), &backup, "frp").unwrap();
    let plan = make();
    bench.sim.set_mode(Some(DeviceMode::Android));
    assert!(matches!(bench.run(plan), Err(Error::Stale(_))));
    bench.sim.set_mode(Some(DeviceMode::Recovery));
    let mut plan = make();
    plan.binding.gpt_fingerprint = Some("0".repeat(64));
    assert!(matches!(bench.run(plan), Err(Error::Stale(_))));
    let plan = make();
    bench.sim.set_mode(None);
    assert!(matches!(bench.run(plan), Err(Error::Stale(_))));
}

#[test]
fn typical_reinstall_problems_are_repaired_and_checked_again() {
    let bench = Bench::new(SimPhone::woa().with_typical_problems());
    let config = {
        let plan = plan::config_backup(&offline());
        let folder = bench.run(plan).unwrap().folder.unwrap();
        assert!(
            !std::fs::read_to_string(folder.join("bcd_enum.txt")).unwrap().contains("1.2.3.4"),
            "debug keys are removed"
        );
        ConfigBackup::load(&folder).unwrap()
    };
    let (facts, report) = bench.diagnose(&offline());
    let selected = report.recommended();
    for id in [
        "bcd_numproc",
        "service_qci2c",
        "sleep_study",
        "sam_pwd_last_set",
        "wlan_fw_version",
        "wifi_pilc",
        "disable_QCOM0A1C",
    ] {
        assert!(selected.iter().any(|s| s == id), "{id}: {selected:?}");
    }
    let plan = plan::repair(&offline(), &facts, &report, &selected, Some(&config)).unwrap();
    bench.run(plan).unwrap();
    let (_, after) = bench.diagnose(&offline());
    assert_eq!((after.count(Status::Fail), after.count(Status::Warn)), (0, 0));
}

#[test]
fn repairs_stop_when_windows_changed_after_the_plan() {
    let bench = Bench::new(SimPhone::woa().with_typical_problems());
    let (facts, report) = bench.diagnose(&offline());
    let plan = plan::repair(&offline(), &facts, &report, &["service_qci2c".into()], None).unwrap();
    bench.sim.edit(|doctor, _| doctor["services"]["qci2c"] = json!(4));
    assert!(matches!(bench.run(plan), Err(Error::Stale(_))));
    let calls = bench.sim.calls();
    assert!(!calls.iter().any(|c| c.contains("apply.ps1")), "{calls:?}");
}

#[test]
fn absent_qci2c_passes_and_active_qci2c_repairs_to_four() {
    // Absent qci2c (OSS QUPv3): passes cleanly and repairing other items never creates qci2c.
    let bench = Bench::new(SimPhone::woa());
    bench.sim.edit(|doctor, _| {
        doctor["services"]["qci2c"] = serde_json::Value::Null;
        doctor["sleep_study_disabled"] = serde_json::Value::Null;
    });
    let (facts, report) = bench.diagnose(&offline());
    assert_eq!(report.check("service_qci2c").unwrap().status, Status::Pass);
    assert_eq!(report.recommended(), ["sleep_study"]);
    let plan = plan::repair(&offline(), &facts, &report, &report.recommended(), None).unwrap();
    bench.run(plan).unwrap();
    let (after_facts, after_report) = bench.diagnose(&offline());
    assert_eq!((after_report.count(Status::Fail), after_report.count(Status::Warn)), (0, 0));
    assert_eq!(after_facts.services.get("qci2c"), Some(&None));

    // Active qci2c (Start=3) fails and repairs to Start=4; removing qci2c before execution aborts as Stale.
    bench.sim.edit(|doctor, _| doctor["services"]["qci2c"] = json!(3));
    let (facts, report) = bench.diagnose(&offline());
    assert_eq!(report.check("service_qci2c").unwrap().status, Status::Fail);
    let stale_plan = plan::repair(&offline(), &facts, &report, &["service_qci2c".into()], None).unwrap();
    bench.sim.edit(|doctor, _| doctor["services"]["qci2c"] = serde_json::Value::Null);
    assert!(matches!(bench.run(stale_plan), Err(Error::Stale(_))));

    bench.sim.edit(|doctor, _| doctor["services"]["qci2c"] = json!(3));
    let (facts, report) = bench.diagnose(&offline());
    let repair_plan = plan::repair(&offline(), &facts, &report, &["service_qci2c".into()], None).unwrap();
    bench.run(repair_plan).unwrap();
    let (after_facts, after_report) = bench.diagnose(&offline());
    assert_eq!(after_facts.services.get("qci2c"), Some(&Some(4)));
    assert_eq!(after_report.check("service_qci2c").unwrap().status, Status::Pass);
}

#[test]
fn driver_changes() {
    for (target, sim) in [(offline(), SimPhone::woa()), (WinTarget::Local, SimPhone::woa().online())] {
        let bench = Bench::new(sim.with_typical_problems());
        let run = |change: Change| {
            bench.run(plan::driver_change(&target, &bench.driver(&target), &change).unwrap()).unwrap();
            epinephrine::evaluate(&bench.driver(&target), &target)
        };
        let state = run(Change::WarpFallback);
        assert!(state.warp_only);
        let stash = UmdConfig::parse(state.umd_cfg.as_deref().unwrap()).stashed_apps();
        assert_eq!(stash, Some(VkApps::All));
        assert!(!run(Change::Apps(VkApps::All)).warp_only);
        assert_eq!(run(Change::FullWddm(false)).configured_mode, Some(epinephrine::WddmMode::DisplayOnly));
        assert_eq!(run(Change::FullWddm(true)).configured_mode, Some(epinephrine::WddmMode::FullPersistent));
        assert!(run(Change::GrantDllAccess).dll_access.iter().all(|i| i.status == Status::Pass));
    }
}

#[test]
fn ram_boot_checks_the_file_again() {
    let bench = Bench::new(SimPhone::woa());
    let library = Library::new(library_dir(bench.dir.path()));
    let entry = library.add("Mu.img", &uefi::example_image(1), Vec::new(), None).unwrap();
    bench.run(plan::reboot(&bench.device(), RebootTarget::Bootloader).unwrap()).unwrap();
    assert_eq!(bench.sim.mode(), Some(DeviceMode::Fastboot));
    let make = || plan::fastboot_boot(&bench.device(), &entry, &library.path(&entry)).unwrap();
    let plan = make();
    std::fs::write(library.path(&entry), uefi::example_image(2)).unwrap();
    assert!(matches!(bench.run(plan), Err(Error::Blocked(_))));
    assert!(!bench.sim.calls().iter().any(|c| c.contains(" boot ")));
    std::fs::write(library.path(&entry), uefi::example_image(1)).unwrap();
    bench.run(make()).unwrap();
    let boots: Vec<_> = bench.sim.calls().into_iter().filter(|c| c.contains(" boot ")).collect();
    assert_eq!(boots.len(), 1);
    assert!(boots[0].starts_with(&format!("fastboot -s {SERIAL} boot ")));
}

#[test]
fn mass_storage_is_enabled_and_verified() {
    let bench = Bench::new(SimPhone::woa());
    bench.run(plan::mass_storage(&bench.device()).unwrap()).unwrap();
    assert!(matches!(bench.phone().mass_storage().unwrap(), crate::device::MassStorage::On(_)));
}

/// Goes to sideload mode after the restart, as if the user had used the menu of the phone.
struct Menu(Arc<SimPhone>);

impl CommandRunner for Menu {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        let output = self.0.run_streaming(spec, sink)?;
        if spec.args.iter().any(|a| a == "reboot") {
            self.0.set_mode(Some(DeviceMode::Sideload));
        }
        Ok(output)
    }
}

#[test]
fn return_to_lineageos() {
    let stock = Bench::new(SimPhone::stock());
    let backup = stock.backup(&[]);
    let bench = Bench::new(SimPhone::woa());
    let zip = bench.dir.path().join("lineage.zip");
    std::fs::write(&zip, "PK").unwrap();
    let plan = plan::return_to_android(&bench.device(), &bench.phone().gpt().unwrap(), &backup, &zip).unwrap();
    let outcome = Executor::new(Arc::new(Menu(bench.sim.clone())), bench.log.clone(), bench.dir.path())
        .with_poll_interval(Duration::ZERO)
        .run(plan.confirm("LINEAGE").unwrap(), &mut |_| {})
        .unwrap();
    assert!(outcome.lines[0].contains("Factory reset"));
    let calls = bench.sim.calls();
    let position = |text: &str| calls.iter().rposition(|c| c.contains(text)).unwrap_or_else(|| panic!("{text}"));
    assert!(position("of=/dev/block/sda") < position("reboot recovery"));
    assert!(position("reboot recovery") < position("sideload"));
}

/// Plays DISM and bcdboot by making the files they would make.
struct Installer {
    sim: SimPhone,
    root: PathBuf,
    arch: &'static str,
    calls: std::sync::Mutex<Vec<String>>,
}

impl CommandRunner for Installer {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        crate::guard::authorize(spec)?;
        self.calls.lock().unwrap().push(spec.preview());
        let write = |path: &str| {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, path_text(spec)).unwrap();
        };
        match (spec.program.as_str(), spec.args[0].as_str()) {
            ("dism", "/Get-WimInfo") => {
                sink(format!("Index : 1\nArchitecture : {}\n", self.arch).as_bytes())?;
                Ok(CommandOutput::default())
            }
            ("dism", "/Apply-Image") => {
                write("win/Windows/Boot/EFI/bootmgfw.efi");
                write("win/Windows/System32/winload.efi");
                Ok(CommandOutput::default())
            }
            ("dism", _) | ("bcdedit", _) => Ok(CommandOutput::default()),
            // The ARM64 source fails on an x64 PC; the template of the PC works.
            ("bcdboot", "R:\\Windows") => Ok(CommandOutput::failed(193, "")),
            ("bcdboot", _) => {
                write("esp/EFI/Microsoft/Boot/BCD");
                Ok(CommandOutput::default())
            }
            _ => self.sim.run_streaming(spec, sink),
        }
    }
}

fn path_text(spec: &CommandSpec) -> String {
    format!("made by {}", spec.program)
}

fn install(arch: &'static str, change: impl FnOnce(&SimPhone)) -> (tempfile::TempDir, Vec<String>, Result<Outcome>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    for folder in ["win", "esp/EFI/Microsoft/Boot", "drivers"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join("install.wim"), "MSWIM").unwrap();
    std::fs::write(root.join("unattend.xml"), "<unattend/>").unwrap();
    std::fs::write(root.join("esp/EFI/Microsoft/Boot/BCD"), "old store").unwrap();
    let sim = SimPhone::woa().with_typical_problems();
    // A fresh image knows no hardware.
    sim.edit(|doctor, _| {
        doctor["spacewar"] = json!(false);
        for device in doctor["devices"].as_array_mut().unwrap() {
            device["present"] = json!(false);
            device["instances"] = json!([]);
        }
    });
    change(&sim);
    let installer = Arc::new(Installer { sim, root: root.clone(), arch, calls: std::sync::Mutex::default() });
    let mut request = InstallRequest::new("R", "Y", root.join("install.wim"), 1)
        .unwrap()
        .with_roots(root.join("win"), root.join("esp"));
    request.drivers = Some(root.join("drivers"));
    request.unattend = Some(root.join("unattend.xml"));
    let plan = plan::install_windows(&request).unwrap();
    let result = Executor::new(installer.clone(), Arc::new(AuditLog::new()), &root)
        .with_poll_interval(Duration::ZERO)
        .run(plan.confirm("R:").unwrap(), &mut |_| {});
    let calls = installer.calls.lock().unwrap().clone();
    (dir, calls, result)
}

#[test]
fn windows_installation_end_to_end() {
    let (dir, calls, result) = install("arm64", |_| {});
    let outcome = result.unwrap();
    assert!(outcome.lines[0].contains("展開しました"), "{:?}", outcome.lines);
    let text = |path: &str| std::fs::read_to_string(dir.path().join(path)).unwrap();
    assert_eq!(text("esp/EFI/Boot/bootaa64.efi"), "made by dism", "the boot manager comes from the ARM64 image");
    assert_eq!(text("win/Windows/Panther/unattend.xml"), "<unattend/>");
    let line =
        |needle: &str| calls.iter().position(|c| c.contains(needle)).unwrap_or_else(|| panic!("{needle}: {calls:#?}"));
    assert!(line("/Apply-Image") < line("bcdboot"));
    assert!(line("/ForceUnsigned") < line("apply.ps1"), "fixes come after the drivers, which reset qci2c");
    assert!(calls.iter().any(|c| c.contains("/set {default} testsigning on")));
    assert!(calls.iter().any(|c| c.contains("/deletevalue {default} isolatedcontext")));
    let kept = std::fs::read_dir(dir.path().join("esp/EFI/Microsoft/Boot"))
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("BCD.bak-"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(kept.path()).unwrap(), "old store");
}

#[test]
fn windows_installation_stops_before_writing_when_something_is_wrong() {
    let (_dir, calls, result) = install("x64", |_| {});
    assert!(result.unwrap_err().to_string().contains("ARM64"));
    assert!(!calls.iter().any(|c| c.contains("/Apply-Image")));
}

#[test]
fn offline_gadget_is_brought_online_with_safety_checks() {
    let bench = Bench::new(SimPhone::woa());
    bench.sim.set_mass_storage(true);
    bench.sim.set_offline_gadget(1, Some(3));
    let shell = PowerShell::new(bench.sim.clone());

    let before = crate::winrm::Volumes::read(&shell).unwrap();
    assert_eq!((before.gadget_disks, before.offline_gadget_disks, before.offline_gadget_disk), (0, 1, Some(3)));
    assert!(before.gadget.is_none());

    // Stops with Stale if the phone turns off Mass Storage or leaves Recovery before execution.
    let stale_plan = plan::online_gadget(Some(&bench.device()), &before).unwrap();
    bench.sim.set_mass_storage(false);
    assert!(matches!(bench.run(stale_plan), Err(Error::Stale(_))));
    bench.sim.set_mass_storage(true);

    let stale_mode = plan::online_gadget(Some(&bench.device()), &before).unwrap();
    bench.sim.set_mode(Some(DeviceMode::Android));
    assert!(matches!(bench.run(stale_mode), Err(Error::Stale(_))));
    bench.sim.set_mode(Some(DeviceMode::Recovery));

    // Succeeds when Recovery + Mass Storage + offline disk match.
    let plan = plan::online_gadget(Some(&bench.device()), &before).unwrap();
    let outcome = bench.run(plan).unwrap();
    assert!(outcome.lines[0].contains("ディスク 3"), "{:?}", outcome.lines);

    let after = crate::winrm::Volumes::read(&shell).unwrap();
    assert_eq!((after.gadget_disks, after.offline_gadget_disks, after.offline_gadget_disk), (1, 0, None));
    assert!(after.gadget.is_some());
}
