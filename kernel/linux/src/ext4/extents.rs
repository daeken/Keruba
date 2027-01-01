use super::{
    BLOCK_SIZE, Block, Device, EFBIG, EIO, EOPNOTSUPP, Metadata, S_IFDIR, S_IFLNK, S_IFMT, get16,
    get32, put16, put32,
};

mod length;

const MAGIC: u16 = 0xf30a;
const HEADER: usize = 12;
const ENTRY: usize = 12;
const ROOT_SLOTS: usize = 4;
const LEAF_SLOTS: usize = (BLOCK_SIZE - HEADER) / ENTRY;
const MAX_EXTENTS: usize = ROOT_SLOTS * LEAF_SLOTS;
pub(super) const MAX_FILE_SIZE: u64 = (u32::MAX as u64 + 1) * BLOCK_SIZE as u64;

pub(super) fn block_count(size: u64) -> u64 {
    size.div_ceil(BLOCK_SIZE as u64)
}

#[derive(Clone, Copy)]
struct Extent {
    logical: u32,
    physical: u32,
    len: u16,
    unwritten: bool,
}

impl Extent {
    const EMPTY: Self = Self {
        logical: 0,
        physical: 0,
        len: 0,
        unwritten: false,
    };

    fn end(self) -> u64 {
        u64::from(self.logical) + u64::from(self.len)
    }

    fn encode(self, out: &mut [u8], offset: usize) {
        put32(out, offset, self.logical);
        put16(out, offset + 4, length::encode(self.len, self.unwritten));
        put32(out, offset + 8, self.physical);
    }
}

pub(super) struct Map {
    spans: [Extent; MAX_EXTENTS],
    count: usize,
    nodes: [u32; ROOT_SLOTS],
}

impl Map {
    pub(super) const fn new() -> Self {
        Self {
            spans: [Extent::EMPTY; MAX_EXTENTS],
            count: 0,
            nodes: [0; ROOT_SLOTS],
        }
    }

    pub(super) fn load(
        dev: &mut dyn Device,
        root: &[u8],
        seed: Option<super::InodeSeed>,
        allocated: impl Fn(u32) -> bool,
    ) -> Result<Self, i32> {
        let (depth, count) = read_header(root, ROOT_SLOTS)?;
        let mut map = Self::new();
        if depth == 0 {
            map.load_leaf(root, count, &allocated)?;
            return Ok(map);
        }
        if depth != 1 {
            return Err(EOPNOTSUPP);
        }
        if count == 0 {
            return Err(EIO);
        }
        let mut buf = [0; BLOCK_SIZE];
        for index in 0..count {
            let offset = HEADER + index * ENTRY;
            let logical = get32(root, offset);
            let block = get32(root, offset + 4);
            if get16(root, offset + 8) != 0
                || !allocated(block)
                || map.nodes[..index].contains(&block)
            {
                return Err(EIO);
            }
            dev.read(block, &mut buf)?;
            if seed.is_some_and(|s| !s.verify_extent(&buf)) {
                return Err(EIO);
            }
            let (leaf_depth, leaf_count) = read_header(&buf, LEAF_SLOTS)?;
            if leaf_depth != 0 || leaf_count == 0 || logical != get32(&buf, HEADER) {
                return Err(EIO);
            }
            map.load_leaf(&buf, leaf_count, &allocated)?;
            map.nodes[index] = block;
        }
        Ok(map)
    }

    fn load_leaf(
        &mut self,
        buf: &[u8],
        count: usize,
        allocated: &impl Fn(u32) -> bool,
    ) -> Result<(), i32> {
        for index in 0..count {
            let offset = HEADER + index * ENTRY;
            let logical = get32(buf, offset);
            let (len, unwritten) = length::decode(get16(buf, offset + 4)).ok_or(EIO)?;
            let physical = get32(buf, offset + 8);
            if get16(buf, offset + 6) != 0 {
                return Err(EIO);
            }
            let span = Extent {
                logical,
                physical,
                len,
                unwritten,
            };
            if span.end() > u64::from(u32::MAX) + 1
                || self
                    .spans()
                    .last()
                    .is_some_and(|last| last.end() > u64::from(logical))
            {
                return Err(EIO);
            }
            let end = physical.checked_add(u32::from(len)).ok_or(EIO)?;
            if !(physical..end).all(allocated) {
                return Err(EIO);
            }
            self.push(span)?;
        }
        Ok(())
    }

