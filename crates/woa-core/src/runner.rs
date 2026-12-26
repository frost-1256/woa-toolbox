//! Running external programs. Always an argument vector, never a shell string, and always through
//! [`guard::authorize`].

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::logging::{AuditLog, Level, redact};
use crate::{Error, Result, guard};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    /// `None` = no limit (DISM, sideload, whole-partition reads).
    pub timeout: Option<Duration>,
    /// Commands that write to the device are never killed half way.
    pub cancellable: bool,
}

impl CommandSpec {
    pub fn new<S: Into<String>>(program: &str, args: impl IntoIterator<Item = S>) -> Self {
        Self {
            program: program.to_owned(),
            args: args.into_iter().map(Into::into).collect(),
            timeout: Some(DEFAULT_TIMEOUT),
            cancellable: true,
        }
    }

    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    pub fn no_timeout(mut self) -> Self {
        self.timeout = None;
        self
    }

    pub fn uninterruptible(mut self) -> Self {
        self.cancellable = false;
        self
    }

    /// The command line for previews and the log. For display only: it is never parsed or executed.
    pub fn preview(&self) -> String {
        let mut out = self.program.clone();
        for arg in &self.args {
            out.push(' ');
            if arg.is_empty() || arg.contains([' ', '\t', '"']) {
                out.push('"');
                out.push_str(&arg.replace('"', "\\\""));
                out.push('"');
            } else {
                out.push_str(arg);
            }
        }
        redact(&out)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self { stdout: stdout.into(), ..Self::default() }
    }

    pub fn failed(exit_code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self { exit_code, stderr: stderr.into(), ..Self::default() }
    }

    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Error text: stderr, or stdout for tools such as DISM and bcdboot that report there.
    pub fn detail(&self) -> String {
        let stderr = self.stderr_text();
        let text = if stderr.trim().is_empty() { self.stdout_text() } else { stderr };
        redact(text.trim())
    }

    /// Turns a non-zero exit code into an error.
    pub fn check(self, program: &str) -> Result<Self> {
        if self.success() {
            Ok(self)
        } else {
            Err(Error::Command { program: program.to_owned(), exit_code: self.exit_code, detail: self.detail() })
        }
    }
}

/// Receives standard output piece by piece. An error stops the command.
pub type Sink<'a> = dyn FnMut(&[u8]) -> Result<()> + 'a;

pub trait CommandRunner: Send + Sync {
    /// Runs a command and passes its standard output to `sink`. The returned output has an empty `stdout`.
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput>;

    /// Runs a command and collects everything it prints.
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        let mut stdout = Vec::new();
        let mut output = self.run_streaming(spec, &mut |chunk| {
            stdout.extend_from_slice(chunk);
            Ok(())
        })?;
        output.stdout = stdout;
        Ok(output)
    }
}

/// Set from the UI to stop a long read.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Runs real programs.
pub struct RealRunner {
    log: Arc<AuditLog>,
    cancel: CancelToken,
    /// Status polling every few seconds would fill the log.
    quiet: bool,
    overrides: HashMap<String, String>,
}

impl RealRunner {
    pub fn new(log: Arc<AuditLog>) -> Self {
        Self { log, cancel: CancelToken::default(), quiet: false, overrides: HashMap::new() }
    }

    /// Does not log commands. For status polling only.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Uses `path` for a program name such as `adb` instead of searching `PATH`.
    pub fn with_program(mut self, name: &str, path: &str) -> Self {
        if !path.trim().is_empty() {
            self.overrides.insert(name.to_owned(), path.trim().to_owned());
        }
        self
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    fn spawn(&self, spec: &CommandSpec) -> Result<Child> {
        let program = self.overrides.get(&spec.program).unwrap_or(&spec.program);
        let mut command = Command::new(program);
        command.args(&spec.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if spec.program == "powershell" {
            // Started from PowerShell 7, this variable points Windows PowerShell 5.1 to modules it cannot load.
            command.env_remove("PSModulePath");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::Io(format!("{} が見つかりません（PATH を確認してください）", spec.program))
            } else {
                Error::io(&spec.program, e)
            }
        })
    }

