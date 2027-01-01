//! Index live links both by name and by the stable slot used as their cookie.
use super::*;

enum Value {
    Free(Link),
    Live(DirectoryEntry),
    Detached(DirectoryEntry),
}

struct EntrySlot {
    value: Value,
    links: [Links; 2],
}

#[derive(Clone, Copy)]
pub(super) enum Key {
    Name,
    Cookie,
}

pub(in crate::vfs) struct Entries {
    slots: Vec<EntrySlot>,
    free: Link,
    names: Tree,
    cookies: Tree,
}

impl Entries {
    pub(in crate::vfs) const EMPTY: Self = Self {
        slots: Vec::new(),
        free: None,
        names: Tree::EMPTY,
        cookies: Tree::EMPTY,
    };

    pub(in crate::vfs) fn reserve_slot(&mut self) -> Result<usize> {
        if let Some(index) = slot(self.free) {
            return Ok(index);
        }
        reserve(&mut self.slots, 1)?;
        Ok(self.slots.len())
    }

    pub(in crate::vfs) fn get(&self, index: usize) -> Option<&DirectoryEntry> {
        match &self.slots.get(index)?.value {
            Value::Live(entry) => Some(entry),
            _ => None,
        }
    }

    pub(in crate::vfs) fn dir_name(&self, index: usize, include_detached: bool) -> Option<&[u8]> {
        match &self.slots.get(index)?.value {
            Value::Live(entry) => Some(entry.bytes()),
            Value::Detached(entry) if include_detached => Some(entry.bytes()),
            _ => None,
        }
    }

    pub(in crate::vfs) fn iter(&self) -> impl Iterator<Item = &DirectoryEntry> {
        self.slots.iter().filter_map(|slot| match &slot.value {
            Value::Live(entry) => Some(entry),
            _ => None,
        })
    }

    pub(in crate::vfs) fn lookup(&self, parent: Node, name: &[u8]) -> Option<usize> {
        let key = (node_key(parent), name);
        let index = self
            .names
            .lower_bound(self, Key::Name, |index| self.name_key(index).cmp(&key))?;
        (self.name_key(index) == key).then_some(index)
    }

    pub(in crate::vfs) fn iteration_from(
        &self,
        parent: Node,
        mut from: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        core::iter::from_fn(move || {
            let key = (node_key(parent), from);
            let index = self
                .cookies
                .lower_bound(self, Key::Cookie, |index| self.cookie_key(index).cmp(&key))?;
            if self.live(index).parent != parent {
                return None;
            }
            from = index + 1;
            Some(index)
        })
    }

    pub(in crate::vfs) fn set(&mut self, index: usize, entry: DirectoryEntry) {
        if index == self.slots.len() {
            self.slots.push(EntrySlot {
                value: Value::Live(entry),
                links: [Links::default(); 2],
            });
        } else {
            match self.slots[index].value {
                Value::Live(_) => self.unindex(index),
                Value::Free(next) => {
                    debug_assert_eq!(slot(self.free), Some(index));
                    self.free = next;
                }
                Value::Detached(_) => unreachable!("detached links are not available"),
            }
            self.slots[index].value = Value::Live(entry);
        }
        let mut names = self.names;
        let mut cookies = self.cookies;
        names.insert(self, Key::Name, index);
        cookies.insert(self, Key::Cookie, index);
        self.names = names;
        self.cookies = cookies;
    }

    pub(in crate::vfs) fn remove(&mut self, index: usize, detach: bool) {
        let entry = *self.live(index);
        self.unindex(index);
        if detach {
            self.slots[index].value = Value::Detached(entry);
        } else {
            self.free(index);
        }
    }

    pub(in crate::vfs) fn release_detached(&mut self, index: usize) {
        debug_assert!(matches!(self.slots[index].value, Value::Detached(_)));
        self.free(index);
    }

    pub(in crate::vfs) fn has_detached(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| matches!(slot.value, Value::Detached(_)))
    }

    fn free(&mut self, index: usize) {
        self.slots[index].value = Value::Free(self.free);
        self.free = link(index);
    }

    fn unindex(&mut self, index: usize) {
        let mut names = self.names;
        let mut cookies = self.cookies;
        names.remove(self, Key::Name, index);
        cookies.remove(self, Key::Cookie, index);
        self.names = names;
        self.cookies = cookies;
    }

    fn live(&self, index: usize) -> &DirectoryEntry {
        self.get(index).expect("indexed entry")
    }

    fn name_key(&self, index: usize) -> ((InodeIndex, u32), &[u8]) {
        let entry = self.live(index);
        (node_key(entry.parent), entry.bytes())
    }

    fn cookie_key(&self, index: usize) -> ((InodeIndex, u32), usize) {
        (node_key(self.live(index).parent), index)
    }
}

fn node_key(node: Node) -> (InodeIndex, u32) {
    (node.index, node.generation.get())
}

impl Arena for Entries {
    type Key = Key;

    fn links(&self, index: usize, key: Key) -> Links {
        self.slots[index].links[key as usize]
    }

    fn set_links(&mut self, index: usize, key: Key, links: Links) {
        self.slots[index].links[key as usize] = links;
    }

    fn compare(&self, a: usize, b: usize, key: Key) -> Ordering {
        match key {
            Key::Name => self.name_key(a).cmp(&self.name_key(b)),
            Key::Cookie => self.cookie_key(a).cmp(&self.cookie_key(b)),
        }
    }
}
