//! Recover legacy ext4 orphan chains from the committed journal view.
//!
//! Only unlinked regular files are supported. An inode still linked during
//! an interrupted truncate requires a different recovery operation.
use super::{Overlay, State, Volume};
use crate::ext4::{
    BLOCK_SIZE, Block, Checksums, Device, EIO, ENOSPC, EOPNOTSUPP, FIRST_INO, PublishError, SUPER,
    new_bitmap, put32,
};

#[cfg(test)]
mod tests;

use crate::ext4::MAX_ORPHANS;
#[cfg(keruba_dynamic_disk)]
use crate::ext4::Vec;
#[cfg(not(keruba_dynamic_disk))]
use crate::ext4::{MAX_GROUPS, groups::MAX_DESCRIPTOR_BLOCKS};
// One inode-table block per orphan, both maps per group, descriptors and super.
#[cfg(not(keruba_dynamic_disk))]
const SLOTS: usize = MAX_ORPHANS + MAX_GROUPS * 2 + MAX_DESCRIPTOR_BLOCKS + 1;

struct Cleanup<'a, 'b> {
    view: &'a mut Overlay<'b>,
    #[cfg(not(keruba_dynamic_disk))]
    keys: [u32; SLOTS],
    #[cfg(keruba_dynamic_disk)]
    keys: Vec<u32>,
    #[cfg(keruba_dynamic_disk)]
    data: Vec<Block>,
    #[cfg(not(keruba_dynamic_disk))]
    data: [Block; SLOTS],
    used: usize,
}

impl Device for Cleanup<'_, '_> {
    fn blocks(&self) -> u64 {
        self.view.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        if let Some(i) = self.keys[..self.used].iter().position(|&b| b == block) {
            dst.copy_from_slice(&self.data[i]);
            Ok(())
        } else {
            self.view.read(block, dst)
        }
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        let slot = self.keys[..self.used]
            .iter()
            .position(|&b| b == block)
            .unwrap_or(self.used);
        if u64::from(block) >= self.blocks() {
            return Err(EIO);
        }
        #[cfg(not(keruba_dynamic_disk))]
        if slot == SLOTS {
            return Err(EIO);
        }
        #[cfg(keruba_dynamic_disk)]
        if slot == self.used {
            // These staged updates must fit in the single cleanup commit.
            if slot >= super::super::MAX_LOG_BLOCKS as usize {
                return Err(ENOSPC);
            }
            self.keys.try_reserve(1).map_err(|_| ENOSPC)?;
            self.data.try_reserve(1).map_err(|_| ENOSPC)?;
            self.keys.push(block);
            self.data.push(*src);
            self.used += 1;
            return Ok(());
        }
        self.keys[slot] = block;
        self.data[slot].copy_from_slice(src);
        self.used = self.used.max(slot + 1);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), i32> {
        // The only publication is the single metadata transaction below.
        Ok(())
    }
}

#[inline(never)]
pub(super) fn recover(
    view: &mut Overlay<'_>,
    head: u32,
    import: impl FnOnce(&Volume, &mut dyn Device) -> Result<(), i32>,
) -> Result<Volume, i32> {
    let (mut volume, claimed) = Volume::load_layout(view, head)?;
    if volume.journal.is_none() || volume.format.checksums.is_none() {
        return Err(EOPNOTSUPP);
    }
    let mut cleanup = Cleanup {
        view,
        #[cfg(not(keruba_dynamic_disk))]
        keys: [0; SLOTS],
        #[cfg(keruba_dynamic_disk)]
        keys: Vec::new(),
        #[cfg(keruba_dynamic_disk)]
        data: Vec::new(),
        #[cfg(not(keruba_dynamic_disk))]
        data: [[0; BLOCK_SIZE]; SLOTS],
        used: 0,
    };
    let mut list = [0; MAX_ORPHANS];
    let mut count = 0;
    let mut ino = head;
    while ino != 0 {
        if ino < FIRST_INO || ino > volume.inodes || list[..count].contains(&ino) {
            return Err(EIO);
        }
        *list.get_mut(count).ok_or(EOPNOTSUPP)? = ino;
        count += 1;
        let mut inode = volume.inode(&mut cleanup, ino)?;
        let next = inode.prepare_unlinked()?;
        // Give the allocation validator its ordinary live-inode view. These
        // private slots are replaced by deletion records before publication.
        volume.write_inode(&mut cleanup, ino, &inode)?;
        ino = next;
    }
    volume.validate_allocations(&mut cleanup, claimed)?;
    volume.state = State::Dirty;
    volume.staged = true;
    for &ino in &list[..count] {
        volume.remove(&mut cleanup, ino)?;
    }
    volume.sync(&mut cleanup)?;
    let mut block = [0; BLOCK_SIZE];
    cleanup.read(0, &mut block)?;
    let sb = &mut block[SUPER..2 * SUPER];
    put32(sb, 0xe8, 0);
    if !Checksums::seal_super(sb) {
        return Err(EIO);
    }
    cleanup.write(0, &block)?;
    // The namespace must import without any references to removed inodes.
    // On failure the original superblock and log are still untouched.
    import(&volume, &mut cleanup)?;
    // Finish the original replay first, leaving its orphan list recoverable.
    // Journal all the deletions and the cleared head together. A second
    // interruption can replay that commit or repeat the original cleanup.
    let ordered = new_bitmap(volume.groups.block_map_bytes(), 0)?;
    cleanup.view.checkpoint()?;
    volume
        .publish(
            cleanup.view.device,
            &cleanup.keys[..cleanup.used],
            &cleanup.data[..cleanup.used],
            &ordered,
        )
        .map_err(|error| match error {
            PublishError::LogFull => ENOSPC,
            PublishError::Failed(errno) => errno,
        })?;
    Ok(volume)
}
