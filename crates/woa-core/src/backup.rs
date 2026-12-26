//! Backups of the partition table and of single partitions, and their safe restore.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use time::format_description::well_known::Rfc3339;

use crate::device::Phone;
use crate::gpt::{self, DiskGeometry, GptPair, GptTable, LbaReader, WriteWindow};
use crate::{Error, Result, guard, hex};

const GPT_PRIMARY: &str = "gpt_primary";
const GPT_BACKUP: &str = "gpt_backup";
/// Size of one transfer when writing. The phone holds it in RAM, so it must stay small.
const CHUNK: u64 = 64 * 1024 * 1024;

pub fn timestamp() -> String {
    crate::logging::now().format(&Rfc3339).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub file_name: String,
    /// `gpt_primary` and `gpt_backup` are the two copies of the partition table.
    pub partition_name: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// `manifest.json`. Version 1 is what the 1.x app wrote; version 2 adds the disk geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: u32,
    pub device_serial: String,
    pub product_device: String,
    pub created_at: String,
    /// [`GptTable::fingerprint`] at the time of the backup.
    pub layout_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sector_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lbas: Option<u64>,
    pub files: Vec<BackupFile>,
}

impl Manifest {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("manifest.json");
        let bytes = std::fs::read(&path).map_err(|e| Error::io(path.display(), e))?;
        let manifest: Self = serde_json::from_slice(&bytes)?;
        if !(1..=2).contains(&manifest.version) {
            return Err(Error::invalid(format!("対応していないバックアップの版です: {}", manifest.version)));
        }
        // File names come from a file that may have been edited: keep them inside the folder.
        if let Some(bad) = manifest
            .files
            .iter()
            .find(|f| f.file_name.is_empty() || f.file_name.starts_with('.') || f.file_name.contains(['/', '\\', ':']))
        {
            return Err(Error::invalid(format!("バックアップのファイル名が不正です: {}", bad.file_name)));
        }
        Ok(manifest)
    }

    pub fn file(&self, partition: &str) -> Option<&BackupFile> {
        self.files.iter().find(|f| f.partition_name == partition)
    }

    /// Partitions that this backup can write back, apart from the partition table.
    pub fn restorable(&self) -> Vec<&BackupFile> {
        self.files.iter().filter(|f| guard::ensure_restorable(&f.partition_name).is_ok()).collect()
    }

    pub fn has_gpt(&self) -> bool {
        self.file(GPT_PRIMARY).is_some()
    }
}

/// A backup folder with its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

pub type OnProgress<'a> = dyn FnMut(&str, u64, u64) + 'a;

impl Backup {
    pub fn load(dir: &Path) -> Result<Self> {
        Ok(Self { dir: dir.to_owned(), manifest: Manifest::load(dir)? })
    }

    /// Every backup folder directly below `parent`, newest first. Unreadable ones are left out.
    pub fn find_all(parent: &Path) -> Vec<Self> {
        let mut found: Vec<Self> = std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Self::load(&e.path()).ok())
            .collect();
        found.sort_by(|a, b| b.manifest.created_at.cmp(&a.manifest.created_at));
        found
    }

    /// Reads a file completely and compares size and hash with the manifest.
    pub fn verify(&self, file: &BackupFile, progress: &mut OnProgress<'_>) -> Result<()> {
        let path = self.dir.join(&file.file_name);
        let source = File::open(&path).map_err(|e| Error::io(path.display(), e))?;
        let mut reader = BufReader::with_capacity(1 << 20, source);
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut size = 0u64;
        loop {
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            size += n as u64;
            progress(&file.partition_name, size, file.size_bytes);
        }
        if size != file.size_bytes || hex(&hash.finalize()) != file.sha256.to_ascii_lowercase() {
            return Err(Error::blocked(format!("{} が壊れています（サイズか SHA-256 が不一致）", file.file_name)));
        }
        Ok(())
    }

    fn read(&self, file: &BackupFile) -> Result<Vec<u8>> {
        self.verify(file, &mut |_, _, _| {})?;
        Ok(std::fs::read(self.dir.join(&file.file_name))?)
    }

    /// The saved partition table, checked against its checksums and the size of the disk.
    pub fn table(&self, geometry: DiskGeometry) -> Result<SavedTable> {
        let sector = geometry.sector_size;
        let file =
            self.manifest.file(GPT_PRIMARY).ok_or_else(|| Error::invalid("このバックアップに GPT は入っていません"))?;
        let mut head = self.read(file)?;
        let primary = GptTable::parse_primary(&head, sector)?;
        if primary.header.alternate_lba != geometry.total_lbas - 1 {
            return Err(Error::blocked(format!(
                "この GPT は別の大きさのディスク用です（最終 LBA {} / 端末 {}）",
                primary.header.alternate_lba,
                geometry.total_lbas - 1
            )));
        }
        let region = primary.primary_region();
        let wanted = region.end as usize * sector as usize;
        if head.len() < wanted {
            return Err(Error::invalid("プライマリ GPT のファイルが途中で切れています"));
        }
        head.truncate(wanted);
        let tail = match self.manifest.file(GPT_BACKUP) {
            Some(file) => self.read(file)?,
            None => gpt::image::backup_region_from_primary(&head, &primary, geometry.total_lbas),
        };
        let backup = GptTable::parse_backup(&tail, sector, geometry.total_lbas)?;
        if !backup.same_layout(&primary) {
            return Err(Error::invalid("バックアップの中でプライマリとバックアップの GPT が一致していません"));
        }
        Ok(SavedTable { primary, head, tail })
    }
}

