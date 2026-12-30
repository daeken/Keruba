//! An unlinked open file larger than the RAM cache needs its disk blocks
//! until final close. The on-disk chain is the same legacy orphan format
//! that Linux and Keruba recover after an interrupted journaled mount.
use super::*;

impl Volume {
    // The inode table stores zero links for each member. Inside a transaction
    // ordinary inode operations use one synthetic link for the open reference.
    pub(super) fn restore_held(&self, ino: u32, inode: &mut Inode) -> Result<(), i32> {
        if self.held[0] != 0
            && let Some(i) = self.held.iter().position(|&n| n == ino)
        {
            let next = self.held.get(i + 1).copied().unwrap_or(0);
            if inode.prepare_unlinked()? != next {
                return Err(EIO);
            }
        }
        Ok(())
    }

    /// Unpack only into a private, discardable batch. Even a file that
    /// has just been closed must be normalized before the deletion pass.
    pub(crate) fn unpack_held(&mut self, dev: &mut dyn Device) -> Result<(), i32> {
        if !self.staged {
            return Err(EROFS);
        }
        if self.held[0] == 0 {
            return Ok(());
        }
        for &ino in self.held.iter().take_while(|&&n| n != 0) {
            let inode = self.inode(dev, ino)?;
            self.write_inode(dev, ino, &inode)?;
        }
        self.held.fill(0);
        self.updated = true;
        Ok(())
    }

    /// Encode the complete live chain before publishing the batch. The
    /// superblock head and every affected inode share the journal commit.
    pub(crate) fn pack_held(&mut self, dev: &mut dyn Device, live: &[u32]) -> Result<(), i32> {
        if !self.staged || self.held[0] != 0 || live.len() > MAX_ORPHANS {
            return Err(EINVAL);
        }
        for (i, &ino) in live.iter().enumerate() {
            if live[..i].contains(&ino) || ino < FIRST_INO {
                return Err(EIO);
            }
            let mut inode = self.inode(dev, ino)?;
            inode.mark_unlinked(live.get(i + 1).copied().unwrap_or(0))?;
            self.write_inode(dev, ino, &inode)?;
        }
        if !live.is_empty() {
            self.held[..live.len()].copy_from_slice(live);
            self.updated = true;
        }
        Ok(())
    }
}
