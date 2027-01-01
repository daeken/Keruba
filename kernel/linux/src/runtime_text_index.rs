//! A file page may have several immutable versions resident at once.
use super::{Arena, Key, Links, NO_MEMORY, Node, Ordering, Result, Slabs, Tree};

struct Snapshot {
    file: Node,
    offset: usize,
    frame: usize,
    links: [Links; 2],
}

pub(in crate::memory) struct TextCache {
    pages: Slabs<Snapshot>,
    files: Tree,
    frames: Tree,
    used: usize,
}

impl TextCache {
    pub(in crate::memory) const EMPTY: Self = Self {
        pages: Slabs::EMPTY,
        files: Tree::EMPTY,
        frames: Tree::EMPTY,
        used: 0,
    };

    pub(in crate::memory) fn find(
        &self,
        file: Node,
        offset: usize,
        mut same_bytes: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        let key = (file, offset);
        self.files
            .iter_from(self, Key::File, |slot| self.source(slot).cmp(&key))
            .take_while(|&slot| self.source(slot) == key)
            .map(|slot| self.pages[slot].frame)
            .find(|&frame| same_bytes(frame))
    }

    pub(in crate::memory) fn insert(
        &mut self,
        file: Node,
        offset: usize,
        frame: usize,
    ) -> Result<()> {
        assert!(!self.contains(frame));
        let slot = self.pages.reserve_slot().map_err(|_| NO_MEMORY)?;
        self.pages.insert(
            slot,
            Snapshot {
                file,
                offset,
                frame,
                links: [Links::default(); 2],
            },
        );
        let mut files = self.files;
        let mut frames = self.frames;
        files.insert(self, Key::File, slot);
        frames.insert(self, Key::Frame, slot);
        self.files = files;
        self.frames = frames;
        self.used += 1;
        Ok(())
    }

    pub(in crate::memory) fn remove(&mut self, frame: usize) {
        let slot = self.slot(frame).expect("published immutable frame");
        let mut files = self.files;
        let mut frames = self.frames;
        files.remove(self, Key::File, slot);
        frames.remove(self, Key::Frame, slot);
        self.files = files;
        self.frames = frames;
        self.pages.remove(slot);
        self.used -= 1;
    }

    pub(in crate::memory) fn contains(&self, frame: usize) -> bool {
        self.slot(frame).is_some()
    }

    pub(in crate::memory) fn empty(&self) -> bool {
        self.used == 0
    }

    fn source(&self, slot: usize) -> (Node, usize) {
        let page = &self.pages[slot];
        (page.file, page.offset)
    }

    fn slot(&self, frame: usize) -> Option<usize> {
        let slot = self
            .frames
            .lower_bound(self, Key::Frame, |slot| self.pages[slot].frame.cmp(&frame))?;
        (self.pages[slot].frame == frame).then_some(slot)
    }
}

impl Arena for TextCache {
    type Key = Key;

    fn links(&self, slot: usize, key: Key) -> Links {
        self.pages[slot].links[key as usize]
    }

    fn set_links(&mut self, slot: usize, key: Key, links: Links) {
        self.pages[slot].links[key as usize] = links;
    }

    fn compare(&self, a: usize, b: usize, key: Key) -> Ordering {
        let frames = self.pages[a].frame.cmp(&self.pages[b].frame);
        match key {
            Key::File => self.source(a).cmp(&self.source(b)).then(frames),
            Key::Frame => frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::vfs::ROOT;

    #[test]
    fn simultaneous_versions_compare_bytes_and_remove_only_one_frame() {
        let mut cache = TextCache::EMPTY;
        cache.insert(ROOT, 4096, 101_000).unwrap();
        cache.insert(ROOT, 4096, 101_001).unwrap();
        cache.insert(ROOT, 8192, 101_002).unwrap();
        let mut compared = 0;
        assert_eq!(
            cache.find(ROOT, 4096, |frame| {
                compared += 1;
                frame == 101_001
            }),
            Some(101_001)
        );
        assert_eq!(compared, 2);
        assert_eq!(cache.find(ROOT, 4096, |frame| frame == 101_002), None);
        cache.remove(101_001);
        assert!(!cache.contains(101_001));
        assert!(cache.contains(101_000));
        assert_eq!(cache.find(ROOT, 4096, |_| true), Some(101_000));
        cache.remove(101_000);
        cache.remove(101_002);
        assert!(cache.empty());
        assert_eq!(cache.find(ROOT, 8192, |_| true), None);
    }
}
