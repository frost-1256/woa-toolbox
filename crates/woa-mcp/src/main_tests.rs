use woa_core::uefi::{Library, example_image};

use super::*;

struct Bench {
    server: Server,
    sim: Arc<SimPhone>,
    dir: tempfile::TempDir,
}

fn bench(sim: SimPhone) -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let sim = Arc::new(sim);
    let tools = Tools::new(sim.clone(), Arc::new(AuditLog::new()), dir.path().to_owned(), Settings::default());
    Bench { server: Server { tools }, sim, dir }
}

impl Bench {
    fn request(&self, method: &str, params: Value) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }).to_string();
        let answer = self.server.handle(&line).expect("an answer");
        assert_eq!((&answer["jsonrpc"], &answer["id"]), (&json!("2.0"), &json!(7)));
        // One line per message, whatever the content is.
        assert!(!answer.to_string().contains('\n'));
        answer
    }

    fn tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let answer = self.request("tools/call", json!({ "name": name, "arguments": arguments }));
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        if result["isError"] == true {
            return Err(text);
        }
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), result["structuredContent"]);
        Ok(result["structuredContent"].clone())
    }
}

#[test]
fn handshake_and_tool_list() {
    let b = bench(SimPhone::woa());
    let known = b.request("initialize", json!({ "protocolVersion": "2025-03-26" }));
    assert_eq!(known["result"]["protocolVersion"], "2025-03-26");
    let unknown = b.request("initialize", json!({ "protocolVersion": "1999-01-01" }));
    assert_eq!(unknown["result"]["protocolVersion"], PROTOCOLS[0]);
    assert_eq!(b.request("ping", json!({}))["result"], json!({}));

    let list = b.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "list_profiles",
            "list_devices",
            "get_device_status",
            "get_gpt_layout",
            "run_doctor",
            "get_epinephrine_status",
            "list_uefi_images",
            "plan_repair",
            "plan_fastboot_boot",
            "plan_backup",
            "get_operation_log"
        ]
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
}

