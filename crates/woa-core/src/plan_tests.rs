use std::sync::Arc;

use super::*;
use crate::doctor::healthy_example;
use crate::sim::{SERIAL, SimPhone};

fn device(mode: DeviceMode) -> Device {
    Device { serial: SERIAL.into(), mode, product: None }
}

fn pair_of(sim: SimPhone) -> GptPair {
    Phone::new(Arc::new(sim), SERIAL).unwrap().gpt().unwrap()
}

fn saved(sim: SimPhone, dir: &Path, partitions: &[&str]) -> Backup {
    let phone = Phone::new(Arc::new(sim), SERIAL).unwrap();
    let names: Vec<String> = partitions.iter().map(|p| (*p).to_owned()).collect();
    backup::create(&phone, dir, "t", &names, &mut |_, _, _| {}).unwrap()
}

fn entry() -> uefi::Entry {
    uefi::Entry {
        file: "Mu.img".into(),
        info: uefi::inspect(&uefi::example_image(1)).unwrap(),
        added_at: String::new(),
        tags: vec![uefi::IRM_TAG.into()],
        note: String::new(),
        source: None,
    }
}

#[test]
fn ram_boot_previews_the_exact_command() {
    let path = Path::new("C:\\img\\Mu.img");
    let plan = fastboot_boot(&device(DeviceMode::Fastboot), &entry(), path).unwrap();
    assert_eq!(plan.risk, Risk::Low);
    assert_eq!(plan.steps[1].commands, [format!("fastboot -s {SERIAL} boot C:\\img\\Mu.img")]);
    assert!(plan.warnings.is_empty());
    let unknown = uefi::Entry { tags: Vec::new(), ..entry() };
    let plan = fastboot_boot(&device(DeviceMode::Fastboot), &unknown, path).unwrap();
    assert!(plan.warnings[0].contains("0x101"));
    assert!(fastboot_boot(&device(DeviceMode::Recovery), &entry(), path).is_err());
}

#[test]
fn high_risk_plans_need_the_typed_text() {
    let dir = tempfile::tempdir().unwrap();
    let backup = saved(SimPhone::woa(), dir.path(), &["frp"]);
    let make = || restore_partition(&device(DeviceMode::Recovery), &pair_of(SimPhone::woa()), &backup, "frp").unwrap();
    assert_eq!(make().risk, Risk::High);
    for wrong in ["", "FRP", "persist"] {
        assert!(matches!(make().confirm(wrong), Err(Error::Blocked(_))), "{wrong}");
    }
    assert_eq!(make().confirm(" frp ").unwrap().title(), "パーティションを書き戻す: frp");
}

#[test]
fn expired_plans_cannot_be_confirmed() {
    let mut plan = reboot(&device(DeviceMode::Recovery), RebootTarget::Bootloader).unwrap();
    assert!(!plan.is_expired());
    let Some(past) = Instant::now().checked_sub(LIFETIME + Duration::from_secs(1)) else {
        return; // The PC was started less than ten minutes ago.
    };
    plan.created = past;
    assert!(plan.is_expired());
    assert!(matches!(plan.confirm(""), Err(Error::Stale(_))));
}

#[test]
fn restore_refuses_frozen_missing_and_foreign_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut backup = saved(SimPhone::woa(), dir.path(), &["frp", "vbmeta_system_a"]);
    let pair = pair_of(SimPhone::woa());
    let dev = device(DeviceMode::Recovery);
    let restore = |b: &Backup, name: &str| restore_partition(&dev, &pair, b, name);
    assert!(restore(&backup, "frp").is_ok());
    for name in ["super", "vbmeta_system_a", "abl_a", "xbl_b", "devinfo"] {
        assert!(matches!(restore(&backup, name), Err(Error::Blocked(_))), "{name}");
    }
    assert!(restore(&backup, "persist").is_err(), "not in the backup");
    backup.manifest.files[2].size_bytes -= 4096;
    assert!(matches!(restore(&backup, "frp"), Err(Error::Blocked(_))), "other size");
    backup.manifest.files[2].size_bytes += 4096;
    backup.manifest.device_serial = "OTHER".into();
    assert!(matches!(restore(&backup, "frp"), Err(Error::Blocked(_))), "other phone");
    assert!(matches!(restore_table(&dev, &pair, &backup), Err(Error::Blocked(_))), "other phone");
}

