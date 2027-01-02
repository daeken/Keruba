//! File-cache windows. Only the management CPU handles file-cache writes.
//! Each published alias must agree with the software page table, including
//! its access bits. Mutable cache pages can never be executed. Immutable
//! text snapshots have distinct physical storage and no writable user tag.
use super::super::shared::Entry;
#[cfg(not(any(keruba_x86, keruba_runtime)))]
use super::RO;
#[cfg(not(keruba_runtime))]
use super::{KERNEL, Perm, layout};
use super::{Mmu, PAGE, clear_leaf, publish};

impl Mmu {
    #[cfg(all(keruba_x86, not(keruba_runtime)))]
    fn location(&self, index: usize) -> usize {
        let va = layout::shared_cache_address(index).expect("shared cache index");
        let block = (va - super::OFFSET) / super::BLOCK;
        assert_eq!(
            self.tables.ram.get(block),
            (block * super::BLOCK) as u64 | KERNEL | super::HUGE
        );
        va
    }

    #[cfg(not(any(keruba_x86, keruba_runtime)))]
    fn location(&self, index: usize) -> usize {
        let pa = layout::shared_cache_address(index).expect("shared cache index");
        #[cfg(keruba_fixed_server)]
        if layout::SHARED_EXTRA.contains(&pa) {
            // Optional cache pages may be used only after CPU 0 has promoted
            // the containing block from read-only loader input.
            let block = pa / super::BLOCK;
            assert_eq!(
                self.tables.ram.get(block % 512),
                (block * super::BLOCK) as u64 | KERNEL | 1,
                "optional shared cache is disabled"
            );
        }
        pa
    }

    #[cfg(keruba_runtime)]
    fn shared_descriptor(&self, entry: Entry) -> u64 {
        super::dynamic::encode_leaf(entry.index(), entry.perm()).expect("managed shared frame")
    }

    #[cfg(keruba_runtime)]
    pub(in super::super) fn zero_shared(&mut self, frame: usize) {
        let address = super::dynamic::frame_address(frame).expect("managed shared frame");
        self.scratch_frame(address, |page| page.fill(0));
    }

    #[cfg(all(keruba_runtime, keruba_file_alias))]
    pub(in super::super) fn load_cache(&mut self, frame: usize, out: &mut [u8; PAGE]) {
        let address = super::dynamic::frame_address(frame).expect("managed file frame");
        self.scratch_frame(address, |page| out.copy_from_slice(page));
    }

    #[cfg(keruba_gv11b_gr)]
    pub(in super::super) fn read_record(&mut self, frame: usize, offset: usize, data: &mut [u8]) {
        let address = super::dynamic::frame_address(frame).expect("managed queue frame");
        self.scratch_frame(address, |page| {
            data.copy_from_slice(&page[offset..offset + data.len()])
        });
    }

    #[cfg(all(keruba_runtime, keruba_file_alias))]
    pub(in super::super) fn store_cache(&mut self, frame: usize, offset: usize, data: &[u8]) {
        let address = super::dynamic::frame_address(frame).expect("managed file frame");
        self.scratch_frame(address, |page| {
            page[offset..offset + data.len()].copy_from_slice(data)
        });
    }

    #[cfg(not(keruba_runtime))]
    fn shared_descriptor(&self, entry: Entry) -> u64 {
        #[cfg(keruba_fixed_server)]
        if let Some(index) = entry.text_index() {
            return super::text_leaf::encode(index, entry.perm()).expect("immutable snapshot");
        }
        #[cfg(keruba_x86)]
        let base = (self.location(entry.index()) - super::OFFSET) as u64;
        #[cfg(not(keruba_x86))]
        let base = self.location(entry.index()) as u64;
        #[cfg(keruba_x86)]
        const USER_PAGE: u64 = KERNEL | super::USER;
        #[cfg(keruba_x86)]
        const READ_ONLY: u64 = USER_PAGE & !2;
        #[cfg(not(keruba_x86))]
        // EL0 data, non-global, inner-shareable, UXN and PXN.
        const USER_PAGE: u64 = KERNEL | 0x843;
        #[cfg(not(keruba_x86))]
        const READ_ONLY: u64 = USER_PAGE | RO;
        match entry.perm() {
            Perm::None => base,
            Perm::Read => base | READ_ONLY,
            Perm::Write => base | USER_PAGE,
            Perm::Execute => unreachable!(),
        }
    }

    pub(in super::super) fn verify_alias(
        &self,
        slot: usize,
        region: usize,
        va: usize,
        entry: Entry,
    ) {
        let u = &self.tables.users[slot];
        let (directory, index) = u.user_directory(va);
        assert_eq!(directory.get(index), u.leaves[region].descriptor());
        assert_eq!(
            u.leaves[region].get(va / PAGE % 512),
            self.shared_descriptor(entry)
        );
    }

