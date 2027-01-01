//! Read-only block endpoints for the Xavier initramfs. The serialized
//! syscall owner borrows one transport for both disks. File descriptors
//! have ordinary independent or shared offsets in the existing fd table.
extern crate alloc;
use self::alloc::{format, vec::Vec};
use keruba_linux::{
    vfs::{Node, Result, Vfs},
    xavier::gpt,
};

const SECTOR: usize = 512;
const PAGE: usize = 4096;
const EIO: i32 = 5;
const ENXIO: i32 = 6;
const ENOMEM: i32 = 12;
const EINVAL: i32 = 22;
const EOVERFLOW: i32 = 75;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disk {
    Mmc,
    Nvme,
}

impl Disk {
    fn name(self) -> &'static str {
        match self {
            Self::Mmc => "mmcblk0",
            Self::Nvme => "nvme0n1",
        }
    }
}

/// Zero sectors means the device is absent. All transfers are 1..8
/// logical sectors, with a caller-owned buffer and no partial DMA.
pub trait Media {
    fn sectors(&self, disk: Disk) -> u64;
    fn read(&mut self, disk: Disk, lba: u64, out: &mut [u8]) -> Result<()>;
    fn stop(&mut self) -> Result<()>;
}

#[derive(Clone, Copy)]
pub struct Area {
    disk: Disk,
    first: u64,
    pub bytes: u64,
}

impl Area {
    fn new(disk: Disk, total: u64, first: u64, count: u64) -> Result<Self> {
        if count == 0
            || first > total
            || count > total - first
            || total > i64::MAX as u64 / SECTOR as u64
        {
            return Err(EOVERFLOW);
        }
        Ok(Self {
            disk,
            first,
            bytes: count * SECTOR as u64,
        })
    }

    pub fn seek(self, old: u64, delta: i64, whence: i32) -> Result<u64> {
        let base = match whence {
            0 => 0,
            1 => old,
            2 => self.bytes,
            3 | 4 if delta < 0 || delta as u64 >= self.bytes => return Err(ENXIO),
            3 => 0,
            4 => return Ok(self.bytes),
            _ => return Err(EINVAL),
        };
        base.checked_add_signed(delta)
            .filter(|&n| n <= self.bytes)
            .ok_or(EINVAL)
    }

    fn read(self, io: &mut dyn Media, offset: u64, out: &mut [u8]) -> Result<usize> {
        let length = out.len().min(self.bytes.saturating_sub(offset) as usize);
        let mut used = 0;
        let mut tail = [0; SECTOR];
        while used < length {
            let pos = offset + used as u64;
            let sector = self.first + pos / SECTOR as u64;
            let skip = pos as usize % SECTOR;
            let remain = length - used;
            let aligned = remain.min(PAGE) / SECTOR * SECTOR;
            let (step, result) = if skip == 0 && aligned != 0 {
                (
                    aligned,
                    io.read(self.disk, sector, &mut out[used..used + aligned]),
                )
            } else {
                let n = remain.min(SECTOR - skip);
                let result = io.read(self.disk, sector, &mut tail);
                if result.is_ok() {
                    out[used..used + n].copy_from_slice(&tail[skip..skip + n]);
                }
                (n, result)
            };
            if let Err(e) = result {
                return if used == 0 { Err(e) } else { Ok(used) };
            }
            used += step;
        }
        Ok(used)
    }
}

pub struct Blocks<'a> {
    io: Option<&'a mut dyn Media>,
    nodes: Vec<(Node, Area)>,
}

impl<'a> Blocks<'a> {
    pub const fn empty() -> Self {
        Self {
            io: None,
            nodes: Vec::new(),
        }
    }

    pub fn attach(
        &mut self,
        io: &'a mut dyn Media,
        fs: &mut Vfs<'_>,
        mut report: impl FnMut(&str, u64, usize),
    ) -> Result<()> {
        if self.io.is_some() {
            return Err(EINVAL);
        }
        self.io = Some(io);
        let mut extended = 0;
        for disk in [Disk::Mmc, Disk::Nvme] {
            let total = self.io.as_ref().unwrap().sectors(disk);
            if total == 0 {
                continue;
            }
            let whole = Area::new(disk, total, 0, total)?;
            self.install(fs, whole, 0, &mut extended)?;
            let count = self.scan(fs, whole, total, &mut extended)?;
            report(disk.name(), total, count);
        }
        Ok(())
    }

    fn install(
        &mut self,
        fs: &mut Vfs<'_>,
        area: Area,
        index: u32,
        extended: &mut u32,
    ) -> Result<()> {
        // Linux reserves the first MMC minors for the disk and its first
        // partitions. Further partitions and NVMe use the extended major.
        let (major, minor) = if area.disk == Disk::Mmc && index < 32 {
            (179, index)
        } else {
            if *extended >= 1 << 20 {
                return Err(EOVERFLOW);
            }
            let minor = *extended;
            *extended += 1;
            (259, minor)
        };
        self.nodes.try_reserve(1).map_err(|_| ENOMEM)?;
        let name = area.disk.name();
        let node = if index == 0 {
            fs.install_block(name.as_bytes(), major, minor)?
        } else {
            fs.install_block(format!("{name}p{index}").as_bytes(), major, minor)?
        };
        self.nodes.push((node, area));
        Ok(())
    }

