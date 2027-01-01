use super::*;
use crate::disk::BLOCK_SIZE;
use std::{boxed::Box, collections::BTreeMap, vec};

#[derive(Default)]
struct MediaLog {
    data: BTreeMap<u32, Block>,
    reads: usize,
    writes: usize,
    flushes: usize,
    partial: bool,
    failed: bool,
    timeout: Option<crate::virtio::BlockTimeout>,
    #[cfg(feature = "server-root")]
    read_runs: std::vec::Vec<(u32, usize)>,
    #[cfg(feature = "server-root")]
    fail_next_run: bool,
    #[cfg(feature = "server-root")]
    write_runs: std::vec::Vec<(u32, usize)>,
}

impl Media for MediaLog {
    fn ready(&mut self) -> Result<()> {
        if self.failed { Err(5) } else { Ok(()) }
    }

    fn readonly(&self) -> bool {
        false
    }

    fn timeout(&self) -> Option<crate::virtio::BlockTimeout> {
        self.timeout
    }

    fn stop(&mut self) -> Result<()> {
        self.failed = true;
        Ok(())
    }
}

impl Device for MediaLog {
    fn blocks(&self) -> u64 {
        1 << 16
    }
    fn read(&mut self, block: u32, out: &mut Block) -> Result<()> {
        self.ready()?;
        self.reads += 1;
        *out = self.data.get(&block).copied().unwrap_or([0; BLOCK_SIZE]);
        Ok(())
    }

    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<()> {
        self.ready()?;
        self.read_runs.push((first, dst.len()));
        if core::mem::take(&mut self.fail_next_run) {
            dst[0].fill(0xff);
            return Err(5);
        }
        for (offset, out) in dst.iter_mut().enumerate() {
            let block = first + offset as u32;
            *out = self.data.get(&block).copied().unwrap_or([0; BLOCK_SIZE]);
        }
        Ok(())
    }

    fn write(&mut self, block: u32, bytes: &Block) -> Result<()> {
        self.ready()?;
        self.writes += 1;
        if self.partial {
            self.data.entry(block).or_insert([0; BLOCK_SIZE])[0] = bytes[0];
            return Err(5);
        }
        self.data.insert(block, *bytes);
        Ok(())
    }

