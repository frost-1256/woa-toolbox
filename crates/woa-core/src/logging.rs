//! Session audit log: every command line and its output, with secrets removed before anything is stored.

use std::collections::VecDeque;
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use time::OffsetDateTime;
use time::macros::format_description;

use crate::{Error, Result};

const REDACTED: &str = "<redacted>";
/// Longest output kept per command. The rest is cut with a note.
const MAX_OUTPUT_CHARS: usize = 6_000;

/// A token or password. `Debug` and `Display` never show it.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into().trim().to_owned())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The raw value. Only for the place that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_empty() { "Secret(empty)" } else { "Secret(***)" })
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
    /// A command line.
    Command,
    /// What a command printed.
    Output,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
            Self::Command => "CMD",
            Self::Output => "OUT",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub time: OffsetDateTime,
    pub level: Level,
    pub text: String,
}

impl Entry {
    pub fn clock(&self) -> String {
        self.time.format(format_description!("[hour]:[minute]:[second].[subsecond digits:3]")).unwrap_or_default()
    }

    pub fn line(&self) -> String {
        let date = self.time.format(format_description!("[year]-[month]-[day]")).unwrap_or_default();
        format!("{date} {} {:<5} {}", self.clock(), self.level.label(), self.text)
    }
}

/// Local time, or UTC when the offset is unknown (Linux with several threads).
pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

/// `20261226-143015`, for file and folder names.
pub fn stamp() -> String {
    now().format(format_description!("[year][month][day]-[hour][minute][second]")).unwrap_or_default()
}

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    secrets: Vec<String>,
    file: Option<std::fs::File>,
    file_path: Option<PathBuf>,
    echo_stderr: bool,
}

/// Shared by every runner of a session. Cheap to lock: only short text is handled.
pub struct AuditLog {
    state: Mutex<State>,
    capacity: usize,
}

impl Default for AuditLog {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditLog {
    pub fn new() -> Self {
        Self { state: Mutex::default(), capacity: 5_000 }
    }

    /// Also prints every line to stderr (the MCP server: stdout is reserved for JSON-RPC).
    pub fn with_stderr() -> Self {
        let log = Self::new();
        log.lock().echo_stderr = true;
        log
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Appends to `dir/session-<time>.log` from now on.
    pub fn attach_file(&self, dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
        let path = dir.join(format!("session-{}.log", stamp()));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| Error::io(path.display(), e))?;
        let mut state = self.lock();
        state.file = Some(file);
        state.file_path = Some(path.clone());
        Ok(path)
    }

    pub fn file_path(&self) -> Option<PathBuf> {
        self.lock().file_path.clone()
    }

    /// Registers a value that must never appear in the log.
    pub fn register_secret(&self, secret: &Secret) {
        let value = secret.expose();
        if value.len() >= 4 {
            let mut state = self.lock();
            if !state.secrets.iter().any(|s| s == value) {
                state.secrets.push(value.to_owned());
            }
        }
    }

    pub fn info(&self, text: impl AsRef<str>) {
        self.push(Level::Info, text.as_ref());
    }

    pub fn warn(&self, text: impl AsRef<str>) {
        self.push(Level::Warn, text.as_ref());
    }

    pub fn error(&self, text: impl AsRef<str>) {
        self.push(Level::Error, text.as_ref());
    }