/// A partition table from a backup, ready to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTable {
    pub primary: GptTable,
    /// Protective MBR, header and entries.
    head: Vec<u8>,
    /// Backup entries and header.
    tail: Vec<u8>,
}

/// Every name must exist in the table and be usable as a file name.
pub fn check_selection(table: &GptTable, partitions: &[String]) -> Result<()> {
    for name in partitions {
        if table.partition(name).is_none() {
            return Err(Error::invalid(format!("パーティション {name} は現在の GPT にありません")));
        }
        // The name becomes a file name on this PC.
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(Error::invalid(format!("パーティション名を扱えません: {name}")));
        }
    }
    Ok(())
}

fn save_blocks(
    disk: &dyn LbaReader,
    dir: &Path,
    name: &str,
    first: u64,
    count: u64,
    progress: &mut OnProgress<'_>,
) -> Result<BackupFile> {
    let file_name = format!("{name}.bin");
    let partial = dir.join(format!("{file_name}.partial"));
    let total = count * u64::from(disk.geometry().sector_size);
    let written = (|| {
        let mut out = BufWriter::with_capacity(1 << 20, File::create(&partial)?);
        let mut hash = Sha256::new();
        let mut size = 0u64;
        disk.stream(first, count, &mut |chunk| {
            out.write_all(chunk)?;
            hash.update(chunk);
            size += chunk.len() as u64;
            progress(name, size, total);
            Ok(())
        })?;
        out.into_inner().map_err(|e| Error::Io(e.to_string()))?.sync_all()?;
        Ok((size, hex(&hash.finalize())))
    })();
    match written {
        Ok((size_bytes, sha256)) => {
            std::fs::rename(&partial, dir.join(&file_name))?;
            Ok(BackupFile { file_name, partition_name: name.to_owned(), size_bytes, sha256 })
        }
        Err(e) => {
            // Half a partition is worse than none.
            let _ = std::fs::remove_file(&partial);
            Err(e)
        }
    }
}

/// Saves the partition table and the named partitions to a new folder below `parent`.
pub(crate) fn create(
    phone: &Phone,
    parent: &Path,
    label: &str,
    partitions: &[String],
    progress: &mut OnProgress<'_>,
) -> Result<Backup> {
    let disk = phone.disk()?;
    let geometry = disk.geometry();
    let pair = GptPair::read(&disk)?;
    let table = &pair.primary;
    check_selection(table, partitions)?;
    let dir = parent.join(format!("{label}-{}", crate::logging::stamp()));
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display(), e))?;

    let head = table.primary_region();
    let tail = table.backup_region(geometry.total_lbas);
    let mut files = vec![
        save_blocks(&disk, &dir, GPT_PRIMARY, head.start, head.end - head.start, progress)?,
        save_blocks(&disk, &dir, GPT_BACKUP, tail.start, tail.end - tail.start, progress)?,
    ];
    for name in partitions {
        let p = table.partition(name).ok_or_else(|| Error::invalid(format!("パーティション {name} がありません")))?;
        files.push(save_blocks(&disk, &dir, name, p.first_lba, p.size_lbas(), progress)?);
    }
    let manifest = Manifest {
        version: 2,
        device_serial: phone.serial().to_owned(),
        product_device: phone.product().unwrap_or_default(),
        created_at: timestamp(),
        layout_fingerprint: table.fingerprint(),
        sector_size: Some(geometry.sector_size),
        total_lbas: Some(geometry.total_lbas),
        files,
    };
    std::fs::write(dir.join("manifest.json"), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(Backup { dir, manifest })
}

