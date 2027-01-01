//! Bind the ext4 root to one offline, fully allocated NVMe file.
//!
//! Linux creates and syncs the file, then relinquishes the controller. Its
//! containing filesystem must stay offline for the whole Keruba boot. The
//! placement argument alone never authorizes I/O to an arbitrary interval.
//! Both guards must describe the same complete extent inside GPT partition 1.
//! Neither guard is part of the filesystem's logical block address space.

use crate::{disk, transport};
use keruba_linux::{
    ext4::{BLOCK_SIZE, Block, Device},
    vfs::Result,
    xavier::gpt,
};
use transport::Disk::Nvme;

const EIO: i32 = 5;
const EINVAL: i32 = 22;
const EROFS: i32 = 30;
const SECTORS: u64 = (BLOCK_SIZE / gpt::SECTOR_BYTES) as u64;
const PREFIX: &[u8] = b"keruba.nvme=";
const MAGIC: &[u8; 16] = b"KerubaNVMeRoot01";

/// Implemented only by the owner of the Xavier controller pair. The
/// read-only block node interface has no write method, even in this build.
pub(crate) trait Controller: transport::Media {
    fn write_nvme(&mut self, lba: u64, page: &Block) -> Result<()>;
    fn flush_nvme(&mut self) -> Result<()>;
    fn report(&self, reads: u64, writes: u64, flushes: u64, result: Result<()>);
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    head: u64,
    blocks: u32,
    token: [u8; 16],
}

fn decimal(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text[0] == b'0' {
        return None;
    }
    text.iter().try_fold(0u64, |n, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        n.checked_mul(10)?.checked_add((b - b'0').into())
    })
}

fn digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

impl Request {
    fn parse(cmdline: &[u8]) -> Option<Self> {
        let mut args = cmdline
            .split(u8::is_ascii_whitespace)
            .filter_map(|s| s.strip_prefix(PREFIX));
        let mut fields = args.next()?.split(|b| *b == b':');
        let head = decimal(fields.next()?)?;
        let blocks = u32::try_from(decimal(fields.next()?)?).ok()?;
        let hex = fields.next()?;
        if args.next().is_some() || fields.next().is_some() || hex.len() != 32 {
            return None;
        }
        let mut token = [0; 16];
        for (dst, pair) in token.iter_mut().zip(hex.chunks_exact(2)) {
            *dst = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Some(Self {
            head,
            blocks,
            token,
        })
    }

    fn check(&self, io: &mut impl Controller) -> Result<Window> {
        let total = io.sectors(Nvme);
        let mut entries = [gpt::Partition::EMPTY];
        let table =
            gpt::read(total, &mut entries, |lba, buf| io.read(Nvme, lba, buf)).map_err(|_| EIO)?;
        let [part] = entries;
        // A backup fallback is useful for recovery reads. A writable
        // boot requires the primary table and exactly the staged layout.
        if table.source != gpt::Source::Primary
            || table.count != 1
            || part.index != 1
            || part.attributes & (1 << 60) != 0
        {
            return Err(EINVAL);
        }
        let window = Window::within(self.head, self.blocks, part.first_lba, part.last_lba, total)
            .ok_or(EINVAL)?;
        let mut page = [0; BLOCK_SIZE];
        io.read(Nvme, window.data, &mut page)?;
        let sb = &page[1024..2048];
        if sb[56..58] != [0x53, 0xef]
            || sb[24..28] != 2u32.to_le_bytes()
            || sb[4..8] != self.blocks.to_le_bytes()
            || sb[0x150..0x154] != [0; 4]
        {
            return Err(EINVAL);
        }
        let mut expected = [0; 96];
        expected[..16].copy_from_slice(MAGIC);
        expected[16..32].copy_from_slice(&self.token);
        expected[80..].copy_from_slice(&sb[104..120]);
        let count = part.last_lba - part.first_lba + 1;
        for (index, lba) in [self.head, window.tail()].into_iter().enumerate() {
            let words = [
                total,
                part.first_lba,
                count,
                self.head,
                self.blocks.into(),
                index as u64,
            ];
            for (bytes, word) in expected[32..80].chunks_exact_mut(8).zip(words) {
                bytes.copy_from_slice(&word.to_le_bytes());
            }
            io.read(Nvme, lba, &mut page)?;
            if page[..96] != expected || page[96..].iter().any(|&b| b != 0) {
                return Err(EINVAL);
            }
        }
        Ok(window)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Window {
    data: u64,
    blocks: u32,
}

impl Window {
    fn within(head: u64, blocks: u32, first: u64, last: u64, total: u64) -> Option<Self> {
        // Include the complete head and tail pages in the capacity test.
        if blocks == 0
            || first == 0
            || head <= first
            || !head.is_multiple_of(SECTORS)
            || last >= total
            || head.checked_add((u64::from(blocks) + 2) * SECTORS)? > last + 1
        {
            return None;
        }
        Some(Self {
            data: head + SECTORS,
            blocks,
        })
    }

    fn tail(&self) -> u64 {
        self.data + u64::from(self.blocks) * SECTORS
    }

    fn lba(&self, block: u32) -> Result<u64> {
        if block >= self.blocks {
            return Err(EIO);
        }
        Ok(self.data + u64::from(block) * SECTORS)
    }
}

pub(crate) struct Volume<C> {
    io: C,
    window: Window,
    readonly: bool,
    stopped: bool,
    failed: bool,
    reads: u64,
    writes: u64,
    flushes: u64,
}

impl<C: Controller> Volume<C> {
    pub(crate) fn open(mut io: C, cmdline: &[u8], readonly: bool) -> Result<Self> {
        let result = Request::parse(cmdline)
            .ok_or(EINVAL)
            .and_then(|r| r.check(&mut io));
        let window = match result {
            Ok(window) => window,
            Err(e) => {
                io.stop()?;
                return Err(e);
            }
        };
        Ok(Self {
            io,
            window,
            readonly,
            stopped: false,
            failed: false,
            reads: 0,
            writes: 0,
            flushes: 0,
        })
    }

    fn ready(&self) -> Result<()> {
        if self.stopped || self.failed {
            Err(EIO)
        } else {
            Ok(())
        }
    }
}

impl<C: Controller> Device for Volume<C> {
    fn blocks(&self) -> u64 {
        self.window.blocks.into()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<()> {
        self.ready()?;
        self.io
            .read(Nvme, self.window.lba(block)?, dst)
            .inspect_err(|_| self.failed = true)?;
        self.reads += 1;
        Ok(())
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<()> {
        self.ready()?;
        if self.readonly {
            return Err(EROFS);
        }
        self.io
            .write_nvme(self.window.lba(block)?, src)
            .inspect_err(|_| self.failed = true)?;
        self.writes += 1;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.ready()?;
        if !self.readonly {
            self.io.flush_nvme().inspect_err(|_| self.failed = true)?;
            self.flushes += 1;
        }
        Ok(())
    }
}

impl<C: Controller> disk::Media for Volume<C> {
    fn readonly(&self) -> bool {
        self.readonly
    }

    fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Err(EIO);
        }
        // Always relinquish PCI bus mastering, including on flush failure.
        let result = self.flush().and(self.io.stop());
        self.stopped = true;
        self.io
            .report(self.reads, self.writes, self.flushes, result);
        result
    }

    fn timeout(&self) -> Option<crate::virtio::BlockTimeout> {
        None
    }
}

#[cfg(test)]
#[path = "root_tests.rs"]
mod tests;
