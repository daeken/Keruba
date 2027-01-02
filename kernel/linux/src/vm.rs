//! Linux mappings, image protections, and the upward-growing brk.
//! Private pages are eager snapshots with reservations past EOF.
//! Anonymous mappings can be shared on all profiles. Large roots add tmpfs and ext4.

#[cfg(all(keruba_runtime, feature = "server-root"))]
use crate::memory::TextMapping;
use crate::{Kernel, memory::Perm, sysfs::O_PATH};
use keruba_linux::{
    elf::{INTERP_BASE, INTERP_END},
    fd::Target,
    layout::PAGE,
    vfs::Result,
};

/// All users of a translation root share its heap bounds. Sending the
/// root to a worker temporarily removes it from CPU 0's addressable set.
pub(crate) struct Vm {
    pub space: Option<crate::memory::Space>,
    search: placement::Search,
    floor: usize,
    brk: usize,
}
impl Vm {
    pub fn new(space: crate::memory::Space, brk: usize) -> Self {
        Self {
            space: Some(space),
            search: placement::Search::EMPTY,
            floor: brk,
            brk,
        }
    }
    pub fn fork(&self, space: crate::memory::Space) -> Self {
        Self {
            space: Some(space),
            search: placement::Search::EMPTY,
            floor: self.floor,
            brk: self.brk,
        }
    }
    pub fn space(&self) -> &crate::memory::Space {
        self.space.as_ref().expect("root on worker")
    }
    /// The last page belongs to the heap even for a byte-granular break.
    /// Never admit ELF pages below the floor or the unallocated gap above.
    fn heap_span(&self, start: usize, bytes: usize) -> bool {
        heap::inside(self.floor, self.brk, start, bytes)
    }

    fn space_mut(&mut self) -> &mut crate::memory::Space {
        self.space.as_mut().expect("root on worker")
    }
}

// The developer guest leaves the low ELF/interpreter and stack addresses
// alone. Skip the entire supervisor window when allocating mmap regions.
#[cfg(any(feature = "bootstrap", keruba_runtime))]
pub(crate) const START: usize = crate::memory::HIGH_USER_START;
#[cfg(any(feature = "bootstrap", keruba_runtime))]
pub(crate) const END: usize = crate::memory::USER_LIMIT;
#[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
pub(crate) const START: usize = INTERP_END;
#[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
pub(crate) const END: usize = MAP32_END;

// The low x86 mmap arena stays between the interpreter and the stack,
// below supervisor addresses. Ordinary runtime allocations still start high.
pub(crate) const MAP32_START: usize = INTERP_END;
pub(crate) const MAP32_END: usize = 0x3800_0000;
pub(crate) const MAP_32BIT: usize = 0x40;
pub(crate) const LOW_MMAP_BYTES: usize = if cfg!(all(keruba_x86, keruba_runtime)) {
    MAP32_END - MAP32_START
} else {
    0
};

mod heap;
mod placement;
#[cfg(keruba_file_alias)]
mod remap;
#[cfg(feature = "disk")]
mod snapshot;
use heap::{HEAP_END, rounded_end};
const _: () = {
    assert!(PAGE == heap::PAGE && HEAP_END <= INTERP_BASE);
    assert!(HEAP_END == keruba_linux::elf::MAIN_END);
    assert!(MAP32_END <= crate::exec::STACK_TOP - crate::exec::STACK_SIZE);
    assert!(MAP32_END <= 1 << 31);
};
const FIXED: usize = 0x10;
const ANON: usize = 0x20;
const NOREPLACE: usize = 0x100000;
// The native x86 adapter can honor MAP_32BIT with this mapping arena.
#[cfg(all(keruba_x86, not(any(feature = "bootstrap", keruba_runtime))))]
const _: () = assert!(END <= 1 << 31);

fn protection(prot: usize) -> Result<Perm> {
    match prot {
        0 => Ok(Perm::None),
        1 => Ok(Perm::Read),
        2 | 3 => Ok(Perm::Write),
        4 | 5 => Ok(Perm::Execute),
        6 | 7 => Err(13),
        _ => Err(22),
    }
}
pub(crate) fn mmap_span(start: usize, end: usize) -> bool {
    start < end
        && ((start >= START && end <= END)
            || (LOW_MMAP_BYTES != 0 && start >= MAP32_START && end <= MAP32_END))
}