    pub fn push(&self, level: Level, text: &str) {
        let mut state = self.lock();
        let mut text = redact_with(text.trim_end(), &state.secrets);
        if text.chars().count() > MAX_OUTPUT_CHARS {
            let cut: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
            text = format!("{cut}\n… （長いため省略）");
        }
        let entry = Entry { time: now(), level, text };
        let line = entry.line();
        if state.echo_stderr {
            eprintln!("{line}");
        }
        if let Some(file) = state.file.as_mut() {
            // A full disk must not stop the operation that is being logged.
            let _ = writeln!(file, "{line}");
        }
        state.entries.push_back(entry);
        while state.entries.len() > self.capacity {
            state.entries.pop_front();
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.lock().entries.iter().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.lock().entries.clear();
    }

    /// The whole log as text. `mask` (for example the device serial) is replaced everywhere.
    pub fn export(&self, mask: &[String]) -> String {
        let mut text = String::new();
        for entry in self.entries() {
            text.push_str(&entry.line());
            text.push('\n');
        }
        for value in mask.iter().filter(|v| v.len() >= 4) {
            text = text.replace(value.as_str(), "<serial>");
        }
        text
    }
}

/// Removes tokens, passwords, credential paths and kernel debugger keys.
pub fn redact(text: &str) -> String {
    redact_with(text, &[])
}

fn redact_with(text: &str, secrets: &[String]) -> String {
    let mut text = text.to_owned();
    for secret in secrets {
        text = text.replace(secret.as_str(), REDACTED);
    }
    for prefix in ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        text = redact_run(&text, prefix, prefix, |c| c.is_ascii_alphanumeric() || c == '_');
    }
    text = redact_run(&text, "Bearer ", "Bearer ", |c| !c.is_whitespace() && c != '"' && c != '\'');
    for name in ["-CredentialXml", "password=", "password:", "token="] {
        text = redact_after(&text, name);
    }
    redact_kd_key(&text)
}

/// Replaces `needle` followed by a run of `accept` characters with `keep` plus the marker.
fn redact_run(text: &str, needle: &str, keep: &str, accept: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(needle) {
        let after = &rest[at + needle.len()..];
        let run: usize = after.chars().take_while(|c| accept(*c)).map(char::len_utf8).sum();
        out.push_str(&rest[..at]);
        out.push_str(keep);
        if run > 0 {
            out.push_str(REDACTED);
        }
        rest = &after[run..];
    }
    out.push_str(rest);
    out
}

/// Replaces the value after `name` (quoted or up to the next white space), ignoring ASCII case.
fn redact_after(text: &str, name: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let name_lower = name.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(found) = lower[pos..].find(&name_lower) {
        let value_from = pos + found + name.len();
        out.push_str(&text[pos..value_from]);
        let tail = &text[value_from..];
        let blank = tail.len() - tail.trim_start_matches([' ', '\t']).len();
        out.push_str(&tail[..blank]);
        let value = &tail[blank..];
        let len = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].find(q).map_or(value.len(), |end| end + 2),
            _ => value.find(char::is_whitespace).unwrap_or(value.len()),
        };
        if len > 0 {
            out.push_str(REDACTED);
        }
        pos = value_from + blank + len;
    }
    out.push_str(&text[pos..]);
    out
}

/// `key    a.b.c.d` lines of `bcdedit /enum all` hold the KDNET key.
fn redact_kd_key(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut words = line.split_whitespace();
        let is_key = words.next().is_some_and(|w| w.eq_ignore_ascii_case("key"))
            && words
                .next()
                .is_some_and(|v| v.split('.').count() == 4 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'));
        if is_key {
            lines.push(format!("key                     {REDACTED}"));
        } else {
            lines.push(line.to_owned());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_credentials_are_removed() {
        let text = redact(
            "Authorization: Bearer abc.def-123 ghp_AAAA1111bbbb github_pat_11AAA_bbb \
             -CredentialXml \"C:\\Users\\me\\phone cred.xml\" -ComputerName 192.0.2.10 password=hunter2 end",
        );
        for leaked in ["abc.def", "AAAA1111", "11AAA_bbb", "phone cred", "hunter2"] {
            assert!(!text.contains(leaked), "{leaked} leaked: {text}");
        }
        assert!(text.contains("-ComputerName 192.0.2.10"));
        assert!(text.ends_with(" end"));
    }

    #[test]
    fn kernel_debugger_key_is_removed_but_registry_keys_stay() {
        let text = redact("busparams               1\nkey                     1abc.2def.3ghi.4jkl\nkey  HKLM\\SYSTEM");
        assert!(!text.contains("2def"));
        assert!(text.contains("key  HKLM\\SYSTEM"));
    }

    #[test]
    fn registered_secret_never_reaches_the_log_or_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new();
        let path = log.attach_file(dir.path()).unwrap();
        log.register_secret(&Secret::new("s3cr3t-value"));
        log.info("sending s3cr3t-value now");
        assert_eq!(log.entries()[0].text, "sending <redacted> now");
        assert!(!std::fs::read_to_string(path).unwrap().contains("s3cr3t"));
    }

    #[test]
    fn secret_debug_and_display_hide_the_value() {
        let s = Secret::new(" ghp_x ");
        assert_eq!(s.expose(), "ghp_x");
        assert_eq!(format!("{s:?} {s}"), "Secret(***) <redacted>");
    }

    #[test]
    fn export_masks_the_serial_and_long_output_is_cut() {
        let log = AuditLog::new();
        log.info("adb -s ABCD1234 shell");
        log.push(Level::Output, &"x".repeat(MAX_OUTPUT_CHARS + 10));
        let text = log.export(&["ABCD1234".into()]);
        assert!(!text.contains("ABCD1234") && text.contains("<serial>"));
        assert!(text.contains("省略"));
    }

    #[test]
    fn capacity_is_bounded() {
        let log = AuditLog { state: Mutex::default(), capacity: 3 };
        for i in 0..5 {
            log.info(format!("{i}"));
        }
        assert_eq!(log.entries().iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["2", "3", "4"]);
    }
}
