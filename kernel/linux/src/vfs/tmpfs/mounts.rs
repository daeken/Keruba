//! Dense live mounts and reusable slots for inode membership.
extern crate alloc;

use super::{ENOSPC, FIRST_MINOR, MAX_MINOR, Mount, Result, Slot, slot_index};
use crate::vfs::dynamic::reserve;
use alloc::vec::Vec;

enum Entry {
    Live(u32),
    Free(Option<Slot>),
}

pub(in crate::vfs) struct Mounts {
    live: Vec<Mount>,
    slots: Vec<Entry>,
    free: Option<Slot>,
}

impl Mounts {
    pub(in crate::vfs) const EMPTY: Self = Self {
        live: Vec::new(),
        slots: Vec::new(),
        free: None,
    };

    pub(super) fn iter(&self) -> impl Iterator<Item = &Mount> {
        self.live.iter()
    }

    fn position(&self, slot: Slot) -> Option<usize> {
        match self.slots.get(slot_index(slot))? {
            Entry::Live(index) => Some(*index as usize),
            Entry::Free(_) => None,
        }
    }

    pub(super) fn get(&self, slot: Slot) -> Option<&Mount> {
        self.live.get(self.position(slot)?)
    }

    pub(super) fn get_mut(&mut self, slot: Slot) -> Option<&mut Mount> {
        let index = self.position(slot)?;
        self.live.get_mut(index)
    }

    pub(super) fn reserve_slot(&mut self) -> Result<Slot> {
        // Slot numbers double as anonymous device minors after an offset.
        let slot = if let Some(slot) = self.free {
            slot
        } else {
            if self.slots.len() == (MAX_MINOR - FIRST_MINOR + 1) as usize {
                return Err(ENOSPC);
            }
            reserve(&mut self.slots, 1)?;
            Slot::new(self.slots.len() as u32 + 1).expect("available mount slot")
        };
        reserve(&mut self.live, 1)?;
        Ok(slot)
    }

    pub(super) fn insert(&mut self, mount: Mount) {
        let entry = Entry::Live(self.live.len() as u32);
        if let Some(slot) = self.free {
            assert_eq!(slot, mount.slot);
            let vacancy = &mut self.slots[slot_index(slot)];
            let Entry::Free(next) = vacancy else {
                unreachable!("free mount slot")
            };
            self.free = *next;
            *vacancy = entry;
        } else {
            assert_eq!(slot_index(mount.slot), self.slots.len());
            self.slots.push(entry);
        }
        self.live.push(mount);
    }

    pub(super) fn remove(&mut self, slot: Slot) {
        let index = self.position(slot).expect("live mount slot");
        self.live.swap_remove(index);
        if self.live.is_empty() {
            *self = Self::EMPTY;
            return;
        }
        if let Some(moved) = self.live.get(index) {
            self.slots[slot_index(moved.slot)] = Entry::Live(index as u32);
        }
        self.slots[slot_index(slot)] = Entry::Free(self.free);
        self.free = Some(slot);

        // Release excess record storage after a large set of mounts goes
        // away. Unmount remains successful if the compact copy cannot fit.
        if self.live.len() < self.live.capacity() / 4 {
            let mut smaller = Vec::new();
            if reserve(&mut smaller, self.live.len()).is_ok() {
                smaller.append(&mut self.live);
                self.live = smaller;
            }
        }
    }
}
