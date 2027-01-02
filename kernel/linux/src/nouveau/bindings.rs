//! Software VM_BIND state for one Nouveau open file description.
//!
//! A plan owns its backing references and leaves the current snapshot intact.
//! The caller serializes plans and installs an accepted snapshot after any
//! required page-table updates and TLB invalidation succeed.
//!
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_exec.c
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_uvmm.c

extern crate alloc;

use self::alloc::vec::Vec;
use super::{
    device::VA_END,
    submit::{BindOp, MAX_BIND_OPS},
};

const ENOENT: i32 = 2;
const ENOMEM: i32 = 12;
const EINVAL: i32 = 22;
const ENOSPC: i32 = 28;
const PAGE: u64 = 4096;

pub const MAX_BINDINGS: usize = 8192;
pub const MAX_SPARSE_RANGES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Range {
    pub addr: u64,
    pub bytes: u64,
}

impl Range {
    fn new(addr: u64, bytes: u64) -> Result<Self, i32> {
        let range = Self::checked(addr, bytes)?;
        if !addr.is_multiple_of(PAGE) || !bytes.is_multiple_of(PAGE) {
            return Err(EINVAL);
        }
        Ok(range)
    }

    fn checked(addr: u64, bytes: u64) -> Result<Self, i32> {
        if bytes == 0 || addr.checked_add(bytes).is_none_or(|end| end > VA_END) {
            return Err(EINVAL);
        }
        Ok(Self { addr, bytes })
    }

    fn end(self) -> u64 {
        self.addr + self.bytes
    }

    fn contains(self, other: Self) -> bool {
        self.addr <= other.addr && other.end() <= self.end()
    }
}

/// A memory-backed region. The handle is diagnostic; the owned backing
/// remains authoritative even if the GEM handle is closed or recycled.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding<T> {
    pub addr: u64,
    pub bytes: u64,
    pub handle: u32,
    pub offset: u64,
    pub kind: u8,
    pub gpu_cacheable: bool,
    pub backing: T,
}

impl<T> Binding<T> {
    fn end(&self) -> u64 {
        self.addr + self.bytes
    }

    fn span(&self, addr: u64, end: u64) -> Span<'_, T> {
        Span {
            addr,
            bytes: end - addr,
            handle: self.handle,
            offset: self.offset + (addr - self.addr),
            kind: self.kind,
            gpu_cacheable: self.gpu_cacheable,
            backing: &self.backing,
        }
    }
}

impl<T: Clone> Binding<T> {
    fn fragment(&self, addr: u64, end: u64) -> Self {
        let part = self.span(addr, end);
        Self {
            addr: part.addr,
            bytes: part.bytes,
            handle: part.handle,
            offset: part.offset,
            kind: part.kind,
            gpu_cacheable: part.gpu_cacheable,
            backing: part.backing.clone(),
        }
    }
}

/// A view of a binding at a requested VA. offset is relative to the full BO.
#[derive(Debug)]
pub struct Span<'a, T> {
    pub addr: u64,
    pub bytes: u64,
    pub handle: u32,
    pub offset: u64,
    pub kind: u8,
    pub gpu_cacheable: bool,
    pub backing: &'a T,
}

pub struct Bindings<T> {
    mapped: Vec<Binding<T>>,
    sparse: Vec<Range>,
    // Driver-owned syncpoint aliases live outside all BO ranges. A
    // replacement binding plan must preserve them across VM rebuilds.
    syncpoints: Vec<u32>,
}

impl<T> Default for Bindings<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Bindings<T> {
    pub const fn new() -> Self {
        Self {
            mapped: Vec::new(),
            sparse: Vec::new(),
            syncpoints: Vec::new(),
        }
    }