/// Checks that a saved partition fits the phone, and returns the range it goes to.
pub fn check_partition_restore(
    serial: &str,
    pair: &GptPair,
    backup: &Backup,
    partition: &str,
) -> Result<(WriteWindow, BackupFile)> {
    pair.require_consistent()?;
    let window = WriteWindow::for_partition(&pair.primary, partition)?;
    let file = backup
        .manifest
        .file(partition)
        .ok_or_else(|| Error::invalid(format!("このバックアップに {partition} は入っていません")))?;
    ensure_same_phone(serial, &backup.manifest)?;
    if file.size_bytes != window.bytes() {
        return Err(Error::blocked(format!(
            "{partition} の大きさが違います（バックアップ {} / 端末 {}）",
            gpt::human_size(file.size_bytes),
            gpt::human_size(window.bytes())
        )));
    }
    Ok((window, file.clone()))
}

fn ensure_same_phone(serial: &str, manifest: &Manifest) -> Result<()> {
    // Calibration data and keys belong to one phone only.
    if manifest.device_serial == serial {
        Ok(())
    } else {
        Err(Error::blocked("このバックアップは別の端末のものです（シリアル不一致）"))
    }
}

/// Writes a saved partition back and reads it again completely.
pub(crate) fn restore_partition(
    phone: &Phone,
    backup: &Backup,
    partition: &str,
    safety: &Path,
    progress: &mut OnProgress<'_>,
) -> Result<Backup> {
    let pair = phone.gpt()?;
    let (window, file) = check_partition_restore(phone.serial(), &pair, backup, partition)?;
    backup.verify(&file, progress)?;
    let before = create(phone, safety, &format!("before-restore-{partition}"), &[partition.to_owned()], progress)?;

    let sector = u64::from(window.sector_size());
    let mut source = File::open(backup.dir.join(&file.file_name))?;
    let mut offset = 0;
    while offset < window.count() {
        let count = (CHUNK / sector).min(window.count() - offset);
        let mut chunk = vec![0u8; (count * sector) as usize];
        source.read_exact(&mut chunk)?;
        phone.write_blocks(&window.slice(offset, count)?, &chunk)?;
        offset += count;
        progress(partition, offset * sector, window.bytes());
    }
    phone.finish_writes()?;

    let mut hash = Sha256::new();
    let mut size = 0u64;
    phone.disk()?.stream(window.first_lba(), window.count(), &mut |chunk| {
        hash.update(chunk);
        size += chunk.len() as u64;
        progress(partition, size, window.bytes());
        Ok(())
    })?;
    if hex(&hash.finalize()) != file.sha256.to_ascii_lowercase() {
        return Err(Error::Io(format!(
            "{partition} の読み戻しが一致しません。書き込み前の内容は {} にあります",
            before.dir.display()
        )));
    }
    Ok(before)
}

/// Checks that a saved partition table may replace the current one.
pub fn check_table_restore(serial: &str, pair: &GptPair, backup: &Backup) -> Result<SavedTable> {
    ensure_same_phone(serial, &backup.manifest)?;
    let saved = backup.table(pair.geometry)?;
    gpt::ensure_frozen_partitions_kept(&pair.primary, &saved.primary)?;
    if saved.primary.header.disk_guid != pair.primary.header.disk_guid {
        return Err(Error::blocked("ディスク GUID が違います。別のディスクの GPT です"));
    }
    Ok(saved)
}

/// Replaces the partition table, the copy at the end of the disk first. Entries go before the header that
/// covers them, so at every moment at least one of the two copies is valid.
pub(crate) fn restore_table(
    phone: &Phone,
    backup: &Backup,
    safety: &Path,
    progress: &mut OnProgress<'_>,
) -> Result<Backup> {
    let pair = phone.gpt()?;
    let saved = check_table_restore(phone.serial(), &pair, backup)?;
    let before = create(phone, safety, "before-restore-gpt", &[], progress)?;

    let geometry = pair.geometry;
    let sector = geometry.sector_size as usize;
    let table = &saved.primary;
    let tail = table.backup_region(geometry.total_lbas);
    let entries = table.header.partition_entry_lba;
    let last = geometry.total_lbas - 1;
    let writes = [
        (tail.start..last, &saved.tail[..saved.tail.len() - sector], "バックアップのエントリ"),
        (last..last + 1, &saved.tail[saved.tail.len() - sector..], "バックアップのヘッダー"),
        (entries..table.primary_region().end, &saved.head[entries as usize * sector..], "プライマリのエントリ"),
        (0..2, &saved.head[..2 * sector], "MBR とプライマリのヘッダー"),
    ];
    let steps = writes.len() as u64;
    for (done, (blocks, data, label)) in (1..).zip(writes) {
        let window = WriteWindow::for_table(table, geometry, blocks, label)?;
        phone.write_blocks(&window, data)?;
        progress(label, done, steps);
    }
    phone.finish_writes()?;

    let after = phone.gpt()?;
    if !(after.consistent() && after.primary.same_layout(table)) {
        return Err(Error::Io(format!(
            "GPT の読み戻しが一致しません。端末を再起動せず、{} から戻してください",
            before.dir.display()
        )));
    }
    Ok(before)
}
