//! Synchronous redo. One transaction is durable and checkpointed before the
//! next one can begin. There can never be a need to revoke an earlier tag.

use super::*;
use crate::ext4::{Block, MAX_BLOCKS, PublishError, bit_set};

const TAGS: usize = (BLOCK_SIZE - HEADER - UUID_SIZE - 4) / TAG_SIZE;

fn record(kind: u32, sequence: u32) -> Block {
    let mut data = [0; BLOCK_SIZE];
    set(&mut data, 0, MAGIC);
    set(&mut data, 4, kind);
    set(&mut data, 8, sequence);
    data
}

impl Journal {
    fn fits(&self, count: usize) -> bool {
        // Block zero is the journal header. Reserve a commit and an empty
        // block after it, so a stale record cannot extend this transaction.
        count + count.div_ceil(TAGS) + 3 <= self.len as usize
    }

    pub(in crate::ext4) fn publish(
        &mut self,
        dev: &mut dyn Device,
        keys: &[u32],
        data: &[Block],
        ordered: &Block,
        time: u32,
    ) -> Result<(), PublishError> {
        if !self.empty() || keys.len() != data.len() || keys.len() > MAX_BLOCKS as usize {
            return Err(EIO.into());
        }
        if keys.is_empty() {
            return dev.flush().map_err(Into::into);
        }
        // Normally journal everything. When the cache exceeds log capacity,
        // write new allocations and retained regular data in ordered mode.
        // All blocks reachable as metadata in the old tree stay in the log.
        let full = self.fits(keys.len());
        let mut index = [0_u16; MAX_BLOCKS as usize];
        let mut count = 0;
        for (i, &block) in keys.iter().enumerate() {
            if block >= MAX_BLOCKS || self.contains(block) {
                return Err(EIO.into());
            }
            if full || !bit_set(ordered, block) {
                index[count] = i as u16;
                count += 1;
            }
        }
        if !self.fits(count) {
            return Err(PublishError::LogFull);
        }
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
        let mut cursor = 1;
        for chunk in index[..count].chunks(TAGS) {
            let mut desc = record(DESCRIPTOR, self.sequence);
            let desc_block = self.block(cursor)?;
            cursor += 1;
            let mut offset = HEADER;
            for (i, &slot) in chunk.iter().enumerate() {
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
                if i + 1 == chunk.len() {
                    flags |= LAST;
                }
                set(&mut desc, offset, keys[usize::from(slot)]);
                set(&mut desc, offset + 4, flags);
                set(&mut desc, offset + 12, crc32c(data_seed, payload));
                offset += TAG_SIZE;
                if i == 0 {
                    desc[offset..offset + UUID_SIZE].copy_from_slice(&self.uuid);
                    offset += UUID_SIZE;
                }
                dev.write(self.block(cursor)?, payload)?;
                cursor += 1;
            }
            let sum = crc32c(seed, &desc);
            set(&mut desc, BLOCK_SIZE - 4, sum);
            dev.write(desc_block, &desc)?;
        }
        let commit = self.block(cursor)?;
        dev.write(commit, &[0; BLOCK_SIZE])?;
        dev.write(self.block(cursor + 1)?, &[0; BLOCK_SIZE])?;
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
