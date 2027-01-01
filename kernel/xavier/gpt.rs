//! Read a GPT 1.0 partition table on a device with 512-byte logical sectors.

pub const SECTOR_BYTES: usize = 512;
const ENTRY_BYTES: usize = 128;
const HEADER_BYTES: usize = 92;
const CRC_INIT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Primary,
    Backup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Table {
    pub source: Source,
    pub count: u32,
    pub written: usize,
}

impl Table {
    pub fn truncated(&self) -> bool {
        self.written < self.count as usize
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Partition {
    /// One-based slot in the GPT array. Unused slots are skipped.
    pub index: u32,
    /// GUID bytes in GPT on-disk order.
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    pub name_utf16: [u16; 36],
}

impl Partition {
    pub const EMPTY: Self = Self {
        index: 0,
        type_guid: [0; 16],
        unique_guid: [0; 16],
        first_lba: 0,
        last_lba: 0,
        attributes: 0,
        name_utf16: [0; 36],
    };

    /// The name up to its first NUL, without allocating or decoding it.
    pub fn name(&self) -> &[u16] {
        let end = self.name_utf16.iter().position(|&unit| unit == 0);
        &self.name_utf16[..end.unwrap_or(self.name_utf16.len())]
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Problem<E> {
    Read { lba: u64, error: E },
    Header,
    Array,
    Entry(u32),
    Conflict { first: u32, second: u32 },
}

#[derive(Debug, Eq, PartialEq)]
pub struct Error<E> {
    pub primary: Problem<E>,
    pub backup: Problem<E>,
}

/// IEEE CRC-32, as used by GPT for both the header and partition array.
pub fn crc32(data: &[u8]) -> u32 {
    !crc_update(CRC_INIT, data)
}

fn crc_update(mut state: u32, data: &[u8]) -> u32 {
    for &byte in data {
        state ^= u32::from(byte);
        for _ in 0..8 {
            let low = state & 1;
            state >>= 1;
            if low != 0 {
                state ^= 0xedb8_8320;
            }
        }
    }
    state
}

/// Read the primary GPT at LBA 1, falling back to the header at the last
/// device LBA. The read closure must see a stable view of the device.
/// Entries are returned in slot order. The rest of `out` is empty, and a
/// failure clears the whole slice. Truncated tables are validated in
/// additional sequential passes before the populated prefix is returned.
pub fn read<E>(
    disk_sectors: u64,
    out: &mut [Partition],
    mut read_sector: impl FnMut(u64, &mut [u8; SECTOR_BYTES]) -> Result<(), E>,
) -> Result<Table, Error<E>> {
    out.fill(Partition::EMPTY);
    if disk_sectors < 6 {
        return Err(Error {
            primary: Problem::Header,
            backup: Problem::Header,
        });
    }
    let last_lba = disk_sectors - 1;
    let primary = match read_table(Source::Primary, last_lba, out, &mut read_sector) {
        Ok(table) => return Ok(table),
        Err(problem) => problem,
    };
    out.fill(Partition::EMPTY);
    match read_table(Source::Backup, last_lba, out, &mut read_sector) {
        Ok(table) => Ok(table),
        Err(backup) => {
            out.fill(Partition::EMPTY);
            Err(Error { primary, backup })
        }
    }
}

type Sector = [u8; SECTOR_BYTES];

fn read_table<E>(
    source: Source,
    disk_end: u64,
    out: &mut [Partition],
    read_sector: &mut impl FnMut(u64, &mut Sector) -> Result<(), E>,
) -> Result<Table, Problem<E>> {
    let mut sector = [0; SECTOR_BYTES];
    let lba = match source {
        Source::Primary => 1,
        Source::Backup => disk_end,
    };
    read_at(read_sector, lba, &mut sector)?;
    let header = Header::decode(source, disk_end, &mut sector).ok_or(Problem::Header)?;
    let mut count = 0u32;
    let mut written = 0;
    header.scan(&mut sector, read_sector, |partition| {
        check_conflict(out[..written].iter().map(Extent::from), &partition)?;
        if let Some(place) = out.get_mut(written) {
            *place = partition;
            written += 1;
        }
        count += 1;
        Ok(())
    })?;

    // The previous pass compared every omitted entry with every returned
    // entry. Compare omitted entries with one another in fixed groups.
    let mut remaining = count - written as u32;
    let mut after = out[..written].last().map_or(0, |partition| partition.index);
    while remaining > 1 {
        let mut batch = [Extent::EMPTY; 8];
        let mut used = 0;
        let mut seen = 0u32;
        header.scan(&mut sector, read_sector, |partition| {
            if partition.index <= after {
                return Ok(());
            }
            seen += 1;
            check_conflict(batch[..used].iter().copied(), &partition)?;
            if let Some(place) = batch.get_mut(used) {
                *place = Extent::from(&partition);
                used += 1;
            }
            Ok(())
        })?;
        if seen != remaining {
            return Err(Problem::Array);
        }
        after = batch[used - 1].index;
        remaining -= used as u32;
    }
    Ok(Table {
        source,
        count,
        written,
    })
}

fn read_at<E>(
    read_sector: &mut impl FnMut(u64, &mut Sector) -> Result<(), E>,
    lba: u64,
    sector: &mut Sector,
) -> Result<(), Problem<E>> {
    read_sector(lba, sector).map_err(|error| Problem::Read { lba, error })
}

#[derive(Clone, Copy)]
struct Extent {
    index: u32,
    first: u64,
    last: u64,
    guid: [u8; 16],
}

impl Extent {
    const EMPTY: Self = Self {
        index: 0,
        first: 0,
        last: 0,
        guid: [0; 16],
    };
}

impl From<&Partition> for Extent {
    fn from(partition: &Partition) -> Self {
        Self {
            index: partition.index,
            first: partition.first_lba,
            last: partition.last_lba,
            guid: partition.unique_guid,
        }
    }
}

fn check_conflict<E>(
    earlier: impl Iterator<Item = Extent>,
    partition: &Partition,
) -> Result<(), Problem<E>> {
    for previous in earlier {
        let overlaps = previous.first <= partition.last_lba && partition.first_lba <= previous.last;
        if overlaps || previous.guid == partition.unique_guid {
            return Err(Problem::Conflict {
                first: previous.index,
                second: partition.index,
            });
        }
    }
    Ok(())
}

struct Header {
    first: u64,
    last: u64,
    entries_lba: u64,
    bytes: u64,
    entry_size: u64,
    array_crc: u32,
}

impl Header {
    fn decode(source: Source, disk_end: u64, sector: &mut Sector) -> Option<Self> {
        let (here, peer) = match source {
            Source::Primary => (1, disk_end),
            Source::Backup => (disk_end, 1),
        };
        let size = word32(sector, 12) as usize;
        if &sector[..8] != b"EFI PART"
            || word32(sector, 8) != 0x0001_0000
            || !(HEADER_BYTES..=SECTOR_BYTES).contains(&size)
            || word32(sector, 20) != 0
            || word64(sector, 24) != here
            || word64(sector, 32) != peer
            || sector[56..72] == [0; 16]
        {
            return None;
        }
        let expected = word32(sector, 16);
        sector[16..20].fill(0);
        if crc32(&sector[..size]) != expected {
            return None;
        }
        let first = word64(sector, 40);
        let last = word64(sector, 48);
        let entries_lba = word64(sector, 72);
        let count = word32(sector, 80);
        let entry_size = word32(sector, 84);
        if first < 2
            || first > last
            || last >= disk_end
            || count == 0
            || entry_size < ENTRY_BYTES as u32
            || !entry_size.is_power_of_two()
        {
            return None;
        }
        let entry_size = u64::from(entry_size);
        let bytes = u64::from(count) * entry_size;
        let sectors = bytes.div_ceil(SECTOR_BYTES as u64);
        let array_end = entries_lba.checked_add(sectors)?;
        // Both checksummed headers on the Xavier eMMC name the first
        // backup array sector as LastUsableLBA. Reserve the full array
        // regardless. Never allow a partition to claim that boundary.
        let backup_start = disk_end.checked_sub(sectors)?;
        if first - 2 < sectors || last > backup_start {
            return None;
        }
        let last = last.min(backup_start.checked_sub(1)?);
        if first > last {
            return None;
        }
        match source {
            Source::Primary if entries_lba >= 2 && array_end <= first => {}
            Source::Backup if entries_lba > last && array_end <= disk_end => {}
            _ => return None,
        }
        Some(Self {
            first,
            last,
            entries_lba,
            bytes,
            entry_size,
            array_crc: word32(sector, 88),
        })
    }

    fn scan<E>(
        &self,
        sector: &mut Sector,
        read_sector: &mut impl FnMut(u64, &mut Sector) -> Result<(), E>,
        mut visit: impl FnMut(Partition) -> Result<(), Problem<E>>,
    ) -> Result<(), Problem<E>> {
        let mut crc = CRC_INIT;
        let mut index = 0;
        let mut next_entry = 0;
        let mut offset = 0;
        while offset < self.bytes {
            let lba = self.entries_lba + offset / SECTOR_BYTES as u64;
            read_at(read_sector, lba, sector)?;
            let end = (offset + SECTOR_BYTES as u64).min(self.bytes);
            crc = crc_update(crc, &sector[..(end - offset) as usize]);
            while next_entry < end {
                // An entry starts on a 128-byte boundary, so its
                // standard prefix always fits inside one sector.
                let start = (next_entry - offset) as usize;
                let prefix = &sector[start..start + ENTRY_BYTES];
                index += 1;
                if let Some(partition) = self.decode_entry(index, prefix)? {
                    visit(partition)?;
                }
                next_entry += self.entry_size;
            }
            offset = end;
        }
        let computed = !crc;
        if computed != self.array_crc {
            return Err(Problem::Array);
        }
        Ok(())
    }

    fn decode_entry<E>(&self, index: u32, prefix: &[u8]) -> Result<Option<Partition>, Problem<E>> {
        let mut entry = Partition::EMPTY;
        entry.type_guid.copy_from_slice(&prefix[..16]);
        if entry.type_guid == [0; 16] {
            return Ok(None);
        }
        entry.index = index;
        entry.unique_guid.copy_from_slice(&prefix[16..32]);
        entry.first_lba = word64(prefix, 32);
        entry.last_lba = word64(prefix, 40);
        if entry.unique_guid == [0; 16]
            || entry.first_lba < self.first
            || entry.first_lba > entry.last_lba
            || entry.last_lba > self.last
        {
            return Err(Problem::Entry(index));
        }
        entry.attributes = word64(prefix, 48);
        for (unit, bytes) in entry
            .name_utf16
            .iter_mut()
            .zip(prefix[56..].chunks_exact(2))
        {
            *unit = u16::from_le_bytes([bytes[0], bytes[1]]);
        }
        Ok(Some(entry))
    }
}

fn word32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn word64(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
#[path = "gpt/tests.rs"]
mod tests;
