//! GUID partition table: primary and backup copies, CRC checks, layout detection, and differences.
//!
//! The sector size is always the value read from the device. Nothing here assumes 4096.

use std::fmt;
use std::ops::Range;

use serde::Serialize;

use crate::{Error, Result, guard, sha256_hex};

const SIGNATURE: &[u8; 8] = b"EFI PART";
const HEADER_MIN: usize = 92;
/// spacewar uses 32 entries. Another value is reported, not rejected.
pub const EXPECTED_ENTRY_COUNT: u32 = 32;

/// Size of the whole disk in logical blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DiskGeometry {
    pub sector_size: u32,
    pub total_bytes: u64,
    pub total_lbas: u64,
}

impl DiskGeometry {
    /// `/sys/block/<disk>/size` counts 512-byte units whatever the logical sector size is.
    pub fn from_sysfs(logical_block_size: u32, size_512: u64) -> Result<Self> {
        if !logical_block_size.is_power_of_two() || !(512..=65_536).contains(&logical_block_size) {
            return Err(Error::invalid(format!("論理セクタサイズが不正です: {logical_block_size}")));
        }
        let total_bytes = size_512
            .checked_mul(512)
            .filter(|bytes| *bytes > 0)
            .ok_or_else(|| Error::invalid(format!("ディスク容量が不正です: {size_512}")))?;
        if !total_bytes.is_multiple_of(u64::from(logical_block_size)) {
            return Err(Error::invalid(format!(
                "容量（{total_bytes} バイト）が論理セクタサイズ（{logical_block_size}）で割り切れません"
            )));
        }
        Ok(Self {
            sector_size: logical_block_size,
            total_bytes,
            total_lbas: total_bytes / u64::from(logical_block_size),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GptHeader {
    pub revision: u32,
    pub header_size: u32,
    pub my_lba: u64,
    pub alternate_lba: u64,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    pub disk_guid: String,
    pub partition_entry_lba: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub entries_crc32: u32,
}

impl GptHeader {
    pub fn entry_array_bytes(&self) -> usize {
        self.entry_count as usize * self.entry_size as usize
    }

    pub fn entry_array_sectors(&self, sector_size: u32) -> u64 {
        (self.entry_array_bytes() as u64).div_ceil(u64::from(sector_size))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GptPartition {
    pub index: u32,
    pub name: String,
    pub type_guid: String,
    pub unique_guid: String,
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
}

impl GptPartition {
    pub fn size_lbas(&self) -> u64 {
        self.last_lba - self.first_lba + 1
    }

    pub fn size_bytes(&self, sector_size: u32) -> u64 {
        self.size_lbas() * u64::from(sector_size)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GptTable {
    pub header: GptHeader,
    pub partitions: Vec<GptPartition>,
    pub sector_size: u32,
    pub is_backup: bool,
}

impl GptTable {
    pub fn partition(&self, name: &str) -> Option<&GptPartition> {
        self.partitions.iter().find(|p| p.name == name)
    }

    /// Identifies a layout: disk GUID plus name and range of every partition. Same text as the 1.x app, so
    /// its backup manifests stay valid.
    pub fn fingerprint(&self) -> String {
        use std::fmt::Write as _;
        let mut text = format!("{}|", self.header.disk_guid);
        for p in &self.partitions {
            let _ = write!(text, "{}:{}-{};", p.name, p.first_lba, p.last_lba);
        }
        sha256_hex(text.as_bytes())
    }

    /// Same partitions on the same disk. The two copies differ in their own location only.
    pub fn same_layout(&self, other: &Self) -> bool {
        self.header.disk_guid == other.header.disk_guid && self.partitions == other.partitions
    }

    pub fn layout(&self) -> Layout {
        let has = |name| self.partition(name).is_some();
        match (has("userdata"), has("esp"), has("win")) {
            (_, true, true) => Layout::Woa,
            (true, false, false) => Layout::Stock,
            _ => Layout::Unknown,
        }
    }

    /// The part of the disk start that holds the protective MBR, the header and the entries.
    pub fn primary_region(&self) -> Range<u64> {
        0..self.header.partition_entry_lba + self.header.entry_array_sectors(self.sector_size)
    }

    /// The part of the disk end that holds the backup entries and the backup header.
    pub fn backup_region(&self, total_lbas: u64) -> Range<u64> {
        total_lbas - 1 - self.header.entry_array_sectors(self.sector_size)..total_lbas
    }

    /// Parses the primary copy. `bytes` starts at LBA 0 and reaches the end of the entries.
    pub fn parse_primary(bytes: &[u8], sector_size: u32) -> Result<Self> {
        let sector = sector_size as usize;
        let header = parse_header(bytes, sector, sector)?;
        if header.my_lba != 1 {
            return Err(Error::invalid(format!("プライマリヘッダーの現在 LBA が 1 ではありません: {}", header.my_lba)));
        }
        if header.partition_entry_lba < 2 {
            return Err(Error::invalid(format!("エントリ配列の開始 LBA が不正です: {}", header.partition_entry_lba)));
        }
        let offset = usize::try_from(header.partition_entry_lba)
            .ok()
            .and_then(|lba| lba.checked_mul(sector))
            .ok_or_else(|| Error::invalid("エントリ配列の開始 LBA が大きすぎます"))?;
        let partitions = parse_entries(bytes, offset, &header)?;
        Ok(Self { header, partitions, sector_size, is_backup: false })
    }

    /// Parses the backup copy. `bytes` runs from the first backup entry to the end of the disk.
    pub fn parse_backup(bytes: &[u8], sector_size: u32, total_lbas: u64) -> Result<Self> {
        let sector = sector_size as usize;
        let header_at =
            bytes.len().checked_sub(sector).ok_or_else(|| Error::invalid("バックアップ GPT のデータが短すぎます"))?;
        let header = parse_header(bytes, header_at, sector)?;
        if header.my_lba != total_lbas - 1 {
            return Err(Error::invalid(format!(
                "バックアップヘッダーの現在 LBA（{}）が最終 LBA（{}）と一致しません",
                header.my_lba,
                total_lbas - 1
            )));
        }
        let expected = (total_lbas - 1).checked_sub(header.entry_array_sectors(sector_size));
        if Some(header.partition_entry_lba) != expected {
            return Err(Error::invalid(format!(
                "バックアップのエントリ開始 LBA（{}）が想定と一致しません",
                header.partition_entry_lba
            )));
        }
        let partitions = parse_entries(bytes, 0, &header)?;
        Ok(Self { header, partitions, sector_size, is_backup: true })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// `userdata` fills the disk: stock Android or LineageOS.
    Stock,
    /// `esp` and `win` exist: Windows on ARM.
    Woa,
    Unknown,
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stock => "Android 構成",
            Self::Woa => "WoA 構成",
            Self::Unknown => "不明な構成",
        })
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

fn guid_at(b: &[u8], at: usize) -> String {
    let tail = crate::hex(&b[at + 8..at + 16]);
    format!(
        "{:08x}-{:04x}-{:04x}-{}-{}",
        u32_at(b, at),
        u16::from_le_bytes([b[at + 4], b[at + 5]]),
        u16::from_le_bytes([b[at + 6], b[at + 7]]),
        &tail[..4],
        &tail[4..]
    )
}

fn parse_header(bytes: &[u8], at: usize, sector: usize) -> Result<GptHeader> {
    let raw = bytes.get(at..at + HEADER_MIN).ok_or_else(|| {
        Error::invalid(format!(
            "GPT ヘッダーを読むには {} バイト必要ですが {} バイトしかありません",
            at + HEADER_MIN,
            bytes.len()
        ))
    })?;
    if &raw[..8] != SIGNATURE {
        return Err(Error::invalid("GPT シグネチャ（EFI PART）がありません"));
    }
    let header_size = u32_at(raw, 12);
    if (header_size as usize) < HEADER_MIN || header_size as usize > sector {
        return Err(Error::invalid(format!("GPT ヘッダーサイズが不正です: {header_size}")));
    }
    let mut covered = bytes
        .get(at..at + header_size as usize)
        .ok_or_else(|| Error::invalid("GPT ヘッダーが途中で切れています"))?
        .to_vec();
    covered[16..20].fill(0);
    let (stored, computed) = (u32_at(raw, 16), crc32fast::hash(&covered));
    if stored != computed {
        return Err(Error::invalid(format!(
            "GPT ヘッダーの CRC が一致しません（記録 {stored:08x} / 計算 {computed:08x}）"
        )));
    }
    let header = GptHeader {
        revision: u32_at(raw, 8),
        header_size,
        my_lba: u64_at(raw, 24),
        alternate_lba: u64_at(raw, 32),
        first_usable_lba: u64_at(raw, 40),
        last_usable_lba: u64_at(raw, 48),
        disk_guid: guid_at(raw, 56),
        partition_entry_lba: u64_at(raw, 72),
        entry_count: u32_at(raw, 80),
        entry_size: u32_at(raw, 84),
        entries_crc32: u32_at(raw, 88),
    };
    if header.entry_size < 128 || header.entry_size > 4096 || !header.entry_size.is_multiple_of(8) {
        return Err(Error::invalid(format!("エントリサイズが不正です: {}", header.entry_size)));
    }
    if header.entry_count == 0 || header.entry_count > 1024 {
        return Err(Error::invalid(format!("エントリ数が想定外です: {}", header.entry_count)));
    }
    Ok(header)
}

fn parse_entries(bytes: &[u8], at: usize, header: &GptHeader) -> Result<Vec<GptPartition>> {
    let array = at
        .checked_add(header.entry_array_bytes())
        .and_then(|end| bytes.get(at..end))
        .ok_or_else(|| Error::invalid("エントリ配列が途中で切れています"))?;
    let computed = crc32fast::hash(array);
    if computed != header.entries_crc32 {
        return Err(Error::invalid(format!(
            "エントリ配列の CRC が一致しません（記録 {:08x} / 計算 {computed:08x}）",
            header.entries_crc32
        )));
    }
    let mut partitions = Vec::new();
    for (index, raw) in (0u32..).zip(array.chunks_exact(header.entry_size as usize)) {
        if raw[..16].iter().all(|b| *b == 0) {
            continue;
        }
        let units: Vec<u16> =
            raw[56..128].as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|u| *u != 0).collect();
        let partition = GptPartition {
            index,
            name: String::from_utf16_lossy(&units),
            type_guid: guid_at(raw, 0),
            unique_guid: guid_at(raw, 16),
            first_lba: u64_at(raw, 32),
            last_lba: u64_at(raw, 40),
            attributes: u64_at(raw, 48),
        };
        if partition.last_lba < partition.first_lba
            || partition.first_lba < header.first_usable_lba
            || partition.last_lba > header.last_usable_lba
        {
            return Err(Error::invalid(format!(
                "パーティション {} の範囲（{}–{}）が不正です",
                partition.name, partition.first_lba, partition.last_lba
            )));
        }
        partitions.push(partition);
    }
    let mut sorted: Vec<_> = partitions.iter().collect();
    sorted.sort_by_key(|p| p.first_lba);
    if let Some(pair) = sorted.windows(2).find(|w| w[1].first_lba <= w[0].last_lba) {
        return Err(Error::invalid(format!(
            "パーティション {} と {} の範囲が重なっています",
            pair[0].name, pair[1].name
        )));
    }
    Ok(partitions)
}

/// Reads whole logical blocks of one disk.
pub trait LbaReader {
    fn geometry(&self) -> DiskGeometry;

    /// Passes `count` blocks from `start` to `sink`. Fails when fewer bytes arrive.
    fn stream(&self, start: u64, count: u64, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>;

    fn read(&self, start: u64, count: u64) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        self.stream(start, count, &mut |chunk| {
            data.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(data)
    }
}

/// Both copies of the table as they are on the device now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GptPair {
    pub geometry: DiskGeometry,
    pub primary: GptTable,
    /// The backup copy, or why it could not be used.
    pub backup: std::result::Result<GptTable, String>,
}

impl GptPair {
    /// Reads and checks both copies. A broken backup copy is reported but does not hide the primary one.
    pub fn read(reader: &dyn LbaReader) -> Result<Self> {
        let geometry = reader.geometry();
        let sector = geometry.sector_size as usize;
        let head = reader.read(0, 2)?;
        let probe = probe_header(&head, sector, sector)?;
        let sectors = probe.partition_entry_lba + probe.entry_array_sectors(geometry.sector_size);
        if sectors > 4096 {
            return Err(Error::invalid(format!("プライマリ GPT の領域が大きすぎます（{sectors} セクタ）")));
        }
        let primary = GptTable::parse_primary(&reader.read(0, sectors)?, geometry.sector_size)?;
        let backup = Self::read_backup(reader, geometry).map_err(|e| e.to_string());
        Ok(Self { geometry, primary, backup })
    }

    fn read_backup(reader: &dyn LbaReader, geometry: DiskGeometry) -> Result<GptTable> {
        let last = geometry.total_lbas - 1;
        let tail = reader.read(last, 1)?;
        let probe = probe_header(&tail, 0, geometry.sector_size as usize)?;
        let sectors = probe.entry_array_sectors(geometry.sector_size);
        let start = last.checked_sub(sectors).ok_or_else(|| Error::invalid("バックアップ GPT の位置が不正です"))?;
        let region = reader.read(start, sectors + 1)?;
        GptTable::parse_backup(&region, geometry.sector_size, geometry.total_lbas)
    }

    /// Both copies are valid and describe the same layout.
    pub fn consistent(&self) -> bool {
        self.backup.as_ref().is_ok_and(|b| b.same_layout(&self.primary))
    }

    /// The backup copy when it can be trusted, for operations that write.
    pub fn require_consistent(&self) -> Result<&GptTable> {
        match &self.backup {
            Ok(backup) if backup.same_layout(&self.primary) => Ok(backup),
            Ok(_) => Err(Error::blocked("プライマリとバックアップの GPT が一致していません")),
            Err(e) => Err(Error::blocked(format!("バックアップ GPT が壊れています: {e}"))),
        }
    }
}

/// Header fields that decide how much to read next. The full check follows once all bytes are there.
fn probe_header(bytes: &[u8], at: usize, sector: usize) -> Result<GptHeader> {
    parse_header(bytes, at, sector)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Resized,
    Moved,
    TypeChanged,
}

impl ChangeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "追加",
            Self::Removed => "削除",
            Self::Resized => "サイズ変更",
            Self::Moved => "移動",
            Self::TypeChanged => "種類の変更",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GptChange {
    pub kind: ChangeKind,
    pub name: String,
    pub detail: String,
}

/// What changes when `before` is replaced by `after`.
pub fn diff(before: &GptTable, after: &GptTable) -> Vec<GptChange> {
    let range = |p: &GptPartition, t: &GptTable| {
        format!("{}–{}（{}）", p.first_lba, p.last_lba, human_size(p.size_bytes(t.sector_size)))
    };
    let mut changes = Vec::new();
    let mut push = |kind, name: &str, detail| {
        changes.push(GptChange { kind, name: name.to_owned(), detail });
    };
    for new in &after.partitions {
        let Some(old) = before.partition(&new.name) else {
            push(ChangeKind::Added, &new.name, range(new, after));
            continue;
        };
        let moved = format!("{} → {}", range(old, before), range(new, after));
        if old.type_guid != new.type_guid {
            push(ChangeKind::TypeChanged, &new.name, format!("{} → {}", old.type_guid, new.type_guid));
        }
        if old.size_lbas() != new.size_lbas() {
            push(ChangeKind::Resized, &new.name, moved);
        } else if old.first_lba != new.first_lba {
            push(ChangeKind::Moved, &new.name, moved);
        }
    }
    for old in &before.partitions {
        if after.partition(&old.name).is_none() {
            push(ChangeKind::Removed, &old.name, range(old, before));
        }
    }
    changes
}

/// Refuses a new table that would move, resize or drop a frozen partition such as `super`.
pub fn ensure_frozen_partitions_kept(before: &GptTable, after: &GptTable) -> Result<()> {
    for old in before.partitions.iter().filter(|p| guard::is_frozen_partition(&p.name)) {
        let kept = after
            .partition(&old.name)
            .is_some_and(|new| (new.first_lba, new.last_lba) == (old.first_lba, old.last_lba));
        if !kept {
            return Err(Error::blocked(format!("{} の範囲が変わる GPT は書き込めません", old.name)));
        }
    }
    Ok(())
}

/// A block range that may be written. Only this module makes one, so a write can never name raw LBAs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteWindow {
    label: String,
    first_lba: u64,
    count: u64,
    sector_size: u32,
}

impl WriteWindow {
    /// The range of a partition that exists in the current table and may be restored.
    pub fn for_partition(table: &GptTable, name: &str) -> Result<Self> {
        guard::ensure_restorable(name)?;
        let p = table
            .partition(name)
            .ok_or_else(|| Error::invalid(format!("パーティション {name} は現在の GPT にありません")))?;
        Ok(Self {
            label: name.to_owned(),
            first_lba: p.first_lba,
            count: p.size_lbas(),
            sector_size: table.sector_size,
        })
    }

    /// A range inside the space reserved for the partition table itself.
    pub(crate) fn for_table(table: &GptTable, geometry: DiskGeometry, blocks: Range<u64>, label: &str) -> Result<Self> {
        let inside = |region: Range<u64>| region.start <= blocks.start && blocks.end <= region.end;
        let head = 0..table.header.first_usable_lba;
        let tail = table.header.last_usable_lba + 1..geometry.total_lbas;
        if blocks.is_empty() || !(inside(head) || inside(tail)) {
            return Err(Error::blocked(format!(
                "GPT 領域の外には書き込めません（LBA {}–{}）",
                blocks.start, blocks.end
            )));
        }
        Ok(Self {
            label: label.to_owned(),
            first_lba: blocks.start,
            count: blocks.end - blocks.start,
            sector_size: table.sector_size,
        })
    }

    /// A smaller piece, `offset` blocks after the start.
    pub fn slice(&self, offset: u64, count: u64) -> Result<Self> {
        if count == 0 || offset.checked_add(count).is_none_or(|end| end > self.count) {
            return Err(Error::blocked(format!("{} の範囲外には書き込めません", self.label)));
        }
        Ok(Self { first_lba: self.first_lba + offset, count, ..self.clone() })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn first_lba(&self) -> u64 {
        self.first_lba
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn sector_size(&self) -> u32 {
        self.sector_size
    }

    pub fn bytes(&self) -> u64 {
        self.count * u64::from(self.sector_size)
    }
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Builds disk images for the tests and the simulated phone.
pub mod image {
    use super::{DiskGeometry, GptTable, LbaReader, Result};
    use crate::Error;

    #[derive(Debug, Clone, Copy)]
    pub struct Part {
        pub name: &'static str,
        pub first: u64,
        pub last: u64,
    }

    /// A disk image held in memory.
    pub struct MemoryDisk {
        pub data: Vec<u8>,
        pub sector_size: u32,
    }

    impl LbaReader for MemoryDisk {
        fn geometry(&self) -> DiskGeometry {
            DiskGeometry {
                sector_size: self.sector_size,
                total_bytes: self.data.len() as u64,
                total_lbas: self.data.len() as u64 / u64::from(self.sector_size),
            }
        }

        fn stream(&self, start: u64, count: u64, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
            let sector = self.sector_size as usize;
            let from = start as usize * sector;
            let bytes = self
                .data
                .get(from..from + count as usize * sector)
                .ok_or_else(|| Error::invalid(format!("LBA が範囲外です: {start} +{count}")))?;
            sink(bytes)
        }
    }

    /// The table area at the start and at the end of a disk: protective MBR, headers and entries.
    pub fn regions(sector_size: u32, total_lbas: u64, parts: &[Part]) -> (Vec<u8>, Vec<u8>) {
        const COUNT: usize = 32;
        const SIZE: usize = 128;
        let sector = sector_size as usize;
        let entry_sectors = (COUNT * SIZE).div_ceil(sector) as u64;
        let mut entries = vec![0u8; entry_sectors as usize * sector];
        for (i, (part, raw)) in parts.iter().zip(entries.as_chunks_mut::<SIZE>().0).enumerate() {
            for (k, b) in raw[..16].iter_mut().enumerate() {
                *b = 0xA0 + k as u8;
            }
            for (k, b) in raw[16..32].iter_mut().enumerate() {
                *b = ((i + 1) * 16 + k) as u8;
            }
            raw[32..40].copy_from_slice(&part.first.to_le_bytes());
            raw[40..48].copy_from_slice(&part.last.to_le_bytes());
            for (k, unit) in part.name.encode_utf16().take(36).enumerate() {
                raw[56 + k * 2..58 + k * 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let entries_crc = crc32fast::hash(&entries[..COUNT * SIZE]);
        let last = total_lbas - 1;
        let header = |my: u64, alternate: u64, entries_lba: u64| {
            let mut h = vec![0u8; sector];
            h[..8].copy_from_slice(super::SIGNATURE);
            h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            h[12..16].copy_from_slice(&92u32.to_le_bytes());
            h[24..32].copy_from_slice(&my.to_le_bytes());
            h[32..40].copy_from_slice(&alternate.to_le_bytes());
            h[40..48].copy_from_slice(&(2 + entry_sectors).to_le_bytes());
            h[48..56].copy_from_slice(&(last - 1 - entry_sectors).to_le_bytes());
            for (k, b) in h[56..72].iter_mut().enumerate() {
                *b = 0xD0 + k as u8;
            }
            h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
            h[80..84].copy_from_slice(&(COUNT as u32).to_le_bytes());
            h[84..88].copy_from_slice(&(SIZE as u32).to_le_bytes());
            h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
            let crc = crc32fast::hash(&h[..92]);
            h[16..20].copy_from_slice(&crc.to_le_bytes());
            h
        };
        let mut primary = vec![0u8; sector];
        primary[450] = 0xEE;
        primary[510..512].copy_from_slice(&[0x55, 0xAA]);
        primary.extend(header(1, last, 2));
        primary.extend(&entries);
        let mut backup = entries;
        backup.extend(header(last, 1, last - entry_sectors));
        (primary, backup)
    }

    /// A full disk with both table copies. Partition contents are zero.
    pub fn build(sector_size: u32, total_lbas: u64, parts: &[Part]) -> MemoryDisk {
        let (primary, backup) = regions(sector_size, total_lbas, parts);
        let mut data = vec![0u8; total_lbas as usize * sector_size as usize];
        let tail = data.len() - backup.len();
        data[..primary.len()].copy_from_slice(&primary);
        data[tail..].copy_from_slice(&backup);
        MemoryDisk { data, sector_size }
    }

    /// Makes the backup region that belongs to a primary region, for images that only have the primary copy.
    pub fn backup_region_from_primary(primary: &[u8], table: &GptTable, total_lbas: u64) -> Vec<u8> {
        let sector = table.sector_size as usize;
        let header = &table.header;
        let from = header.partition_entry_lba as usize * sector;
        let sectors = header.entry_array_sectors(table.sector_size);
        let mut region = vec![0u8; (sectors as usize + 1) * sector];
        region[..header.entry_array_bytes()].copy_from_slice(&primary[from..from + header.entry_array_bytes()]);
        let at = sectors as usize * sector;
        let size = header.header_size as usize;
        region[at..at + size].copy_from_slice(&primary[sector..sector + size]);
        let h = &mut region[at..at + size];
        h[16..20].fill(0);
        h[24..32].copy_from_slice(&(total_lbas - 1).to_le_bytes());
        h[32..40].copy_from_slice(&1u64.to_le_bytes());
        h[72..80].copy_from_slice(&(total_lbas - 1 - sectors).to_le_bytes());
        let crc = crc32fast::hash(h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        region
    }
}

#[cfg(test)]
mod tests {
    use super::image::{Part, backup_region_from_primary, build};
    use super::*;

    const STOCK: &[u8] = include_bytes!("../tests/fixtures/gpt_sda_stock.bin");
    const STOCK_LBAS: u64 = 29_644_800;

    const fn part(name: &'static str, first: u64, last: u64) -> Part {
        Part { name, first, last }
    }

    fn message<T: std::fmt::Debug>(result: Result<T>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn real_device_dump_parses() {
        let table = GptTable::parse_primary(STOCK, 4096).unwrap();
        assert_eq!((table.header.entry_count, table.header.entry_size), (EXPECTED_ENTRY_COUNT, 128));
        assert_eq!(table.header.alternate_lba, STOCK_LBAS - 1);
        let names: Vec<_> = table.partitions.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ssd",
                "persist",
                "misc",
                "keystore",
                "frp",
                "super",
                "vbmeta_system_a",
                "vbmeta_system_b",
                "metadata",
                "userdata"
            ]
        );
        let userdata = table.partition("userdata").unwrap();
        assert_eq!((userdata.first_lba, userdata.last_lba), (1_585_704, 29_644_794));
        assert_eq!(table.partition("persist").unwrap().size_bytes(4096), 33_554_432);
        assert_eq!(table.layout(), Layout::Stock);
        assert_eq!(table.fingerprint().len(), 64);
        assert_eq!(table.primary_region(), 0..3);
        assert_eq!(table.backup_region(STOCK_LBAS), 29_644_798..29_644_800);
    }

    #[test]
    fn backup_region_made_from_the_real_dump_is_valid() {
        let table = GptTable::parse_primary(STOCK, 4096).unwrap();
        let region = backup_region_from_primary(STOCK, &table, STOCK_LBAS);
        let backup = GptTable::parse_backup(&region, 4096, STOCK_LBAS).unwrap();
        assert!(backup.same_layout(&table) && backup.is_backup);
        assert_eq!(backup.fingerprint(), table.fingerprint());
        assert!(GptTable::parse_backup(&region, 4096, STOCK_LBAS + 1).is_err());
    }

    #[test]
    fn corruption_is_detected_in_the_real_dump() {
        let mut bad = STOCK.to_vec();
        bad[2 * 4096 + 100] ^= 0xFF;
        assert!(message(GptTable::parse_primary(&bad, 4096)).contains("エントリ配列の CRC"));

        let mut bad = STOCK.to_vec();
        bad[4096 + 40] ^= 0xFF;
        assert!(message(GptTable::parse_primary(&bad, 4096)).contains("ヘッダーの CRC"));

        let mut bad = STOCK.to_vec();
        bad[4096] = b'X';
        assert!(message(GptTable::parse_primary(&bad, 4096)).contains("シグネチャ"));

        for len in [0, 2000, 4096 + 91, 2 * 4096 + 100] {
            assert!(GptTable::parse_primary(&STOCK[..len], 4096).is_err(), "length {len}");
        }
        assert!(GptTable::parse_primary(STOCK, 512).is_err(), "wrong sector size");
    }

    #[test]
    fn every_single_byte_change_in_the_covered_area_is_detected() {
        let covered = (4096..4096 + 92).chain(2 * 4096..2 * 4096 + 32 * 128);
        for at in covered.step_by(7) {
            let mut bad = STOCK.to_vec();
            bad[at] ^= 0x01;
            assert!(GptTable::parse_primary(&bad, 4096).is_err(), "byte {at}");
        }
    }

    #[test]
    fn sysfs_size_is_in_512_byte_units() {
        // spacewar: 29,644,800 blocks of 4096 bytes are 237,158,400 units of 512 bytes.
        let g = DiskGeometry::from_sysfs(4096, 237_158_400).unwrap();
        assert_eq!((g.total_lbas, g.total_bytes), (STOCK_LBAS, 121_425_100_800));
        assert_eq!(DiskGeometry::from_sysfs(512, 1000).unwrap().total_lbas, 1000);
        assert!(DiskGeometry::from_sysfs(4096, 237_158_401).is_err(), "not a whole number of blocks");
        for bad in [0, 1, 4095, 131_072] {
            assert!(DiskGeometry::from_sysfs(bad, 8).is_err(), "{bad}");
        }
        assert!(DiskGeometry::from_sysfs(4096, 0).is_err());
        assert!(DiskGeometry::from_sysfs(4096, u64::MAX).is_err());
    }

    #[test]
    fn both_copies_are_read_for_512_and_4096_byte_sectors() {
        for (sector, total) in [(4096u32, 4096u64), (512, 32_768)] {
            let disk = build(sector, total, &[part("super", 100, 999), part("userdata", 1000, 3000)]);
            let pair = GptPair::read(&disk).unwrap();
            assert!(pair.consistent() && pair.require_consistent().is_ok());
            assert_eq!(pair.primary.layout(), Layout::Stock);
        }
    }

    #[test]
    fn broken_backup_copy_is_reported_and_blocks_writes() {
        let mut disk = build(4096, 4096, &[part("userdata", 1000, 3000)]);
        let at = disk.data.len() - 4096 - 100;
        disk.data[at] ^= 0xFF;
        let pair = GptPair::read(&disk).unwrap();
        assert!(!pair.consistent());
        assert!(matches!(pair.require_consistent(), Err(Error::Blocked(_))));
        assert_eq!(pair.primary.partitions.len(), 1);
    }

    #[test]
    fn layouts_are_told_apart() {
        let table = |parts: &[Part]| GptPair::read(&build(4096, 4096, parts)).unwrap().primary;
        let woa = table(&[part("userdata", 1000, 2000), part("esp", 2001, 2256), part("win", 2257, 3900)]);
        assert_eq!(woa.layout(), Layout::Woa);
        assert_eq!(table(&[part("esp", 100, 200)]).layout(), Layout::Unknown);
        assert_eq!(table(&[part("userdata", 100, 200), part("esp", 201, 300)]).layout(), Layout::Unknown);
    }

    #[test]
    fn overlapping_partitions_are_rejected() {
        let disk = build(4096, 4096, &[part("a", 100, 200), part("b", 200, 300)]);
        assert!(message(GptPair::read(&disk)).contains("重なっています"));
    }

    #[test]
    fn diff_lists_every_kind_of_change() {
        let before = GptPair::read(&build(
            4096,
            4096,
            &[part("persist", 100, 200), part("userdata", 300, 3000), part("old", 3001, 3100)],
        ))
        .unwrap()
        .primary;
        let after = GptPair::read(&build(
            4096,
            4096,
            &[part("persist", 150, 250), part("userdata", 300, 2000), part("win", 2001, 3900)],
        ))
        .unwrap()
        .primary;
        let kinds: Vec<_> = diff(&before, &after).into_iter().map(|c| (c.kind, c.name)).collect();
        assert_eq!(
            kinds,
            [
                (ChangeKind::Moved, "persist".to_owned()),
                (ChangeKind::Resized, "userdata".to_owned()),
                (ChangeKind::Added, "win".to_owned()),
                (ChangeKind::Removed, "old".to_owned()),
            ]
        );
        assert!(diff(&before, &before).is_empty());
    }

    #[test]
    fn a_new_table_must_keep_super_in_place() {
        let table = |first, last| {
            GptPair::read(&build(4096, 4096, &[part("super", first, last), part("userdata", 1000, 3000)]))
                .unwrap()
                .primary
        };
        let now = table(100, 900);
        assert!(ensure_frozen_partitions_kept(&now, &table(100, 900)).is_ok());
        assert!(matches!(ensure_frozen_partitions_kept(&now, &table(100, 899)), Err(Error::Blocked(_))));
        assert!(matches!(ensure_frozen_partitions_kept(&now, &table(101, 901)), Err(Error::Blocked(_))));
    }

    #[test]
    fn write_windows_stay_inside_the_partition() {
        let table = GptTable::parse_primary(STOCK, 4096).unwrap();
        let window = WriteWindow::for_partition(&table, "persist").unwrap();
        assert_eq!((window.first_lba(), window.count()), (8, 8192));
        assert_eq!(window.slice(8191, 1).unwrap().first_lba(), 8199);
        assert!(window.slice(8191, 2).is_err());
        assert!(window.slice(u64::MAX, 2).is_err());
        assert!(window.slice(0, 0).is_err());
        assert!(matches!(WriteWindow::for_partition(&table, "super"), Err(Error::Blocked(_))));
        assert!(WriteWindow::for_partition(&table, "win").is_err(), "not in the stock table");
    }

    #[test]
    fn table_writes_stay_outside_the_usable_area() {
        let table = GptTable::parse_primary(STOCK, 4096).unwrap();
        let g = DiskGeometry::from_sysfs(4096, STOCK_LBAS * 8).unwrap();
        assert!(WriteWindow::for_table(&table, g, 0..3, "primary").is_ok());
        assert!(WriteWindow::for_table(&table, g, STOCK_LBAS - 2..STOCK_LBAS, "backup").is_ok());
        for bad in [0..7, 6..7, 100..200, STOCK_LBAS - 6..STOCK_LBAS, STOCK_LBAS..STOCK_LBAS + 1] {
            assert!(WriteWindow::for_table(&table, g, bad.clone(), "x").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(33_554_432), "32.0 MiB");
        assert_eq!(human_size(68_719_476_736), "64.0 GiB");
    }
}