    pub fn syncpoints(&self) -> &[u32] {
        &self.syncpoints
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(crate) fn syncpoints_mut(&mut self) -> &mut Vec<u32> {
        &mut self.syncpoints
    }

    /// Disjoint memory-backed ranges, sorted by increasing VA.
    pub fn bindings(&self) -> &[Binding<T>] {
        &self.mapped
    }

    /// Sparse reservations sorted by increasing VA. Backed bindings may
    /// occupy portions of a reservation and take precedence there.
    pub fn sparse_ranges(&self) -> &[Range] {
        &self.sparse
    }

    /// Resolve the VA and expose the contiguous remainder of this binding.
    pub fn lookup(&self, addr: u64) -> Option<Span<'_, T>> {
        let binding = &self.mapped[self.containing(addr)?];
        Some(binding.span(addr, binding.end()))
    }

    /// Check that every byte is backed, then visit the constituent spans
    /// in increasing address order. Holes and unbacked sparse pages return
    /// ENOENT before calling the visitor.
    pub fn walk(
        &self,
        addr: u64,
        bytes: u64,
        mut visit: impl FnMut(Span<'_, T>) -> Result<(), i32>,
    ) -> Result<(), i32> {
        let range = Range::checked(addr, bytes)?;
        let first = self.containing(addr).ok_or(ENOENT)?;
        let past_end = self
            .mapped
            .partition_point(|entry| entry.addr < range.end());
        let bindings = &self.mapped[first..past_end];

        let mut covered = addr;
        for entry in bindings {
            if entry.addr > covered {
                return Err(ENOENT);
            }
            covered = entry.end();
        }
        if covered < range.end() {
            return Err(ENOENT);
        }

        for entry in bindings {
            visit(entry.span(addr.max(entry.addr), range.end().min(entry.end())))?;
        }
        Ok(())
    }

    fn containing(&self, addr: u64) -> Option<usize> {
        let next = self.mapped.partition_point(|entry| entry.addr <= addr);
        let index = next.checked_sub(1)?;
        (addr < self.mapped[index].end()).then_some(index)
    }
}

impl<T: Clone> Bindings<T> {
    /// Compute a replacement snapshot in request order. Lookup returns an
    /// owned reference and the logical BO length. The caller validates the
    /// placement and supported GPU PTE kind when realizing the plan.
    pub fn plan(
        &self,
        operations: &[BindOp],
        lookup: impl FnMut(u32) -> Result<(T, u64), i32>,
    ) -> Result<Self, i32> {
        self.plan_with_cache(operations, false, lookup)
    }

