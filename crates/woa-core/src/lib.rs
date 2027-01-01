//! UI-independent core of WoA Toolbox for Qualcomm Windows on ARM devices.
//!
//! Every write goes through [`plan::OperationPlan`]: plan, preview, confirm, execute. The GUI is the only
//! caller that can confirm a plan; the MCP server links this crate but only reads and plans.

pub mod backup;
pub mod device;
pub mod doctor;
pub mod epinephrine;
pub mod error;
pub mod execute;
pub mod gpt;
pub mod guard;
pub mod logging;
pub mod plan;
pub mod profile;
pub mod runner;
pub mod settings;
pub mod sim;
pub mod uefi;
pub mod winrm;
pub mod wizard;

pub use error::{Error, Result};

/// Lower-case hexadecimal text of a byte slice.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Parses hexadecimal text (either case). Returns `None` for an odd length or a non-hex character.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// SHA-256 of a byte slice as lower-case hexadecimal text.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(unhex("00ABff"), Some(vec![0x00, 0xab, 0xff]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex("あ"), None);
    }

    #[test]
    fn sha256_matches_the_published_vector() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
