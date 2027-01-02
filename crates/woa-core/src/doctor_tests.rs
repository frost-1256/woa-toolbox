use serde_json::{Value, json};

use super::*;

fn offline() -> WinTarget {
    WinTarget::Offline { win: 'R', esp: Some('Y') }
}

fn report_of(facts: &Value) -> (Snapshot, Report) {
    let facts: Snapshot = serde_json::from_value(facts.clone()).unwrap();
    let target = if facts.offline { offline() } else { WinTarget::Local };
    let report = evaluate(&facts, &target);
    (facts, report)
}

/// Changes a healthy phone and returns the check with this id.
fn broken(is_offline: bool, id: &str, change: impl FnOnce(&mut Value)) -> (Snapshot, Report, Check) {
    let mut facts = healthy_example(is_offline);
    change(&mut facts);
    let (facts, report) = report_of(&facts);
    let check = report.check(id).unwrap_or_else(|| panic!("no check {id}")).clone();
    (facts, report, check)
}

fn ops_for(facts: &Snapshot, report: &Report, id: &str) -> Vec<String> {
    repair_ops(facts, report, &[id.to_owned()], None).unwrap().iter().map(SystemOp::describe).collect()
}

#[test]
fn healthy_phone_passes_online_and_offline() {
    for is_offline in [true, false] {
        let (_, report) = report_of(&healthy_example(is_offline));
        let bad: Vec<_> = report
            .checks
            .iter()
            .filter(|c| matches!(c.status, Status::Warn | Status::Fail))
            .map(|c| format!("{}: {}", c.id, c.detail))
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
        assert!(report.recommended().is_empty());
        // 54 checks covering spacewar-doctor.ps1 + 26H2 + UFS 3-layer guard + full OSS driver stack.
        assert_eq!(report.checks.len(), 54);
        assert_eq!(report.check("disable_QCOM0A1B").unwrap().status, Status::Pass);
        assert_eq!(report.check("disable_QCOM0AB0").unwrap().status, Status::Pass);
        assert_eq!(report.check("wdog_ext_guard").unwrap().status, Status::Pass);
        assert_eq!(report.check("ufs_guard").unwrap().status, Status::Pass);
        assert_eq!(report.check("bitlocker_prevent_enc").unwrap().status, Status::Pass);
        assert_eq!(report.check("hibernate_disabled").unwrap().status, Status::Pass);
        assert_eq!(report.check("hiberboot_disabled").unwrap().status, Status::Pass);
        assert_eq!(report.check("ufs_disable_delete_notify").unwrap().status, Status::Pass);
        assert_eq!(report.check("sensor_rpc_auto_attach").unwrap().status, Status::Pass);
        let expected_hw = if is_offline { Status::Skip } else { Status::Pass };
        assert_eq!(report.check("qup_oss").unwrap().status, expected_hw);
        assert_eq!(report.check("fingerprint").unwrap().status, expected_hw);
        assert_eq!(report.check("oss_audio").unwrap().status, expected_hw);
        assert_eq!(report.check("oss_npu").unwrap().status, expected_hw);
        assert_eq!(report.check("tscp").unwrap().status, Status::Skip);
    }
}

#[test]
fn every_kit_check_is_present_and_ids_are_unique() {
    let (_, report) = report_of(&healthy_example(false));
    let kit = [
        "bcd_testsigning",
        "bcd_debug",
        "bcd_numproc",
        "disable_QCOM0A1B",
        "disable_QCOM0A1C",
        "disable_QCOM0A1E",
        "disable_QCOM0AB0",
        "disable_QCOM0A36",
        "service_qci2c",
        "service_cnghwassist",
        "service_QcTrEE",
        "qctree_parameters",
        "wifi_pilc",
        "wifi_wpss",
        "wlan_fw_version",
        "sleep_study",
        "cpu_cores",
        "epinephrine",
        "touch",
        "tscp",
        "bluetooth",
        "wifi",
    ];
    assert_eq!(kit.len(), 22);
    for id in kit {
        // Modern DSDT v36 + SPI FT3680 has no TSCP (ACPI\QCOM0AF0\0), so tscp is Skip when touch is OK.
        let expected = if id == "tscp" { Status::Skip } else { Status::Pass };
        assert!(report.check(id).is_some_and(|c| c.status == expected), "{id}");
    }
    for id in [
        "wdog_ext_guard",
        "ufs_guard",
        "bitlocker_prevent_enc",
        "hibernate_disabled",
        "hiberboot_disabled",
        "ufs_disable_delete_notify",
        "sensor_rpc_auto_attach",
        "qup_oss",
        "fingerprint",
        "oss_audio",
        "oss_glyph",
        "oss_sensor_rpc",
        "oss_sensors",
        "oss_haptics",
        "oss_pmic_glink",
        "oss_port",
        "oss_flash",
        "oss_cam_avs",
        "oss_venus",
        "oss_cdsp",
        "oss_npu",
        "oss_gnss",
        "oss_nfc",
        "oss_ipa",
        "oss_mbb",
    ] {
        assert!(report.check(id).is_some_and(|c| c.status == Status::Pass), "{id}");
    }
    let mut ids: Vec<_> = report.checks.iter().map(|c| &c.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), report.checks.len());
}

#[test]
fn testsigning_must_be_yes() {
    for text in ["testsigning             No\n", "description  testsigning Yes\n"] {
        let (facts, report, check) = broken(true, "bcd_testsigning", |f| f["bcd"]["text"] = json!(text));
        assert_eq!(check.status, Status::Fail);
        assert_eq!(ops_for(&facts, &report, "bcd_testsigning"), ["bcdedit /set testsigning on"]);
    }
}