    pub(super) fn check(&self, meta: Metadata, sectors: u32) -> Result<(), i32> {
        if self.sectors() != sectors {
            return Err(EIO);
        }
        let blocks = block_count(meta.size);
        let dense = matches!(meta.mode & S_IFMT, S_IFDIR | S_IFLNK);
        let mut end = 0;
        for &extent in self.spans() {
            if (!extent.unwritten && extent.end() > blocks)
                || (dense && (extent.unwritten || u64::from(extent.logical) != end))
            {
                return Err(EIO);
            }
            end = extent.end();
        }
        if dense && end != blocks {
            return Err(EIO);
        }
        Ok(())
    }

    fn spans(&self) -> &[Extent] {
        &self.spans[..self.count]
    }

    pub(super) fn has_mapping_in(&self, range: &core::ops::Range<u32>) -> bool {
        let spans = self.spans();
        let next = spans.partition_point(|span| span.end() <= u64::from(range.start));
        !range.is_empty() && spans.get(next).is_some_and(|span| span.logical < range.end)
    }

    pub(super) fn end_block(&self) -> u64 {
        self.spans().last().map_or(0, |span| span.end())
    }

    pub(super) fn has_unwritten(&self) -> bool {
        self.spans().iter().any(|span| span.unwritten)
    }

    fn locate(&self, logical: u32) -> Option<(usize, u32)> {
        let spans = self.spans();
        let index = spans
            .partition_point(|span| span.logical <= logical)
            .checked_sub(1)?;
        let extent = spans[index];
        let delta = logical - extent.logical;
        (delta < u32::from(extent.len)).then_some((index, delta))
    }

    pub(super) fn physical(&self, logical: u32) -> Option<(u32, bool)> {
        let (index, delta) = self.locate(logical)?;
        let extent = self.spans[index];
        Some((extent.physical + delta, extent.unwritten))
    }

    #[cfg(feature = "server-root")]
    pub(super) fn initialized_run(&self, logical: u32, limit: usize) -> Option<(u32, usize)> {
        let spans = self.spans();
        let (index, delta) = self.locate(logical)?;
        let extent = spans[index];
        if limit == 0 || extent.unwritten {
            return None;
        }
        let first = extent.physical + delta;
        let mut count = (u32::from(extent.len) - delta) as usize;
        for span in &spans[index + 1..] {
            if count >= limit
                || span.unwritten
                || u64::from(span.logical) != u64::from(logical) + count as u64
                || u64::from(span.physical) != u64::from(first) + count as u64
            {
                break;
            }
            count += usize::from(span.len);
        }
        Some((first, count.min(limit)))
    }

    pub(super) fn unwritten_extent(&self, logical: u32) -> Option<core::ops::Range<u64>> {
        let page = u64::from(logical);
        self.spans()
            .iter()
            .find(|span| span.unwritten && u64::from(span.logical) <= page && page < span.end())
            .map(|span| u64::from(span.logical)..span.end())
    }

    pub(super) fn nodes(&self) -> &[u32] {
        let count = self.nodes.iter().take_while(|&&block| block != 0).count();
        &self.nodes[..count]
    }

    pub(super) fn node_count(&self) -> usize {
        if self.count <= ROOT_SLOTS {
            0
        } else {
            self.count.div_ceil(LEAF_SLOTS)
        }
    }

    pub(super) fn set_node(&mut self, index: usize, physical: u32) {
        self.nodes[index] = physical;
    }

    pub(super) fn sectors(&self) -> u32 {
        let blocks: u32 = self.spans().iter().map(|span| u32::from(span.len)).sum();
        (blocks + self.nodes().len() as u32) * (BLOCK_SIZE as u32 / 512)
    }

