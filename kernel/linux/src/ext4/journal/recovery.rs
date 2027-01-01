//! Read a bounded, checksummed JBD2 log into an overlay. Validate the whole
//! resulting filesystem and import the namespace before performing any I/O
//! that changes the disk. Keep the log intact throughout the checkpoint.
use super::*;
use crate::ext4::{
    Block, Checksums, EROFS, Format, MAX_BLOCKS, MIN_BLOCKS, SUPER, State, Volume, put32,
};

mod locations;
mod orphan;
#[cfg(keruba_dynamic_disk)]
mod sparse;
#[cfg(keruba_dynamic_disk)]
use sparse::Locations;

// Journal block zero never holds a payload. The upper bit is available
// because the log's offsets are strictly below 32,768 independent of home
// block count. The table index is the full home block number.
const _: () = assert!(MAX_LOG_BLOCKS <= locations::ESCAPED as u32);
#[cfg(not(keruba_dynamic_disk))]
type Locations = [u16; MAX_BLOCKS as usize];

struct Reader<'a> {
    device: &'a mut dyn Device,
    journal: &'a Journal,
    blocks: u32,
    cursor: u32,
    left: u32,
    sequence: u32,
    seed: u32,
    pending: &'a mut Locations,
}

impl Reader<'_> {
    fn next(&mut self, buf: &mut Block) -> Result<u16, i32> {
        if self.left == 0 {
            return Err(EIO);
        }
        let logical = self.cursor;
        if logical == 0 || logical >= MAX_LOG_BLOCKS {
            return Err(EIO);
        }
        self.device.read(self.journal.block(logical)?, buf)?;
        self.left -= 1;
        self.cursor += 1;
        if self.cursor == self.journal.len {
            self.cursor = 1;
        }
        Ok(logical as u16)
    }

    fn target(&self, block: u32) -> Result<usize, i32> {
        if block >= self.blocks || self.journal.contains(block) {
            return Err(EIO);
        }
        Ok(block as usize)
    }

    fn pending(&mut self, home: usize) -> Result<&mut u16, i32> {
        #[cfg(keruba_dynamic_disk)]
        return self.pending.pending(home);
        #[cfg(not(keruba_dynamic_disk))]
        Ok(&mut self.pending[home])
    }

    fn descriptor(&mut self, desc: &Block) -> Result<(), i32> {
        let limit = BLOCK_SIZE - 4;
        if checksum(self.seed, desc, limit) != be(desc, limit) {
            return Err(EIO);
        }
        let seed = crc32c(self.seed, &self.sequence.to_be_bytes());
        let mut offset = HEADER;
        let mut payload = [0; BLOCK_SIZE];
        while offset + TAG_SIZE <= limit {
            let home = self.target(be(desc, offset))?;
            let flags = be(desc, offset + 4);
            if flags & !(SAME_UUID | LAST | ESCAPE) != 0 || be(desc, offset + 8) != 0 {
                return Err(EOPNOTSUPP);
            }
            let expected = be(desc, offset + 12);
            offset += TAG_SIZE;
            if flags & SAME_UUID == 0 {
                if offset + UUID_SIZE > limit {
                    return Err(EIO);
                }
                // Linux's internal journal uses an all-zero owner field.
                let owner = &desc[offset..offset + UUID_SIZE];
                if owner != [0; UUID_SIZE] && owner != self.journal.uuid {
                    return Err(EIO);
                }
                offset += UUID_SIZE;
            }
            let logical = self.next(&mut payload)?;
            if crc32c(seed, &payload) != expected {
                return Err(EIO);
            }
            let escaped = flags & ESCAPE != 0;
            if escaped && be(&payload, 0) != 0 {
                return Err(EIO);
            }
            locations::stage(self.pending(home)?, logical, escaped);
            if flags & LAST != 0 {
                return Ok(());
            }
        }
        Err(EIO)
    }

    fn revoke(&mut self, record: &Block) -> Result<(), i32> {
        let limit = BLOCK_SIZE - 4;
        let size = be(record, HEADER) as usize;
        if checksum(self.seed, record, limit) != be(record, limit)
            || !(16..=limit).contains(&size)
            || !size.is_multiple_of(8)
        {
            return Err(EIO);
        }
        for item in record[16..size].as_chunks::<8>().0 {
            if be(item, 0) != 0 {
                return Err(EOPNOTSUPP);
            }
            let home = self.target(be(item, 4))?;
            locations::revoke(self.pending(home)?);
        }
        Ok(())
    }

    fn scan(&mut self, committed: &mut Locations) -> Result<u32, i32> {
        let mut buf = [0; BLOCK_SIZE];
        let mut incomplete = false;
        loop {
            self.next(&mut buf)?;
            // A different transaction ID or a non-record is the end of
            // this log generation. Ignore the whole uncommitted suffix.
            if be(&buf, 0) != MAGIC || be(&buf, 8) != self.sequence {
                return Ok(self.sequence.wrapping_add(u32::from(incomplete)));
            }
            match be(&buf, 4) {
                DESCRIPTOR => {
                    self.descriptor(&buf)?;
                    incomplete = true;
                }
                REVOKE => {
                    self.revoke(&buf)?;
                    incomplete = true;
                }
                COMMIT => {
                    if be(&buf, 12) != 0 || checksum(self.seed, &buf, 16) != be(&buf, 16) {
                        return Err(EIO);
                    }
                    #[cfg(keruba_dynamic_disk)]
                    committed.commit(self.pending)?;
                    #[cfg(not(keruba_dynamic_disk))]
                    for (slot, pending) in committed
                        .iter_mut()
                        .zip(self.pending.iter_mut())
                        .take(self.blocks as usize)
                    {
                        locations::commit(slot, pending);
                    }
                    self.sequence = self.sequence.wrapping_add(1);
                    incomplete = false;
                }
                _ => return Err(EOPNOTSUPP),
            }
        }
    }
}