    fn pump(&self, spec: &CommandSpec, child: &mut Child, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        let stdout = read_in_background(child.stdout.take());
        let stderr = read_in_background(child.stderr.take());
        let started = Instant::now();
        let mut exited: Option<(i32, Instant)> = None;
        let mut errors = Vec::new();
        let mut open = true;
        loop {
            if open {
                match stdout.recv_timeout(Duration::from_millis(30)) {
                    Ok(chunk) => {
                        sink(&chunk)?;
                        // Data still flows: the grace period after the exit starts again.
                        if let Some((_, at)) = exited.as_mut() {
                            *at = Instant::now();
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => open = false,
                }
            }
            errors.extend(stderr.try_iter().flatten());
            if exited.is_none() {
                exited = child.try_wait()?.map(|s| (s.code().unwrap_or(-1), Instant::now()));
            }
            if let Some((exit_code, at)) = exited {
                // A daemon started by the command (adb server) can keep the pipe open for ever.
                if !open || at.elapsed() > Duration::from_millis(1_500) {
                    while let Ok(chunk) = stderr.recv_timeout(Duration::from_millis(50)) {
                        errors.extend(chunk);
                    }
                    return Ok(CommandOutput { exit_code, stdout: Vec::new(), stderr: errors });
                }
            } else {
                if spec.timeout.is_some_and(|limit| started.elapsed() > limit) {
                    return Err(Error::Timeout(spec.preview()));
                }
                if spec.cancellable && self.cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                if !open {
                    thread::sleep(Duration::from_millis(15));
                }
            }
        }
    }
}

fn read_in_background(source: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    // Bounded: a slow disk slows adb down instead of filling memory.
    let (tx, rx) = sync_channel(16);
    if let Some(mut source) = source {
        thread::spawn(move || {
            let mut buffer = vec![0u8; 256 * 1024];
            loop {
                match source.read(&mut buffer) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if tx.send(buffer[..n].to_vec()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }
    rx
}

impl CommandRunner for RealRunner {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        guard::authorize(spec).inspect_err(|e| self.log.error(format!("{e}（{}）", spec.preview())))?;
        if !self.quiet {
            self.log.push(Level::Command, &spec.preview());
        }
        let mut sample = Vec::new();
        let mut total = 0usize;
        let mut child = self.spawn(spec)?;
        let result = self.pump(spec, &mut child, &mut |chunk| {
            total += chunk.len();
            if sample.len() < 16 * 1024 {
                sample.extend_from_slice(&chunk[..chunk.len().min(16 * 1024 - sample.len())]);
            }
            sink(chunk)
        });
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if !self.quiet {
            match &result {
                Ok(output) => {
                    self.log.push(Level::Output, &describe_output(&sample, total, output));
                }
                Err(e) => self.log.error(e.to_string()),
            }
        }
        result
    }
}

fn describe_output(sample: &[u8], total: usize, output: &CommandOutput) -> String {
    let binary = sample.iter().take(4096).any(|b| *b == 0);
    let mut text = if binary {
        format!("（バイナリ {total} バイト）")
    } else if sample.windows(7).any(|w| w == b"<<<WOA:") {
        // Encoded, so the redaction of secrets could not look inside.
        format!("（スクリプトの結果 {total} バイト）")
    } else {
        String::from_utf8_lossy(sample).trim().to_owned()
    };
    let stderr = output.stderr_text();
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }
    if !output.success() {
        text.push_str(&format!("\n終了コード {}", output.exit_code));
    }
    if text.trim().is_empty() { "（出力なし）".into() } else { text.trim().to_owned() }
}

type Handler = Box<dyn Fn(&CommandSpec) -> Option<CommandOutput> + Send + Sync>;

enum Rule {
    /// Answers in order; the last one is repeated.
    Script {
        prefix: String,
        outputs: Vec<CommandOutput>,
        used: usize,
    },
    Handler(Handler),
}

/// Answers from a script. Goes through the same guard as [`RealRunner`], so a test that builds a forbidden
/// command fails in the same way as the app.
#[derive(Default)]
pub struct MockRunner {
    rules: Mutex<Vec<Rule>>,
    calls: Mutex<Vec<String>>,
}

impl MockRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers commands whose text starts with `prefix`.
    pub fn on(self, prefix: &str, output: CommandOutput) -> Self {
        self.on_sequence(prefix, vec![output])
    }

    pub fn on_sequence(self, prefix: &str, outputs: Vec<CommandOutput>) -> Self {
        self.push(Rule::Script { prefix: prefix.to_owned(), outputs, used: 0 });
        self
    }

    /// Answers with a function. `None` passes the command on to the next rule.
    pub fn on_fn(self, handler: impl Fn(&CommandSpec) -> Option<CommandOutput> + Send + Sync + 'static) -> Self {
        self.push(Rule::Handler(Box::new(handler)));
        self
    }

    fn push(&self, rule: Rule) {
        self.rules.lock().unwrap_or_else(PoisonError::into_inner).push(rule);
    }

    /// Every command that was run, as text.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl CommandRunner for MockRunner {
    fn run_streaming(&self, spec: &CommandSpec, sink: &mut Sink<'_>) -> Result<CommandOutput> {
        guard::authorize(spec)?;
        let line = std::iter::once(spec.program.as_str())
            .chain(spec.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(line.clone());
        let mut answer = None;
        for rule in self.rules.lock().unwrap_or_else(PoisonError::into_inner).iter_mut() {
            answer = match rule {
                Rule::Script { prefix, outputs, used } if line.starts_with(prefix.as_str()) => {
                    let output = outputs.get((*used).min(outputs.len().saturating_sub(1))).cloned();
                    *used += 1;
                    output
                }
                Rule::Script { .. } => None,
                Rule::Handler(handler) => handler(spec),
            };
            if answer.is_some() {
                break;
            }
        }
        let mut output =
            answer.ok_or_else(|| Error::Io(format!("{} が見つかりません（模擬: {line}）", spec.program)))?;
        for chunk in output.stdout.chunks(64 * 1024) {
            sink(chunk)?;
        }
        output.stdout = Vec::new();
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_quotes_and_redacts() {
        let spec = CommandSpec::new("powershell", ["-CredentialXml", "C:\\a b\\c.xml", "-File", "C:\\x y.ps1"]);
        assert_eq!(spec.preview(), "powershell -CredentialXml <redacted> -File \"C:\\x y.ps1\"");
    }

    #[test]
    fn mock_answers_in_order_and_records_calls() {
        let mock =
            MockRunner::new().on_sequence("adb devices", vec![CommandOutput::ok("first"), CommandOutput::ok("second")]);
        let spec = CommandSpec::new("adb", ["devices", "-l"]);
        assert_eq!(mock.run(&spec).unwrap().stdout_text(), "first");
        assert_eq!(mock.run(&spec).unwrap().stdout_text(), "second");
        assert_eq!(mock.run(&spec).unwrap().stdout_text(), "second");
        assert_eq!(mock.calls().len(), 3);
        assert!(mock.run(&CommandSpec::new("fastboot", ["devices"])).is_err());
    }

    #[test]
    fn mock_and_real_refuse_the_same_command_before_running_it() {
        let bad = CommandSpec::new("fastboot", ["oem", "device-info"]);
        let mock = MockRunner::new().on("fastboot", CommandOutput::ok("must not run"));
        assert!(matches!(mock.run(&bad), Err(Error::Blocked(_))));
        assert!(mock.calls().is_empty());
        let real = RealRunner::new(Arc::new(AuditLog::new()));
        assert!(matches!(real.run(&bad), Err(Error::Blocked(_))));
    }

    #[test]
    fn check_reports_stdout_when_stderr_is_empty() {
        let output = CommandOutput { exit_code: 87, stdout: b"Error: 87".to_vec(), stderr: Vec::new() };
        assert_eq!(output.check("dism").unwrap_err().to_string(), "dism が失敗しました（終了コード 87）: Error: 87");
    }

    /// `whoami /groups` is harmless, needs no device, and exercises spawn, pipes and exit codes for real.
    #[cfg(windows)]
    #[test]
    fn real_runner_collects_output_and_logs_it() {
        let log = Arc::new(AuditLog::new());
        let runner = RealRunner::new(log.clone());
        let output = runner.run(&CommandSpec::new("whoami", ["/groups"])).unwrap();
        assert!(output.success() && output.stdout_text().contains("S-1-"));
        assert_eq!(log.entries()[0].level, Level::Command);
    }

    #[cfg(windows)]
    #[test]
    fn real_runner_honours_cancel_and_missing_programs() {
        let runner = RealRunner::new(Arc::new(AuditLog::new())).with_program("whoami", "Z:\\no\\such.exe");
        assert!(matches!(runner.run(&CommandSpec::new("whoami", ["/groups"])), Err(Error::Io(_))));
        let runner = RealRunner::new(Arc::new(AuditLog::new()));
        runner.cancel_token().cancel();
        // Either the command won the race or it was cancelled. It must not hang.
        match runner.run(&CommandSpec::new("whoami", ["/groups"])) {
            Ok(_) | Err(Error::Cancelled) => {}
            Err(e) => panic!("{e}"),
        }
    }
}
