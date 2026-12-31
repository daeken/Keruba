use super::super::{
    Metadata, State, Volume,
    tests::{Disk, image},
};
use super::*;
use std::{vec, vec::Vec};

/// The RAM image stands in for the staged view. Record the distinction
/// between plain writes and same-home regular data overwrites.
struct Trace {
    disk: Disk,
    reads: Vec<(u32, usize)>,
    writes: Vec<(u32, bool)>,
    fail_read: Option<u32>,
}

impl Device for Trace {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        self.read_blocks(block, core::slice::from_mut(dst))
    }

    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<(), i32> {
        self.reads.push((first, dst.len()));
        if self
            .fail_read
            .is_some_and(|block| (first..first + dst.len() as u32).contains(&block))
        {
            return Err(EIO);
        }
        self.disk.read_blocks(first, dst)
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.writes.push((block, false));
        self.disk.write(block, src)
    }

    fn overwrite_data(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.writes.push((block, true));
        self.disk.write(block, src)
    }

    fn flush(&mut self) -> Result<(), i32> {
        self.disk.flush()
    }
}

struct Fixture {
    volume: Volume,
    disk: Disk,
    ino: u32,
    first: u32,
    next: Vec<u8>,
    sparse: bool,
}

impl Fixture {
    fn new(sparse: bool) -> Self {
        let mut disk = image(256);
        let mut volume = Volume::open(&mut disk).unwrap();
        volume.begin(&mut disk).unwrap();
        let initial = vec![0x41; 18 * BLOCK_SIZE];
        let meta = Metadata {
            mode: S_IFREG | 0o600,
            links: 1,
            size: initial.len() as u64,
            ..Metadata::default()
        };
        let ino = volume.create(&mut disk, meta, &initial).unwrap();
        let inode = volume.inode(&mut disk, ino).unwrap();
        let map = volume.map(&mut disk, ino, &inode, meta).unwrap();
        let first = map.physical(0).unwrap().0;
        assert_eq!(map.initialized_run(0, 40), Some((first, 18)));

        let mut next = vec![0x55; 36 * BLOCK_SIZE + 7];
        next[..initial.len()].copy_from_slice(&initial);
        next[0] = 0x42;
        next[16 * BLOCK_SIZE] = 0x43;
        next[20 * BLOCK_SIZE..21 * BLOCK_SIZE].fill(0);
        if sparse {
            // Force the extension off the old physical run. The later
            // hole interrupts a logical run with adjacent physical homes.
            volume
                .create(
                    &mut disk,
                    Metadata {
                        size: BLOCK_SIZE as u64,
                        ..meta
                    },
                    &[0xcc; BLOCK_SIZE],
                )
                .unwrap();
            next[35 * BLOCK_SIZE..36 * BLOCK_SIZE].fill(0);
        }
        // The new final block already has the proposed seven payload
        // bytes. Its stale tail still requires a full block write.
        let last = disk.block(first + 36);
        last.fill(0xff);
        last[..7].fill(0x55);
        Self {
            volume,
            disk,
            ino,
            first,
            next,
            sparse,
        }
    }

    fn install(&self, staged: bool, fail_read: Option<u32>) -> (Result<(), i32>, State, Trace) {
        let mut volume = self.volume.clone();
        volume.staged = staged;
        let mut trace = Trace {
            disk: Disk::new(self.disk.bytes.clone()),
            reads: Vec::new(),
            writes: Vec::new(),
            fail_read,
        };
        let inode = volume.inode(&mut trace, self.ino).unwrap();
        let mut meta = inode.metadata().unwrap();
        let old = volume.map(&mut trace, self.ino, &inode, meta).unwrap();
        meta.size = self.next.len() as u64;
        trace.reads.clear();
        let result = volume.install(
            &mut trace,
            self.ino,
            inode,
            Payload {
                meta,
                bytes: &self.next,
            },
            &old,
            |logical, _| !self.sparse || logical != 35,
        );
        (result, volume.state, trace)
    }

    fn data_reads(&self, trace: &Trace) -> Vec<(u32, usize)> {
        trace
            .reads
            .iter()
            .copied()
            .filter(|(block, _)| (self.first..=self.first + 36).contains(block))
            .collect()
    }
}

fn compare(sparse: bool) {
    let fixture = Fixture::new(sparse);
    let first = fixture.first;
    let (scalar_result, _, scalar) = fixture.install(false, None);
    let (batched_result, _, mut batched) = fixture.install(true, None);
    assert_eq!(scalar_result, Ok(()));
    assert_eq!(batched_result, Ok(()));
    assert_eq!(scalar.writes, batched.writes);
    assert!(scalar.disk.bytes == batched.disk.bytes);
    assert_eq!(scalar.disk.flushes, 0);
    assert_eq!(batched.disk.flushes, 0);

    let scalar_reads = fixture.data_reads(&scalar);
    assert!(scalar_reads.iter().all(|(_, count)| *count == 1));
    assert_eq!(scalar_reads.len(), if sparse { 36 } else { 37 });
    let reads = fixture.data_reads(&batched);
    if sparse {
        assert_eq!(
            reads,
            [
                (first, 16),
                (first + 16, 2),
                (first + 19, 16),
                (first + 35, 1),
                (first + 36, 1)
            ]
        );
        assert_eq!(batched.disk.block(first + 18), &[0xcc; BLOCK_SIZE]);
    } else {
        assert_eq!(reads, [(first, 16), (first + 16, 16), (first + 32, 5)]);
    }
    assert_eq!(&batched.writes[..2], &[(first, true), (first + 16, true)]);
    let unchanged_new = first + if sparse { 21 } else { 20 };
    for block in [first + 1, unchanged_new] {
        assert!(batched.writes.iter().all(|&(written, _)| written != block));
    }
    assert!(batched.writes.contains(&(first + 36, false)));
    let last = batched.disk.block(first + 36);
    assert_eq!(&last[..7], &[0x55; 7]);
    assert!(last[7..].iter().all(|&byte| byte == 0));
}

#[test]
fn contiguous_replacement_batches_reads_and_matches_scalar_staging() {
    compare(false);
}

#[test]
fn sparse_replacement_splits_at_physical_gaps_and_logical_holes() {
    compare(true);
}

#[test]
fn read_fault_at_either_edge_of_a_group_stops_before_installation() {
    let fixture = Fixture::new(false);
    let first = fixture.first;
    for failed in [first + 16, first + 31] {
        let (result, state, batch) = fixture.install(true, Some(failed));
        assert_eq!(result, Err(EIO));
        assert_eq!(state, State::Failed);
        assert_eq!(fixture.data_reads(&batch), [(first, 16), (first + 16, 16)]);
        assert_eq!(batch.writes, [(first, true)]);
        assert_eq!(batch.disk.flushes, 0);
    }
    let (result, state, scalar) = fixture.install(false, Some(first + 16));
    assert_eq!(result, Err(EIO));
    assert_eq!(state, State::Failed);
    assert_eq!(scalar.writes, [(first, true)]);
    assert_eq!(scalar.disk.flushes, 0);
}
