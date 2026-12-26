use serde_json::{Value, json};

use super::*;

fn facts(offline: bool, change: impl FnOnce(&mut Value)) -> Facts {
    let mut value = healthy_example(offline);
    change(&mut value);
    serde_json::from_value(value).unwrap()
}

fn state(offline: bool, change: impl FnOnce(&mut Value)) -> State {
    evaluate(&facts(offline, change), &WinTarget::Local)
}

fn described(facts: &Facts, change: &Change) -> Vec<String> {
    change_ops(facts, change).unwrap().iter().map(SystemOp::describe).collect()
}

fn written(facts: &Facts, change: &Change) -> String {
    match change_ops(facts, change).unwrap().as_slice() {
        [SystemOp::WriteText { path, text }] => {
            assert!(path.ends_with(":\\ProgramData\\Epinephrine\\umd.cfg"), "{path}");
            text.clone()
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn config_keeps_comments_and_other_keys() {
    let text = "; my notes\r\n[umd]\r\nShader=0x7\r\nvkapps = dwm.exe;Taskmgr.exe\r\nVersions=2\r\n\r\n[other]\r\nVkApps=no\r\n";
    let mut cfg = UmdConfig::parse(text);
    assert_eq!(cfg.render(), text);
    assert_eq!(cfg.number("shader"), Some(7));
    assert_eq!(cfg.apps(), VkApps::List(vec!["dwm.exe".into(), "Taskmgr.exe".into()]));
    assert!(cfg.problems()[0].contains("Versions=2"));
    cfg.set_apps(&VkApps::All).unwrap();
    assert_eq!(
        cfg.render(),
        "; my notes\r\n[umd]\r\nShader=0x7\r\nVkApps=*\r\nVersions=4\r\n\r\n[other]\r\nVkApps=no\r\n"
    );
    assert!(cfg.problems().is_empty());
}

#[test]
fn config_is_made_from_nothing() {
    let mut cfg = UmdConfig::parse("");
    assert!(cfg.is_warp_only(), "no list means WARP");
    cfg.set_apps(&VkApps::List(vec!["dwm.exe".into()])).unwrap();
    assert_eq!(cfg.render(), "[umd]\r\nVkApps=dwm.exe\r\nVersions=4\r\n");
    assert!(UmdConfig::parse("\u{feff}[UMD]\nVersions=4").number("Versions") == Some(4));
}

#[test]
fn numbers_use_c_notation() {
    for (text, value) in
        [("4", Some(4)), ("0x7F", Some(127)), ("010", Some(8)), ("0", Some(0)), ("x", None), ("", None)]
    {
        assert_eq!(parse_c_number(text), value, "{text}");
    }
}

#[test]
fn warp_fallback_keeps_the_old_list_and_can_be_undone() {
    for list in ["*", "dwm.exe,Taskmgr.exe"] {
        let mut cfg = UmdConfig::parse(&format!("[umd]\r\nVersions=4\r\nVkApps={list}\r\n"));
        cfg.enable_warp_fallback();
        let text = cfg.render();
        assert!(cfg.is_warp_only() && text.contains("Versions=4\r\n") && text.contains("VkApps=\r\n"), "{text}");
        // A second click must not lose the list.
        cfg.enable_warp_fallback();
        assert_eq!(cfg.render(), text);
        let stashed = UmdConfig::parse(&text).stashed_apps().unwrap();
        assert_eq!(stashed, VkApps::parse(list));
        cfg.set_apps(&stashed).unwrap();
        assert_eq!(cfg.render(), format!("[umd]\r\nVersions=4\r\nVkApps={list}\r\n"));
    }
}

#[test]
fn app_lists_follow_the_limits_of_the_driver() {
    assert_eq!(VkApps::parse(" ; , "), VkApps::None);
    assert_eq!(VkApps::parse("dwm.exe,*"), VkApps::All);
    let list = |items: &[&str]| VkApps::List(items.iter().map(|s| (*s).to_owned()).collect());
    assert_eq!(list(&["a.exe", "b.EXE"]).render().unwrap(), "a.exe,b.EXE");
    let long = format!("{}.exe", "a".repeat(124));
    for bad in ["dwm", "C:\\x.exe", "a=b.exe", "メモ.exe", "x.exe\r\nShader=0", long.as_str()] {
        assert!(list(&[bad]).render().is_err(), "{bad}");
    }
    let many: Vec<String> = (0..40).map(|i| format!("app{i:02}.exe")).collect();
    assert!(VkApps::List(many).render().unwrap_err().to_string().contains("255"));
}

#[test]
fn healthy_driver() {
    for offline in [true, false] {
        let s = state(offline, |_| {});
        assert_eq!(s.driver.status, Status::Pass);
        assert_eq!(s.configured_mode, Some(WddmMode::FullPersistent));
        assert!(!s.warp_only && s.cfg_problems.is_empty());
        for item in s.firmware.iter().chain(&s.dll_access).chain(&s.diagnostics) {
            assert_eq!(item.status, Status::Pass, "{item:?}");
        }
    }
}

#[test]
fn driver_problems_are_named() {
    let s = state(false, |f| f["driver"]["version"] = json!("21.3.0.0"));
    assert!(s.driver.status == Status::Fail && s.driver.detail.contains("0xC0000182"));
    let s = state(false, |f| {
        f["driver"]["status"] = json!("Error");
        f["driver"]["problem"] = json!("CM_PROB_FAILED_START");
    });
    assert!(s.driver.status == Status::Fail && s.driver.detail.contains("CM_PROB_FAILED_START"));
    assert_eq!(state(false, |f| f["device_exists"] = json!(false)).driver.status, Status::Fail);
    assert_eq!(state(true, |f| f["driver"]["version"] = Value::Null).driver.status, Status::Fail);
}

#[test]
fn firmware_presence_and_sizes() {
    let with = |index: usize, size: Value| state(true, |f| f["files"][index]["size"] = size).firmware;
    assert_eq!(with(0, Value::Null)[0].status, Status::Fail);
    assert_eq!(with(0, json!(0))[0].status, Status::Fail);
    assert_eq!(with(0, json!(0x4_0001))[0].status, Status::Fail);
    assert_eq!(with(1, json!(40_495))[1].status, Status::Fail);
    assert_eq!(with(2, json!(14_000))[2].status, Status::Fail);
    // Installed under the name from the guide only: the driver would not find it.
    let only_mbn = state(true, |f| {
        f["files"][2]["size"] = Value::Null;
        f["files"][3]["size"] = json!(14_264);
    });
    assert_eq!(only_mbn.firmware[2].status, Status::Warn);
    assert!(only_mbn.firmware[2].detail.contains("a660_zap.elf"));
}

#[test]
fn both_app_container_groups_need_access() {
    let check = |rules: Value| state(true, |f| f["acl"][0]["rules"] = rules).dll_access[0].clone();
    let rule = |sid: &str, allow: bool, rights: u32| json!({ "sid": sid, "allow": allow, "rights": rights });
    assert_eq!(check(json!([])).status, Status::Fail);
    let half = check(json!([rule("S-1-15-2-1", true, 0x1200A9)]));
    assert!(half.status == Status::Fail && half.detail.contains("RESTRICTED"));
    let read_only = check(json!([rule("S-1-15-2-1", true, 0x120089), rule("S-1-15-2-2", true, 0x1200A9)]));
    assert_eq!(read_only.status, Status::Fail, "execute is missing");
    for rights in [0x001F_01FF, 0x0002_00A9, 0x1000_0000, 0xA000_0000] {
        let ok = check(json!([rule("S-1-15-2-1", true, rights), rule("S-1-15-2-2", true, rights)]));
        assert_eq!(ok.status, Status::Pass, "{rights:08x}");
    }
    let denied = check(json!([
        rule("S-1-15-2-1", true, 0x1200A9),
        rule("S-1-15-2-2", true, 0x1200A9),
        rule("S-1-15-2-2", false, 0x20),
    ]));
    assert_eq!(denied.status, Status::Fail);
}

#[test]
fn diagnostics_explain_failures() {
    let diag = |change: fn(&mut Value)| state(false, |f| change(&mut f["diag"])).diagnostics;
    let find = |items: &[Item], title: &str| {
        items.iter().find(|i| i.title.contains(title)).unwrap_or_else(|| panic!("{title}: {items:?}")).clone()
    };
    let items = diag(|d| {
        d["GpuGmuStatus"] = json!(7);
        d["GpuFwStatus"] = json!(1);
        d["WddmStartStatus"] = json!(0xC000_0001_u32);
        d["GpuWddmAutoSkippedWarm"] = json!(1);
    });
    assert_eq!(find(&items, "GMU").detail, "7: タイムアウト");
    assert_eq!(find(&items, "GMU ファームウェア").detail, "1: 開けない");
    assert_eq!(find(&items, "WDDM の開始").detail, "0xC0000001");
    assert_eq!(find(&items, "GPU の自動開始").status, Status::Warn);

    let render = find(&diag(|_| {}), "GpuWddmRender");
    assert!(
        render.detail.contains("ジョブ 1200（成功 1200 / 失敗 0）、平均 800 µs、最大 2100 µs"),
        "{}",
        render.detail
    );
    let flip = find(&diag(|_| {}), "WddmFlipMdp");
    assert!(flip.detail.contains("フリップ 3400（成功 3400 / 時間切れ 0）"), "{}", flip.detail);
}

#[test]
fn unknown_or_short_records_are_not_misread() {
    for value in ["hex:", "hex:0200000060000000", "hex:01000000600000000100", "hex:zz", "text"] {
        let items = state(false, |f| f["diag"] = json!({ "GpuWddmRender": value, "WddmFrame": value })).diagnostics;
        assert!(items.iter().all(|i| i.status != Status::Pass), "{value}: {items:?}");
    }
}

#[test]
fn full_mode_needs_firmware_and_resets_the_strikes() {
    let good = facts(true, |f| f["service"]["EpiWddmBootStrikes"] = json!(2));
    let ops = described(&good, &Change::FullWddm(true));
    assert_eq!(ops.len(), 4);
    assert!(ops[0].contains("Device Parameters  EpiW4bFlip = dword:00000002"), "{ops:?}");
    assert!(ops[1].contains("EpiGpuAuto = dword:00000001"));
    assert!(ops[2].contains("EpiWddmBootStrikes = dword:00000000"));
    assert_eq!(ops[3], "SYSTEM\\ControlSet001\\Services\\Epinephrine  EpiWddmMode = dword:00000003");

    let no_fw = facts(true, |f| f["files"][1]["size"] = Value::Null);
    assert!(matches!(change_ops(&no_fw, &Change::FullWddm(true)), Err(Error::Blocked(_))));
    // Going back to the safe mode must always work.
    assert_eq!(described(&no_fw, &Change::FullWddm(false)).len(), 1);
}

#[test]
fn warp_fallback_works_without_a_config_file() {
    let none = facts(true, |f| f["umd_cfg"] = Value::Null);
    assert_eq!(written(&none, &Change::WarpFallback), "[umd]\r\nVersions=4\r\n");
    let text = written(&facts(false, |_| {}), &Change::WarpFallback);
    assert!(UmdConfig::parse(&text).is_warp_only());
}

#[test]
fn force_bind_only_takes_store_packages_with_a_good_version() {
    let online = facts(false, |f| {
        f["packages"] =
            json!([{ "inf": "C:\\a.inf", "version": "20.0.0.1" }, { "inf": "C:\\b.inf", "version": "21.0.0.1" }]);
    });
    let bind = |f: &Facts, inf: &str| change_ops(f, &Change::ForceBind { inf: inf.into() });
    assert!(bind(&online, "C:\\a.inf").is_ok());
    assert!(matches!(bind(&online, "C:\\b.inf"), Err(Error::Blocked(_))));
    assert!(bind(&online, "C:\\other.inf").is_err());
    assert!(bind(&facts(true, |_| {}), "C:\\a.inf").is_err(), "offline");
}

#[test]
fn another_pc_is_never_changed() {
    let other = facts(false, |f| f["spacewar"] = json!(false));
    for change in [Change::FullWddm(false), Change::WarpFallback, Change::GrantDllAccess] {
        assert!(matches!(change_ops(&other, &change), Err(Error::Blocked(_))));
    }
}

#[test]
fn dll_access_is_granted_to_existing_files_only() {
    let one = facts(true, |f| f["acl"][1]["exists"] = json!(false));
    assert_eq!(
        described(&one, &Change::GrantDllAccess),
        ["icacls R:\\Windows\\System32\\epiumd_vk.dll /grant *S-1-15-2-1:(RX) *S-1-15-2-2:(RX)"]
    );
}

#[test]
fn log_tail() {
    assert_eq!(tail("a\n\nb\nc\n", 2), ["b", "c"]);
    assert!(tail("", 5).is_empty());
}
