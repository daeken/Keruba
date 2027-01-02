//! Geometry shared by the ELF parser and the linked verification suite.

macro_rules! elf_load_source {
    ($data:ident, $step:ident, $scan:ident) => {
        $data! {
            pub(super) const PAGE: usize = 4096;
            const LOW: usize = 0x10000;
            // The Xavier profile maps the interrupt controller and console
            // through privileged scratch aliases, even under QEMU. The
            // first possible low MMIO mapping there is the VirtIO table.
            #[cfg(keruba_xavier)]
            pub(super) const HIGH: usize = 0x0a00_0000;
            #[cfg(not(keruba_xavier))]
            pub(super) const HIGH: usize = 0x0800_0000;
            pub(super) const PIE_BASE: usize = 0x0040_0000;
            // The interpreter window follows the AArch64 device blocks and
            // the VirtIO transport table and ends at the mmap arena.
            pub const INTERP_BASE: usize = 0x0c00_0000;
            pub const INTERP_END: usize = 0x1000_0000;
            pub(super) const MAX_SEGMENTS: usize = 16;

            #[derive(Debug, PartialEq, Eq)]
            pub enum Error {
                Truncated,
                Invalid,
                Unsupported,
                Overflow,
                Conflict,
                Missing,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct Segment {
                pub va: usize,
                pub memsz: usize,
                pub offset: usize,
                pub filesz: usize,
                pub write: bool,
                pub execute: bool,
                pub(super) page_lo: usize,
                pub(super) page_hi: usize,
                pub(super) file_end: usize,
            }

            #[derive(Clone, Copy)]
            pub(super) struct Window {
                pub(super) base: usize,
                pub(super) low: usize,
                pub(super) high: usize,
            }

            pub(super) struct LoadHeader {
                pub(super) flags: u32,
                pub(super) offset: usize,
                pub(super) va: usize,
                pub(super) filesz: usize,
                pub(super) memsz: usize,
                pub(super) align: usize,
            }
        }

        $step! {
            pub(super) fn placement(kind: u16, interpreter: bool)
                -> (out: Result<Window, Error>)
            [
                ensures out == placement_spec(kind, interpreter),
            ]
            {
                match kind {
                    2 if !interpreter => Ok(Window { base: 0, low: LOW, high: HIGH }),
                    3 if !interpreter => Ok(Window { base: PIE_BASE, low: PIE_BASE, high: HIGH }),
                    3 => Ok(Window { base: INTERP_BASE, low: INTERP_BASE, high: INTERP_END }),
                    _ => Err(Error::Unsupported),
                }
            }
        }

        $step! {
            pub(super) fn biased(base: usize, va: usize) -> (out: Result<usize, Error>)
            [
                ensures out == bias_spec(base, va),
            ]
            {
                base.checked_add(va).ok_or(Error::Overflow)
            }
        }

        $step! {
            pub(super) fn load_geometry(window: Window, h: LoadHeader, len: usize)
                -> (out: Result<Segment, Error>)
            [
                ensures
                    out == load_spec(window, h, len),
                    out is Ok ==> well_placed(window, h, len, out->Ok_0),
            ]
            {
                let va = biased(window.base, h.va)?;
                if !matches!(h.flags, 4..=6) {
                    return Err(Error::Unsupported);
                }
                if h.filesz > h.memsz || h.memsz == 0 {
                    return Err(Error::Invalid);
                }
                if h.align > 1
                    && (h.align & (h.align - 1) != 0 || h.offset % h.align != va % h.align)
                {
                    return Err(Error::Invalid);
                }
                if h.offset % PAGE != va % PAGE {
                    return Err(Error::Invalid);
                }
                let file_end = h.offset.checked_add(h.filesz).ok_or(Error::Overflow)?;
                if file_end > len {
                    return Err(Error::Truncated);
                }
                let end = va.checked_add(h.memsz).ok_or(Error::Overflow)?;
                let padded = end.checked_add(PAGE - 1).ok_or(Error::Overflow)?;
                let page_lo = va - va % PAGE;
                let page_hi = padded - padded % PAGE;
                if page_lo < window.low || page_hi > window.high {
                    return Err(Error::Unsupported);
                }
                Ok(Segment {
                    va,
                    memsz: h.memsz,
                    offset: h.offset,
                    filesz: h.filesz,
                    write: h.flags == 6,
                    execute: h.flags == 5,
                    page_lo,
                    page_hi,
                    file_end,
                })
            }
        }

        $scan! {
            pub(super) fn check_fit(previous: &[Segment], next: Segment) -> (out: Result<(), Error>)
            [
                ensures out == fit_spec(previous@, next),
            ]
            { let mut i = 0; }
            while [i < previous.len()]
            [invariant
                0 <= i <= previous@.len(),
                forall |j: int| 0 <= j < i ==> apart(#[trigger] previous@[j], next),
            decreases previous@.len() - i,]
            {
                let other = previous[i];
                if next.page_lo < other.page_hi && other.page_lo < next.page_hi {
                    return Err(Error::Conflict);
                }
                i += 1;
            }
            {
                if previous.len() >= MAX_SEGMENTS {
                    return Err(Error::Unsupported);
                }
                Ok(())
            }
        }
    };
}

macro_rules! load_data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! load_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}
macro_rules! load_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block
        { $($end:tt)* }) => {
        $vis fn $name($($args)*) -> $ret {
            $($start)*
            while $($condition)* $body
            $($end)*
        }
    };
}

elf_load_source!(load_data, load_step, load_scan);
