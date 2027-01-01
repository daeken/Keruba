//! Small allocations from pages obtained on demand by the caller.

#![allow(unsafe_code)]

use core::alloc::Layout;
use core::mem::size_of;
use core::ptr::{null_mut, with_exposed_provenance_mut};

const PAGE_SIZE: usize = 4096;
const MIN_SLOT: usize = 8;
const MAX_SLOT: usize = 2048;
const CLASSES: usize = (MAX_SLOT.trailing_zeros() - MIN_SLOT.trailing_zeros() + 1) as usize;

struct Page {
    base: *mut Page,
    prev: *mut Page,
    next: *mut Page,
    recycled: u16,
    fresh: u16,
    used: u16,
}

struct Class {
    index: usize,
    slot: usize,
}

impl Class {
    fn for_layout(layout: Layout) -> Option<Self> {
        if !Slabs::supports(layout) {
            return None;
        }
        let slot = layout
            .size()
            .max(layout.align())
            .max(MIN_SLOT)
            .next_power_of_two();
        let index = (slot.trailing_zeros() - MIN_SLOT.trailing_zeros()) as usize;
        Some(Self { index, slot })
    }

    fn first(&self) -> usize {
        size_of::<Page>().next_multiple_of(self.slot)
    }

    fn capacity(&self) -> u16 {
        ((PAGE_SIZE - self.first()) / self.slot) as u16
    }
}

pub(crate) struct Slabs {
    // Nonempty pages with at least one free slot. Full pages need no list entry.
    partial: [*mut Page; CLASSES],
}

// SAFETY: The page addresses stay valid when the list heads are moved. All
// access to the lists and unused slots requires exclusive access to Slabs.
unsafe impl Send for Slabs {}

impl Slabs {
    pub(crate) const fn new() -> Self {
        Self {
            partial: [null_mut(); CLASSES],
        }
    }

    pub(crate) fn supports(layout: Layout) -> bool {
        layout.size() <= MAX_SLOT && layout.align() <= MAX_SLOT
    }

    /// Obtain an uninitialized slot or return null.
    ///
    /// # Safety
    ///
    /// When called, acquire must return null or transfer exclusive access to
    /// a writable, 4096-byte, 4096-aligned page that stays allocated until
    /// dealloc returns it. The callback must return without unwinding.
    pub(crate) unsafe fn alloc(
        &mut self,
        layout: Layout,
        acquire: impl FnOnce() -> *mut u8,
    ) -> *mut u8 {
        let Some(class) = Class::for_layout(layout) else {
            return null_mut();
        };
        let mut page = self.partial[class.index];
        if page.is_null() {
            page = acquire().cast();
            if page.is_null() {
                return null_mut();
            }

            // Recover the original page pointer from its header in dealloc,
            // even when the incoming pointer carries slot-only provenance.
            page.expose_provenance();
            // SAFETY: The caller transferred this aligned, writable page.
            unsafe {
                page.write(Page {
                    base: page,
                    prev: null_mut(),
                    next: null_mut(),
                    recycled: 0,
                    fresh: class.first() as u16,
                    used: 0,
                });
            }
            self.partial[class.index] = page;
        }

        // SAFETY: The page was just acquired or is the live partial head for
        // this class. Each offset names an aligned, unallocated slot. Recycled
        // slots have a written link to the next free slot or zero.
        unsafe {
            let offset = (*page).recycled;
            let slot = if offset == 0 {
                let slot = page.cast::<u8>().add(usize::from((*page).fresh));
                (*page).fresh += class.slot as u16;
                slot
            } else {
                let slot = page.cast::<u8>().add(usize::from(offset));
                (*page).recycled = slot.cast::<u16>().read();
                slot
            };
            (*page).used += 1;
            if (*page).used == class.capacity() {
                self.unlink(class.index, page);
            }
            slot
        }
    }

