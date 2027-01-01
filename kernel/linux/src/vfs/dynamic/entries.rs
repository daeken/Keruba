//! Index live links both by name and by the stable slot used as their cookie.
use super::*;

enum Value {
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
    slots: Slabs<EntrySlot>,
    names: Tree,
    cookies: Tree,
}

impl Entries {
    pub(in crate::vfs) const EMPTY: Self = Self {
        slots: Slabs::EMPTY,
        names: Tree::EMPTY,
        cookies: Tree::EMPTY,
    };

    pub(in crate::vfs) fn reserve_slot(&mut self) -> Result<usize> {
        self.slots.reserve_slot()
    }

    #[cfg(test)]
    pub(in crate::vfs) fn allocated_slabs(&self) -> usize {
        self.slots.allocated_slabs()
    }

    #[cfg(test)]
    pub(in crate::vfs) fn allocated_slots(&self) -> usize {
        self.slots.allocated_slots()
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn index_bound(&self) -> usize {
        self.slots.index_bound()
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
        from: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        let key = (node_key(parent), from);
        self.cookies
            .iter_from(self, Key::Cookie, move |index| {
                self.cookie_key(index).cmp(&key)
            })
            .take_while(move |&index| self.live(index).parent == parent)
    }

    pub(in crate::vfs) fn set(&mut self, index: usize, entry: DirectoryEntry) {
        if let Some(slot) = self.slots.get(index) {
            debug_assert!(matches!(slot.value, Value::Live(_)));
            self.unindex(index);
            self.slots[index].value = Value::Live(entry);
        } else {
            self.slots.insert(
                index,
                EntrySlot {
                    value: Value::Live(entry),
                    links: [Links::default(); 2],
                },
            );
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
            self.slots.remove(index);
        }
    }

    pub(in crate::vfs) fn release_detached(&mut self, index: usize) {
        debug_assert!(matches!(self.slots[index].value, Value::Detached(_)));
        self.slots.remove(index);
    }

    pub(in crate::vfs) fn has_detached(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| matches!(slot.value, Value::Detached(_)))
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

    fn name_key(&self, index: usize) -> ((InodeIndex, InodeGeneration), &[u8]) {
        let entry = self.live(index);
        (node_key(entry.parent), entry.bytes())
    }

    fn cookie_key(&self, index: usize) -> ((InodeIndex, InodeGeneration), usize) {
        (node_key(self.live(index).parent), index)
    }
}

fn node_key(node: Node) -> (InodeIndex, InodeGeneration) {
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
