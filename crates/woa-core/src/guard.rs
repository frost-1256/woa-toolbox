//! Safety rules that no caller can switch off.
//!
//! * Only known programs run, and each one only with the argument forms this app needs. Everything else is
//!   refused, so commands that write firmware, erase partitions or relock the bootloader cannot be built.
//! * Partitions that can brick the phone are frozen.

use crate::device::DeviceShell;
use crate::runner::CommandSpec;
use crate::{Error, Result};

/// Partitions that must never be written, without the `_a` / `_b` slot suffix.
pub const FROZEN_PARTITIONS: &[&str] = &[
    "abl",
    "aop",
    "aop_config",
    "bluetooth",
    "boot",
    "cpucp",
    "devcfg",
    "devinfo",
    "dsp",
    "dtbo",
    "featenabler",
    "hyp",
    "imagefv",
    "keymaster",
    "modem",
    "multiimgoem",
    "multiimgqti",
    "qupfw",
    "recovery",
    "shrm",
    "super",
    "tz",
    "uefisecapp",
    "vbmeta",
    "vbmeta_system",
    "vendor_boot",
    "xbl",
    "xbl_config",
    "xbl_ramdump",
];

/// Partitions whose own backup may be written back.
pub const RESTORABLE_PARTITIONS: &[&str] =
    &["persist", "metadata", "misc", "frp", "keystore", "ssd", "modemst1", "modemst2", "fsg", "esp", "win"];

pub fn is_frozen_partition(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let base = name.strip_suffix("_a").or_else(|| name.strip_suffix("_b")).unwrap_or(&name);
    FROZEN_PARTITIONS.contains(&base) || FROZEN_PARTITIONS.contains(&name.as_str())
}

/// Checks both the global frozen list and `profile.storage.extra_frozen_partitions`.
pub fn is_frozen_for(name: &str, profile: &crate::profile::DeviceProfile) -> bool {
    is_frozen_partition(name) || profile.storage.is_extra_frozen(name)
}

pub fn ensure_restorable(name: &str) -> Result<()> {
    if is_frozen_partition(name) {
        return Err(Error::blocked(format!("{name} は凍結対象のパーティションです")));
    }
    if !RESTORABLE_PARTITIONS.contains(&name) {
        return Err(Error::blocked(format!("{name} は書き戻しの対象に入っていません")));
    }
    Ok(())
}

pub fn ensure_restorable_for(name: &str, profile: &crate::profile::DeviceProfile) -> Result<()> {
    if is_frozen_for(name, profile) {
        return Err(Error::blocked(format!("{name} は凍結対象のパーティションです")));
    }
    ensure_restorable(name)
}

/// Serial numbers go to adb and fastboot as an argument of their own; this keeps them from being options.
pub fn ensure_serial(serial: &str) -> Result<()> {
    let ok = !serial.is_empty()
        && serial.len() <= 128
        && !serial.starts_with('-')
        && serial.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c));
    if ok { Ok(()) } else { Err(Error::invalid("端末シリアルの形式が不正です")) }
}

/// A host name or address for WinRM.
pub fn ensure_computer_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 253
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c));
    if ok { Ok(()) } else { Err(Error::invalid(format!("接続先の形式が不正です: {name}"))) }
}

/// The check every runner makes before it starts a program.
pub fn authorize(spec: &CommandSpec) -> Result<()> {
    let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
    let allowed = match spec.program.as_str() {
        "adb" => adb_allowed(&args),
        "fastboot" => fastboot_allowed(&args),
        "powershell" => powershell_allowed(&args),
        "dism" => dism_allowed(&args),
        "bcdboot" => bcdboot_allowed(&args),
        "bcdedit" => bcdedit_allowed(&args),
        "whoami" => args == ["/groups"],
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::blocked(format!("許可していないコマンドです: {}", spec.preview())))
    }
}

/// Splits off `-s <serial>`. `None` when the serial is malformed.
fn after_serial<'a, 'b>(args: &'b [&'a str]) -> Option<(bool, &'b [&'a str])> {
    match args {
        ["-s", serial, rest @ ..] => ensure_serial(serial).is_ok().then_some((true, rest)),
        rest => Some((false, rest)),
    }
}

/// A local file argument: must not look like an option.
fn is_path(arg: &str) -> bool {
    !arg.is_empty() && !arg.starts_with('-') && !arg.contains(['\n', '\r', '\0'])
}