    pub(in super::super) fn add_alias(
        &mut self,
        slot: usize,
        region: usize,
        va: usize,
        entry: Entry,
    ) {
        let word = self.shared_descriptor(entry);
        let leaf = &mut self.tables.users[slot].leaves[region];
        let i = va / PAGE % 512;
        assert_eq!(leaf.get(i), 0);
        leaf.set(i, word);
        publish();
        self.verify_alias(slot, region, va, entry);
    }

    pub(in super::super) fn remove_alias(
        &mut self,
        slot: usize,
        region: usize,
        va: usize,
        entry: Entry,
    ) {
        self.verify_alias(slot, region, va, entry);
        clear_leaf(&mut self.tables.users[slot].leaves[region], va);
    }

    #[cfg(keruba_shared)]
    pub(in super::super) fn load_cache(&self, index: usize, out: &mut [u8; PAGE]) {
        // SAFETY: location checks the entire dedicated frame. CPU 0 alone
        // can access file bytes while user aliases are stopped.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.location(index) as *const u8,
                out.as_mut_ptr(),
                PAGE,
            )
        };
    }

    #[cfg(not(keruba_runtime))]
    pub(in super::super) fn store_cache(&mut self, index: usize, offset: usize, bytes: &[u8]) {
        assert!(offset <= PAGE && bytes.len() <= PAGE - offset);
        // SAFETY: caller holds the file-cache service on CPU 0 with all
        // alias users stopped. The source is ordinary kernel storage.
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (self.location(index) + offset) as *mut u8,
                bytes.len(),
            )
        };
    }

    #[cfg(not(keruba_runtime))]
    pub(in super::super) fn scrub_cache(&mut self, index: usize) {
        let ptr = self.location(index) as *mut u8;
        // SAFETY: every leaf for this frame has been withdrawn. The
        // physical window is disjoint from the image and boot inputs.
        unsafe { core::ptr::write_bytes(ptr, 0, PAGE) };
        super::sync_zero();
        for i in 0..PAGE / 8 {
            // SAFETY: a checked, aligned, privileged file frame.
            assert_eq!(
                unsafe { core::ptr::read_volatile(ptr.cast::<u64>().add(i)) },
                0
            );
        }
    }
}

#[cfg(all(keruba_runtime, feature = "server-root"))]
impl Mmu {
    pub(in super::super) fn same_runtime_text(&mut self, frame: usize, data: &[u8; PAGE]) -> bool {
        let address = super::dynamic::frame_address(frame).expect("managed text frame");
        self.read_scratch_frame(address, |saved| saved == data)
    }

    pub(in super::super) fn fill_runtime_text(&mut self, frame: usize, data: &[u8; PAGE]) {
        let address = super::dynamic::frame_address(frame).expect("managed text frame");
        self.scratch_frame(address, |page| page.copy_from_slice(data));
        super::sync_code();
    }

    pub(in super::super) fn scrub_runtime_text(&mut self, frame: usize) {
        let address = super::dynamic::frame_address(frame).expect("managed text frame");
        self.scratch_frame(address, |page| {
            page.fill(0);
            super::sync_zero();
            let words = page.as_ptr().cast::<u64>();
            // SAFETY: the final user leaf is gone. The checked scratch
            // frame is aligned and each volatile read lies within it.
            for i in 0..PAGE / 8 {
                assert_eq!(unsafe { core::ptr::read_volatile(words.add(i)) }, 0);
            }
        });
    }
}

#[cfg(keruba_fixed_server)]
impl Mmu {
    pub(in super::super) fn same_text(&self, index: usize, data: &[u8]) -> bool {
        assert!(index < layout::TEXT.len() / PAGE);
        let address = layout::TEXT.start + index * PAGE;
        // SAFETY: the whole frame has a read-only management mapping.
        // On q35 the final block has a different physical address.
        // The caller has an active immutable snapshot reference.
        let saved = unsafe { &*(address as *const [u8; PAGE]) };
        saved.starts_with(data) && saved[data.len()..].iter().all(|&b| b == 0)
    }

    pub(in super::super) fn fill_text(&mut self, index: usize, data: &[u8]) {
        let address = super::text_leaf::encode(index, Perm::None).expect("text frame");
        // Only a slot with no users can be initialized. Retire the sole
        // writable scratch alias before allowing executable publication.
        self.scratch_frame(address, |page| {
            page[..data.len()].copy_from_slice(data);
            page[data.len()..].fill(0);
        });
        super::sync_code();
    }

    pub(in super::super) fn clear_text(&mut self, index: usize) {
        let address = super::text_leaf::encode(index, Perm::None).expect("text frame");
        self.scratch_frame(address, |page| {
            page.fill(0);
            super::sync_zero();
            for i in 0..PAGE / 8 {
                // SAFETY: the checked frame is page-aligned and the last
                // alias has already been withdrawn and invalidated.
                assert_eq!(
                    unsafe { core::ptr::read_volatile(page.as_ptr().cast::<u64>().add(i)) },
                    0
                );
            }
        });
    }
}
