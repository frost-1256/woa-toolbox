//! MCP server over standard input and output: one JSON-RPC 2.0 message per line.
//!
//! It reads and plans. It has no way to run a plan: that takes a confirmation in the GUI.
//! Standard output carries JSON-RPC only; everything else goes to standard error.

mod tools;

use std::io::{BufRead as _, Write as _};
use std::sync::Arc;

use serde_json::{Value, json};
use woa_core::logging::AuditLog;
use woa_core::runner::{CommandRunner, RealRunner};
use woa_core::settings::{Settings, data_dir};
use woa_core::sim::SimPhone;

use tools::Tools;

const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

struct Server {
    tools: Tools,
}

impl Server {
    /// Answers one line. `None` for notifications.
    fn handle(&self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(e) => return Some(failure(&Value::Null, PARSE_ERROR, &format!("Parse error: {e}"))),
        };
        let id = message.get("id").cloned();
        let valid_id = matches!(id, None | Some(Value::String(_) | Value::Number(_)));
        let method = message.get("method").and_then(Value::as_str);
        let (true, Some("2.0"), Some(method)) = (valid_id, message.get("jsonrpc").and_then(Value::as_str), method)
        else {
            let id = id.filter(|_| valid_id).unwrap_or(Value::Null);
            return Some(failure(&id, INVALID_REQUEST, "Invalid Request"));
        };
        // Without an id it is a notification and gets no answer, not even an error.
        let id = id?;
        let empty = json!({});
        let params = message.get("params").unwrap_or(&empty);
        Some(match self.call(method, params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, text)) => failure(&id, code, &text),
        })
    }

    fn call(&self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => {
                let wanted = params["protocolVersion"].as_str().unwrap_or_default();
                let version = PROTOCOLS.into_iter().find(|p| *p == wanted).unwrap_or(PROTOCOLS[0]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "woa-toolbox-mcp", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Reads the state of a Nothing Phone (1) running Windows on ARM and makes plans. \
                                     Nothing is ever changed: plans have to be made and confirmed again in the WoA Toolbox GUI.",
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools::definitions() })),
            "tools/call" => {
                let name = params["name"].as_str().ok_or((INVALID_PARAMS, "Missing tool name".to_owned()))?;
                let empty = json!({});
                let arguments = params.get("arguments").filter(|a| !a.is_null()).unwrap_or(&empty);
                if !arguments.is_object() {
                    return Err((INVALID_PARAMS, "arguments must be an object".into()));
                }
                let result = self
                    .tools
                    .call(name, arguments)
                    .ok_or_else(|| (INVALID_PARAMS, format!("Unknown tool: {name}")))?;
                // A tool that fails is a normal result, so that the model can read the reason.
                Ok(match result {
                    Ok(value) => json!({
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                        "structuredContent": value,
                        "isError": false,
                    }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": e.to_string() }], "isError": true }),
                })
            }
            other => Err((METHOD_NOT_FOUND, format!("Method not found: {other}"))),
        }
    }
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn main() {
    let demo = std::env::args().any(|a| a == "--demo");
    let log = Arc::new(AuditLog::with_stderr());
    let dir = data_dir();
    let settings = Settings::load(&dir).unwrap_or_else(|e| {
        log.warn(format!("設定を読めないため既定値を使います: {e}"));
        Settings::default()
    });
    let runner: Arc<dyn CommandRunner> = if demo {
        Arc::new(SimPhone::woa().with_typical_problems())
    } else {
        Arc::new(
            RealRunner::new(log.clone())
                .with_program("adb", &settings.adb_path)
                .with_program("fastboot", &settings.fastboot_path),
        )
    };
    let server = Server { tools: Tools::new(runner, log.clone(), dir, settings) };
    log.info("woa-toolbox-mcp を開始しました");
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                log.error(format!("標準入力を読めません: {e}"));
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = server.handle(&line)
            && writeln!(out, "{answer}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
