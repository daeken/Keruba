//! One supervisor page per live 2 MiB user region, per table kind.
//! A region needs one hardware leaf, one file-tail map and one alias map.
//! CPU 0 preflights all three pages before destructive address-space edits.
use super::{ALLOCATOR, PAGE};
use crate::memory::REGIONS;
use core::{
    alloc::{GlobalAlloc, Layout},
    ops::{Index, IndexMut},
    ptr::NonNull,
};

const LAYOUT: Layout = Layout::new::<super::Table>();

pub(in crate::memory) struct RegionPages<T: Copy> {
    slots: [Option<NonNull<T>>; REGIONS],
}

impl<T: Copy> RegionPages<T> {
    pub(in crate::memory) const EMPTY: Self = Self {
        slots: [None; REGIONS],
    };

    pub(in crate::memory) fn empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub(in crate::memory) fn claim(&mut self, i: usize, initial: T) {
        const {
            assert!(size_of::<T>() <= PAGE && align_of::<T>() <= PAGE);
        }
        let slot = &mut self.slots[i];
        assert!(slot.is_none());
        // SAFETY: one fresh page, aligned and large enough for T. No typed
        // reference is created until after the object has been written.
        let ptr = unsafe { ALLOCATOR.alloc(LAYOUT) }.cast::<T>();
        let ptr = NonNull::new(ptr).expect("preflighted region allocation");
        unsafe { ptr.write(initial) };
        *slot = Some(ptr);
    }

    pub(in crate::memory) fn release(&mut self, i: usize) {
        let ptr = self.slots[i].take().expect("active region");
        // SAFETY: this slot owns the allocation. Mutable access excludes
        // surviving references. T is Copy and the hardware table owner
        // withdraws the parent descriptor before releasing the final leaf.
        unsafe { ALLOCATOR.dealloc(ptr.as_ptr().cast(), LAYOUT) }
    }
}

impl<T: Copy> Index<usize> for RegionPages<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        // SAFETY: a present slot has been initialized by claim. No release
        // or mutable access is possible during the returned borrow.
        unsafe { self.slots[i].expect("active region").as_ref() }
    }
}

impl<T: Copy> IndexMut<usize> for RegionPages<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        // SAFETY: as above, with an exclusive borrow of the entire index.
        unsafe { self.slots[i].expect("active region").as_mut() }
    }
}