#[test]
fn numproc_limit_is_reported_and_removed() {
    let (facts, report, check) = broken(true, "bcd_numproc", |f| {
        f["bcd"]["text"] = json!("testsigning Yes\nnointegritychecks Yes\nnumproc                 4\n");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("numproc=4") && check.detail.contains("0x101"));
    assert_eq!(ops_for(&facts, &report, "bcd_numproc"), ["bcdedit /deletevalue numproc"]);
}

#[test]
fn debug_integrity_and_toxic_boot_values() {
    let text = "testsigning Yes\ndebug Yes\nisolatedcontext Yes\nflightsigning Yes\n";
    let (facts, report, toxic) = broken(true, "bcd_toxic", |f| f["bcd"]["text"] = json!(text));
    assert_eq!(toxic.status, Status::Fail);
    assert_eq!(
        ops_for(&facts, &report, "bcd_toxic"),
        ["bcdedit /deletevalue isolatedcontext", "bcdedit /deletevalue flightsigning"]
    );
    assert_eq!(report.check("bcd_debug").unwrap().status, Status::Warn);
    assert_eq!(ops_for(&facts, &report, "bcd_debug"), ["bcdedit /set debug off"]);
    assert_eq!(ops_for(&facts, &report, "bcd_nointegritychecks"), ["bcdedit /set nointegritychecks on"]);
}

#[test]
fn without_an_esp_the_boot_configuration_is_skipped() {
    let (_, report, check) = broken(true, "bcd_testsigning", |f| {
        f["bcd"] = json!({ "available": false, "text": "", "error": "no_esp" });
    });
    assert_eq!(check.status, Status::Skip);
    let (.., check) = broken(false, "bcd_testsigning", |f| {
        f["bcd"] = json!({ "available": false, "text": "", "error": "not_admin" });
    });
    assert!(check.status == Status::Skip && check.detail.contains("管理者"));
    assert!(report.checks.iter().filter(|c| c.group == Group::Boot).all(|c| c.repair.is_none()));
    let (.., check) = broken(true, "bcd_testsigning", |f| {
        f["bcd"] = json!({ "available": false, "text": "", "error": "store could not be opened" });
    });
    assert_eq!(check.status, Status::Fail);
}

#[test]
fn enabled_subsystems_are_switched_off_and_other_flags_kept() {
    for (index, id) in [(1, "QCOM0A1C"), (2, "QCOM0A1E"), (4, "QCOM0A36")] {
        let check_id = format!("disable_{id}");
        let (facts, report, check) = broken(true, &check_id, |f| {
            f["devices"][index]["instances"][0]["config_flags"] = json!(0x40);
        });
        assert_eq!(check.status, Status::Fail, "{id}");
        assert!(check.repair.as_ref().unwrap().recommended, "{id}");
        let ops = ops_for(&facts, &report, &check_id);
        assert!(
            ops[0].contains("ConfigFlags = dword:00000041") && ops[0].contains(id.trim_start_matches("QCOM")),
            "{ops:?}"
        );
        assert!(ops[0].starts_with("SYSTEM\\ControlSet001\\Enum\\ACPI\\"), "{ops:?}");
        // A missing value means that the device is on.
        let (.., check) =
            broken(true, &check_id, |f| f["devices"][index]["instances"][0]["config_flags"] = Value::Null);
        assert_eq!(check.status, Status::Fail);
    }
}

#[test]
fn cdsp_states_for_oss_and_minimal_installs() {
    // Online with ConfigFlags=0 and CDSP PnP OK -> Pass with no repair (EpiCdsp + EpiNpu).
    let (_, report) = report_of(&healthy_example(false));
    let check = report.check("disable_QCOM0AB0").unwrap();
    assert_eq!(check.status, Status::Pass);
    assert!(check.detail.contains("ConfigFlags=0") && check.detail.contains("EpiCdsp"), "{}", check.detail);
    assert!(check.repair.is_none());

    // Disabled (ConfigFlags=1) passes both online and offline.
    for is_offline in [true, false] {
        let (.., check) = broken(is_offline, "disable_QCOM0AB0", |f| {
            f["devices"][3]["instances"][0]["config_flags"] = json!(1);
        });
        assert_eq!(check.status, Status::Pass);
        assert!(check.detail.contains("ConfigFlags=1"), "{}", check.detail);
        assert!(check.repair.is_none());
    }

    // Online with ConfigFlags=0 but CDSP PnP broken -> Warn + opt-in repair (even when ADSP is OK).
    let (facts, report, check) = broken(false, "disable_QCOM0AB0", |f| {
        f["devices"][3]["instances"][0]["config_flags"] = json!(0x40);
        f["online"]["opt_in_pnp"]["QCOM0AB0"]["status"] = json!("Error");
        f["online"]["opt_in_pnp"]["QCOM0AB0"]["problem"] = json!("CM_PROB_FAILED_START");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("CM_PROB_FAILED_START"), "{}", check.detail);
    assert!(!check.repair.as_ref().unwrap().recommended);
    assert!(ops_for(&facts, &report, "disable_QCOM0AB0")[0].contains("ConfigFlags = dword:00000041"));

    // Offline with ConfigFlags=0 -> Warn + opt-in repair.
    let (facts, report, check) = broken(true, "disable_QCOM0AB0", |f| {
        f["devices"][3]["instances"][0]["config_flags"] = json!(0);
    });
    assert_eq!(check.status, Status::Warn);
    assert!(!check.repair.as_ref().unwrap().recommended);
    assert!(ops_for(&facts, &report, "disable_QCOM0AB0")[0].contains("ConfigFlags = dword:00000001"));
}

#[test]
fn wdog_ext_guard_fails_when_present_and_deletes_key() {
    let (facts, report, check) = broken(true, "wdog_ext_guard", |f| {
        f["wdog_ext_present"] = json!(true);
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("0x124"), "{}", check.detail);
    assert!(check.repair.as_ref().unwrap().recommended);
    assert_eq!(
        repair_ops(&facts, &report, &["wdog_ext_guard".into()], None).unwrap(),
        [SystemOp::DeleteKey { path: "ControlSet001\\Control\\OSExtensionDatabase\\VEN_QCOM&DEV_100B".into() }]
    );
}

#[test]
fn adsp_states_for_modern_and_legacy_dsdt() {
    // Online with ConfigFlags=0 and ADSP PnP OK -> Pass with no repair (DSDT v35+ / spacewar_adsp.mbn).
    let (_, report) = report_of(&healthy_example(false));
    let check = report.check("disable_QCOM0A1B").unwrap();
    assert_eq!(check.status, Status::Pass);
    assert!(check.detail.contains("ConfigFlags=0") && check.detail.contains("DSDT v35+"), "{}", check.detail);
    assert!(check.repair.is_none());

    // Disabled (ConfigFlags=1) passes both online and offline with no repair.
    for is_offline in [true, false] {
        let (.., check) = broken(is_offline, "disable_QCOM0A1B", |f| {
            f["devices"][0]["instances"][0]["config_flags"] = json!(1);
        });
        assert_eq!(check.status, Status::Pass);
        assert!(check.detail.contains("ConfigFlags=1"), "{}", check.detail);
        assert!(check.repair.is_none());
    }

    // Online with ConfigFlags=0 but ADSP PnP broken or absent -> Warn + opt-in repair (recommended == false).
    let (facts, report, check) = broken(false, "disable_QCOM0A1B", |f| {
        f["devices"][0]["instances"][0]["config_flags"] = json!(0x40);
        f["online"]["adsp"]["status"] = json!("Error");
        f["online"]["adsp"]["problem"] = json!("CM_PROB_FAILED_START");
        f["online"]["opt_in_pnp"]["QCOM0A1B"]["status"] = json!("Error");
        f["online"]["opt_in_pnp"]["QCOM0A1B"]["problem"] = json!("CM_PROB_FAILED_START");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("CM_PROB_FAILED_START"), "{}", check.detail);
    assert!(!check.repair.as_ref().unwrap().recommended);
    assert!(report.recommended().is_empty());
    assert!(ops_for(&facts, &report, "disable_QCOM0A1B")[0].contains("ConfigFlags = dword:00000041"));

    let (.., check) = broken(false, "disable_QCOM0A1B", |f| {
        f["online"]["adsp"] = Value::Null;
        f["online"]["opt_in_pnp"].as_object_mut().unwrap().remove("QCOM0A1B");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(!check.repair.as_ref().unwrap().recommended);

    // Offline with ConfigFlags=0 (or null) -> Warn + opt-in repair (recommended == false).
    for flag in [json!(0), json!(0x40), Value::Null] {
        let (facts, report, check) = broken(true, "disable_QCOM0A1B", |f| {
            f["devices"][0]["instances"][0]["config_flags"] = flag.clone();
        });
        assert_eq!(check.status, Status::Warn, "{flag}");
        assert!(check.detail.contains("DSDT v35+"), "{}", check.detail);
        assert!(!check.repair.as_ref().unwrap().recommended);
        assert!(report.recommended().is_empty());
        let expected = if flag == json!(0x40) { "dword:00000041" } else { "dword:00000001" };
        assert!(ops_for(&facts, &report, "disable_QCOM0A1B")[0].contains(expected));
    }
}

#[test]
fn absent_subsystem_keys_are_made_only_offline() {
    let remove_adsp = |f: &mut Value| f["devices"][0] = json!({ "id": "QCOM0A1B", "present": false, "instances": [] });
    let (facts, report, check) = broken(true, "disable_QCOM0A1B", remove_adsp);
    assert_eq!(check.status, Status::Warn);
    assert!(!check.repair.as_ref().unwrap().recommended);
    assert_eq!(
        ops_for(&facts, &report, "disable_QCOM0A1B"),
        [
            "SYSTEM\\ControlSet001\\Enum\\ACPI\\QCOM0A1B\\2&daba3ff&0  ConfigFlags = dword:00000001（キーが無ければ作成）"
        ]
    );
    let (.., check) = broken(false, "disable_QCOM0A1B", remove_adsp);
    assert_eq!(check.status, Status::Warn);
    assert!(check.repair.is_none(), "PnP owns the key on a running system");

    let remove_amss = |f: &mut Value| f["devices"][1] = json!({ "id": "QCOM0A1C", "present": false, "instances": [] });
    let (.., check) = broken(true, "disable_QCOM0A1C", remove_amss);
    assert_eq!(check.status, Status::Warn);
    assert!(check.repair.as_ref().unwrap().recommended);
}

#[test]
fn service_start_types() {
    for (name, wrong, wanted, absent_status) in
        [("qci2c", 0, 4, Status::Pass), ("cnghwassist", 0, 4, Status::Warn), ("QcTrEE", 0, 3, Status::Warn)]
    {
        let id = format!("service_{name}");
        let (facts, report, check) = broken(true, &id, |f| f["services"][name] = json!(wrong));
        assert_eq!(check.status, Status::Fail);
        assert_eq!(
            ops_for(&facts, &report, &id),
            [format!("SYSTEM\\ControlSet001\\Services\\{name}  Start = dword:{wanted:08x}")]
        );
        let (.., check) = broken(true, &id, |f| f["services"][name] = Value::Null);
        assert_eq!(check.status, absent_status, "{name}");
        assert!(check.repair.is_none());
    }
}

#[test]
fn qci2c_states_for_oss_qupv3_and_stock_drivers() {
    // Absent (null or omitted key) is Pass with no repair, for the 100% OSS spacewar-qup configuration.
    for is_offline in [true, false] {
        let (_, report, check) = broken(is_offline, "service_qci2c", |f| f["services"]["qci2c"] = Value::Null);
        assert_eq!(check.status, Status::Pass);
        assert!(check.detail.contains("OSS QUPv3"), "{}", check.detail);
        assert!(check.repair.is_none());
        assert!(report.recommended().is_empty());

        let (_, report, check) = broken(is_offline, "service_qci2c", |f| {
            f["services"].as_object_mut().unwrap().remove("qci2c");
        });
        assert_eq!(check.status, Status::Pass);
        assert!(check.repair.is_none());
        assert!(report.recommended().is_empty());
    }

    // Start == 4 continues to pass.
    let (.., check) = broken(true, "service_qci2c", |f| f["services"]["qci2c"] = json!(4));
    assert_eq!(check.status, Status::Pass);
    assert_eq!(check.detail, "Start=4");
    assert!(check.repair.is_none());

    // Any active Start value (0/1/2/3) fails and repairs to Start=4 without creating the key.
    for start in [0, 1, 2, 3] {
        let (facts, report, check) = broken(true, "service_qci2c", |f| f["services"]["qci2c"] = json!(start));
        assert_eq!(check.status, Status::Fail, "start={start}");
        assert!(check.detail.contains("WHEA 0x124"), "{}", check.detail);
        assert_eq!(
            repair_ops(&facts, &report, &["service_qci2c".into()], None).unwrap(),
            [SystemOp::Dword {
                path: "ControlSet001\\Services\\qci2c".into(),
                name: "Start".into(),
                value: 4,
                create: false,
            }]
        );
    }
}

#[test]
fn qctree_parameters_go_back_to_the_verified_values() {
    let extra = "{00000000-0000-0000-0000-000000000001}";
    let (facts, report, check) = broken(true, "qctree_parameters", |f| {
        f["qctree"]["fs_listener"] = json!(1);
        f["qctree"]["register_shm_bridge"] = json!(0);
        f["qctree"]["secure_services"][0]["enabled"] = json!(0);
        f["qctree"]["secure_services"][3]["enabled"] = json!(1);
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("FSListener=1") && check.detail.contains("RegisterShmBridge=0"), "{}", check.detail);
    let ops = ops_for(&facts, &report, "qctree_parameters").join("\n");
    assert!(
        ops.contains("FSListener = dword:00000000")
            && ops.contains("QseeLogBuffer = dword:00000000")
            && ops.contains("RegisterShmBridge = dword:00000001"),
        "{ops}"
    );
    assert!(ops.contains(&format!("{}  Enabled = dword:00000001", SECURE_SERVICES[0])), "{ops}");
    assert!(ops.contains(&format!("{extra}  Enabled = dword:00000000")), "{ops}");

    let (.., check) = broken(true, "qctree_parameters", |f| f["qctree"] = json!({ "exists": false }));
    assert_eq!(check.status, Status::Fail);
    assert_eq!(check.repair.unwrap().needs_backup.as_deref(), Some("qctree_params.reg"));
}

fn sample_backup() -> ConfigBackup {
    let reg = |key: &str| {
        format!(
            "Windows Registry Editor Version 5.00\r\n\r\n[{PORTABLE_ROOT}\\{key}]\r\n\"A\"=dword:00000001\r\n\r\n\
             [{PORTABLE_ROOT}\\{key}\\2&daba3ff&0\\Device Parameters\\IMEM]\r\n\"B\"=hex:01,\\\r\n  02\r\n"
        )
    };
    ConfigBackup {
        dir: PathBuf::new(),
        files: ConfigFile::ALL.iter().map(|f| (f.name.to_owned(), reg(f.key))).collect(),
    }
}

#[test]
fn wifi_keys_come_back_from_the_saved_configuration() {
    for (index, id, file) in [
        (0, "wifi_pilc", "pilc_qcom06e0.reg"),
        (1, "wifi_wpss", "wpss_qcom0ae2.reg"),
        (2, "wifi_ssdd", "ssdd_qcom0a20.reg"),
    ] {
        let (facts, report, check) = broken(true, id, |f| f["subsystems"][index]["instance"] = Value::Null);
        assert_eq!(check.status, Status::Fail, "{id}");
        let without = repair_ops(&facts, &report, &[id.to_owned()], None).unwrap_err();
        assert!(without.to_string().contains(file), "{without}");
        let ops = repair_ops(&facts, &report, &[id.to_owned()], Some(&sample_backup())).unwrap();
        let [SystemOp::Import { file: name, text }] = ops.as_slice() else { panic!("{ops:?}") };
        assert_eq!(name, file);
        assert!(text.contains("[HKEY_LOCAL_MACHINE\\WOA_TB_SYS\\ControlSet001\\Enum\\ACPI\\"), "{text}");
        assert!(!text.contains("CurrentControlSet"), "{text}");

        let (.., check) = broken(true, id, |f| f["subsystems"][index]["missing"] = json!(["PDInfo"]));
        let expected = if id == "wifi_ssdd" { Status::Warn } else { Status::Fail };
        assert_eq!(check.status, expected, "{id}");
        assert!(check.detail.contains("PDInfo"));
    }
}

#[test]
fn imports_run_before_enforced_values() {
    let mut facts = healthy_example(true);
    facts["subsystems"][0]["instance"] = Value::Null;
    facts["services"]["qci2c"] = json!(0);
    facts["qctree"] = json!({ "exists": false });
    let (facts, report) = report_of(&facts);
    let ids = ["service_qci2c", "qctree_parameters", "wifi_pilc"].map(str::to_owned);
    let ops = repair_ops(&facts, &report, &ids, Some(&sample_backup())).unwrap();
    let last_import = ops.iter().rposition(|o| matches!(o, SystemOp::Import { .. })).unwrap();
    let first_value = ops.iter().position(|o| matches!(o, SystemOp::Dword { .. })).unwrap();
    assert_eq!(last_import, 1);
    assert!(last_import < first_value);
}

#[test]
fn saved_files_cannot_reach_other_keys() {
    let facts: Snapshot = serde_json::from_value(healthy_example(false)).unwrap();
    let file = |key: &str| format!("Windows Registry Editor Version 5.00\r\n\r\n[{key}]\r\n\"A\"=\"B\"\r\n");
    let good = format!("{PORTABLE_ROOT}\\Enum\\ACPI\\QCOM06E0\\x");
    assert!(map_reg_file("pilc_qcom06e0.reg", &file(&good), &facts).unwrap().contains(&good));
    for key in [
        format!("-{good}"),
        format!("{PORTABLE_ROOT}\\Enum\\ACPI\\QCOM06E01"),
        format!("{PORTABLE_ROOT}\\Enum\\ACPI"),
        format!("{PORTABLE_ROOT}\\Services\\QcTrEE"),
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run".to_owned(),
        "HKEY_CURRENT_USER".to_owned(),
        "あ".to_owned(),
    ] {
        let result = map_reg_file("pilc_qcom06e0.reg", &file(&key), &facts);
        assert!(matches!(result, Err(Error::Blocked(_))), "{key}");
    }
    assert!(map_reg_file("evil.reg", &file(&good), &facts).is_err());
    assert!(map_reg_file("pilc_qcom06e0.reg", "REGEDIT4\r\n", &facts).is_err());
    assert!(map_reg_file("pilc_qcom06e0.reg", "Windows Registry Editor Version 5.00\r\n", &facts).is_err());
}

#[test]
fn wlan_firmware_version_and_debug_log() {
    // Both 00228 (Nothing OEM stock wpss.mbn, preferred) and 00816 (legacy Kodiak) must PASS with no repair.
    for accepted in ["00228", "00816"] {
        let (.., check) = broken(true, "wlan_fw_version", |f| f["wlan"][0]["fw_version"] = json!(accepted));
        assert_eq!(check.status, Status::Pass, "accepted={accepted}");
        assert_eq!(check.detail, accepted);
        assert!(check.repair.is_none(), "must never repair accepted fwVersion {accepted}");
    }

    // Invalid fwVersion fails and repairs to 00228 (preferred default), never 00816.
    let (facts, report, check) = broken(true, "wlan_fw_version", |f| f["wlan"][0]["fw_version"] = json!("00512"));
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("00512") && check.detail.contains("00228") && check.detail.contains("00816"));
    assert!(ops_for(&facts, &report, "wlan_fw_version")[0].ends_with("\\0010  fwVersion = \"00228\""));

    // When one entry already has 00228 and another is invalid, repair touches ONLY the invalid entry.
    let (facts, report, check) = broken(true, "wlan_fw_version", |f| {
        f["wlan"] = json!([
            { "key": "0010", "desc": "WCN6750", "fw_version": "00228", "debug_log": 0 },
            { "key": "0011", "desc": "WCN6750", "fw_version": "00512", "debug_log": 0 },
        ]);
    });
    assert_eq!(check.status, Status::Fail);
    let ops = ops_for(&facts, &report, "wlan_fw_version");
    assert_eq!(ops.len(), 1);
    assert!(ops[0].ends_with("\\0011  fwVersion = \"00228\""), "{ops:?}");

    let (facts, report, check) = broken(true, "wlan_debug_log", |f| f["wlan"][0]["debug_log"] = json!(1));
    assert_eq!(check.status, Status::Warn);
    assert!(ops_for(&facts, &report, "wlan_debug_log")[0].ends_with("GlobalDebugLogOutput = dword:00000000"));

    let (.., check) = broken(true, "wlan_fw_version", |f| f["wlan"] = json!([]));
    assert_eq!(check.status, Status::Warn);
}

#[test]
fn ufs_guard_power_bitlocker_and_sensor_rpc_checks() {
    // EpiUfsGuard missing -> Warn with no automatic repair (adding without .sys would BSOD).
    let (.., check) = broken(true, "ufs_guard", |f| f["disk_lower_filters"] = json!([]));
    assert_eq!(check.status, Status::Warn);
    assert!(check.repair.is_none());

    // PreventDeviceEncryption != 1 -> Warn + repair to 1.
    let (facts, report, check) = broken(true, "bitlocker_prevent_enc", |f| f["prevent_device_encryption"] = Value::Null);
    assert_eq!(check.status, Status::Warn);
    assert_eq!(
        ops_for(&facts, &report, "bitlocker_prevent_enc"),
        ["SYSTEM\\ControlSet001\\Control\\BitLocker  PreventDeviceEncryption = dword:00000001（キーが無ければ作成）"]
    );

    // HibernateEnabled != 0 -> Warn + repair to 0.
    let (facts, report, check) = broken(true, "hibernate_disabled", |f| f["hibernate_enabled"] = json!(1));
    assert_eq!(check.status, Status::Warn);
    assert_eq!(
        ops_for(&facts, &report, "hibernate_disabled"),
        ["SYSTEM\\ControlSet001\\Control\\Power  HibernateEnabled = dword:00000000（キーが無ければ作成）"]
    );

    // HiberbootEnabled != 0 -> Warn + repair to 0.
    let (facts, report, check) = broken(true, "hiberboot_disabled", |f| f["hiberboot_enabled"] = json!(1));
    assert_eq!(check.status, Status::Warn);
    assert_eq!(
        ops_for(&facts, &report, "hiberboot_disabled"),
        ["SYSTEM\\ControlSet001\\Control\\Session Manager\\Power  HiberbootEnabled = dword:00000000（キーが無ければ作成）"]
    );

    // DisableDeleteNotify != 1 -> Warn + repair to 1.
    let (facts, report, check) = broken(true, "ufs_disable_delete_notify", |f| f["disable_delete_notify"] = json!(0));
    assert_eq!(check.status, Status::Warn);
    assert_eq!(
        ops_for(&facts, &report, "ufs_disable_delete_notify"),
        ["SYSTEM\\ControlSet001\\Control\\FileSystem  DisableDeleteNotify = dword:00000001（キーが無ければ作成）"]
    );

    // EpiSensorRpc absent -> Skip; present with AutoAttach=0 -> Warn + repair to 1.
    let (.., check) = broken(true, "sensor_rpc_auto_attach", |f| {
        f["epi_sensor_rpc_exists"] = json!(false);
        f["epi_sensor_rpc_auto_attach"] = Value::Null;
    });
    assert_eq!(check.status, Status::Skip);
    assert!(check.repair.is_none());

    let (facts, report, check) = broken(true, "sensor_rpc_auto_attach", |f| {
        f["epi_sensor_rpc_exists"] = json!(true);
        f["epi_sensor_rpc_auto_attach"] = json!(0);
    });
    assert_eq!(check.status, Status::Warn);
    assert_eq!(
        ops_for(&facts, &report, "sensor_rpc_auto_attach"),
        ["SYSTEM\\ControlSet001\\Services\\EpiSensorRpc\\Parameters  AutoAttach = dword:00000001（キーが無ければ作成）"]
    );
}

#[test]
fn optional_oss_drivers_pass_fail_warn_and_skip_offline() {
    let (_, offline_report) = report_of(&healthy_example(true));
    assert_eq!(offline_report.check("oss_audio").unwrap().status, Status::Skip);
    assert_eq!(offline_report.check("oss_mbb").unwrap().status, Status::Skip);

    // Missing optional OSS driver online -> Warn (non-blocking for minimal installs).
    let (.., check) = broken(false, "oss_audio", |f| {
        let pnp = f["online"]["pnp"].as_array_mut().unwrap();
        let entry = pnp.iter_mut().find(|p| p["key"] == "oss_audio").unwrap();
        entry["id"] = Value::Null;
        entry["status"] = Value::Null;
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("未導入"), "{}", check.detail);

    // Present with Fault -> Fail with problem code.
    let (.., check) = broken(false, "oss_npu", |f| {
        let pnp = f["online"]["pnp"].as_array_mut().unwrap();
        let entry = pnp.iter_mut().find(|p| p["key"] == "oss_npu").unwrap();
        entry["status"] = json!("Error");
        entry["problem"] = json!("CM_PROB_FAILED_START");
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("CM_PROB_FAILED_START"), "{}", check.detail);
}

#[test]
fn sleep_study_must_be_off() {
    for value in [Value::Null, json!(0)] {
        let (facts, report, check) = broken(true, "sleep_study", |f| f["sleep_study_disabled"] = value);
        assert_eq!(check.status, Status::Fail);
        assert_eq!(
            ops_for(&facts, &report, "sleep_study"),
            ["SYSTEM\\ControlSet001\\Control\\Power  SleepStudyDisabled = dword:00000001"]
        );
    }
}

#[test]
fn password_time_is_found_in_the_flat_and_the_nested_hive() {
    for base in ["Domains\\Account\\Users", "SAM\\Domains\\Account\\Users"] {
        let (facts, report, check) = broken(true, "sam_pwd_last_set", |f| {
            f["sam"]["bases"] = json!([{ "path": base, "users": [
                { "rid": "000001F4", "pwd_last_set": "0000000000000000" },
                { "rid": "000003E8", "pwd_last_set": "0000000000000000" },
                { "rid": "000003E9", "pwd_last_set": "00c0d5a1b273dc01" },
                { "rid": "000003EA", "pwd_last_set": null },
            ]}]);
        });
        assert_eq!(check.status, Status::Fail, "{base}");
        // Built-in accounts below RID 1000 stay as they are.
        assert_eq!(
            repair_ops(&facts, &report, &["sam_pwd_last_set".into()], None).unwrap(),
            [SystemOp::SamTime { path: format!("{base}\\000003E8") }]
        );
    }
    let (.., check) = broken(true, "sam_pwd_last_set", |f| {
        // Only built-in accounts in the first form: the second one decides.
        f["sam"]["bases"] = json!([
            { "path": "Domains\\Account\\Users", "users": [{ "rid": "000001F4", "pwd_last_set": "00" }] },
            { "path": "SAM\\Domains\\Account\\Users", "users": [{ "rid": "000003E9", "pwd_last_set": "0000000000000000" }] },
        ]);
    });
    assert_eq!(check.status, Status::Fail);
    let (.., check) = broken(true, "sam_pwd_last_set", |f| f["sam"] = json!({ "error": "denied", "bases": [] }));
    assert_eq!(check.status, Status::Warn);
    let (_, online) = report_of(&healthy_example(false));
    assert_eq!(online.check("sam_pwd_last_set").unwrap().status, Status::Skip);
}

#[test]
fn sysprep_and_oobe_states() {
    let (facts, report, check) = broken(true, "sysprep_state", |f| f["setup"]["generalization_state"] = json!(6));
    assert_eq!(check.status, Status::Fail);
    assert_eq!(
        ops_for(&facts, &report, "sysprep_state"),
        [
            "SYSTEM\\Setup\\Status\\SysprepStatus  GeneralizationState = dword:00000007",
            "SYSTEM\\Setup\\Status\\SysprepStatus  CleanupState = dword:00000002"
        ]
    );
    let (facts, report, check) = broken(true, "oobe_completion", |f| {
        f["setup"]["in_progress"] = json!(1);
        f["setup"]["child_setup_exe"] = json!(1);
    });
    assert_eq!(check.status, Status::Fail);
    assert!(!report.recommended().contains(&"oobe_completion".to_owned()), "a new installation needs its setup");
    let ops = ops_for(&facts, &report, "oobe_completion").join("\n");
    for wanted in
        ["setup.exe = dword:00000003", "SystemSetupInProgress = dword:00000000", "SetupType", "CmdLine = \"\""]
    {
        assert!(ops.contains(wanted), "{wanted}: {ops}");
    }
}

#[test]
fn online_hardware_states() {
    let (.., check) = broken(false, "cpu_cores", |f| f["online"]["cpus"] = json!(4));
    assert_eq!(check.status, Status::Warn);
    for (index, id) in [(0, "epinephrine"), (1, "touch"), (3, "bluetooth"), (4, "wifi")] {
        let (.., check) = broken(false, id, |f| {
            f["online"]["pnp"][index]["status"] = json!("Error");
            f["online"]["pnp"][index]["problem"] = json!("CM_PROB_FAILED_ADD");
        });
        assert_eq!(check.status, Status::Fail, "{id}");
        assert!(check.detail.contains("CM_PROB_FAILED_ADD"));
        let (.., check) = broken(false, id, |f| f["online"]["pnp"][index]["id"] = Value::Null);
        assert_eq!(check.status, if index == 0 { Status::Warn } else { Status::Fail }, "{id}");
    }
    let (.., check) = broken(false, "epinephrine", |f| f["online"]["pnp"][0]["version"] = json!("21.0.0.1"));
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("20.x"));

    // TSCP absent while Touch (FT3680) is OK -> Skip (SPI standalone / modern DSDT).
    let (_, report) = report_of(&healthy_example(false));
    let tscp = report.check("tscp").unwrap();
    assert_eq!(tscp.status, Status::Skip);
    assert!(tscp.detail.contains("FT3680"), "{}", tscp.detail);

    // TSCP absent while Touch is broken or missing -> Fail.
    let (.., check) = broken(false, "tscp", |f| {
        f["online"]["pnp"][1]["status"] = json!("Error");
    });
    assert_eq!(check.status, Status::Fail);
    let (.., check) = broken(false, "tscp", |f| {
        f["online"]["pnp"][1]["id"] = Value::Null;
    });
    assert_eq!(check.status, Status::Fail);

    // Legacy DSDT with TSCP present: OK -> Pass, Error -> Fail.
    let (.., check) = broken(false, "tscp", |f| {
        f["online"]["pnp"][2] = json!({
            "key": "tscp",
            "id": "ACPI\\QCOM0AF0\\0",
            "status": "OK",
            "problem": "CM_PROB_NONE",
            "name": "TSCP",
            "version": "1.0.0.0",
        });
    });
    assert_eq!(check.status, Status::Pass);
    let (.., check) = broken(false, "tscp", |f| {
        f["online"]["pnp"][2] = json!({
            "key": "tscp",
            "id": "ACPI\\QCOM0AF0\\0",
            "status": "Error",
            "problem": "CM_PROB_FAILED_ADD",
            "name": "TSCP",
            "version": "1.0.0.0",
        });
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("CM_PROB_FAILED_ADD"));
}

#[test]
fn oss_qupv3_states() {
    // Offline -> Skip.
    let (_, offline_report) = report_of(&healthy_example(true));
    assert_eq!(offline_report.check("qup_oss").unwrap().status, Status::Skip);

    // Online with healthy spacewar-qup including EpiI2cSpb disabled unused buses -> Pass.
    let (_, report) = report_of(&healthy_example(false));
    let qup = report.check("qup_oss").unwrap();
    assert_eq!(qup.status, Status::Pass);
    assert!(qup.detail.contains("EpiI2c 1.0.0.7") && qup.detail.contains("EpiI2cSpb 1.0.0.5"), "{}", qup.detail);

    // Online with all 5 absent (0 devices) -> Skip.
    let (.., check) = broken(false, "qup_oss", |f| {
        for item in f["online"]["qup"].as_array_mut().unwrap() {
            item["ok_count"] = json!(0);
            item["disabled_count"] = json!(0);
            item["fault_count"] = json!(0);
        }
    });
    assert_eq!(check.status, Status::Skip);

    // Online with a faulty instance -> Fail listing faulty driver.
    let (.., check) = broken(false, "qup_oss", |f| {
        f["online"]["qup"][1]["fault_count"] = json!(1);
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("EpiI2cSpb"), "{}", check.detail);

    // Online with installed driver having only disabled instances (ok_count == 0, fault_count == 0) -> Warn.
    let (.., check) = broken(false, "qup_oss", |f| {
        f["online"]["qup"][1]["ok_count"] = json!(0);
        f["online"]["qup"][1]["disabled_count"] = json!(5);
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("EpiI2cSpb"), "{}", check.detail);
}

#[test]
fn fingerprint_states() {
    // Offline -> Skip.
    let (_, offline_report) = report_of(&healthy_example(true));
    assert_eq!(offline_report.check("fingerprint").unwrap().status, Status::Skip);

    // Online healthy -> Pass.
    let (_, report) = report_of(&healthy_example(false));
    let fp = report.check("fingerprint").unwrap();
    assert_eq!(fp.status, Status::Pass);
    assert_eq!(fp.detail, "OK / SpacewarFpWbdi 1.0.0.3 / WbioSrvc・FOD オーバーレイ動作中");

    // Online not installed -> Skip.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["present"] = json!(false);
    });
    assert_eq!(check.status, Status::Skip);

    // Device status != OK -> Fail.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["status"] = json!("Error");
        f["online"]["fingerprint"]["problem"] = json!("CM_PROB_FAILED_START");
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("CM_PROB_FAILED_START"), "{}", check.detail);

    // Missing engine adapter DLL -> Fail.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["engine_adapter"] = json!(false);
    });
    assert_eq!(check.status, Status::Fail);
    assert!(check.detail.contains("SpacewarEngineAdapter.dll"), "{}", check.detail);

    // Stopped WbioSrvc -> Warn.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["wbio_srvc"] = json!("Stopped");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("WbioSrvc") && !check.detail.contains("SpacewarFodOverlay"), "{}", check.detail);

    // Stopped SpacewarFodOverlay -> Warn.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["fod_overlay"] = json!("Stopped");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("SpacewarFodOverlay") && !check.detail.contains("WbioSrvc"), "{}", check.detail);

    // Both stopped -> Warn listing both.
    let (.., check) = broken(false, "fingerprint", |f| {
        f["online"]["fingerprint"]["wbio_srvc"] = Value::Null;
        f["online"]["fingerprint"]["fod_overlay"] = json!("Stopped");
    });
    assert_eq!(check.status, Status::Warn);
    assert!(check.detail.contains("WbioSrvc") && check.detail.contains("SpacewarFodOverlay"), "{}", check.detail);
}

#[test]
fn legacy_online_json_without_new_fields_deserializes() {
    let mut facts = healthy_example(false);
    let online = facts["online"].as_object_mut().unwrap();
    online.remove("adsp");
    online.remove("opt_in_pnp");
    online.remove("qup");
    online.remove("fingerprint");
    let (_, report) = report_of(&facts);
    assert_eq!(report.check("disable_QCOM0A1B").unwrap().status, Status::Warn);
    assert_eq!(report.check("disable_QCOM0AB0").unwrap().status, Status::Warn);
    assert_eq!(report.check("qup_oss").unwrap().status, Status::Skip);
    assert_eq!(report.check("fingerprint").unwrap().status, Status::Skip);
}

#[test]
fn nothing_is_changed_on_a_windows_that_is_not_the_phone() {
    let (facts, report, _) = broken(false, "sleep_study", |f| {
        f["spacewar"] = json!(false);
        f["sleep_study_disabled"] = json!(0);
    });
    let result = repair_ops(&facts, &report, &["sleep_study".into()], None);
    assert!(matches!(result, Err(Error::Blocked(_))));
    assert!(matches!(sample_backup().restore_ops(&facts), Err(Error::Blocked(_))));
}

#[test]
fn unknown_or_healthy_items_cannot_be_repaired() {
    let (facts, report) = report_of(&healthy_example(true));
    for id in ["sleep_study", "no_such_check"] {
        assert!(repair_ops(&facts, &report, &[id.into()], None).is_err(), "{id}");
    }
}

#[test]
fn saved_configuration_loads_in_both_encodings() {
    let dir = tempfile::tempdir().unwrap();
    assert!(ConfigBackup::load(dir.path()).is_err());
    let sample = sample_backup();
    std::fs::write(dir.path().join("pilc_qcom06e0.reg"), encode_utf16(&sample.files["pilc_qcom06e0.reg"])).unwrap();
    std::fs::write(dir.path().join("wpss_qcom0ae2.reg"), &sample.files["wpss_qcom0ae2.reg"]).unwrap();
    std::fs::write(dir.path().join("evil.reg"), "x").unwrap();
    let loaded = ConfigBackup::load(dir.path()).unwrap();
    assert_eq!(loaded.files.len(), 2);
    assert_eq!(loaded.files["pilc_qcom06e0.reg"], sample.files["pilc_qcom06e0.reg"]);
    let facts: Snapshot = serde_json::from_value(healthy_example(true)).unwrap();
    assert_eq!(loaded.restore_ops(&facts).unwrap().len(), 2);
}

#[test]
fn control_set_names_from_the_script_are_checked() {
    assert!(is_control_set("ControlSet001") && is_control_set("CurrentControlSet"));
    for bad in ["", "ControlSet1", "ControlSet001\\..", "SYSTEM", "ControlSetABC"] {
        assert!(!is_control_set(bad), "{bad}");
    }
}

#[test]
fn ram_variant_warns_only_when_physical_ram_mismatches_profile() {
    let mut ok = healthy_example(false);
    ok["online"]["total_ram_mb"] = json!(7106); // ~6.94 GiB usable on 8GB spacewar
    let facts: Snapshot = serde_json::from_value(ok).unwrap();
    let report = evaluate_with_profile(&facts, &WinTarget::Local, &DeviceProfile::spacewar());
    assert!(report.check("ram_variant").is_none());
    assert!(report.check("cpu_cores").unwrap().detail.contains("6.9 GiB"));

    let mut mismatch = healthy_example(false);
    mismatch["online"]["total_ram_mb"] = json!(11200); // ~10.9 GiB usable -> 12GB variant
    let facts: Snapshot = serde_json::from_value(mismatch).unwrap();
    let report = evaluate_with_profile(&facts, &WinTarget::Local, &DeviceProfile::spacewar());
    let ram = report.check("ram_variant").expect("mismatch should emit ram_variant check");
    assert_eq!(ram.status, Status::Warn);
    assert!(ram.detail.contains("8GB"));

    // Same 12GB unit under spacewar-12-256 passes with no warning.
    let report12 = evaluate_with_profile(&facts, &WinTarget::Local, &DeviceProfile::spacewar_12_256());
    assert!(report12.check("ram_variant").is_none());
}

#[test]
fn generic_profile_checks_display_net_battery_and_pnp_errors_without_epinephrine() {
    let mut facts_json = healthy_example(false);
    facts_json["online"]["display_adapters"] = json!([{
        "id": "PCI\\VEN_17CB\\0",
        "name": "Qualcomm Adreno 660 GPU",
        "status": "OK",
        "problem": "CM_PROB_NONE",
        "service": "qcdxkm",
        "version": "31.0.10.0",
    }]);
    facts_json["online"]["net_adapters"] = json!([{
        "id": "PCI\\VEN_17CB&DEV_1103\\0",
        "name": "Qualcomm FastConnect 6900 Wi-Fi 6E",
        "status": "OK",
        "problem": "CM_PROB_NONE",
        "service": "qcwlan",
        "version": "1.0.0.1",
    }]);
    facts_json["online"]["batteries"] = json!([{
        "id": "ACPI\\PNP0C0A\\0",
        "name": "Microsoft ACPI-Compliant Control Method Battery",
        "status": "OK",
        "problem": "CM_PROB_NONE",
    }]);
    facts_json["online"]["pnp_errors"] = json!([{
        "id": "ACPI\\QCOM9999\\0",
        "name": "Unknown Sensor",
        "class": "System",
        "problem": "CM_PROB_FAILED_START",
    }]);
    let facts: Snapshot = serde_json::from_value(facts_json).unwrap();
    let report = evaluate_with_profile(&facts, &WinTarget::Local, &DeviceProfile::generic());
    assert!(report.check("epinephrine").is_none(), "generic profile must not check Epinephrine");
    assert_eq!(report.check("display_adapter").unwrap().status, Status::Pass);
    assert_eq!(report.check("net_adapter").unwrap().status, Status::Pass);
    assert_eq!(report.check("battery").unwrap().status, Status::Pass);
    let err = report.check("pnp_errors").unwrap();
    assert_eq!(err.status, Status::Warn);
    assert!(err.detail.contains("Unknown Sensor"));
}