fn bounds(start: usize, len: usize) -> Result<usize> {
    let end = rounded_end(start, len)?;
    if !mmap_span(start, end) {
        return Err(12);
    }
    Ok(end)
}

#[cfg(keruba_dynamic_ram)]
struct SnapshotPage {
    bytes: [u8; PAGE],
    len: usize,
}

#[cfg(keruba_dynamic_ram)]
impl AsRef<[u8]> for SnapshotPage {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[cfg(keruba_dynamic_ram)]
fn map_file_snapshot(
    memory: &mut crate::memory::Memory,
    space: &mut crate::memory::Space,
    file: keruba_linux::vfs::FileView<'_>,
    range: core::ops::Range<usize>,
    offset: usize,
    perm: Perm,
    replace: bool,
) -> Result<()> {
    let backed = file.len().saturating_sub(offset).min(range.len());
    memory.map_private(space, range, perm, backed, replace, |off| {
        let mut page = SnapshotPage {
            bytes: [0; PAGE],
            len: PAGE.min(backed - off),
        };
        assert_eq!(
            file.read(offset + off, &mut page.bytes[..page.len]),
            page.len
        );
        page
    })
}

impl Kernel<'_> {
    fn brk(&mut self, want: usize) -> usize {
        let t = &mut self.spaces[self.tasks[self.current].mm];
        let old = t.brk;
        if want < t.floor || want > HEAP_END {
            return old;
        }
        let before = old.next_multiple_of(PAGE);
        let after = want.next_multiple_of(PAGE);
        let space = t.space_mut();
        let done = if after > before {
            self.memory.map(space, before, after, Perm::Write, &[])
        } else if before > after {
            self.memory.unmap(space, after, before)
        } else {
            Ok(())
        };
        if done.is_err() {
            return old;
        }
        t.brk = want;
        want
    }
    fn mmap(&mut self, a: [usize; 6]) -> Result<usize> {
        let [hint, len, prot, flags, fd, offset] = a;
        if len == 0 || !offset.is_multiple_of(PAGE) {
            return Err(22);
        }
        let map32_flag = if LOW_MMAP_BYTES != 0 { MAP_32BIT } else { 0 };
        let shared = flags & 3 == 1 && (flags & ANON != 0 || cfg!(keruba_file_alias));
        if (!shared && flags & 3 != 2)
            || flags
                & !(3 | FIXED | ANON | NOREPLACE | 0x4000 | 0x20000 | 0x8000 | 0x800 | map32_flag)
                != 0
        {
            return Err(95);
        }
        let perm = protection(prot)?;
        let bytes = rounded_end(0, len)?;
        let fixed = flags & (FIXED | NOREPLACE) != 0;
        let arena = if !fixed && flags & map32_flag != 0 {
            MAP32_START..MAP32_END
        } else {
            START..END
        };
        if bytes > arena.len() {
            return Err(12);
        }
        let file = if flags & ANON != 0 {
            if perm == Perm::Execute {
                return Err(13);
            }
            None
        } else {
            let Target::File(node) = self.fd_target(fd as i32)? else {
                return Err(19);
            };
            let access = self.files.getfl(self.fds(), fd as i32)?;
            if access & O_PATH != 0 {
                return Err(9);
            }
            if !matches!(access & 3, 0 | 2) {
                return Err(13);
            }
            if perm == Perm::Execute && self.fs.noexec(node) {
                return Err(1);
            }
            Some(node)
        };
        // A DRM mmap offset names a private shmem object in this file
        // description. The shared-file cache holds its own backing reference.
        #[cfg(feature = "xavier-kms")]
        let (file, offset) = if let Some(card) = file.and_then(|n| self.drm_for(Target::File(n))) {
            if !shared || perm == Perm::Execute {
                return Err(22);
            }
            let ofd = self.files.drm_ofd(self.fds(), fd as i32)?;
            let (backing, base) = card.mapping_for(ofd, offset as u64, bytes)?;
            (Some(backing), base)
        } else {
            (file, offset)
        };
        #[cfg(keruba_gv11b_gr)]
        let render = if let Some(node) = file {
            if self.files.prime.nvmap_pending(node) {
                return Err(19);
            }
            let endpoint = self
                .files
                .nvgpu
                .as_ref()
                .and_then(|drv| drv.endpoint(Target::File(node)));
            // KMS mmap cookies resolve to the backing inode above. A dma-buf
            // fd names that same inode directly. Both use the render VM's
            // frames and can outlive every handle which created the aliases.
            let mapping = if let Some(endpoint) = endpoint {
                use keruba_linux::nvgpu::{Service, discovery::Endpoint};
                if endpoint != Service::Control(Endpoint::Gpu) {
                    return Err(19);
                }
                if !shared || offset != 0 || bytes != PAGE || perm == Perm::Execute {
                    return Err(22);
                }
                if self.files.getfl(self.fds(), fd as i32)? & 3 != 2 {
                    return Err(13);
                }
                // Per-control coherent memory. No guest-visible CPU alias to
                // the hardware BAR, runlist, or the physical USERD.
                let ofd = self.files.nvgpu_control_ofd(self.fds(), fd as i32)?;
                let page = self
                    .files
                    .nvgpu
                    .as_mut()
                    .ok_or(19)?
                    .control_page(ofd, |bytes| self.memory.allocate_gpu_pages(bytes))?;
                self.uart.write_args(format_args!(
                    "Keruba nvgpu mapped control notification page\n"
                ));
                Some((*page, 0))
            } else if let Some(buffer) = self.files.prime.get(node) {
                Some((*buffer.pages, offset as u64))
            } else {
                self.render_mapping(fd as i32, offset as u64, bytes)?
            };
            if mapping.is_some() && (!shared || perm == Perm::Execute) {
                return Err(22);
            }
            let may_write = self.files.getfl(self.fds(), fd as i32)? & 2 != 0;
            mapping.map(|(id, off)| (id, off, may_write))
        } else {
            None
        };
        let replace = flags & FIXED != 0 && flags & NOREPLACE == 0;
        let mut start = if fixed { hint } else { hint & !(PAGE - 1) };
        // A private anonymous MAP_FIXED inside the current brk range can
        // replace a heap page with a guard. Use the resident private path
        // even for PROT_NONE. The sparse bitmap only covers the mmap arena.
        // A later mprotect must expose zero bytes, never the old contents.
        let mm = self.task().mm;
        if fixed && !shared && file.is_none() && self.spaces[mm].heap_span(start, bytes) {
            let s = self.spaces[mm].space_mut();
            if !replace
                && (start..start + bytes)
                    .step_by(PAGE)
                    .any(|va| self.memory.mapped(s, va))
            {
                return Err(17);
            }
            self.memory
                .map_private(s, start..start + bytes, perm, bytes, replace, |_| &[])?;
            return Ok(start);
        }
        let s = self.spaces[mm].space();
        let clear = |at: usize| {
            bounds(at, bytes).is_ok_and(|end| {
                (fixed || (at >= arena.start && end <= arena.end))
                    && (at..end).step_by(PAGE).all(|v| !self.memory.mapped(s, v))
            })
        };
        // Query the existing user leaves before the cache uses its mutable
        // supervisor scratch mapping to flush an overlapping file page.
        #[cfg(feature = "disk")]
        let overlap = replace && file.is_some() && !shared && !clear(start);
        if fixed {
            bounds(start, bytes)?;
            if !replace && !clear(start) {
                return Err(17);
            }
            // A failed replacement can leave a hole after moving old pages.
            // Forget the covered prefix before the first possible change.
            if replace {
                self.spaces[mm].search.reopen(start);
            }
        } else if !clear(start) {
            let mut search = self.spaces[mm].search;
            start = search
                .find(arena, bytes, |va| self.memory.mapped(s, va))
                .ok_or(12)?;
            // Save only the observed occupied prefix. If population fails
            // the candidate is still eligible on the next call.
            self.spaces[mm].search = search;
        }
        #[cfg(keruba_gv11b_gr)]
        if let Some((id, offset, may_write)) = render {
            let space = self.spaces[mm].space_mut();
            self.memory.map_gpu_pages(
                space,
                start..start + bytes,
                id,
                offset,
                perm,
                may_write,
                replace,
            )?;
            return Ok(start);
        }
        if shared && file.is_none() {
            let space = self.spaces[self.tasks[self.current].mm].space_mut();
            self.memory
                .map_shared_anonymous(space, start..start + bytes, perm, replace)?;
            return Ok(start);
        }
        #[cfg(keruba_file_alias)]
        if let Some(node) = file {
            let range = start..start + bytes;
            if shared {
                let access = self.files.getfl(self.fds(), fd as i32)?;
                let writable = access & 3 == 2;
                let map = crate::memory::Mapping {
                    range,
                    node,
                    offset,
                    perm,
                    writable,
                    replace,
                };
                let space = self.spaces[self.tasks[self.current].mm].space_mut();
                if self.fs.on_ext4(node) {
                    self.memory
                        .map_shared_disk(space, &mut self.fs, &mut self.disk, map)?;
                } else {
                    self.memory.map_shared(space, &mut self.fs, map)?;
                }
                return Ok(start);
            }
            self.memory
                .flush_shared(&mut self.fs, node, offset..offset.saturating_add(bytes));
        }
        #[cfg(feature = "disk")]
        if let Some(node) = file
            && self.fs.ext4_unloaded(node)
        {
            self.map_disk_snapshot(node, start, bytes, offset, perm, overlap)?;
            return Ok(start);
        }
        let s = self.spaces[self.tasks[self.current].mm].space_mut();
        if let Some(node) = file {
            #[cfg(keruba_dynamic_ram)]
            {
                let file = self.fs.file_view(node)?;
                #[cfg(all(keruba_runtime, feature = "server-root"))]
                if perm == Perm::Execute
                    && self.memory.map_runtime_text(
                        s,
                        TextMapping {
                            range: start..start + bytes,
                            node,
                            offset,
                            backed: file.len().saturating_sub(offset).min(bytes),
                            replace,
                        },
                        |_, off, out| {
                            assert_eq!(file.read(offset + off, out), out.len());
                            Ok(())
                        },
                    )?
                {
                    return Ok(start);
                }
                map_file_snapshot(
                    &mut self.memory,
                    s,
                    file,
                    start..start + bytes,
                    offset,
                    perm,
                    replace,
                )?;
            }
            #[cfg(not(keruba_dynamic_ram))]
            {
                let data = self.fs.regular(node)?;
                let offset = offset.min(data.len());
                let data = &data[offset..];
                let backed = data.len().min(bytes);
                #[cfg(feature = "server-root")]
                if perm == Perm::Execute
                    && self.memory.map_text(
                        s,
                        start..start + bytes,
                        node,
                        offset,
                        &data[..backed],
                        replace,
                    )?
                {
                    return Ok(start);
                }
                self.memory
                    .map_private(s, start..start + bytes, perm, backed, replace, |off| {
                        &data[off..backed.min(off + PAGE)]
                    })?;
            }
        } else {
            self.memory
                .map_anonymous(s, start..start + bytes, perm, replace)?;
        }
        Ok(start)
    }
    #[cfg(feature = "disk")]
    fn map_disk_snapshot(
        &mut self,
        node: keruba_linux::vfs::Node,
        start: usize,
        bytes: usize,
        offset: usize,
        perm: Perm,
        overlap: bool,
    ) -> Result<()> {
        let size = self.fs.stat(node)?.size;
        let backed = size.saturating_sub(offset as u64).min(bytes as u64) as usize;
        let read_range = |off: usize,
                          out: &mut [u8],
                          media: &mut dyn crate::disk::Media,
                          _mem: &mut crate::memory::Memory| {
            let count = out.len().min(backed - off);
            let read =
                self.fs
                    .read_ext4_range(node, media, (offset + off) as u64, &mut out[..count])?;
            if read != count {
                return Err(5);
            }
            #[cfg(keruba_file_alias)]
            _mem.overlay_disk_pages(&self.fs, node, offset + off, &mut out[..count]);
            Ok(())
        };
        let s = self.spaces[self.tasks[self.current].mm].space_mut();
        #[cfg(all(keruba_runtime, feature = "server-root"))]
        if perm == Perm::Execute
            && self.memory.map_runtime_text(
                s,
                TextMapping {
                    range: start..start + bytes,
                    node,
                    offset,
                    backed,
                    replace: overlap,
                },
                |memory, off, out| read_range(off, out, self.disk.media, memory),
            )?
        {
            return Ok(());
        }
        snapshot::Private {
            range: start..start + bytes,
            perm,
            backed,
            replace: overlap,
        }
        .map(
            &mut self.memory,
            s,
            self.disk.staging,
            |memory, off, out| read_range(off, out, self.disk.media, memory),
        )
    }
    pub(crate) fn vm_call(&mut self, n: usize, a: [usize; 6]) -> Result<usize> {
        match n {
            214 => Ok(self.brk(a[0])),
            215 => {
                let end = rounded_end(a[0], a[1])?;
                let vm = &mut self.spaces[self.tasks[self.current].mm];
                if !mmap_span(a[0], end) && !vm.heap_span(a[0], end - a[0]) {
                    return Err(12);
                }
                vm.search.reopen(a[0]);
                self.memory.unmap(vm.space_mut(), a[0], end)?;
                Ok(0)
            }
            #[cfg(keruba_file_alias)]
            216 => self.remap_shared(a),
            222 => self.mmap(a),
            #[cfg(keruba_file_alias)]
            227 => {
                const ASYNC: usize = 1;
                const INVALIDATE: usize = 2;
                const SYNC: usize = 4;
                let [start, len, flags, ..] = a;
                if !start.is_multiple_of(PAGE)
                    || flags & !(ASYNC | INVALIDATE | SYNC) != 0
                    || flags & (ASYNC | SYNC) == ASYNC | SYNC
                {
                    return Err(22);
                }
                if len != 0 {
                    let end = bounds(start, len)?;
                    let s = self.spaces[self.tasks[self.current].mm].space();
                    self.memory.sync_mapping(&mut self.fs, s, start, end)?;
                    // There is no background writeback worker. Commit the
                    // selected ext4 pages synchronously for either mode.
                    self.memory
                        .sync_disk_range(&mut self.fs, &mut self.disk, s, start..end)?;
                }
                Ok(0)
            }
            226 => {
                if a[1] == 0 {
                    return Ok(0);
                }
                if !a[0].is_multiple_of(PAGE) {
                    return Err(22);
                }
                let limit = match a[0] {
                    0x10000..HEAP_END => Some(HEAP_END),
                    INTERP_BASE..INTERP_END => Some(INTERP_END),
                    _ => None,
                };
                let end = if let Some(limit) = limit {
                    a[0].checked_add(a[1])
                        .and_then(|v| v.checked_next_multiple_of(PAGE))
                        .filter(|v| *v <= limit)
                        .ok_or(12)?
                } else {
                    bounds(a[0], a[1])?
                };
                self.memory.protect(
                    self.spaces[self.tasks[self.current].mm].space_mut(),
                    a[0],
                    end,
                    protection(a[2])?,
                )?;
                Ok(0)
            }
            _ => Err(38),
        }
    }
}

