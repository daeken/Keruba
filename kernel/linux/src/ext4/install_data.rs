//! Compare whole-file replacement blocks before staging their writes.
use super::{
    BLOCK_SIZE, Block, Contents, Device, EIO, InodeSeed, Map, Payload, S_IFDIR, S_IFMT, S_IFREG,
    block_count,
};

#[cfg(all(test, feature = "server-root"))]
mod tests;

impl Payload<'_> {
    pub(super) fn write_data(
        &mut self,
        dev: &mut dyn Device,
        map: &Map,
        old: &Map,
        seed: Option<InodeSeed>,
        staged: bool,
    ) -> Result<(), i32> {
        #[cfg(feature = "server-root")]
        if staged && self.meta.mode & S_IFMT == S_IFREG {
            return self.write_batched(dev, map, old, seed);
        }
        #[cfg(not(feature = "server-root"))]
        let _ = staged;
        self.compare_data(dev, map, old, seed, &mut [[0; BLOCK_SIZE]; 1])
    }

    // Read ahead only when an error discards the whole edit before any
    // write can reach the underlying device. Keep the Server scratch out
    // of the scalar path's stack frame.
    #[cfg(feature = "server-root")]
    #[inline(never)]
    fn write_batched(
        &mut self,
        dev: &mut dyn Device,
        map: &Map,
        old: &Map,
        seed: Option<InodeSeed>,
    ) -> Result<(), i32> {
        // Match the Server transport's 64 KiB bounce buffer.
        const READ_BLOCKS: usize = 16;
        self.compare_data(dev, map, old, seed, &mut [[0; BLOCK_SIZE]; READ_BLOCKS])
    }

    fn compare_data(
        &mut self,
        dev: &mut dyn Device,
        map: &Map,
        old: &Map,
        seed: Option<InodeSeed>,
        prior: &mut [Block],
    ) -> Result<(), i32> {
        let kind = self.meta.mode & S_IFMT;
        let mut pending = 0..0;
        let mut next = [0; BLOCK_SIZE];
        let mut emitted = 0;
        let blocks = block_count(self.meta.size);
        map.visit_data(|logical, physical| {
            if let Contents::Directory(emit) = &mut self.contents {
                if u64::from(logical) != emitted || emitted >= blocks {
                    return Err(EIO);
                }
                emitted += 1;
                if emit(&mut next)? != (emitted < blocks) {
                    return Err(EIO);
                }
            } else {
                let data = self.block(logical).ok_or(EIO)?;
                next[..data.len()].copy_from_slice(data);
                next[data.len()..].fill(0);
            }
            if kind == S_IFDIR && seed.is_some_and(|s| !s.seal_dir(&mut next)) {
                return Err(EIO);
            }
            if pending.is_empty() {
                #[cfg(feature = "server-root")]
                if prior.len() > 1
                    && let Some((first, count)) = map.initialized_run(logical, prior.len())
                    && count > 1
                {
                    // Strictly increasing physical blocks in this group
                    // cannot alias one another's staged comparisons.
                    debug_assert_eq!(first, physical);
                    dev.read_blocks(first, &mut prior[..count])?;
                    pending = 0..count;
                }
                if pending.is_empty() {
                    dev.read(physical, &mut prior[0])?;
                    pending = 0..1;
                }
            }
            let before = &prior[pending.next().unwrap()];
            if *before != next {
                if kind == S_IFREG && old.physical(logical).is_some_and(|(at, _)| at == physical) {
                    dev.overwrite_data(physical, &next)?;
                } else {
                    dev.write(physical, &next)?;
                }
            }
            Ok(())
        })?;
        if matches!(self.contents, Contents::Directory(_)) && emitted != blocks {
            return Err(EIO);
        }
        Ok(())
    }
}
