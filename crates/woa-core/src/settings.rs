//! Preferences and the folder that holds the app's data. The GitHub token is stored only on explicit request.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::logging::Secret;
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Empty: search `PATH`.
    pub adb_path: String,
    pub fastboot_path: String,
    pub winrm_computer: String,
    /// A file from `Export-Clixml`. Only its path is stored.
    pub winrm_credential_xml: String,
    pub win_drive: String,
    pub esp_drive: String,
    pub dark_theme: bool,
    pub auto_gadget: bool,
    #[serde(skip_serializing_if = "Secret::is_empty")]
    pub github_token: Secret,
    pub backup_dir: String,
    pub uefi_dir: String,
    pub last_serial: String,
    /// Selected device profile id (`""` or `"auto"` for automatic detection).
    pub profile_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            adb_path: String::new(),
            fastboot_path: String::new(),
            winrm_computer: String::new(),
            winrm_credential_xml: String::new(),
            win_drive: "R:".into(),
            esp_drive: "Y:".into(),
            dark_theme: true,
            auto_gadget: false,
            github_token: Secret::default(),
            backup_dir: String::new(),
            uefi_dir: String::new(),
            last_serial: String::new(),
            profile_id: String::new(),
        }
    }
}

impl Settings {
    fn path(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    /// Defaults when there is no file. A damaged file is an error, so it is not silently replaced.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = Self::path(dir);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| Error::invalid(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::io(path.display(), e)),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
        write_atomic(&Self::path(dir), &serde_json::to_vec_pretty(self)?)
    }
}

/// Writes a neighbour file first, so a crash never leaves half a file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, bytes).map_err(|e| Error::io(partial.display(), e))?;
    std::fs::rename(&partial, path).map_err(|e| Error::io(path.display(), e))
}

/// `WOA_TOOLBOX_DATA`, `%APPDATA%\woa-toolbox`, or `~/.local/share/woa-toolbox`.
pub fn data_dir() -> PathBuf {
    let from = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    from("WOA_TOOLBOX_DATA")
        .or_else(|| from("APPDATA").or_else(|| from("XDG_DATA_HOME")).map(|d| d.join("woa-toolbox")))
        .or_else(|| from("HOME").map(|h| h.join(".local/share/woa-toolbox")))
        .unwrap_or_else(|| PathBuf::from("woa-toolbox-data"))
}

/// The GitHub token from the environment, if the user set one.
pub fn token_from_environment() -> Secret {
    Secret::new(std::env::var("WOA_GITHUB_TOKEN").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), Settings::default());
        let changed = Settings {
            winrm_computer: "192.0.2.10".into(),
            auto_gadget: true,
            github_token: Secret::new("test-private"),
            backup_dir: "backups".into(),
            uefi_dir: "images".into(),
            dark_theme: false,
            ..Settings::default()
        };
        assert!(!format!("{changed:?}").contains("test-private"));
        changed.save(dir.path()).unwrap();
        changed.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).unwrap(), changed);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no partial file is left");
    }

    #[test]
    fn unknown_and_missing_fields_are_fine_but_damage_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"win_drive":"S:","future":1}"#).unwrap();
        let loaded = Settings::load(dir.path()).unwrap();
        assert!(!loaded.auto_gadget && loaded.github_token.is_empty());
        assert_eq!((loaded.win_drive.as_str(), loaded.esp_drive.as_str()), ("S:", "Y:"));
        std::fs::write(&path, "{").unwrap();
        assert!(Settings::load(dir.path()).is_err());
    }
}