fn adb_allowed(args: &[&str]) -> bool {
    let Some((pinned, rest)) = after_serial(args) else {
        return false;
    };
    if !pinned {
        return matches!(rest, ["devices", "-l"]);
    }
    match rest {
        ["reboot"] | ["reboot", "bootloader" | "recovery"] => true,
        ["shell", command] => DeviceShell::parse(command).is_some_and(|c| !c.is_binary_read()),
        ["exec-out", command] => DeviceShell::parse(command).is_some_and(|c| c.is_binary_read()),
        ["push", local, remote] => is_path(local) && crate::device::REMOTE_FILES.contains(remote),
        ["sideload", zip] => is_path(zip) && zip.to_ascii_lowercase().ends_with(".zip"),
        _ => false,
    }
}

/// Reading, rebooting, and starting an image from RAM. Nothing that writes to flash storage.
fn fastboot_allowed(args: &[&str]) -> bool {
    let Some((pinned, rest)) = after_serial(args) else {
        return false;
    };
    if !pinned {
        return matches!(rest, ["devices"]);
    }
    match rest {
        ["boot", image] => is_path(image),
        ["reboot"] | ["reboot", "bootloader" | "recovery"] => true,
        ["getvar", "product" | "current-slot" | "unlocked"] => true,
        _ => false,
    }
}

/// Only our own host script, which receives everything else as typed parameters.
fn powershell_allowed(args: &[&str]) -> bool {
    let ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script, rest @ ..] = args else {
        return false;
    };
    if !(is_path(script) && script.ends_with(crate::winrm::HOST_SCRIPT_NAME)) || !rest.len().is_multiple_of(2) {
        return false;
    }
    rest.chunks(2).all(|pair| match pair {
        ["-BodyFile" | "-ParamFile" | "-CredentialXml", path] => is_path(path),
        ["-ComputerName", name] => ensure_computer_name(name).is_ok(),
        _ => false,
    })
}

fn dism_allowed(args: &[&str]) -> bool {
    match args {
        ["/Get-WimInfo", wim, index] => wim.starts_with("/WimFile:") && index.starts_with("/Index:"),
        ["/Apply-Image", image, index, dir] => {
            image.starts_with("/ImageFile:")
                && index.starts_with("/Index:")
                && dir.strip_prefix("/ApplyDir:").is_some_and(is_foreign_root)
        }
        [image, "/Add-Driver", driver, "/Recurse", "/ForceUnsigned"] => {
            driver.starts_with("/Driver:") && image.strip_prefix("/Image:").is_some_and(is_foreign_root)
        }
        _ => false,
    }
}

fn bcdboot_allowed(args: &[&str]) -> bool {
    matches!(args, [_, "/s", esp, "/f", "UEFI"] if is_foreign_volume(esp))
}

/// Always with `/store`: without it bcdedit would change the boot configuration of this PC.
fn bcdedit_allowed(args: &[&str]) -> bool {
    let ["/store", store, rest @ ..] = args else {
        return false;
    };
    store.get(..2).is_some_and(is_foreign_volume)
        && matches!(
            rest,
            ["/enum", "{default}"] | ["/set", "{default}" | "{bootmgr}", _, _] | ["/deletevalue", "{default}", _]
        )
}

/// The letter of the drive this PC runs from, for example `C`.
pub fn host_system_drive() -> char {
    std::env::var("SystemDrive").ok().and_then(|d| d.chars().next()).map_or('C', |c| c.to_ascii_uppercase())
}

/// Takes `R`, `R:` or `R:\`. Returns `R` when it is a drive other than the one this PC runs from.
pub fn foreign_drive_letter(text: &str) -> Result<char> {
    let mut chars = text.trim().chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase());
    let tail: String = chars.collect();
    let Some(letter) = letter.filter(|_| matches!(tail.as_str(), "" | ":" | ":\\" | ":/")) else {
        return Err(Error::invalid(format!("ドライブの指定が不正です: {text}")));
    };
    if letter == host_system_drive() {
        return Err(Error::blocked(format!("{letter}: はこの PC のシステムドライブです")));
    }
    Ok(letter)
}

fn is_foreign_volume(text: &str) -> bool {
    text.len() == 2 && text.ends_with(':') && foreign_drive_letter(text).is_ok()
}