#[test]
fn table_restore_shows_the_difference() {
    let dir = tempfile::tempdir().unwrap();
    let stock = saved(SimPhone::stock(), dir.path(), &[]);
    let dev = device(DeviceMode::Recovery);
    let plan = restore_table(&dev, &pair_of(SimPhone::woa()), &stock).unwrap();
    let names: Vec<_> = plan.changes.iter().map(|c| c.name.as_str()).collect();
    assert!(["userdata", "esp", "win"].iter().all(|n| names.contains(n)), "{names:?}");
    assert_eq!(plan.confirm_text.as_deref(), Some("GPT"));
    let same = restore_table(&dev, &pair_of(SimPhone::stock()), &stock).unwrap_err();
    assert!(same.to_string().contains("同じ内容"));
}

#[test]
fn return_to_android_checks_everything_first() {
    let dir = tempfile::tempdir().unwrap();
    let stock = saved(SimPhone::stock(), &dir.path().join("a"), &[]);
    let woa = saved(SimPhone::woa(), &dir.path().join("b"), &[]);
    let zip = dir.path().join("lineage.zip");
    std::fs::write(&zip, "PK").unwrap();
    let dev = device(DeviceMode::Recovery);
    let now = pair_of(SimPhone::woa());
    let plan = return_to_android(&dev, &now, &stock, &zip).unwrap();
    assert_eq!((plan.risk, plan.confirm_text.as_deref()), (Risk::High, Some("LINEAGE")));
    assert!(plan.steps.last().unwrap().commands[0].contains("sideload"));
    assert!(return_to_android(&dev, &now, &woa, &zip).is_err(), "a Windows layout is no way back");
    assert!(return_to_android(&dev, &now, &stock, &dir.path().join("no.zip")).is_err());
    assert!(return_to_android(&dev, &pair_of(SimPhone::stock()), &stock, &zip).is_err());
    assert!(return_to_android(&device(DeviceMode::Fastboot), &now, &stock, &zip).is_err());
}

#[test]
fn repair_plan_lists_every_change() {
    let mut facts = healthy_example(true);
    facts["services"]["qci2c"] = json!(0);
    facts["sleep_study_disabled"] = Value::Null;
    let facts: Snapshot = serde_json::from_value(facts).unwrap();
    let target = WinTarget::offline("R", Some("Y")).unwrap();
    let report = doctor::evaluate(&facts, &target);
    let plan = repair(&target, &facts, &report, &report.recommended(), None).unwrap();
    assert_eq!((plan.risk, plan.steps[1].commands.len()), (Risk::Medium, 2));
    assert!(plan.binding.windows.as_deref().unwrap().contains("R:"));
    assert!(repair(&target, &facts, &report, &[], None).is_err());
}

#[test]
fn repair_plan_skips_absent_qci2c_and_repairs_active_qci2c() {
    let target = WinTarget::offline("R", Some("Y")).unwrap();

    // Absent qci2c (OSS QUPv3) passes and never enters the repair plan.
    let mut absent = healthy_example(true);
    absent["services"]["qci2c"] = Value::Null;
    absent["sleep_study_disabled"] = Value::Null;
    let absent: Snapshot = serde_json::from_value(absent).unwrap();
    let report = doctor::evaluate(&absent, &target);
    assert_eq!(report.check("service_qci2c").unwrap().status, doctor::Status::Pass);
    assert_eq!(report.recommended(), ["sleep_study"]);
    let plan = repair(&target, &absent, &report, &report.recommended(), None).unwrap();
    assert_eq!(plan.steps[1].commands.len(), 1);
    assert!(!plan.steps[1].commands[0].contains("qci2c"));
    assert!(repair(&target, &absent, &report, &["service_qci2c".into()], None).is_err());

    // Start == 4 passes with no repair.
    let disabled: Snapshot = serde_json::from_value(healthy_example(true)).unwrap();
    let report = doctor::evaluate(&disabled, &target);
    assert_eq!(report.check("service_qci2c").unwrap().status, doctor::Status::Pass);
    assert!(report.recommended().is_empty());

    // Start == 3 fails and plans Start = 4.
    let mut active = healthy_example(true);
    active["services"]["qci2c"] = json!(3);
    let active: Snapshot = serde_json::from_value(active).unwrap();
    let report = doctor::evaluate(&active, &target);
    assert_eq!(report.check("service_qci2c").unwrap().status, doctor::Status::Fail);
    let plan = repair(&target, &active, &report, &report.recommended(), None).unwrap();
    assert_eq!(plan.steps[1].commands, ["SYSTEM\\ControlSet001\\Services\\qci2c  Start = dword:00000004"]);
}