    // Tegra MAP_BUFFER_EX sets the L2 policy on the binding, not the
    // dma-buf. Keep this separate from the NVK kind and access modes.
    pub(crate) fn plan_with_cache(
        &self,
        operations: &[BindOp],
        gpu_cacheable: bool,
        mut lookup: impl FnMut(u32) -> Result<(T, u64), i32>,
    ) -> Result<Self, i32> {
        if operations.len() > MAX_BIND_OPS {
            return Err(EINVAL);
        }

        let mut planned = Self {
            mapped: copy_vec(&self.mapped)?,
            sparse: copy_vec(&self.sparse)?,
            syncpoints: copy_vec(&self.syncpoints)?,
        };
        // A released sparse region keeps blocking new maps over its extent
        // for the remainder of this VM_BIND batch.
        let mut released = Vec::new();

        for &operation in operations {
            match operation {
                BindOp::Map {
                    addr,
                    bytes,
                    handle,
                    offset,
                    kind,
                } => {
                    let range = Range::new(addr, bytes)?;
                    if sparse_overlap(&released, range).is_some() {
                        return Err(EINVAL);
                    }
                    if sparse_overlap(&planned.sparse, range)
                        .is_some_and(|index| !planned.sparse[index].contains(range))
                    {
                        return Err(ENOSPC);
                    }
                    if handle == 0 || !offset.is_multiple_of(PAGE) {
                        return Err(EINVAL);
                    }
                    let end = offset.checked_add(bytes).ok_or(EINVAL)?;
                    let (backing, size) = lookup(handle)?;
                    if end > size {
                        return Err(EINVAL);
                    }

                    planned.replace(
                        range,
                        Some(Binding {
                            addr,
                            bytes,
                            handle,
                            offset,
                            kind,
                            gpu_cacheable,
                            backing,
                        }),
                    )?;
                }
                BindOp::ReserveSparse { addr, bytes } => {
                    let range = Range::new(addr, bytes)?;
                    if sparse_overlap(&released, range).is_some()
                        || sparse_overlap(&planned.sparse, range).is_some()
                        || !planned.overlap(range).is_empty()
                    {
                        return Err(ENOSPC);
                    }

                    insert_sparse(&mut planned.sparse, range, MAX_SPARSE_RANGES)?;
                }
                BindOp::Unmap { addr, bytes } => {
                    let range = Range::new(addr, bytes)?;
                    planned.replace(range, None)?;
                }
                BindOp::ReleaseSparse { addr, bytes } => {
                    let range = Range::new(addr, bytes)?;
                    let index = planned
                        .sparse
                        .binary_search_by_key(&addr, |entry| entry.addr)
                        .map_err(|_| ENOENT)?;
                    if planned.sparse[index] != range {
                        return Err(ENOENT);
                    }

                    insert_sparse(&mut released, range, MAX_BIND_OPS)?;
                    planned.replace(range, None)?;
                    planned.sparse.remove(index);
                }
            }
        }
        Ok(planned)
    }

    fn overlap(&self, range: Range) -> core::ops::Range<usize> {
        let first = self
            .mapped
            .partition_point(|entry| entry.end() <= range.addr);
        let end = self
            .mapped
            .partition_point(|entry| entry.addr < range.end());
        first..end
    }

    /// Remove every intersection, retaining at most one fragment at each
    /// edge. If present, put the new mapping between the fragments.
    fn replace(&mut self, range: Range, map: Option<Binding<T>>) -> Result<(), i32> {
        let affected = self.overlap(range);
        let start = affected.start;
        let existing = &self.mapped[affected.clone()];

        let left = existing
            .first()
            .filter(|entry| entry.addr < range.addr)
            .map(|entry| entry.fragment(entry.addr, range.addr));
        let right = existing
            .last()
            .filter(|entry| entry.end() > range.end())
            .map(|entry| entry.fragment(range.end(), entry.end()));

        let replacements = [left, map, right];
        let inserted = replacements.iter().flatten().count();
        let new_len = self.mapped.len() - affected.len() + inserted;
        if new_len > MAX_BINDINGS {
            return Err(ENOSPC);
        }
        self.mapped
            .try_reserve(new_len.saturating_sub(self.mapped.len()))
            .map_err(|_| ENOMEM)?;

        drop(self.mapped.drain(affected));
        for (i, entry) in replacements.into_iter().flatten().enumerate() {
            self.mapped.insert(start + i, entry);
        }
        Ok(())
    }
}

fn sparse_overlap(ranges: &[Range], target: Range) -> Option<usize> {
    let first = ranges.partition_point(|entry| entry.end() <= target.addr);
    ranges
        .get(first)
        .filter(|entry| entry.addr < target.end())
        .map(|_| first)
}

fn insert_sparse(ranges: &mut Vec<Range>, range: Range, limit: usize) -> Result<(), i32> {
    if ranges.len() >= limit {
        return Err(ENOSPC);
    }
    let index = ranges.partition_point(|entry| entry.addr < range.addr);
    ranges.try_reserve(1).map_err(|_| ENOMEM)?;
    ranges.insert(index, range);
    Ok(())
}

fn copy_vec<T: Clone>(entries: &[T]) -> Result<Vec<T>, i32> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(entries.len()).map_err(|_| ENOMEM)?;
    copy.extend_from_slice(entries);
    Ok(copy)
}