    fn scan(
        &mut self,
        fs: &mut Vfs<'_>,
        whole: Area,
        total: u64,
        extended: &mut u32,
    ) -> Result<usize> {
        let mut parts = Vec::new();
        let mut capacity = 64;
        let written = loop {
            parts
                .try_reserve_exact(capacity - parts.len())
                .map_err(|_| ENOMEM)?;
            parts.resize(capacity, gpt::Partition::EMPTY);
            let io = self.io.as_deref_mut().ok_or(EIO)?;
            let Ok(info) = gpt::read(total, &mut parts, |lba, data| {
                io.read(whole.disk, lba, data)
            }) else {
                return Ok(0);
            }; // a whole disk need not contain GPT
            if !info.truncated() {
                break info.written;
            }
            capacity = info.count as usize;
            if capacity > 1 << 20 {
                return Err(EOVERFLOW);
            }
        };
        for p in &parts[..written] {
            let a = Area::new(whole.disk, total, p.first_lba, p.last_lba - p.first_lba + 1)?;
            self.install(fs, a, p.index, extended)?;
        }
        Ok(written)
    }

    pub fn get(&self, node: Node) -> Option<Area> {
        self.nodes
            .iter()
            .find_map(|&(n, a)| (n == node).then_some(a))
    }
    pub fn read(&mut self, node: Node, offset: u64, out: &mut [u8]) -> Result<usize> {
        let area = self.get(node).ok_or(ENXIO)?;
        area.read(self.io.as_deref_mut().ok_or(EIO)?, offset, out)
    }
    pub fn stop(&mut self) -> Result<()> {
        if let Some(io) = self.io.take() {
            io.stop()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        reads: Vec<(u64, usize)>,
        fail_at: u64,
    }
    impl Media for Fake {
        fn sectors(&self, _: Disk) -> u64 {
            u32::MAX as u64 + 1024
        }
        fn read(&mut self, d: Disk, lba: u64, out: &mut [u8]) -> Result<()> {
            assert!((512..=4096).contains(&out.len()) && out.len() % 512 == 0);
            assert!(lba + out.len() as u64 / 512 <= self.sectors(d));
            self.reads.push((lba, out.len()));
            if lba == self.fail_at {
                return Err(EIO);
            }
            for (i, b) in out.iter_mut().enumerate() {
                *b = (lba as usize * 17 + i / 512 * 17 + i % 512) as u8;
            }
            Ok(())
        }
        fn stop(&mut self) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn spans_and_short_reads_stop_at_partition_end() {
        let mut io = Fake {
            reads: Vec::new(),
            fail_at: u64::MAX,
        };
        let first = (1u64 << 32) + 16;
        let disk = Disk::Nvme;
        let area = Area::new(disk, io.sectors(disk), first, 10).unwrap();
        let mut data = [0x42; 5120];
        assert_eq!(area.read(&mut io, 511, &mut data), Ok(4609));
        assert_eq!(data[0], (first * 17 + 511) as u8);
        assert_eq!(data[4608], ((first + 9) * 17 + 511) as u8);
        assert!(data[4609..].iter().all(|&b| b == 0x42));
        assert_eq!(
            io.reads,
            [(first, 512), (first + 1, 4096), (first + 9, 512)]
        );
        assert_eq!(area.read(&mut io, 5120, &mut data), Ok(0));
        assert_eq!(area.read(&mut io, u64::MAX, &mut data), Ok(0));
        assert_eq!(io.reads.len(), 3);
        io.fail_at = first + 1;
        assert_eq!(area.read(&mut io, 511, &mut data), Ok(1));
        assert_eq!(area.read(&mut io, 512, &mut data), Err(EIO));
    }
    #[test]
    fn offsets_use_device_capacity_not_the_inode_size() {
        let a = Area::new(Disk::Mmc, 128, 40, 20).unwrap();
        assert_eq!(a.seek(5, -5, 1), Ok(0));
        assert_eq!(a.seek(0, -1, 2), Ok(10239));
        assert_eq!(a.seek(9, 10240, 0), Ok(10240));
        assert_eq!(a.seek(9, -1, 0), Err(EINVAL));
        assert_eq!(a.seek(0, 1, 2), Err(EINVAL));
        assert_eq!(a.seek(0, 10240, 3), Err(ENXIO));
        assert_eq!(a.seek(0, 5, 4), Ok(10240));
        assert!(Area::new(Disk::Mmc, 128, 40, 89).is_err());
        assert!(Area::new(Disk::Mmc, u64::MAX, 0, 1).is_err());
    }
}
