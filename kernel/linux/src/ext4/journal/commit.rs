//! Synchronous redo. One transaction is durable and checkpointed before the
//! next one can begin. There can never be a need to revoke an earlier tag.

use super::*;
use crate::ext4::{AllocationMap, Block, MAX_BLOCKS, PublishError, bit_set};

mod order;

#[cfg(test)]
mod tests;

const _: () = assert!(plan::TAGS == (BLOCK_SIZE - HEADER - UUID_SIZE - 4) / TAG_SIZE);
const _: () = assert!(MAX_LOG_BLOCKS <= u16::MAX as u32 + 1);

fn record(kind: u32, sequence: u32) -> Block {
    let mut data = [0; BLOCK_SIZE];
    set(&mut data, 0, MAGIC);
    set(&mut data, 4, kind);
    set(&mut data, 8, sequence);
    data
}

// Coalesce only adjacent slices of the already staged data. One run
// belongs to a single publication phase and never spans an escaped log
// record, descriptor or barrier. The transport splits it at the DMA limit.
struct Writes<'a> {
    device: &'a mut dyn Device,
    data: &'a [Block],
    #[cfg(feature = "server-root")]
    pending: Option<(u32, core::ops::Range<usize>)>,
}

impl<'a> Writes<'a> {
    fn new(device: &'a mut dyn Device, data: &'a [Block]) -> Self {
        Self {
            device,
            data,
            #[cfg(feature = "server-root")]
            pending: None,
        }
    }

    fn add(&mut self, block: u32, slot: usize) -> Result<(), i32> {
        #[cfg(not(feature = "server-root"))]
        return self.device.write(block, &self.data[slot]);
        #[cfg(feature = "server-root")]
        {
            if let Some((first, slots)) = &mut self.pending
                && slots.end == slot
                && first.checked_add(slots.len() as u32) == Some(block)
            {
                slots.end += 1;
            } else {
                self.submit()?;
                self.pending = Some((block, slot..slot + 1));
            }
            Ok(())
        }
    }

    fn submit(&mut self) -> Result<(), i32> {
        #[cfg(feature = "server-root")]
        if let Some((first, slots)) = self.pending.take() {
            match &self.data[slots] {
                [one] => self.device.write(first, one)?,
                run => self.device.write_blocks(first, run)?,
            }
        }
        Ok(())
    }
}

// The header helper submits the new header and flushes it before returning.
struct Publication<'a> {
    journal: &'a mut Journal,
    dev: &'a mut dyn Device,
    commit: u32,
    time: u32,
    seed: u32,
    keys: &'a [u32],
    data: &'a [Block],
    index: &'a [u16],
}

impl Publication<'_> {
    fn flush(&mut self) -> Result<(), i32> {
        self.dev.flush()
    }

    fn write_active_header(&mut self) -> Result<(), i32> {
        self.journal
            .write_header(self.dev, self.journal.sequence, 1)
    }

    fn write_commit_marker(&mut self) -> Result<(), i32> {
        let mut marker = record(COMMIT, self.journal.sequence);
        set(&mut marker, 52, self.time);
        let sum = crc32c(self.seed, &marker);
        set(&mut marker, 16, sum);
        self.dev.write(self.commit, &marker)
    }

    fn write_home_blocks(&mut self) -> Result<(), i32> {
        let mut writes = Writes::new(self.dev, self.data);
        for &i in self.index {
            let i = usize::from(i);
            writes.add(self.keys[i], i)?;
        }
        writes.submit()
    }

    fn write_empty_header(&mut self) -> Result<(), i32> {
        self.journal
            .write_header(self.dev, self.journal.sequence.wrapping_add(1), 0)
    }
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
            if block >= MAX_BLOCKS
                || u64::from(block) >= blocks
                || block as usize / 8 >= ordered.len()
                || self.contains(block)
            {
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
            let mut writes = Writes::new(dev, data);
            for (i, &block) in keys.iter().enumerate() {
                if bit_set(ordered, block) {
                    writes.add(block, i)?;
                }
            }
            writes.submit()?;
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
            let mut writes = Writes::new(dev, data);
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
                let block = self.block(tag.block)?;
                if flags & ESCAPE != 0 {
                    writes.submit()?;
                    writes.device.write(block, payload)?;
                } else {
                    writes.add(block, usize::from(slot))?;
                }
            }
            writes.submit()?;
            let sum = crc32c(seed, &desc);
            set(&mut desc, BLOCK_SIZE - 4, sum);
            dev.write(desc_block, &desc)?;
        }
        let commit = self.block(layout.commit())?;
        dev.write(commit, &[0; BLOCK_SIZE])?;
        dev.write(self.block(layout.terminator())?, &[0; BLOCK_SIZE])?;
        let mut publication = Publication {
            journal: self,
            dev,
            commit,
            time,
            seed,
            keys,
            data,
            index: &index[..count],
        };
        order::publish_tail!(publication)?;
        Ok(())
    }
}