struct Overlay<'a> {
    device: &'a mut dyn Device,
    log: Journal,
    blocks: u32,
    next: u32,
    locations: &'a mut Locations,
    clean: Block,
}

fn geometry(sb: &[u8], available: u64) -> Result<(Format, u32), i32> {
    let blocks = get32(sb, 4);
    if get16(sb, 0x38) != 0xef53
        || get16(sb, 0x3a) != 1
        || !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks)
        || u64::from(blocks) > available
        || get32(sb, 0x150) != 0
    {
        return Err(EIO);
    }
    Ok((Format::recovering(sb)?, blocks))
}

impl<'a> Overlay<'a> {
    fn load(
        device: &'a mut dyn Device,
        sb: &[u8],
        locations: &'a mut Locations,
    ) -> Result<Self, i32> {
        let (_, blocks) = geometry(sb, device.blocks())?;
        if locations.len() < blocks as usize {
            return Err(EIO);
        }
        let log = Journal::load(device, sb, blocks)?;
        let mut view = Self {
            device,
            log,
            blocks,
            next: log.sequence,
            locations,
            clean: [0; BLOCK_SIZE],
        };
        if !log.empty() {
            // The featureless mke2fs header is accepted only for empty logs.
            if !log.checksummed {
                return Err(EOPNOTSUPP);
            }
            #[cfg(keruba_dynamic_disk)]
            let mut pending = Locations::new(blocks as usize)?;
            #[cfg(not(keruba_dynamic_disk))]
            let mut pending = [0; MAX_BLOCKS as usize];
            let mut scan = Reader {
                device: view.device,
                journal: &log,
                blocks,
                cursor: log.start,
                left: log.len - 1,
                sequence: log.sequence,
                seed: log.seed(),
                pending: &mut pending,
            };
            view.next = scan.scan(view.locations)?;
        }
        // Linux need not journal global free counts on every allocation.
        // Use the final, checksummed descriptors, then let Volume::open
        // recount both bitmaps and validate every live allocation.
        let mut clean = [0; BLOCK_SIZE];
        view.materialize(0, &mut clean)?;
        let sb = &mut clean[SUPER..2 * SUPER];
        let (format, final_blocks) = geometry(sb, view.device.blocks())?;
        if final_blocks != blocks || Journal::load(view.device, sb, blocks)? != log {
            return Err(EIO);
        }
        let (free_blocks, free_inodes) = format.free_counts(sb, &mut view)?;
        put32(sb, 0x0c, free_blocks);
        put32(sb, 0x10, free_inodes);
        put32(sb, 0x60, get32(sb, 0x60) & !RECOVER);
        if !Checksums::seal_super(sb) {
            return Err(EIO);
        }
        view.clean = clean;
        Ok(view)
    }

    fn materialize(&mut self, home: u32, dst: &mut Block) -> Result<(), i32> {
        if home >= self.blocks {
            return Err(EIO);
        }
        #[cfg(keruba_dynamic_disk)]
        let location = self.locations.get(home as usize);
        #[cfg(not(keruba_dynamic_disk))]
        let location = self.locations[home as usize];
        let Some((logical, escaped)) = locations::decode(location) else {
            return self.device.read(home, dst);
        };
        self.device.read(self.log.block(u32::from(logical))?, dst)?;
        if escaped {
            set(dst, 0, MAGIC);
        }
        Ok(())
    }