    pub(super) fn initialized_blocks(
        &self,
        mut visit: impl FnMut(u32, u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        for &span in self.spans() {
            if !span.unwritten {
                visit(span.logical, u32::from(span.len))?;
            }
        }
        Ok(())
    }

    pub(super) fn visit_blocks(
        &self,
        mut visit: impl FnMut(u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        for &node in self.nodes() {
            visit(node)?;
        }
        self.visit_data(|_, physical| visit(physical))
    }

    pub(super) fn visit_data(
        &self,
        mut visit: impl FnMut(u32, u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        for &span in self.spans() {
            for delta in 0..u32::from(span.len) {
                visit(span.logical + delta, span.physical + delta)?;
            }
        }
        Ok(())
    }

    fn push(&mut self, span: Extent) -> Result<(), i32> {
        *self.spans.get_mut(self.count).ok_or(EFBIG)? = span;
        self.count += 1;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn add_block(&mut self, logical: u32, physical: u32) -> Result<(), i32> {
        self.add_mapping(logical, physical, false)
    }

    pub(super) fn add_mapping(
        &mut self,
        logical: u32,
        physical: u32,
        unwritten: bool,
    ) -> Result<(), i32> {
        let max = length::maximum(unwritten);
        if let Some(last) = self.spans[..self.count].last_mut()
            && last.unwritten == unwritten
            && last.end() == u64::from(logical)
            && last.physical + u32::from(last.len) == physical
            && last.len < max
        {
            last.len += 1;
            return Ok(());
        }
        self.push(Extent {
            logical,
            physical,
            len: 1,
            unwritten,
        })
    }

    pub(super) fn encode_root(&self, out: &mut [u8]) {
        out.fill(0);
        if self.node_count() == 0 {
            write_leaf(out, self.spans(), ROOT_SLOTS);
            return;
        }
        write_header(out, 1, self.node_count(), ROOT_SLOTS);
        for (index, &block) in self.nodes().iter().enumerate() {
            let offset = HEADER + index * ENTRY;
            put32(out, offset, self.spans[index * LEAF_SLOTS].logical);
            put32(out, offset + 4, block);
        }
    }

    pub(super) fn encode_leaf(&self, index: usize, out: &mut Block) {
        out.fill(0);
        let start = index * LEAF_SLOTS;
        let end = (start + LEAF_SLOTS).min(self.count);
        write_leaf(out, &self.spans[start..end], LEAF_SLOTS);
    }
}

fn read_header(bytes: &[u8], max: usize) -> Result<(u16, usize), i32> {
    let count = get16(bytes, 2) as usize;
    if get16(bytes, 0) != MAGIC || get16(bytes, 4) as usize != max || count > max {
        return Err(EIO);
    }
    Ok((get16(bytes, 6), count))
}

fn write_header(bytes: &mut [u8], depth: u16, count: usize, max: usize) {
    put16(bytes, 0, MAGIC);
    put16(bytes, 2, count as u16);
    put16(bytes, 4, max as u16);
    put16(bytes, 6, depth);
}

fn write_leaf(bytes: &mut [u8], spans: &[Extent], max: usize) {
    write_header(bytes, 0, spans.len(), max);
    for (index, &span) in spans.iter().enumerate() {
        span.encode(bytes, HEADER + index * ENTRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext4::tests::Disk;
    use std::vec;

    #[test]
    fn initialized_and_unwritten_runs_round_trip_at_the_encoding_boundary() {
        let mut map = Map::new();
        for page in 0..65536 {
            map.add_mapping(page, 2 + page, page >= 32768).unwrap();
        }
        let mut root = [0; HEADER + ROOT_SLOTS * ENTRY];
        map.encode_root(&mut root);
        assert_eq!(get16(&root, 2), 3);
        assert_eq!(get16(&root, HEADER + 4), 32768);
        assert_eq!(get16(&root, HEADER + ENTRY + 4), u16::MAX);
        assert_eq!(get16(&root, HEADER + 2 * ENTRY + 4), 32769);
        let mut dev = Disk::new(vec![]);
        let imported = Map::load(&mut dev, &root, None, |n| (2..65538).contains(&n)).unwrap();
        assert_eq!(imported.end_block(), 65536);
        assert!(imported.has_unwritten());
        for page in [0, 32767, 32768, 65534, 65535] {
            assert_eq!(imported.physical(page), Some((2 + page, page >= 32768)));
        }
        assert_eq!(imported.physical(65536), None);
        #[cfg(feature = "server-root")]
        {
            assert_eq!(imported.initialized_run(32766, 4), Some((32768, 2)));
            assert_eq!(imported.initialized_run(32768, 4), None);
        }
    }
}
