use super::*;
use crate::disk::Media;
use std::{cell::Cell, rc::Rc};

const CMD: &[u8] = b"rw keruba.nvme=64:4:000102030405060708090a0b0c0d0e0f\n";

const MMC: &[u8] = b"rw keruba.emmc=64:4:000102030405060708090a0b0c0d0e0f\n";

struct Fake {
    disk: Disk,
    writable: bool,
    fail_write: bool,
    bytes: Vec<u8>,
    stopped: Rc<Cell<bool>>,
    fail_flush: bool,
    writes: Vec<u64>,
    flushes: usize,
}

fn sample() -> Fake {
    let mut bytes = vec![0; 256 * 512];
    let entry = &mut bytes[1024..1536];
    entry[0] = 7;
    entry[16] = 4;
    entry[32..40].copy_from_slice(&32u64.to_le_bytes());
    entry[40..48].copy_from_slice(&223u64.to_le_bytes());
    let crc = gpt::crc32(entry);
    let header = &mut bytes[512..1024];
    header[..8].copy_from_slice(b"EFI PART");
    for (at, v) in [(8, 0x10000u32), (12, 92), (80, 4), (84, 128), (88, crc)] {
        header[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (at, v) in [(24, 1u64), (32, 255), (40, 6), (48, 250), (56, 30), (72, 2)] {
        header[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    let crc = gpt::crc32(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    let sb = &mut bytes[72 * 512 + 1024..][..1024];
    sb[4] = 4;
    sb[24] = 2;
    sb[56..58].copy_from_slice(&[0x53, 0xef]);
    sb[104..120].fill(0xc7);
    for (index, lba) in [(0, 64), (1, 104)] {
        let page = &mut bytes[lba * 512..][..BLOCK_SIZE];
        page[..16].copy_from_slice(b"KerubaNVMeRoot01");
        page[16..32].copy_from_slice(&core::array::from_fn::<_, 16, _>(|i| i as u8));
        for (dst, value) in page[32..80]
            .chunks_mut(8)
            .zip([256u64, 32, 192, 64, 4, index])
        {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        page[80..96].fill(0xc7);
    }
    Fake {
        disk: Nvme,
        writable: true,
        fail_write: false,
        bytes,
        stopped: Rc::new(Cell::new(false)),
        fail_flush: false,
        writes: vec![],
        flushes: 0,
    }
}

impl transport::Media for Fake {
    fn sectors(&self, disk: transport::Disk) -> u64 {
        assert_eq!(disk, self.disk);
        (self.bytes.len() / 512) as u64
    }
    fn read(&mut self, disk: transport::Disk, lba: u64, out: &mut [u8]) -> Result<()> {
        assert!(!self.stopped.get());
        assert_eq!(disk, self.disk);
        out.copy_from_slice(&self.bytes[lba as usize * 512..][..out.len()]);
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        assert!(!self.stopped.replace(true));
        Ok(())
    }
}
impl Controller for Fake {
    fn writable(&self, disk: Disk) -> bool {
        assert_eq!(disk, self.disk);
        self.writable
    }
    fn write_page(&mut self, disk: Disk, lba: u64, page: &Block) -> Result<()> {
        assert!(self.writable(disk));
        if self.fail_write {
            return Err(EIO);
        }
        assert!(!self.stopped.get());
        self.writes.push(lba);
        self.bytes[lba as usize * 512..][..BLOCK_SIZE].copy_from_slice(page);
        Ok(())
    }
    fn flush_disk(&mut self, disk: Disk) -> Result<()> {
        assert!(self.writable(disk));
        assert!(!self.stopped.get());
        self.flushes += 1;
        if self.fail_flush { Err(EIO) } else { Ok(()) }
    }
    fn report(&self, disk: Disk, _: u64, writes: u64, _: u64, _: Result<()>) {
        assert_eq!(disk, self.disk);
        assert!(self.stopped.get());
        assert_eq!(writes, self.writes.len() as u64);
    }
}

fn recompute_gpt(io: &mut Fake) {
    let crc = gpt::crc32(&io.bytes[1024..1536]);
    let header = &mut io.bytes[512..1024];
    header[88..92].copy_from_slice(&crc.to_le_bytes());
    header[16..20].fill(0);
    let crc = gpt::crc32(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

fn emmc() -> Fake {
    let mut io = sample();
    io.disk = Mmc;
    let entries = &mut io.bytes[1024..1536];
    entries[56..62].copy_from_slice(b"A\0P\0P\0");
    // A firmware partition outside APP, after it in the table but before it on disk.
    let other = &mut entries[128..];
    other[0] = 8;
    other[16] = 5;
    other[32..40].copy_from_slice(&8u64.to_le_bytes());
    other[40..48].copy_from_slice(&31u64.to_le_bytes());
    recompute_gpt(&mut io);
    for lba in [64, 104] {
        io.bytes[lba * 512..][..16].copy_from_slice(b"KerubaEMMCRoot01");
    }
    io
}

#[test]
fn writes_only_inner_pages_and_flushes_before_stop() {
    for (io, cmd) in [(sample(), CMD), (emmc(), MMC)] {
        write_and_flush(io, cmd);
    }
}

fn write_and_flush(io: Fake, cmd: &[u8]) {
    let original = io.bytes.clone();
    let mut dev = Volume::open(io, Request::parse(cmd).unwrap(), false).unwrap();
    assert_eq!(dev.blocks(), 4);
    let mut dst = [0; BLOCK_SIZE];
    for block in [0, 3] {
        let page = [0x41 + block as u8; BLOCK_SIZE];
        dev.write(block, &page).unwrap();
        dev.read(block, &mut dst).unwrap();
        assert_eq!(dst, page);
    }
    for block in [4, u32::MAX] {
        assert_eq!(dev.write(block, &dst), Err(EIO));
        assert_eq!(dev.read(block, &mut dst), Err(EIO));
    }
    assert_eq!(dev.io.writes, [72, 96]);
    assert_eq!(dev.io.bytes[..72 * 512], original[..72 * 512]);
    assert_eq!(dev.io.bytes[104 * 512..], original[104 * 512..]);
    dev.flush().unwrap();
    dev.stop().unwrap();
    assert_eq!(dev.io.flushes, 2);
    assert_eq!(dev.write(2, &dst), Err(EIO));
    assert_eq!(dev.flush(), Err(EIO));
}

#[test]
fn validates_both_guards_gpt_and_inner_geometry_before_use() {
    for pos in [
        512 + 16,
        1024 + 40,
        72 * 512 + 1024 + 4,
        72 * 512 + 1024 + 56,
        72 * 512 + 1024 + 104,
    ]
    .into_iter()
    .chain([64, 104].into_iter().flat_map(|s| {
        [0, 16, 32, 40, 48, 56, 64, 72, 80, 96, 4095]
            .into_iter()
            .map(move |o| s * 512 + o)
    })) {
        let mut io = sample();
        io.bytes[pos] ^= 0x02;
        let stopped = io.stopped.clone();
        assert!(
            Volume::open(io, Request::parse(CMD).unwrap(), false).is_err(),
            "byte {pos}"
        );
        assert!(stopped.get());
    }
}

#[test]
fn rejects_ambiguous_placement_overflow_and_escaped_tail() {
    for (first, second) in [(CMD, CMD), (MMC, MMC), (CMD, MMC), (MMC, CMD)] {
        assert!(Request::parse(&[first, second].concat()).is_none());
    }
    for field in [
        "",
        "0:4",
        "64:0",
        "00:4",
        "64:-1",
        "64:4294967296",
        "18446744073709551616:2",
        "64:4:5",
    ] {
        let s = format!("keruba.nvme={field}:000102030405060708090a0b0c0d0e0f");
        assert!(Request::parse(s.as_bytes()).is_none());
    }
    assert!(Window::within(64, 4, 32, 111, 256).is_some());
    assert!(Window::within(64, 4, 32, 110, 256).is_none());
    assert!(Window::within(64, 4, 64, 223, 256).is_none());
    assert!(Window::within(64, 4, 32, 256, 256).is_none());
    assert!(Window::within(65, 4, 32, 223, 256).is_none());
    assert!(Window::within(u64::MAX - 7, 1, 32, u64::MAX - 1, u64::MAX).is_none());
}

#[test]
fn full_block_requests_at_the_largest_aligned_end_are_exact() {
    let end = u64::MAX - 7;
    let blocks = u32::MAX;
    let head = end - (u64::from(blocks) + 2) * 8;
    let window = Window::within(head, blocks, 1, end - 1, end).unwrap();
    assert_eq!(window.lba(0), Ok(head + 8));
    assert_eq!(window.tail(), end - 8);
    assert_eq!(window.lba(blocks - 1), Ok(end - 16));
    assert_eq!(window.lba(blocks), Err(EIO));
    assert!(Window::within(head, blocks, 1, end - 2, end).is_none());
}

#[test]
fn readonly_boot_issues_no_write_or_flush_and_flush_failure_still_stops() {
    let mut ro = Volume::open(sample(), Request::parse(CMD).unwrap(), true).unwrap();
    assert_eq!(ro.write(0, &[0; BLOCK_SIZE]), Err(EROFS));
    ro.stop().unwrap();
    assert_eq!(ro.io.flushes, 0);
    assert!(ro.io.writes.is_empty());
    let mut rw = Volume::open(sample(), Request::parse(CMD).unwrap(), false).unwrap();
    rw.io.fail_flush = true;
    assert_eq!(rw.flush(), Err(EIO));
    assert_eq!(rw.write(0, &[0; BLOCK_SIZE]), Err(EIO));
    assert_eq!(rw.stop(), Err(EIO));
    assert!(rw.io.stopped.get());
}

#[test]
fn emmc_requires_app_and_matching_media_specific_guards() {
    let refuses = |io: Fake| {
        let stopped = io.stopped.clone();
        assert!(matches!(
            Volume::open(io, Request::parse(MMC).unwrap(), false),
            Err(EINVAL)
        ));
        assert!(stopped.get());
    };
    let mut renamed = emmc();
    renamed.bytes[1024 + 56] = b'B';
    recompute_gpt(&mut renamed);
    refuses(renamed);

    let mut read_only = emmc();
    read_only.bytes[1024 + 48..][..8].copy_from_slice(&(1u64 << 60).to_le_bytes());
    recompute_gpt(&mut read_only);
    refuses(read_only);
    for lba in [64, 104] {
        let mut io = emmc();
        io.bytes[lba * 512..][..16].copy_from_slice(b"KerubaNVMeRoot01");
        refuses(io);
    }
    let mut io = sample();
    io.bytes[64 * 512..][..16].copy_from_slice(b"KerubaEMMCRoot01");
    assert!(matches!(
        Volume::open(io, Request::parse(CMD).unwrap(), false),
        Err(EINVAL)
    ));
}

#[test]
fn no_writes_without_card_identification_and_none_after_a_failed_sector() {
    let request = || Request::parse(MMC).unwrap();
    let mut io = emmc();
    io.writable = false;
    let stopped = io.stopped.clone();
    assert!(matches!(Volume::open(io, request(), false), Err(EROFS)));
    assert!(stopped.get());
    let mut ro = emmc();
    ro.writable = false;
    let mut ro = Volume::open(ro, request(), true).unwrap();
    ro.read(0, &mut [0; BLOCK_SIZE]).unwrap();
    assert_eq!(ro.write(1, &[0; BLOCK_SIZE]), Err(EROFS));
    ro.stop().unwrap();
    let mut rw = Volume::open(emmc(), request(), false).unwrap();
    rw.io.fail_write = true;
    assert_eq!(rw.write(0, &[1; BLOCK_SIZE]), Err(EIO));
    rw.io.fail_write = false;
    assert_eq!(rw.write(1, &[1; BLOCK_SIZE]), Err(EIO));
    assert_eq!(rw.read(0, &mut [0; BLOCK_SIZE]), Err(EIO));
    assert_eq!(rw.flush(), Err(EIO));
    assert_eq!(rw.stop(), Err(EIO));
    assert!(rw.io.stopped.get());
    assert!(rw.io.writes.is_empty());
}
