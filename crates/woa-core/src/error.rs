//! Error type shared by the whole core. Messages are shown to the user as they are, so they are in Japanese.

use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Refused by a safety rule. Never retried automatically.
    Blocked(String),
    /// The device, drive or file is no longer what the plan was made for.
    Stale(String),
    /// Bad input or data that failed validation.
    Invalid(String),
    /// An external command ran and reported a failure.
    Command { program: String, exit_code: i32, detail: String },
    /// An external command did not finish in time.
    Timeout(String),
    /// Files, network or process start.
    Io(String),
    /// Stopped by the user.
    Cancelled,
}

impl Error {
    pub fn blocked(message: impl Into<String>) -> Self {
        Self::Blocked(message.into())
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn stale(message: impl Into<String>) -> Self {
        Self::Stale(message.into())
    }

    pub fn io(context: impl fmt::Display, error: impl fmt::Display) -> Self {
        Self::Io(format!("{context}: {error}"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(m) => write!(f, "安全のため実行しません: {m}"),
            Self::Stale(m) => write!(f, "計画を作り直してください: {m}"),
            Self::Invalid(m) | Self::Io(m) => f.write_str(m),
            Self::Command { program, exit_code, detail } => {
                write!(f, "{program} が失敗しました（終了コード {exit_code}）")?;
                if detail.is_empty() { Ok(()) } else { write!(f, ": {detail}") }
            }
            Self::Timeout(m) => write!(f, "時間切れです: {m}"),
            Self::Cancelled => f.write_str("中止しました"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Invalid(format!("JSON を解釈できません: {e}"))
    }
}