    fn checkpoint(&mut self) -> Result<(), i32> {
        let mut buf = [0; BLOCK_SIZE];
        #[cfg(keruba_dynamic_disk)]
        {
            let mut start = 1;
            while let Some(home) = self.locations.next_home(start) {
                self.materialize(home, &mut buf)?;
                self.device.write(home, &buf)?;
                start = home + 1;
            }
        }
        #[cfg(not(keruba_dynamic_disk))]
        for home in 1..self.blocks {
            if self.locations[home as usize] != 0 {
                self.materialize(home, &mut buf)?;
                self.device.write(home, &buf)?;
            }
        }
        let sb = &mut self.clean[SUPER..2 * SUPER];
        put32(sb, 0x60, get32(sb, 0x60) | RECOVER);
        if !Checksums::seal_super(sb) {
            return Err(EIO);
        }
        self.device.write(0, &self.clean)?;
        self.device.flush()?;
        if !self.log.empty() {
            self.log.write_header(self.device, self.next, 0)?;
        }
        Ok(())
    }
}

impl Device for Overlay<'_> {
    fn blocks(&self) -> u64 {
        u64::from(self.blocks)
    }

    fn read(&mut self, home: u32, dst: &mut Block) -> Result<(), i32> {
        if home == 0 {
            dst.copy_from_slice(&self.clean);
            return Ok(());
        }
        self.materialize(home, dst)?;
        if !self.log.empty() && home == self.log.block(0)? {
            Journal::update_header(dst, self.next, 0);
        }
        Ok(())
    }

    fn write(&mut self, _: u32, _: &Block) -> Result<(), i32> {
        Err(EROFS)
    }

    fn flush(&mut self) -> Result<(), i32> {
        Err(EROFS)
    }
}

impl Volume {
    /// Validate and import the complete prospective mount before writing.
    /// A read-only request never replays a log or changes any media bytes.
    pub(crate) fn mount_with(
        device: &mut dyn Device,
        readonly: bool,
        import: impl FnOnce(&Self, &mut dyn Device) -> Result<(), i32>,
    ) -> Result<Self, i32> {
        let mut block = [0; BLOCK_SIZE];
        device.read(0, &mut block)?;
        let sb = &block[SUPER..2 * SUPER];
        if get32(sb, 0x60) & RECOVER == 0 {
            let mut volume = Self::open(device)?;
            import(&volume, device)?;
            if !readonly {
                volume.begin(device)?;
            }
            return Ok(volume);
        }
        if readonly {
            return Err(EROFS);
        }
        Self::recover_into(device, sb, import)
    }

    // The fixed profiles keep the recovery arrays out of the ordinary
    // mount stack. Dynamic disks size the overlay to the admitted volume.
    #[inline(never)]
    fn recover_into(
        device: &mut dyn Device,
        sb: &[u8],
        import: impl FnOnce(&Self, &mut dyn Device) -> Result<(), i32>,
    ) -> Result<Self, i32> {
        #[cfg(keruba_dynamic_disk)]
        let mut committed = {
            let (_, blocks) = geometry(sb, device.blocks())?;
            Locations::new(blocks as usize)?
        };
        #[cfg(not(keruba_dynamic_disk))]
        let mut committed = [0; MAX_BLOCKS as usize];
        let mut view = Overlay::load(device, sb, &mut committed)?;
        let head = get32(&view.clean, SUPER + 0xe8);
        if head != 0 {
            return orphan::recover(&mut view, head, import);
        }
        let mut volume = Self::open(&mut view)?;
        import(&volume, &mut view)?;
        view.checkpoint()?;
        // The checkpoint left NEEDS_RECOVERY set and the journal empty.
        volume.state = State::Dirty;
        Ok(volume)
    }
}

#[cfg(test)]
mod tests {
    use super::super::capacity_tests::fixture;
    use super::*;
    use crate::ext4::AllocationMap;
    use crate::ext4::TEST_BLOCKS;

    fn at(locations: &Locations, home: u32) -> u16 {
        #[cfg(keruba_dynamic_disk)]
        return locations.get(home as usize);
        #[cfg(not(keruba_dynamic_disk))]
        locations[home as usize]
    }

