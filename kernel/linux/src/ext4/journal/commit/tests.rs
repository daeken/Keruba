use super::*;
use crate::ext4::TEST_BLOCKS;
use crate::ext4::set_bit;
use std::{vec, vec::Vec};

const SINGLE_REDO_OPERATIONS: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Io {
    Read(u32),
    Write(u32, u32),
    Flush,
}

struct Trace<'a> {
    device: &'a mut dyn Device,
    header: u32,
    fail_at: usize,
    attempts: Vec<Io>,
    #[cfg(feature = "server-root")]
    runs: Vec<(u32, usize)>,
}

impl Trace<'_> {
    fn attempt(&mut self, event: Io) -> Result<(), i32> {
        self.attempts.push(event);
        if self.attempts.len() - 1 == self.fail_at {
            Err(EIO)
        } else {
            Ok(())
        }
    }
}

impl Device for Trace<'_> {
    fn blocks(&self) -> u64 {
        self.device.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        self.attempt(Io::Read(block))?;
        self.device.read(block, dst)
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        let field = if block == self.header { 28 } else { 4 };
        self.attempt(Io::Write(block, be(src, field)))?;
        self.device.write(block, src)
    }

    #[cfg(feature = "server-root")]
    fn write_blocks(&mut self, first: u32, src: &[Block]) -> Result<(), i32> {
        self.runs.push((first, src.len()));
        for (i, bytes) in src.iter().enumerate() {
            self.write(first + i as u32, bytes)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), i32> {
        self.attempt(Io::Flush)?;
        self.device.flush()
    }
}

fn single_redo_trace(log: &Journal, home: u32, payload: u32) -> [Io; SINGLE_REDO_OPERATIONS] {
    let header = log.block(0).unwrap();
    let commit = log.block(3).unwrap();
    [
        Io::Write(log.block(2).unwrap(), payload),
        Io::Write(log.block(1).unwrap(), DESCRIPTOR),
        Io::Write(commit, 0),
        Io::Write(log.block(4).unwrap(), 0),
        Io::Flush,
        Io::Read(header),
        Io::Write(header, 1),
        Io::Flush,
        Io::Write(commit, COMMIT),
        Io::Flush,
        Io::Write(home, payload),
        Io::Flush,
        Io::Read(header),
        Io::Write(header, 0),
        Io::Flush,
    ]
}

#[test]
fn publication_stops_at_each_failed_device_operation() {
    let home = TEST_BLOCKS - 1;
    let payload = [0x57; BLOCK_SIZE];
    for fail_at in 0..=SINGLE_REDO_OPERATIONS {
        let (mut disk, sb) = super::super::capacity_tests::fixture(1024);
        let mut log = Journal::load(&mut disk, &sb, TEST_BLOCKS).unwrap();
        let expected = single_redo_trace(&log, home, be(&payload, 4));
        let mut trace = Trace {
            device: &mut disk,
            header: log.block(0).unwrap(),
            fail_at,
            attempts: Vec::new(),
            #[cfg(feature = "server-root")]
            runs: Vec::new(),
        };
        let result = log.publish(
            &mut trace,
            &[home],
            &[payload],
            &crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
            0,
        );
        if fail_at < expected.len() {
            assert_eq!(result, Err(PublishError::Failed(EIO)));
            assert_eq!(trace.attempts, expected[..=fail_at]);
        } else {
            assert_eq!(result, Ok(()));
            assert_eq!(trace.attempts, expected);
            assert!(log.empty());
        }
    }
}

#[test]
fn ordered_data_precedes_the_log_barriers_and_redo_home_write() {
    let (mut disk, sb) = super::super::capacity_tests::fixture(1024);
    let mut log = Journal::load(&mut disk, &sb, TEST_BLOCKS).unwrap();
    let keys: Vec<_> = (TEST_BLOCKS - 1020..TEST_BLOCKS).collect();
    assert!(plan::layout(log.len, keys.len()).is_none());
    let (home, ordered_keys) = keys.split_last().unwrap();
    let payload = [0x57; BLOCK_SIZE];
    let data = vec![payload; keys.len()];
    let mut ordered: AllocationMap = crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap();
    for &key in ordered_keys {
        set_bit(&mut ordered, key, true);
    }

    let payload_word = be(&payload, 4);
    let expected = single_redo_trace(&log, *home, payload_word);
    let mut trace = Trace {
        device: &mut disk,
        header: log.block(0).unwrap(),
        fail_at: usize::MAX,
        attempts: Vec::new(),
        #[cfg(feature = "server-root")]
        runs: Vec::new(),
    };
    log.publish(&mut trace, &keys, &data, &ordered, 0).unwrap();
    #[cfg(feature = "server-root")]
    assert_eq!(trace.runs, [(keys[0], ordered_keys.len())]);
    let (early, redo) = trace.attempts.split_at(ordered_keys.len());
    for (&event, &key) in early.iter().zip(ordered_keys) {
        assert_eq!(event, Io::Write(key, payload_word));
    }
    assert_eq!(redo, expected);
}

#[cfg(feature = "server-root")]
#[test]
fn journal_runs_split_at_escapes_and_home_gaps_and_stop_on_error() {
    let first = TEST_BLOCKS - 30;
    let keys = [0, 1, 2, 5, 6, 7].map(|offset| first + offset);
    let mut data = vec![[0; BLOCK_SIZE]; keys.len()];
    for (i, bytes) in data.iter_mut().enumerate() {
        bytes.fill(i as u8 + 1);
    }
    set(&mut data[2], 0, MAGIC);
    let mut expected = Vec::new();
    for fail_at in [usize::MAX, 1, 4, 17] {
        let (mut disk, sb) = super::super::capacity_tests::fixture(1024);
        let mut log = Journal::load(&mut disk, &sb, TEST_BLOCKS).unwrap();
        let mut trace = Trace {
            device: &mut disk,
            header: log.block(0).unwrap(),
            fail_at,
            attempts: Vec::new(),
            runs: Vec::new(),
        };
        let result = log.publish(
            &mut trace,
            &keys,
            &data,
            &crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
            0,
        );
        if fail_at != usize::MAX {
            assert_eq!(result, Err(PublishError::Failed(EIO)));
            assert_eq!(trace.attempts, expected[..=fail_at]);
            continue;
        }
        result.unwrap();
        assert_eq!(
            trace.runs,
            [
                (log.block(2).unwrap(), 2),
                (log.block(5).unwrap(), 3),
                (first, 3),
                (first + 5, 3),
            ]
        );
        expected = trace.attempts;
        let mut block = [0; BLOCK_SIZE];
        for (i, (&home, bytes)) in keys.iter().zip(&data).enumerate() {
            disk.read(home, &mut block).unwrap();
            assert_eq!(&block, bytes);
            disk.read(log.block(2 + i as u32).unwrap(), &mut block)
                .unwrap();
            let mut stored = *bytes;
            if i == 2 {
                set(&mut stored, 0, 0);
            }
            assert_eq!(block, stored);
        }
    }
}
