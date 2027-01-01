//! Sparse metadata for file pages that own a runtime frame.
extern crate alloc;

use self::alloc::vec::Vec;
use super::{NO_MEMORY, Result};
use core::{
    cmp::Ordering,
    ops::{Index, IndexMut},
};

const ENOSPC: i32 = 28;
use keruba_linux::vfs::Node;

#[allow(dead_code)]
#[path = "vfs/dynamic/slabs.rs"]
mod slabs;
#[allow(dead_code)]
#[path = "vfs/dynamic/tree.rs"]
mod tree;
use slabs::Slabs;
use tree::{Arena, Link, Links, Tree, link, slot};

#[cfg(feature = "server-root")]
#[path = "runtime_text_index.rs"]
mod text;
#[cfg(all(keruba_runtime, feature = "server-root"))]
pub(super) use text::TextCache;

fn reserve<T>(items: &mut Vec<T>, count: usize) -> Result<()> {
    items
        .try_reserve(count)
        .or_else(|_| items.try_reserve_exact(count))
        .map_err(|_| NO_MEMORY)
}

#[derive(Clone, Copy)]
pub(super) struct Page {
    pub(super) file: Node,
    pub(super) offset: usize,
    pub(super) frame: usize,
    pub(super) disk: bool,
    pub(super) writers: u32,
    pub(super) may_be_dirty: bool,
    links: [Links; 2],
}

#[derive(Clone, Copy)]
pub(super) enum Key {
    File,
    Frame,
}

pub(super) struct Cache {
    pages: Slabs<Page>,
    files: Tree,
    frames: Tree,
    count: usize,
}

impl Cache {
    pub(super) const EMPTY: Self = Self {
        pages: Slabs::EMPTY,
        files: Tree::EMPTY,
        frames: Tree::EMPTY,
        count: 0,
    };

    pub(super) fn stage(
        &mut self,
        file: Node,
        offset: usize,
        frame: usize,
        disk: bool,
    ) -> Result<usize> {
        let index = self.pages.reserve_slot().map_err(|_| NO_MEMORY)?;
        self.pages.insert(
            index,
            Page {
                file,
                offset,
                frame,
                disk,
                writers: 0,
                may_be_dirty: false,
                links: [Links::default(); 2],
            },
        );
        Ok(index)
    }

    pub(super) fn discard(&mut self, index: usize) -> Page {
        assert!(self.by_frame(self.page(index).frame).is_none());
        self.pages.remove(index)
    }

    pub(super) fn publish(&mut self, index: usize) {
        let mut files = self.files;
        let mut frames = self.frames;
        assert!(self.by_frame(self.page(index).frame).is_none());
        assert!(
            self.by_file(self.page(index).file, self.page(index).offset)
                .is_none()
        );
        files.insert(self, Key::File, index);
        frames.insert(self, Key::Frame, index);
        self.files = files;
        self.frames = frames;
        self.count += 1;
    }

    pub(super) fn remove(&mut self, index: usize) -> Page {
        let mut files = self.files;
        let mut frames = self.frames;
        files.remove(self, Key::File, index);
        frames.remove(self, Key::Frame, index);
        self.files = files;
        self.frames = frames;
        self.count -= 1;
        self.pages.remove(index)
    }

    pub(super) fn by_file(&self, file: Node, offset: usize) -> Option<usize> {
        let key = (file, offset);
        let index = self
            .files
            .lower_bound(self, Key::File, |i| self.file_key(i).cmp(&key))?;
        (self.file_key(index) == key).then_some(index)
    }

    pub(super) fn by_frame(&self, frame: usize) -> Option<usize> {
        let index = self
            .frames
            .lower_bound(self, Key::Frame, |i| self.page(i).frame.cmp(&frame))?;
        (self.page(index).frame == frame).then_some(index)
    }

    pub(super) fn for_file(&self, file: Node, start: usize) -> impl Iterator<Item = usize> + '_ {
        self.files
            .iter_from(self, Key::File, move |i| {
                self.file_key(i).cmp(&(file, start))
            })
            .take_while(move |&i| self.page(i).file == file)
    }

    pub(super) fn ordered_after(
        &self,
        previous: Option<(Node, usize)>,
    ) -> impl Iterator<Item = usize> + '_ {
        self.files.iter_from(self, Key::File, move |i| {
            previous.map_or(Ordering::Greater, |key| {
                if self.file_key(i) <= key {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            })
        })
    }

    pub(super) fn page(&self, index: usize) -> &Page {
        &self.pages[index]
    }

    pub(super) fn page_mut(&mut self, index: usize) -> &mut Page {
        &mut self.pages[index]
    }

    pub(super) fn empty(&self) -> bool {
        self.count == 0
    }

    fn file_key(&self, index: usize) -> (Node, usize) {
        let page = self.page(index);
        (page.file, page.offset)
    }
}

impl Arena for Cache {
    type Key = Key;

    fn links(&self, index: usize, key: Key) -> Links {
        self.page(index).links[key as usize]
    }

    fn set_links(&mut self, index: usize, key: Key, links: Links) {
        self.page_mut(index).links[key as usize] = links;
    }

    fn compare(&self, a: usize, b: usize, key: Key) -> Ordering {
        match key {
            Key::File => self.file_key(a).cmp(&self.file_key(b)),
            Key::Frame => self.page(a).frame.cmp(&self.page(b).frame),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::vfs::ROOT;

    #[test]
    fn staging_and_removal_never_leave_a_published_high_frame() {
        let mut cache = Cache::EMPTY;
        let frame = 100_000;
        let stage = cache.stage(ROOT, 8192, frame, true).unwrap();
        assert_eq!(cache.by_frame(frame), None);
        assert_eq!(cache.by_file(ROOT, 8192), None);
        assert_eq!(cache.discard(stage).frame, frame);
        let tail = cache.stage(ROOT, 8192, frame, true).unwrap();
        let head = cache.stage(ROOT, 0, frame + 1, true).unwrap();
        cache.publish(tail);
        cache.publish(head);
        assert_eq!(cache.by_file(ROOT, 0), Some(head));
        assert_eq!(cache.by_frame(frame), Some(tail));
        assert_eq!(cache.for_file(ROOT, 0).collect::<Vec<_>>(), [head, tail]);
        assert_eq!(cache.for_file(ROOT, 1).collect::<Vec<_>>(), [tail]);
        assert_eq!(cache.remove(tail).frame, frame);
        assert_eq!(cache.by_frame(frame), None);
        let new = cache.stage(ROOT, 4096, frame, false).unwrap();
        cache.publish(new);
        assert_eq!(cache.by_file(ROOT, 8192), None);
        assert_eq!(cache.by_file(ROOT, 4096), Some(new));
        cache.remove(head);
        cache.remove(new);
        assert!(cache.empty());
    }
}