    #[cfg(keruba_dynamic_disk)]
    #[test]
    fn replay_restores_a_later_group_descriptor_block() {
        use crate::ext4::tests::wide_namespace::groups_image;
        use crate::ext4::{BITMAP_BITS, INODE_SIZE, Inode, Metadata, get16, put16};

        let mut disk = groups_image(65, 4097);
        let log_len = 1024;
        let inode_table = get32(disk.block_mut(1), 8);
        let block_bitmap = get32(disk.block_mut(1), 0);
        let log_start = inode_table + BITMAP_BITS / 16 + 2;
        let mut map = Map::new();
        for logical in 0..log_len {
            map.add_block(logical, log_start + logical).unwrap();
        }
        let mut sb = [0; SUPER];
        sb.copy_from_slice(&disk.block_mut(0)[SUPER..2 * SUPER]);
        let cs = Checksums::from_super(&sb).unwrap();
        let compat = get32(&sb, 0x5c);
        let incompatible = get32(&sb, 0x60);
        let free = get32(&sb, 0x0c);
        put32(&mut sb, 0x5c, compat | 4);
        put32(&mut sb, 0x60, incompatible | RECOVER);
        put32(&mut sb, 0x0c, free - log_len);
        put32(&mut sb, 0xe0, INO);
        put32(&mut sb, 0x14c, log_len * BLOCK_SIZE as u32);
        sb[0xfd] = 1;
        map.encode_root(&mut sb[0x10c..0x148]);
        assert!(Checksums::seal_super(&mut sb));
        disk.block_mut(0)[SUPER..2 * SUPER].copy_from_slice(&sb);

        let mut bitmap = *disk.block_mut(block_bitmap);
        for block in log_start..log_start + log_len {
            crate::ext4::set_bit(&mut bitmap, block, true);
        }
        disk.write(block_bitmap, &bitmap).unwrap();
        let desc = &mut disk.block_mut(1)[..64];
        let free = get16(desc, 12);
        put16(desc, 12, free - log_len as u16);
        assert!(cs.seal_block_bitmap(desc, &bitmap));
        assert!(cs.seal_group(0, desc));

        let mut inode = Inode::new(Metadata::default().ctime, 32, 1).unwrap();
        inode
            .set_metadata(Metadata {
                mode: S_IFREG | 0o600,
                size: u64::from(log_len) * BLOCK_SIZE as u64,
                links: 1,
                ..Metadata::default()
            })
            .unwrap();
        inode.set_extent_payload(&map);
        let offset = (INO as usize - 1) * INODE_SIZE;
        let slot = &mut disk.block_mut(inode_table)[offset..offset + INODE_SIZE];
        slot.copy_from_slice(inode.bytes());
        assert!(cs.seal_inode(INO, slot));

        let (mut journal_fixture, _) = fixture(log_len);
        journal_fixture.read(2, disk.block_mut(log_start)).unwrap();
        let mut log = Journal::load(&mut disk, &sb, 64 * BITMAP_BITS + 4097).unwrap();
        let sequence = log.sequence;
        let descriptor = *disk.block_mut(2);
        let ordered = crate::ext4::new_bitmap(65 * BITMAP_BITS as usize / 8, 0).unwrap();
        log.publish(&mut disk, &[2], &[descriptor], &ordered, 1)
            .unwrap();
        log.write_header(&mut disk, sequence, 1).unwrap();
        disk.block_mut(2)[30] ^= 1;

        let recovered = Volume::mount_with(&mut disk, false, |volume, _| {
            assert_eq!(volume.inodes(), 65 * BITMAP_BITS);
            Ok(())
        })
        .unwrap();
        assert_eq!(recovered.free_blocks(), get32(&sb, 0x0c));
        assert_eq!(&disk.block_mut(2)[..], &descriptor);
    }