fn is_foreign_root(text: &str) -> bool {
    text.len() == 3 && text.ends_with(":\\") && foreign_drive_letter(text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(line: &[&str]) -> bool {
        authorize(&CommandSpec::new(line[0], line[1..].iter().copied())).is_ok()
    }

    #[test]
    fn frozen_partitions_cover_slots_and_case() {
        for name in [
            "super",
            "abl",
            "abl_a",
            "abl_b",
            "xbl",
            "xbl_a",
            "xbl_b",
            "devinfo",
            "XBL_A",
            "xbl_config_b",
            "vbmeta_system_a",
            "tz_a",
            "boot_b",
            " super ",
        ] {
            assert!(is_frozen_partition(name), "{name}");
            assert!(matches!(ensure_restorable(name), Err(Error::Blocked(_))), "{name}");
        }
        for name in RESTORABLE_PARTITIONS {
            assert!(!is_frozen_partition(name), "{name}");
            assert!(ensure_restorable(name).is_ok(), "{name}");
        }
        for name in ["userdata", "unknown", "", "persist ", "../sda"] {
            assert!(ensure_restorable(name).is_err(), "{name}");
        }
    }

    #[test]
    fn fastboot_only_reads_reboots_and_boots_from_ram() {
        assert!(allowed(&["fastboot", "devices"]));
        assert!(allowed(&["fastboot", "-s", "ABC", "boot", "C:\\img\\Mu-spacewar.img"]));
        assert!(allowed(&["fastboot", "-s", "ABC", "reboot", "recovery"]));
        assert!(allowed(&["fastboot", "-s", "ABC", "getvar", "product"]));
        // Every verb that writes, erases, relocks or switches slots.
        let writes = [
            "flash",
            "flash:raw",
            "flashall",
            "erase",
            "format",
            "update",
            "oem",
            "flashing",
            "set_active",
            "wipe-super",
            "create-logical-partition",
            "delete-logical-partition",
            "resize-logical-partition",
            "stage",
            "snapshot-update",
            "--set-active=a",
            "-w",
        ];
        for verb in writes {
            for tail in [&[][..], &["boot"][..], &["lock"][..], &["boot", "x.img"][..], &["abl_a", "x.img"][..]] {
                let mut line = vec!["fastboot", "-s", "ABC", verb];
                line.extend_from_slice(tail);
                assert!(!allowed(&line), "{line:?}");
                line.drain(1..3);
                assert!(!allowed(&line), "{line:?}");
            }
        }
        assert!(!allowed(&["fastboot", "boot", "x.img"]), "a serial is required");
        assert!(!allowed(&["fastboot", "-s", "ABC", "boot", "x.img", "y.img"]));
        assert!(!allowed(&["fastboot", "-s", "ABC", "boot", "-w"]));
        assert!(!allowed(&["fastboot", "-s", "-w", "boot", "x.img"]));
        assert!(!allowed(&["fastboot", "-s", "ABC", "reboot", "fastboot"]));
    }

    #[test]
    fn adb_runs_only_known_templates() {
        assert!(allowed(&["adb", "devices", "-l"]));
        assert!(allowed(&["adb", "-s", "ABC", "shell", "getprop ro.product.device"]));
        assert!(allowed(&["adb", "-s", "ABC", "sideload", "C:\\lineage.zip"]));
        for command in [
            "rm -rf /",
            "getprop ro.product.device; reboot",
            "getprop ro.product.device && id",
            "dd if=/dev/zero of=/dev/block/sda",
            "dd if=/tmp/woa_chunk.bin of=/dev/block/by-name/abl_a bs=4096 seek=0 count=1 status=none",
            "dd if=/tmp/woa_chunk.bin of=/dev/block/sde bs=4096 seek=0 count=1 status=none",
            "cat /data/misc/adb/adb_keys",
            "",
        ] {
            assert!(!allowed(&["adb", "-s", "ABC", "shell", command]), "{command}");
        }
        assert!(!allowed(&["adb", "shell", "getprop ro.product.device"]), "a serial is required");
        assert!(!allowed(&["adb", "-s", "ABC", "push", "x", "/system/bin/sh"]));
        assert!(!allowed(&["adb", "-s", "ABC", "root"]));
        assert!(!allowed(&["adb", "-s", "ABC", "sideload", "x.img"]));
        assert!(!allowed(&["adb", "-s", "ABC", "shell", "sync", "extra"]));
    }

    #[test]
    fn boot_configuration_of_this_pc_is_out_of_reach() {
        assert!(allowed(&["bcdedit", "/store", "Y:\\EFI\\Microsoft\\Boot\\BCD", "/enum", "{default}"]));
        assert!(!allowed(&["bcdedit", "/enum", "{current}"]));
        assert!(!allowed(&["bcdedit", "/set", "{current}", "testsigning", "on"]));
        assert!(!allowed(&["bcdedit", "/set", "testsigning", "on"]));
        let own = format!("{}:\\EFI\\Microsoft\\Boot\\BCD", host_system_drive());
        assert!(!allowed(&["bcdedit", "/store", &own, "/set", "{default}", "testsigning", "on"]));
        assert!(!allowed(&["bcdboot", "R:\\Windows"]));
        assert!(allowed(&["bcdboot", "R:\\Windows", "/s", "Y:", "/f", "UEFI"]));
    }

    #[test]
    fn dism_never_targets_this_pc() {
        let own = format!("/ApplyDir:{}:\\", host_system_drive());
        assert!(!allowed(&["dism", "/Apply-Image", "/ImageFile:D:\\i.wim", "/Index:1", &own]));
        assert!(allowed(&["dism", "/Apply-Image", "/ImageFile:D:\\i.wim", "/Index:1", "/ApplyDir:R:\\"]));
        assert!(!allowed(&["dism", "/Online", "/Cleanup-Image"]));
        assert!(!allowed(&["dism", "/Image:R:\\", "/Remove-Driver", "/Driver:oem1.inf"]));
    }

    #[test]
    fn powershell_runs_only_the_host_script() {
        let script = format!("C:\\Temp\\x\\{}", crate::winrm::HOST_SCRIPT_NAME);
        let head = ["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"];
        let with = |tail: &[&str]| {
            let mut line = head.to_vec();
            line.push(&script);
            line.extend_from_slice(tail);
            allowed(&line)
        };
        assert!(with(&["-BodyFile", "C:\\Temp\\b.ps1", "-ParamFile", "C:\\Temp\\p.json"]));
        assert!(with(&["-ComputerName", "192.0.2.10", "-CredentialXml", "C:\\c.xml"]));
        assert!(!with(&["-ComputerName", "a b"]));
        assert!(!with(&["-Command", "Get-Date"]));
        assert!(!with(&["-BodyFile"]));
        assert!(!allowed(&["powershell", "-Command", "Get-Date"]));
        assert!(!allowed(&[
            "powershell",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            "C:\\evil.ps1"
        ]));
    }

    #[test]
    fn unknown_programs_are_refused() {
        for program in ["cmd", "sh", "reg", "diskpart", "format", "C:\\ADB\\adb.exe"] {
            assert!(!allowed(&[program, "devices"]), "{program}");
        }
    }

    #[test]
    fn drive_letters() {
        assert_eq!(foreign_drive_letter("r:\\").unwrap(), 'R');
        assert_eq!(foreign_drive_letter("Y").unwrap(), 'Y');
        for bad in ["", "RR", "1:", "R:\\Windows", "\\\\srv\\x"] {
            assert!(foreign_drive_letter(bad).is_err(), "{bad}");
        }
        assert!(matches!(foreign_drive_letter(&host_system_drive().to_string()), Err(Error::Blocked(_))));
    }

    /// The sources must not contain a way to write firmware, whatever the runtime guard says.
    #[test]
    fn sources_never_build_a_flash_command() {
        fn visit(dir: &std::path::Path, found: &mut Vec<String>, files: &mut usize) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, found, files);
                } else if path.extension().is_some_and(|e| e == "rs" || e == "ps1" || e == "sh") {
                    *files += 1;
                    let text = std::fs::read_to_string(&path).unwrap().to_ascii_lowercase();
                    let needle = ["fast", "boot fla", "sh"].concat();
                    let quoted = ["\"fla", "sh\""].concat();
                    let own_tests = path.ends_with("guard.rs");
                    for (number, line) in text.lines().enumerate() {
                        if line.contains(&needle) || (line.contains(&quoted) && !own_tests) {
                            found.push(format!("{}:{}", path.display(), number + 1));
                        }
                    }
                }
            }
        }
        let (mut found, mut files) = (Vec::new(), 0);
        visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".."), &mut found, &mut files);
        assert!(files > 15, "only {files} source files were scanned");
        assert!(found.is_empty(), "{found:?}");
    }
}
