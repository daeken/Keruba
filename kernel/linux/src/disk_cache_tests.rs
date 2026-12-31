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
}

impl Media for MediaLog {
    fn ready(&mut self) -> Result<()> {
        if self.failed { Err(5) } else { Ok(()) }
    }

    fn readonly(&self) -> bool {
        false
    }

    fn stop(&mut self) {
        self.failed = true;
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
        disk.stop();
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