    #[test]
    fn published_redo_retains_home_blocks_above_the_u16_range() {
        let (mut device, sb) = fixture(1024);
        let mut log = Journal::load(&mut device, &sb, TEST_BLOCKS).unwrap();
        let sequence = log.sequence;
        let home = TEST_BLOCKS - 1;
        let low_word = home & u32::from(u16::MAX);
        assert_ne!(home, low_word);
        let ordered: AllocationMap = crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap();
        let mut payload = [0x5a; BLOCK_SIZE];
        set(&mut payload, 0, MAGIC);
        log.publish(&mut device, &[home], &[payload], &ordered, 1)
            .unwrap();

        // The synchronous writer leaves its completed records in the ring.
        // Scan them from slot 1 to exercise the same home indexing as replay.
        #[cfg(keruba_dynamic_disk)]
        let mut committed = Locations::new(TEST_BLOCKS as usize).unwrap();
        #[cfg(not(keruba_dynamic_disk))]
        let mut committed = [0; TEST_BLOCKS as usize];
        #[cfg(keruba_dynamic_disk)]
        let mut pending = Locations::new(TEST_BLOCKS as usize).unwrap();
        #[cfg(not(keruba_dynamic_disk))]
        let mut pending = [0; TEST_BLOCKS as usize];
        {
            let mut reader = Reader {
                device: &mut device,
                journal: &log,
                blocks: TEST_BLOCKS,
                cursor: 1,
                left: log.len - 1,
                sequence,
                seed: log.seed(),
                pending: &mut pending,
            };
            assert_eq!(reader.scan(&mut committed), Ok(sequence.wrapping_add(1)));
        }
        assert_eq!(at(&committed, home), locations::ESCAPED | 2);
        assert_eq!(at(&committed, low_word), 0);
        let mut actual = [0; BLOCK_SIZE];
        device.read(home, &mut actual).unwrap();
        assert_eq!(actual, payload);
        device.read(low_word, &mut actual).unwrap();
        assert_eq!(actual, [0; BLOCK_SIZE]);
    }

    #[test]
    fn replay_commits_revokes_and_later_writes_per_home_block() {
        let (mut device, sb) = fixture(1024);
        let log = Journal::load(&mut device, &sb, TEST_BLOCKS).unwrap();
        let sequence = log.sequence;
        let seed = log.seed();
        let rewritten = TEST_BLOCKS - 1;
        let erased = TEST_BLOCKS - 2;
        let retained = TEST_BLOCKS - 3;
        let mut next = 1;
        let mut append = |generation: u32, kind, home| {
            let id = sequence.wrapping_add(generation);
            let mut record = [0; BLOCK_SIZE];
            set(&mut record, 0, MAGIC);
            set(&mut record, 4, kind);
            set(&mut record, 8, id);
            let at = next;
            next += 1;
            let limit = BLOCK_SIZE - 4;
            let checksum_at = match kind {
                DESCRIPTOR => {
                    let payload = [0x52; BLOCK_SIZE];
                    set(&mut record, HEADER, home);
                    set(&mut record, HEADER + 4, LAST);
                    set(
                        &mut record,
                        HEADER + 12,
                        crc32c(crc32c(seed, &id.to_be_bytes()), &payload),
                    );
                    device.write(log.block(next).unwrap(), &payload).unwrap();
                    next += 1;
                    limit
                }
                REVOKE => {
                    set(&mut record, HEADER, 24);
                    set(&mut record, 20, home);
                    limit
                }
                COMMIT => 16,
                _ => unreachable!(),
            };
            let sum = checksum(seed, &record, checksum_at);
            set(&mut record, checksum_at, sum);
            device.write(log.block(at).unwrap(), &record).unwrap();
            (at + 1) as u16
        };
        append(0, DESCRIPTOR, rewritten);
        append(0, DESCRIPTOR, erased);
        let earlier = append(0, DESCRIPTOR, retained);
        append(0, COMMIT, 0);

        append(1, DESCRIPTOR, erased);
        append(1, REVOKE, erased);
        append(1, DESCRIPTOR, erased);
        append(1, REVOKE, rewritten);
        append(1, COMMIT, 0);

        let later = append(2, DESCRIPTOR, rewritten);
        append(2, COMMIT, 0);
        append(3, DESCRIPTOR, rewritten); // No commit for the suffix.

        #[cfg(keruba_dynamic_disk)]
        let mut committed = Locations::new(TEST_BLOCKS as usize).unwrap();
        #[cfg(not(keruba_dynamic_disk))]
        let mut committed = [0; TEST_BLOCKS as usize];
        #[cfg(keruba_dynamic_disk)]
        let mut pending = Locations::new(TEST_BLOCKS as usize).unwrap();
        #[cfg(not(keruba_dynamic_disk))]
        let mut pending = [0; TEST_BLOCKS as usize];
        let mut reader = Reader {
            device: &mut device,
            journal: &log,
            blocks: TEST_BLOCKS,
            cursor: 1,
            left: log.len - 1,
            sequence,
            seed,
            pending: &mut pending,
        };
        assert_eq!(reader.scan(&mut committed), Ok(sequence.wrapping_add(4)));
        assert_eq!(at(&committed, rewritten), later);
        assert_eq!(at(&committed, erased), 0);
        assert_eq!(at(&committed, retained), earlier);
    }
}
