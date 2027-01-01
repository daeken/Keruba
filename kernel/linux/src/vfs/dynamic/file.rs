//! Heap-backed file bytes. The common packed file borrows a contiguous
//! prefix. Writes past wholly untouched pages allocate only written pages.
use super::{ENOSPC, ENXIO, Result, Vec, reserve};
use crate::layout::PAGE;

pub(in crate::vfs) struct Page {
    index: usize,
    bytes: Vec<u8>,
}

const INLINE_BYTES: usize = 16;

pub(in crate::vfs) enum HeapFile {
    Inline { bytes: [u8; INLINE_BYTES], len: u8 },
    Dense(Vec<u8>),
    Sparse { prefix: Vec<u8>, pages: Vec<Page> },
}

impl HeapFile {
    // The disk cache borrows a contiguous extent even for empty files.
    pub(in crate::vfs) const EMPTY: Self = if cfg!(keruba_dynamic_disk) {
        Self::Dense(Vec::new())
    } else {
        Self::Inline {
            bytes: [0; INLINE_BYTES],
            len: 0,
        }
    };

    pub(in crate::vfs) fn new(data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            return Ok(Self::EMPTY);
        }
        let mut bytes = Vec::new();
        reserve(&mut bytes, data.len())?;
        bytes.extend_from_slice(data);
        Ok(Self::Dense(bytes))
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn zeroed(len: usize) -> Result<Self> {
        Ok(Self::Dense(super::zeroed(len)?))
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn dense(&self) -> &[u8] {
        let Self::Dense(bytes) = self else {
            unreachable!("disk extent is contiguous")
        };
        bytes
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn dense_mut(&mut self) -> &mut [u8] {
        let Self::Dense(bytes) = self else {
            unreachable!("disk extent is contiguous")
        };
        bytes
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn grow_dense(&mut self, requested: usize, minimum: usize) -> Result<usize> {
        let Self::Dense(bytes) = self else {
            unreachable!("disk extent is contiguous")
        };
        let available = if reserve(bytes, requested.saturating_sub(bytes.len())).is_ok() {
            requested
        } else {
            requested.min(bytes.capacity())
        };
        if available < minimum {
            return Err(ENOSPC);
        }
        bytes.resize(bytes.len().max(available), 0);
        Ok(available)
    }

    fn parts(&self) -> (&[u8], &[Page]) {
        match self {
            Self::Inline { bytes, len } => (&bytes[..usize::from(*len)], &[]),
            Self::Dense(bytes) => (bytes, &[]),
            Self::Sparse { prefix, pages } => (prefix, pages),
        }
    }

    pub(in crate::vfs) fn contiguous(&self, len: usize) -> Option<&[u8]> {
        let (prefix, _) = self.parts();
        (prefix.len() == len).then_some(prefix)
    }

    /// Copy this range, including holes. The caller has clipped it to EOF.
    pub(in crate::vfs) fn read(&self, mut offset: usize, mut output: &mut [u8]) {
        let (prefix, pages) = self.parts();
        let count = output.len().min(prefix.len().saturating_sub(offset));
        if count != 0 {
            output[..count].copy_from_slice(&prefix[offset..offset + count]);
            offset += count;
            output = &mut output[count..];
        }
        if output.is_empty() {
            return;
        }
        output.fill(0);
        let end = offset + output.len();
        let first = pages.partition_point(|page| page.index < offset / PAGE);
        for page in &pages[first..] {
            let page_start = page.index * PAGE;
            if page_start >= end {
                break;
            }
            let start = page_start.max(offset);
            let end = end.min(page_start + PAGE);
            output[start - offset..end - offset]
                .copy_from_slice(&page.bytes[start - page_start..end - page_start]);
        }
    }

    pub(in crate::vfs) fn write(&mut self, offset: usize, input: &[u8]) -> Result<usize> {
        if let Self::Inline { bytes, len } = self {
            let current = usize::from(*len);
            let requested = offset + input.len();
            if requested > INLINE_BYTES {
                let mut dense = Vec::new();
                let capacity = if offset / PAGE <= current.div_ceil(PAGE) {
                    requested
                } else {
                    current
                };
                if reserve(&mut dense, capacity).is_ok() {
                    dense.extend_from_slice(&bytes[..current]);
                    *self = Self::Dense(dense);
                }
            }
        }
        if let Self::Inline { bytes, len } = self {
            let end = (offset + input.len()).min(INLINE_BYTES);
            if end <= offset {
                return Err(ENOSPC);
            }
            let current = usize::from(*len);
            if current < offset {
                bytes[current..offset].fill(0);
            }
            bytes[offset..end].copy_from_slice(&input[..end - offset]);
            *len = end.max(current) as u8;
            return Ok(end - offset);
        }
        if let Self::Dense(bytes) = self {
            if offset / PAGE <= bytes.len().div_ceil(PAGE) {
                let requested = offset + input.len();
                let end = if reserve(bytes, requested.saturating_sub(bytes.len())).is_ok() {
                    requested
                } else {
                    requested.min(bytes.capacity())
                };
                if end <= offset {
                    return Err(ENOSPC);
                }
                bytes.resize(bytes.len().max(end), 0);
                bytes[offset..end].copy_from_slice(&input[..end - offset]);
                return Ok(end - offset);
            }
            *self = Self::Sparse {
                prefix: core::mem::take(bytes),
                pages: Vec::new(),
            };
        }
        let Self::Sparse { prefix, pages } = self else {
            unreachable!()
        };
        let mut written = 0;
        // The final page of the prefix may already contain initialized bytes.
        // Fill that page before inserting distinct sparse pages.
        let prefix_end = prefix.len().next_multiple_of(PAGE);
        let count = input.len().min(prefix_end.saturating_sub(offset));
        if count != 0 {
            let end = offset + count;
            reserve(prefix, end.saturating_sub(prefix.len()))?;
            prefix.resize(prefix.len().max(end), 0);
            prefix[offset..end].copy_from_slice(&input[..count]);
            written += count;
        }
        while written < input.len() {
            let start = offset + written;
            let index = start / PAGE;
            let in_page = start % PAGE;
            let len = (input.len() - written).min(PAGE - in_page);
            let page = match writable_page(pages, index) {
                Ok(page) => page,
                Err(error) if written == 0 => return Err(error),
                Err(_) => break,
            };
            page[in_page..in_page + len].copy_from_slice(&input[written..written + len]);
            written += len;
        }
        Ok(written)
    }

    pub(in crate::vfs) fn truncate(&mut self, len: usize) {
        if len == 0 {
            *self = Self::EMPTY;
            return;
        }
        match self {
            Self::Inline { len: stored, .. } => *stored = len.min(usize::from(*stored)) as u8,
            Self::Dense(bytes) => shrink(bytes, len),
            Self::Sparse { prefix, pages } => {
                let kept = pages.partition_point(|page| page.index < len.div_ceil(PAGE));
                shrink(pages, kept);
                if let Some(last) = pages.last_mut() {
                    let end = len - last.index * PAGE;
                    if end < PAGE {
                        last.bytes[end..].fill(0);
                    }
                }
                shrink(prefix, len);
                if pages.is_empty() {
                    *self = Self::Dense(core::mem::take(prefix));
                }
            }
        }
    }

    pub(in crate::vfs) fn blocks(&self) -> u64 {
        let (prefix, pages) = self.parts();
        (prefix.len().div_ceil(PAGE) + pages.len()) as u64 * (PAGE / 512) as u64
    }

    pub(in crate::vfs) fn seek(&self, at: usize, len: usize, want_data: bool) -> Result<u64> {
        let (prefix, pages) = self.parts();
        let prefix_pages = prefix.len().div_ceil(PAGE);
        let mut page = at / PAGE;
        if want_data && page < prefix_pages {
            return Ok(at as u64);
        }
        if !want_data {
            page = page.max(prefix_pages);
        }
        let next = pages.partition_point(|extent| extent.index < page);
        if want_data {
            return pages
                .get(next)
                .map_or(Err(ENXIO), |extent| Ok(at.max(extent.index * PAGE) as u64));
        }
        for extent in &pages[next..] {
            if extent.index != page {
                break;
            }
            page += 1;
        }
        Ok((page * PAGE).max(at).min(len) as u64)
    }
}

fn writable_page(pages: &mut Vec<Page>, index: usize) -> Result<&mut [u8]> {
    let position = match pages.binary_search_by_key(&index, |page| page.index) {
        Ok(position) => position,
        Err(position) => {
            reserve(pages, 1)?;
            let mut bytes = Vec::new();
            reserve(&mut bytes, PAGE)?;
            bytes.resize(PAGE, 0);
            pages.insert(position, Page { index, bytes });
            position
        }
    };
    Ok(&mut pages[position].bytes)
}

// A truncate always succeeds once its metadata is valid. Release a major
// excess allocation if a smaller copy fits alongside the existing one.
fn shrink<T>(items: &mut Vec<T>, len: usize) {
    items.truncate(len);
    if items.len() < items.capacity() / 2 {
        let mut smaller = Vec::new();
        if reserve(&mut smaller, items.len()).is_ok() {
            smaller.append(items);
            *items = smaller;
        }
    }
}