#[test]
fn protocol_errors_have_the_right_codes() {
    let b = bench(SimPhone::woa());
    let code = |line: &str| b.server.handle(line).unwrap()["error"]["code"].as_i64().unwrap();
    assert_eq!(code("{"), PARSE_ERROR);
    for line in [
        "[]",
        "1",
        r#"{"id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
    ] {
        assert_eq!(code(line), INVALID_REQUEST, "{line}");
    }
    assert_eq!(code(r#"{"jsonrpc":"2.0","id":1,"method":"no/such"}"#), METHOD_NOT_FOUND);
    assert_eq!(code(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{}}"#), INVALID_PARAMS);
    assert_eq!(
        code(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute_plan"}}"#),
        INVALID_PARAMS
    );
    assert_eq!(
        code(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_devices","arguments":[]}}"#),
        INVALID_PARAMS
    );
}

#[test]
fn notifications_get_no_answer() {
    let b = bench(SimPhone::woa());
    for method in ["notifications/initialized", "no/such"] {
        assert_eq!(b.server.handle(&json!({ "jsonrpc": "2.0", "method": method }).to_string()), None);
    }
}

#[test]
fn device_tools() {
    let b = bench(SimPhone::woa());
    let devices = b.tool("list_devices", json!({})).unwrap();
    assert_eq!(devices["devices"][0]["mode"], "recovery");
    let status = b.tool("get_device_status", json!({})).unwrap();
    assert_eq!((&status["product"], &status["mass_storage"]["enabled"]), (&json!("Spacewar"), &json!(false)));
    let gpt = b.tool("get_gpt_layout", json!({})).unwrap();
    assert_eq!((&gpt["layout"], &gpt["copies_match"]), (&json!("woa"), &json!(true)));
    let part = |name: &str| gpt["partitions"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap().clone();
    assert_eq!(part("super")["write_protected"], true);
    assert_eq!(part("persist")["write_protected"], false);

    assert!(b.tool("get_gpt_layout", json!({ "serial": "OTHER" })).is_err());
    assert!(b.tool("get_gpt_layout", json!({ "serial": 5 })).is_err());
    b.sim.set_mode(None);
    assert!(b.tool("get_gpt_layout", json!({})).unwrap_err().contains("接続されていません"));
}

#[test]
fn doctor_and_repair_plan() {
    let b = bench(SimPhone::woa().with_typical_problems());
    let offline = json!({ "mode": "offline", "win_drive": "R:", "esp_drive": "Y:" });
    let report = b.tool("run_doctor", offline.clone()).unwrap();
    assert_eq!(report["checks"].as_array().unwrap().len(), 54);
    assert!(report["summary"]["fail"].as_u64().unwrap() >= 5);

    let plan = b.tool("plan_repair", offline.clone()).unwrap();
    assert_eq!((&plan["executed"], &plan["risk"]), (&json!(false), &json!("medium")));
    assert_eq!(plan["needs_config_backup"], json!(["wifi_pilc"]));
    let changes = plan["steps"][1]["commands"].to_string();
    assert!(changes.contains("numproc") && changes.contains("qci2c"), "{changes}");

    let mut one = offline.clone();
    one["checks"] = json!(["service_qci2c"]);
    assert_eq!(b.tool("plan_repair", one).unwrap()["checks"], json!(["service_qci2c"]));
    let mut pilc = offline;
    pilc["checks"] = json!(["wifi_pilc"]);
    assert!(b.tool("plan_repair", pilc).unwrap_err().contains("pilc_qcom06e0.reg"));

    let healthy = bench(SimPhone::woa());
    let nothing =
        healthy.tool("plan_repair", json!({ "mode": "offline", "win_drive": "R", "esp_drive": "Y" })).unwrap();
    assert!(nothing["message"].is_string());

    let online = bench(SimPhone::woa().online());
    let online_report = online.tool("run_doctor", json!({ "mode": "local" })).unwrap();
    assert_eq!(online_report["checks"].as_array().unwrap().len(), 54);
    assert_eq!((&online_report["summary"]["fail"], &online_report["summary"]["warn"]), (&json!(0), &json!(0)));
    let status = |id: &str| {
        online_report["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["status"].clone()
    };
    assert_eq!(status("disable_QCOM0A1B"), "PASS");
    assert_eq!(status("disable_QCOM0AB0"), "PASS");
    assert_eq!(status("tscp"), "SKIP");
    assert_eq!(status("qup_oss"), "PASS");
    assert_eq!(status("fingerprint"), "PASS");
    assert_eq!(status("oss_audio"), "PASS");
    assert_eq!(status("oss_npu"), "PASS");
}

#[test]
fn absent_qci2c_is_healthy_in_mcp_doctor_and_repair_plan() {
    let b = bench(SimPhone::woa());
    let offline = json!({ "mode": "offline", "win_drive": "R:", "esp_drive": "Y:" });

    b.sim.edit(|doctor, _| doctor["services"]["qci2c"] = Value::Null);
    let report = b.tool("run_doctor", offline.clone()).unwrap();
    assert_eq!((&report["summary"]["fail"], &report["summary"]["warn"]), (&json!(0), &json!(0)));
    let qci2c = report["checks"].as_array().unwrap().iter().find(|c| c["id"] == "service_qci2c").unwrap();
    assert_eq!(qci2c["status"], "PASS");
    assert!(qci2c["repair"].is_null());
    assert!(b.tool("plan_repair", offline.clone()).unwrap()["message"].is_string());
    let mut only_qci2c = offline.clone();
    only_qci2c["checks"] = json!(["service_qci2c"]);
    assert!(b.tool("plan_repair", only_qci2c.clone()).is_err());

    b.sim.edit(|doctor, _| doctor["services"]["qci2c"] = json!(3));
    let report = b.tool("run_doctor", offline.clone()).unwrap();
    let qci2c = report["checks"].as_array().unwrap().iter().find(|c| c["id"] == "service_qci2c").unwrap();
    assert_eq!(qci2c["status"], "FAIL");
    let plan = b.tool("plan_repair", only_qci2c).unwrap();
    assert_eq!(plan["checks"], json!(["service_qci2c"]));
    assert!(plan["steps"][1]["commands"].to_string().contains("Start = dword:00000004"));
}

#[test]
fn the_boot_configuration_is_only_read_from_a_named_esp() {
    let b = bench(SimPhone::woa());
    let report = b.tool("run_doctor", json!({ "mode": "offline", "win_drive": "R:" })).unwrap();
    let bcd = report["checks"].as_array().unwrap().iter().find(|c| c["id"] == "bcd_testsigning").unwrap().clone();
    assert_eq!(bcd["status"], "SKIP");
}

#[test]
fn targets_are_checked() {
    let b = bench(SimPhone::woa());
    let own = woa_core::guard::host_system_drive().to_string();
    for arguments in [
        json!({}),
        json!({ "mode": "other" }),
        json!({ "mode": "offline", "win_drive": own }),
        json!({ "mode": "winrm" }),
        json!({ "mode": "winrm", "computer": "a; b" }),
    ] {
        assert!(b.tool("run_doctor", arguments.clone()).is_err(), "{arguments}");
    }
    assert!(b.sim.calls().is_empty(), "nothing ran");
}

#[test]
fn driver_status() {
    let b = bench(SimPhone::woa().online());
    let state = b.tool("get_epinephrine_status", json!({ "mode": "local" })).unwrap();
    assert_eq!((&state["driver"]["status"], &state["configured_mode"]), (&json!("PASS"), &json!("full_persistent")));
    assert!(state["umd_vk_log_tail"][0].as_str().unwrap().contains("[vk]"));
}

#[test]
fn images_and_boot_plan() {
    let b = bench(SimPhone::woa());
    assert_eq!(b.tool("list_uefi_images", json!({})).unwrap()["images"], json!([]));
    let library = Library::new(woa_core::execute::library_dir(b.dir.path()));
    library.add("Mu.img", &example_image(1), Vec::new(), None).unwrap();
    assert_eq!(b.tool("list_uefi_images", json!({})).unwrap()["images"][0]["contains_irm_fix"], false);
    assert!(b.tool("plan_fastboot_boot", json!({ "image": "Mu.img" })).unwrap_err().contains("fastboot"));
    b.sim.set_mode(Some(woa_core::device::DeviceMode::Fastboot));
    let plan = b.tool("plan_fastboot_boot", json!({ "image": "Mu.img" })).unwrap();
    assert!(plan["steps"][1]["commands"][0].as_str().unwrap().contains(" boot "));
    assert!(plan["warnings"][0].as_str().unwrap().contains("0x101"));
    assert!(b.tool("plan_fastboot_boot", json!({ "image": "no.img" })).is_err());
    assert_eq!(b.sim.mode(), Some(woa_core::device::DeviceMode::Fastboot), "the phone did not start");
}

#[test]
fn backup_plan_reads_only() {
    let b = bench(SimPhone::woa());
    let plan = b.tool("plan_backup", json!({ "partitions": ["persist"] })).unwrap();
    assert_eq!((&plan["risk"], &plan["executed"]), (&json!("low"), &json!(false)));
    assert!(b.tool("plan_backup", json!({ "partitions": ["nope"] })).is_err());
    assert!(b.tool("plan_backup", json!({ "partitions": "persist" })).is_err());
    assert!(!b.dir.path().join("backups").exists());
}

#[test]
fn operation_log_comes_from_the_newest_session_without_secrets() {
    let b = bench(SimPhone::woa());
    let logs = b.dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("session-20261225-100000.log"), "old").unwrap();
    let token = ["ghp_", &"a1B2".repeat(9)].concat();
    std::fs::write(logs.join("session-20261226-100000.log"), format!("one\ntwo\ntoken {token}")).unwrap();
    let log = b.tool("get_operation_log", json!({ "lines": 2 })).unwrap()["log"].as_str().unwrap().to_owned();
    assert!(log.starts_with("two\n") && !log.contains(&token), "{log}");
    assert!(b.tool("get_operation_log", json!({ "lines": 0 })).is_err());
}

/// No tool may write, whatever it is asked: the simulated phone keeps every command.
#[test]
fn no_tool_writes_to_the_phone() {
    let b = bench(SimPhone::woa().with_typical_problems());
    let before = b.tool("get_gpt_layout", json!({})).unwrap();
    for tool in tools::definitions().as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let _ = b.tool(
            name,
            json!({ "mode": "offline", "win_drive": "R:", "esp_drive": "Y:", "image": "x", "partitions": ["persist"] }),
        );
    }
    for call in b.sim.calls() {
        for bad in
            ["apply.ps1", "config_backup.ps1", "of=/dev/block", " push ", " reboot", " boot ", "sideload", "woa_ms_on"]
        {
            assert!(!call.contains(bad), "{call}");
        }
    }
    assert_eq!(b.tool("get_gpt_layout", json!({})).unwrap(), before);
}

/// The sources of this server never confirm or execute a plan.
#[test]
fn sources_cannot_execute_plans() {
    for source in [include_str!("main.rs"), include_str!("tools.rs")] {
        for word in ["confirm(", "Executor", "ConfirmedPlan"] {
            assert!(!source.contains(word), "{word}");
        }
    }
}
