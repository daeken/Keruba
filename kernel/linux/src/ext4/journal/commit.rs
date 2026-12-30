//! Synchronous redo. One transaction is durable and checkpointed before the
//! next one can begin. There can never be a need to revoke an earlier tag.

use super::*;
use crate::ext4::{AllocationMap, Block, MAX_BLOCKS, PublishError, bit_set};

const _: () = assert!(plan::TAGS == (BLOCK_SIZE - HEADER - UUID_SIZE - 4) / TAG_SIZE);
const _: () = assert!(MAX_LOG_BLOCKS <= u16::MAX as u32 + 1);

fn record(kind: u32, sequence: u32) -> Block {
    let mut data = [0; BLOCK_SIZE];
    set(&mut data, 0, MAGIC);
    set(&mut data, 4, kind);
    set(&mut data, 8, sequence);
    data
}

impl Journal {
    pub(in crate::ext4) fn publish(
        &mut self,
        dev: &mut dyn Device,
        keys: &[u32],
        data: &[Block],
        ordered: &AllocationMap,
        time: u32,
    ) -> Result<(), PublishError> {
        if !self.empty() || keys.len() != data.len() || keys.len() > MAX_LOG_BLOCKS as usize {
            return Err(EIO.into());
        }
        if keys.is_empty() {
            return dev.flush().map_err(Into::into);
        }
        // Normally journal everything. When the cache exceeds log capacity,
        // write new allocations and retained regular data in ordered mode.
        // All blocks reachable as metadata in the old tree stay in the log.
        let full = plan::layout(self.len, keys.len()).is_some();
        let mut index = [0_u16; MAX_LOG_BLOCKS as usize];
        let mut count = 0;
        let blocks = dev.blocks();
        for (i, &block) in keys.iter().enumerate() {
            if block >= MAX_BLOCKS || u64::from(block) >= blocks || self.contains(block) {
                return Err(EIO.into());
            }
            if full || !bit_set(ordered, block) {
                index[count] = i as u16;
                count += 1;
            }
        }
        // Reserve both the commit and a zero terminator. A stale record
        // following the transaction must not extend this log generation.
        let layout = plan::layout(self.len, count).ok_or(PublishError::LogFull)?;
        if !full {
            for (&block, bytes) in keys.iter().zip(data) {
                if bit_set(ordered, block) {
                    dev.write(block, bytes)?;
                }
            }
            if count == 0 {
                return dev.flush().map_err(Into::into);
            }
        }

        let seed = self.seed();
        let data_seed = crc32c(seed, &self.sequence.to_be_bytes());
        for (n, chunk) in index[..count].chunks(plan::TAGS).enumerate() {
            let batch = plan::batch(layout, n).ok_or(EIO)?;
            let mut desc = record(DESCRIPTOR, self.sequence);
            let desc_block = self.block(batch.descriptor())?;
            for (i, &slot) in chunk.iter().enumerate() {
                let tag = plan::tag(batch, i).ok_or(EIO)?;
                let offset = tag.offset;
                let bytes = &data[usize::from(slot)];
                let mut escaped;
                let mut flags = 0;
                let payload = if be(bytes, 0) == MAGIC {
                    escaped = *bytes;
                    set(&mut escaped, 0, 0);
                    flags |= ESCAPE;
                    &escaped
                } else {
                    bytes
                };
                if i != 0 {
                    flags |= SAME_UUID;
                }
                if tag.last {
                    flags |= LAST;
                }
                set(&mut desc, offset, keys[usize::from(slot)]);
                set(&mut desc, offset + 4, flags);
                set(&mut desc, offset + 12, crc32c(data_seed, payload));
                if i == 0 {
                    let uuid = offset + TAG_SIZE;
                    desc[uuid..uuid + UUID_SIZE].copy_from_slice(&self.uuid);
                }
                dev.write(self.block(tag.block)?, payload)?;
            }
            let sum = crc32c(seed, &desc);
            set(&mut desc, BLOCK_SIZE - 4, sum);
            dev.write(desc_block, &desc)?;
        }
        let commit = self.block(layout.commit())?;
        dev.write(commit, &[0; BLOCK_SIZE])?;
        dev.write(self.block(layout.terminator())?, &[0; BLOCK_SIZE])?;
        dev.flush()?;

        // Only advertise the complete descriptor/payload prefix. Until the
        // separate commit block is durable recovery must ignore the prefix.
        self.write_header(dev, self.sequence, 1)?;
        let mut marker = record(COMMIT, self.sequence);
        set(&mut marker, 52, time);
        let sum = crc32c(seed, &marker);
        set(&mut marker, 16, sum);
        dev.write(commit, &marker)?;
        dev.flush()?;

        // Commit precedes every in-place update. The log stays replayable
        // until all home blocks, including the ext4 superblock, are stable.
        for &i in &index[..count] {
            let i = usize::from(i);
            dev.write(keys[i], &data[i])?;
        }
        dev.flush()?;
        self.write_header(dev, self.sequence.wrapping_add(1), 0)?;
        Ok(())
    }
}