    #[cfg(feature = "server-root")]
    fn write_blocks(&mut self, first: u32, src: &[Block]) -> Result<()> {
        self.write_runs.push((first, src.len()));
        for (i, bytes) in src.iter().enumerate() {
            self.write(first + i as u32, bytes)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.flushes += 1;
        self.ready()
    }
}

fn storage() -> Box<Store> {
    vec![Set::EMPTY; SETS]
        .into_boxed_slice()
        .try_into()
        .ok()
        .unwrap()
}

#[test]
fn repeated_reads_hit_and_writes_and_barriers_always_reach_the_device() {
    let mut dev = MediaLog::default();
    let mut store = storage();
    let mut out = [0; BLOCK_SIZE];
    {
        let mut disk = Cached::new(&mut dev, &mut store);
        disk.read(0, &mut out).unwrap();
        disk.read(0, &mut out).unwrap();
        disk.write(0, &[7; BLOCK_SIZE]).unwrap();
        disk.read(0, &mut out).unwrap();
        assert!(out.iter().all(|&b| b == 7));
        disk.overwrite_data(0, &[4; BLOCK_SIZE]).unwrap();
        disk.flush().unwrap();
        disk.read(0, &mut out).unwrap();
        assert!(out.iter().all(|&b| b == 4));
        disk.stop().unwrap();
        assert_eq!(disk.read(0, &mut out), Err(5));
    }
    assert_eq!((dev.reads, dev.writes, dev.flushes), (1, 2, 1));
    assert_eq!(dev.data[&0], out);
}

#[test]
fn failed_transfer_drops_the_previous_copy_and_does_not_publish_the_new_one() {
    let mut dev = MediaLog {
        partial: true,
        ..MediaLog::default()
    };
    let mut store = storage();
    let mut out = [0; BLOCK_SIZE];
    let mut disk = Cached::new(&mut dev, &mut store);
    disk.read(5, &mut out).unwrap();
    assert_eq!(disk.write(5, &[1; BLOCK_SIZE]), Err(5));
    disk.read(5, &mut out).unwrap();
    assert_eq!(&out[..2], &[1, 0]);
    assert_eq!(dev.reads, 2);
}

#[test]
fn conflicting_indices_evict_and_rebinding_a_store_forgets_its_contents() {
    let mut dev = MediaLog::default();
    let mut store = storage();
    let mut out = [0; BLOCK_SIZE];
    let mut disk = Cached::new(&mut dev, &mut store);
    for i in 0..=WAYS {
        let block = (i * SETS) as u32;
        disk.write(block, &[(i + 1) as u8; BLOCK_SIZE]).unwrap();
        disk.read(block, &mut out).unwrap();
        assert_eq!(out[0], (i + 1) as u8);
    }
    disk.read(0, &mut out).unwrap();
    assert_eq!(out[0], 1);
    assert_eq!(dev.reads, WAYS + 2);
    let mut other = MediaLog::default();
    Cached::new(&mut other, &mut store)
        .read(0, &mut out)
        .unwrap();
    assert_eq!(out[0], 0);
}

#[cfg(feature = "server-root")]
#[test]
fn sequential_reads_batch_only_misses_and_keep_cached_writes_coherent() {
    let mut dev = MediaLog::default();
    let mut store = storage();
    let mut out = [[0; BLOCK_SIZE]; 16];
    let mut disk = Cached::new(&mut dev, &mut store);
    disk.read(8, &mut out[0]).unwrap();
    disk.write(8, &[0x42; BLOCK_SIZE]).unwrap();
    disk.read_blocks(3, &mut out).unwrap();
    assert_eq!(out[5], [0x42; BLOCK_SIZE]);
    assert_eq!(out[0], [0; BLOCK_SIZE]);
    assert_eq!(out[15], [0; BLOCK_SIZE]);
    disk.overwrite_data(18, &[0x92; BLOCK_SIZE]).unwrap();
    disk.read_blocks(3, &mut out).unwrap();
    assert_eq!(out[15], [0x92; BLOCK_SIZE]);
    assert_eq!(dev.reads, 1);
    assert_eq!(dev.read_runs, [(3, 5), (9, 10)]);
}

#[cfg(feature = "server-root")]
#[test]
fn failed_sequential_reads_never_publish_partial_data() {
    let mut dev = MediaLog {
        fail_next_run: true,
        ..MediaLog::default()
    };
    let mut store = storage();
    let mut out = [[0; BLOCK_SIZE]; 2];
    let mut disk = Cached::new(&mut dev, &mut store);
    assert_eq!(disk.read_blocks(3, &mut out), Err(5));
    assert_eq!(out[0], [0xff; BLOCK_SIZE]);
    disk.read_blocks(3, &mut out).unwrap();
    assert_eq!(out, [[0; BLOCK_SIZE]; 2]);
    disk.read(3, &mut out[0]).unwrap();
    assert_eq!(dev.reads, 0);
    assert_eq!(dev.read_runs, [(3, 2), (3, 2)]);
}

#[cfg(feature = "server-root")]
#[test]
fn sequential_writes_update_hits_and_invalidate_after_partial_media_failure() {
    for partial in [false, true] {
        let mut dev = MediaLog {
            partial,
            ..MediaLog::default()
        };
        let mut store = storage();
        let mut out = [0; BLOCK_SIZE];
        let mut disk = Cached::new(&mut dev, &mut store);
        for block in 8..11 {
            disk.read(block, &mut out).unwrap();
        }
        let data = [[1; BLOCK_SIZE], [2; BLOCK_SIZE], [3; BLOCK_SIZE]];
        assert_eq!(disk.write_blocks((1 << 16) - 2, &data), Err(22));
        let result = disk.write_blocks(8, &data);
        if partial {
            assert_eq!(result, Err(5));
            disk.read(8, &mut out).unwrap();
            assert_eq!(&out[..2], &[1, 0]);
            disk.read(10, &mut out).unwrap();
            assert_eq!(out, [0; BLOCK_SIZE]);
            assert_eq!(dev.reads, 5);
        } else {
            result.unwrap();
            for (i, expected) in data.iter().enumerate() {
                disk.read(8 + i as u32, &mut out).unwrap();
                assert_eq!(&out, expected);
            }
            assert_eq!(dev.reads, 3);
        }
        assert_eq!(dev.write_runs, [(8, 3)]);
        assert_eq!(dev.flushes, 0);
    }
}

#[test]
fn stopping_a_cached_disk_preserves_the_first_timeout_and_refuses_success() {
    let expired = crate::virtio::BlockTimeout {
        operation: "write",
        sector: 72,
        bytes: 4096,
        elapsed_ns: 2_000_000_011,
        allowance_ns: 2_000_000_000,
    };
    for timeout in [None, Some(expired)] {
        let mut dev = MediaLog {
            timeout,
            ..Default::default()
        };
        let mut store = storage();
        let mut cached = Cached::new(&mut dev, &mut store);
        let mut disk = crate::disk::Disk {
            media: &mut cached,
            staging: &mut [],
        };
        assert_eq!(
            disk.stop(&crate::Uart),
            if timeout.is_some() { Err(110) } else { Ok(()) }
        );
        assert_eq!(disk.media.timeout(), timeout);
        assert!(dev.failed);
    }
}