#[cfg(all(test, keruba_dynamic_disk))]
#[test]
fn sparse_memfd_private_snapshot_copies_holes_and_resident_bytes() {
    use keruba_linux::vfs::Vfs;

    let mut fs = Vfs::new_disk_heap(|| (32 << 20, 32 << 20));
    let file = fs.memfd(b"sparse", 0).unwrap().node();
    let far = (8usize << 30) + PAGE;
    assert_eq!(
        fs.write(file, far as u64, b"tail", false),
        Ok((4, (far + 4) as u64))
    );

    let mut memory = crate::memory::test_bank();
    let mut space = memory.space().unwrap();
    memory.activate(&space);
    map_file_snapshot(
        &mut memory,
        &mut space,
        fs.file_view(file).unwrap(),
        START..START + 2 * PAGE,
        far - PAGE,
        Perm::Read,
        false,
    )
    .unwrap();
    let mut sample = [0xff; 8];
    memory.read(&space, START + PAGE - 2, &mut sample).unwrap();
    assert_eq!(&sample, b"\0\0tail\0\0");

    fs.truncate(file, 0).unwrap();
    assert_eq!(fs.blocks(file), Ok(0));
    memory.read(&space, START + PAGE - 2, &mut sample).unwrap();
    assert_eq!(&sample, b"\0\0tail\0\0");
    memory.destroy(space);
    memory.assert_drained();
}