    /// Release a slot and return its page if the page becomes empty.
    ///
    /// # Safety
    ///
    /// ptr must identify a live allocation obtained from this Slabs with
    /// the given layout. The caller must end all access through the slot.
    pub(crate) unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) -> Option<*mut u8> {
        let class = Class::for_layout(layout)?;
        let address = ptr.addr();
        let offset = address & (PAGE_SIZE - 1);
        let header = with_exposed_provenance_mut::<Page>(address - offset);

        // SAFETY: By the allocation contract the page is live. Its exposed
        // provenance permits reading the header to recover the original base.
        // The freed slot can store a u16 link, and the header tracks whether
        // the page is currently linked in the partial list.
        unsafe {
            let page = (*header).base;
            let used = (*page).used;
            if used == 1 {
                if used < class.capacity() {
                    self.unlink(class.index, page);
                }
                return Some(page.cast());
            }

            let free_slot = page.cast::<u8>().add(offset).cast::<u16>();
            free_slot.write((*page).recycled);
            (*page).recycled = offset as u16;
            (*page).used = used - 1;
            if used == class.capacity() {
                self.link_front(class.index, page);
            }
        }
        None
    }

    /// The page is live and currently unlinked.
    unsafe fn link_front(&mut self, index: usize, page: *mut Page) {
        let next = self.partial[index];
        // SAFETY: The unlinked page and any partial-list head are live.
        unsafe {
            (*page).prev = null_mut();
            (*page).next = next;
            if !next.is_null() {
                (*next).prev = page;
            }
        }
        self.partial[index] = page;
    }

    /// The page is live and currently linked in this class.
    unsafe fn unlink(&mut self, index: usize, page: *mut Page) {
        // SAFETY: The linked page and each of its non-null neighbors are live.
        unsafe {
            let prev = (*page).prev;
            let next = (*page).next;
            if prev.is_null() {
                self.partial[index] = next;
            } else {
                (*prev).next = next;
            }
            if !next.is_null() {
                (*next).prev = prev;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::{Layout, PAGE_SIZE, Slabs, null_mut};
    use std::alloc::{GlobalAlloc, System};
    use std::collections::BTreeSet;
    use std::vec::Vec;

    const PAGE: Layout = Layout::new::<AlignedPage>();

    #[repr(align(4096))]
    struct AlignedPage {
        _bytes: [u8; PAGE_SIZE],
    }

    fn acquire() -> *mut u8 {
        // SAFETY: PAGE has nonzero size and valid page alignment.
        let page = unsafe { System.alloc(PAGE) };
        assert!(!page.is_null());
        page
    }

    fn release(page: *mut u8) {
        // SAFETY: Slabs returned this page acquired from System with PAGE.
        unsafe { System.dealloc(page, PAGE) };
    }

    fn take(slabs: &mut Slabs, layout: Layout) -> *mut u8 {
        // SAFETY: acquire transfers a new writable page.
        let slot = unsafe { slabs.alloc(layout, acquire) };
        assert!(!slot.is_null());
        assert!(slot.addr().is_multiple_of(layout.align()));
        slot
    }

    fn put(slabs: &mut Slabs, slot: *mut u8, layout: Layout) -> Option<usize> {
        // SAFETY: The tests return each live slot with its original layout.
        let page = unsafe { slabs.dealloc(slot, layout) }?;
        let address = page.addr();
        release(page);
        Some(address)
    }

    fn page_address(slot: *mut u8) -> usize {
        slot.addr() & !(PAGE_SIZE - 1)
    }

    #[test]
    fn rejects_unsupported_layouts_and_handles_acquisition_failure() {
        let mut slabs = Slabs::new();
        let supported = Layout::from_size_align(2048, 2048).unwrap();
        let oversized = Layout::from_size_align(2049, 1).unwrap();
        let overaligned = Layout::from_size_align(1, 4096).unwrap();
        assert!(Slabs::supports(supported));
        assert!(!Slabs::supports(oversized));
        assert!(!Slabs::supports(overaligned));
        // SAFETY: The failing acquisition returns null. Unsupported requests
        // leave before acquisition.
        unsafe {
            assert!(slabs.alloc(oversized, null_mut).is_null());
            assert!(slabs.alloc(overaligned, null_mut).is_null());
            assert!(slabs.alloc(supported, null_mut).is_null());
        }

        let slot = take(&mut slabs, supported);
        assert_eq!(put(&mut slabs, slot, supported), Some(page_address(slot)));
    }

    #[test]
    fn alignments_and_writes_do_not_overlap_slab_metadata() {
        let mut slabs = Slabs::new();
        let mut live = Vec::new();
        for align in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048] {
            for size in [0, 1, 7, 8, 9, 31, 63, 1000, 1024, 1025, 2047, 2048] {
                let layout = Layout::from_size_align(size, align).unwrap();
                let slot = take(&mut slabs, layout);
                let value = live.len() as u8;
                // SAFETY: This slot is writable for size bytes.
                unsafe { slot.write_bytes(value, size) };
                live.push((slot, layout, value));
            }
        }
        while let Some((slot, layout, value)) = live.pop() {
            // SAFETY: The slot is still live and has initialized contents.
            let contents = unsafe { core::slice::from_raw_parts(slot, layout.size()) };
            assert!(contents.iter().all(|&byte| byte == value));
            put(&mut slabs, slot, layout);
        }
        assert!(slabs.partial.iter().all(|head| head.is_null()));
    }

    #[test]
    fn empty_partial_pages_unlink_at_head_middle_and_tail() {
        let mut slabs = Slabs::new();
        let layout = Layout::from_size_align(1024, 1024).unwrap();
        let mut slots = [[null_mut(); 3]; 4];
        for page in &mut slots {
            for slot in page {
                *slot = take(&mut slabs, layout);
            }
        }

        for page in &slots {
            assert_eq!(put(&mut slabs, page[0], layout), None);
        }
        for index in [1, 0] {
            let page = slots[index];
            assert_eq!(put(&mut slabs, page[1], layout), None);
            assert_eq!(
                put(&mut slabs, page[2], layout),
                Some(page_address(page[2]))
            );
        }

        // SAFETY: The two remaining partial pages each have a recycled slot.
        unsafe {
            assert_eq!(slabs.alloc(layout, null_mut), slots[3][0]);
            assert_eq!(slabs.alloc(layout, null_mut), slots[2][0]);
            assert!(slabs.alloc(layout, null_mut).is_null());
        }
        for index in [2, 3] {
            let page = slots[index];
            assert_eq!(put(&mut slabs, page[0], layout), None);
            assert_eq!(put(&mut slabs, page[1], layout), None);
            assert_eq!(
                put(&mut slabs, page[2], layout),
                Some(page_address(page[2]))
            );
        }
        assert!(slabs.partial.iter().all(|head| head.is_null()));
    }

    #[test]
    fn mixed_operations_return_every_acquired_page_once() {
        let mut slabs = Slabs::new();
        let mut pages = BTreeSet::new();
        let mut live = Vec::<(*mut u8, Layout, u8)>::new();
        let mut seed = 18_u32;

        for iteration in 0..4000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let value = seed as usize;
            if value % 3 == 0 && !live.is_empty() {
                let index = (value >> 8) % live.len();
                let (slot, layout, byte) = live.swap_remove(index);
                // SAFETY: The slot is still live and initialized.
                let contents = unsafe { core::slice::from_raw_parts(slot, layout.size()) };
                assert!(contents.iter().all(|&entry| entry == byte));
                if let Some(page) = put(&mut slabs, slot, layout) {
                    assert!(pages.remove(&page));
                }
            } else {
                let align = 1 << (value % 12);
                let size = 1 + (value >> 12) % 2048;
                let layout = Layout::from_size_align(size, align).unwrap();
                // SAFETY: The closure transfers a new writable page.
                let slot = unsafe {
                    slabs.alloc(layout, || {
                        let page = acquire();
                        assert!(pages.insert(page.addr()));
                        page
                    })
                };
                assert!(!slot.is_null());
                assert!(slot.addr().is_multiple_of(align));
                let byte = iteration as u8;
                // SAFETY: The newly allocated slot is writable for size bytes.
                unsafe { slot.write_bytes(byte, size) };
                live.push((slot, layout, byte));
            }
        }

        while let Some((slot, layout, _)) = live.pop() {
            if let Some(page) = put(&mut slabs, slot, layout) {
                assert!(pages.remove(&page));
            }
        }
        assert!(pages.is_empty());
        assert!(slabs.partial.iter().all(|head| head.is_null()));
    }
}