#[test]
fn plans_as_json_are_marked_as_not_executed() {
    let plan = partition_backup(&device(DeviceMode::Recovery), &pair_of(SimPhone::woa()), &["persist".into()]).unwrap();
    let value = plan.to_json();
    assert_eq!((&value["executed"], &value["risk"]), (&json!(false), &json!("low")));
    let commands = value["steps"][0]["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 3);
    assert!(commands[2].as_str().unwrap().contains("skip=8 count=8192"));
    assert!(value["expires_in_seconds"].as_u64().unwrap() > 590);
}

#[test]
fn mass_storage_needs_the_recovery() {
    let plan = mass_storage(&device(DeviceMode::Recovery)).unwrap();
    assert!(plan.steps[1].commands.iter().any(|c| c.contains("lun.0/file")));
    for mode in [DeviceMode::Android, DeviceMode::Fastboot, DeviceMode::Unauthorized] {
        assert!(mass_storage(&device(mode)).is_err(), "{mode}");
    }
    assert!(reboot(&device(DeviceMode::Unauthorized), RebootTarget::System).is_err());
}

#[test]
fn windows_installation_refuses_an_existing_windows() {
    let dir = tempfile::tempdir().unwrap();
    let wim = dir.path().join("install.wim");
    std::fs::write(&wim, "MSWIM").unwrap();
    let win = dir.path().join("win");
    std::fs::create_dir_all(&win).unwrap();
    let request = InstallRequest::new("R", "Y", &wim, 1).unwrap().with_roots(&win, dir.path());
    let plan = install_windows(&request).unwrap();
    assert_eq!((plan.risk, plan.confirm_text.as_deref()), (Risk::High, Some("R:")));
    let preview = plan.steps.iter().flat_map(|s| &s.commands).cloned().collect::<Vec<_>>().join("\n");
    assert!(preview.contains("/ApplyDir:R:\\") && preview.contains("bcdboot R:\\Windows /s Y: /f UEFI"), "{preview}");
    std::fs::create_dir_all(win.join("Windows")).unwrap();
    assert!(matches!(install_windows(&request), Err(Error::Blocked(_))));
    let own = crate::guard::host_system_drive().to_string();
    assert!(InstallRequest::new(&own, "Y", &wim, 1).is_err());
}

#[test]
fn online_gadget_requires_single_offline_disk_and_recovery_if_bound() {
    use crate::winrm::Volumes;

    let ok_volumes = Volumes {
        offline_gadget_disks: 1,
        offline_gadget_disk: Some(2),
        ..Default::default()
    };
    let dev = device(DeviceMode::Recovery);
    let plan = online_gadget(Some(&dev), &ok_volumes).unwrap();
    assert_eq!(plan.risk, Risk::Medium);
    assert_eq!(plan.binding.serial.as_deref(), Some(SERIAL));
    assert_eq!(plan.binding.mode, Some(DeviceMode::Recovery));
    assert!(plan.steps[0].commands.iter().any(|c| c == "Set-Disk -Number 2 -IsOffline $false"));

    // Works without a bound phone too (e.g., Doctor offline scan without ADB).
    let unbound = online_gadget(None, &ok_volumes).unwrap();
    assert!(unbound.binding.serial.is_none());
    assert!(unbound.binding.windows.as_deref().unwrap().contains("ディスク 2"));

    // Rejects non-Recovery phone modes.
    for mode in [DeviceMode::Android, DeviceMode::Fastboot, DeviceMode::Unauthorized] {
        assert!(online_gadget(Some(&device(mode)), &ok_volumes).is_err(), "{mode}");
    }

    // Rejects 0 offline disks, >1 offline disks, missing disk number, or already-online disks.
    assert!(online_gadget(Some(&dev), &Volumes::default()).is_err());
    assert!(
        online_gadget(
            Some(&dev),
            &Volumes { offline_gadget_disks: 2, offline_gadget_disk: None, ..Default::default() }
        )
        .is_err()
    );
    assert!(
        online_gadget(
            Some(&dev),
            &Volumes { offline_gadget_disks: 1, offline_gadget_disk: None, ..Default::default() }
        )
        .is_err()
    );
    assert!(
        online_gadget(
            Some(&dev),
            &Volumes { gadget_disks: 1, offline_gadget_disks: 1, offline_gadget_disk: Some(2), ..Default::default() }
        )
        .is_err()
    );
}
