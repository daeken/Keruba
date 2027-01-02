//! Contracts for the checked PT_LOAD geometry and bounded plan admission.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/elf_load.rs"]
mod elf_load;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
        };
    }
    macro_rules! checked_scan {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] { $($start:tt)* }
            while [$($condition:tt)*] [$($invariants:tt)*] $body:block
            { $($end:tt)* }) => {
            verus! {
                fn $name($($args)*) -> ($result: $ret)
                    $($contract)*
                {
                    $($start)*
                    while $($condition)* $($invariants)* $body
                    $($end)*
                }
            }
        };
    }

    elf_load_source!(checked_data, checked_step, checked_scan);

verus! {

#[cfg(keruba_xavier)]
spec fn main_limit() -> usize { 167_772_160 }

#[cfg(not(keruba_xavier))]
spec fn main_limit() -> usize { 134_217_728 }

spec fn placement_spec(kind: u16, interpreter: bool) -> Result<Window, Error> {
    if kind == 2 && !interpreter {
        Ok(Window { base: 0, low: 0x10000, high: main_limit() })
    } else if kind == 3 {
        if interpreter {
            Ok(Window { base: 0x0c00_0000, low: 0x0c00_0000, high: 0x1000_0000 })
        } else {
            Ok(Window { base: 0x0040_0000, low: 0x0040_0000, high: main_limit() })
        }
    } else {
        Err(Error::Unsupported)
    }
}

spec fn bias_spec(base: usize, va: usize) -> Result<usize, Error> {
    let address = base as int + va as int;
    if address > usize::MAX as int {
        Err(Error::Overflow)
    } else {
        Ok(address as usize)
    }
}

spec fn elf_aligned(h: LoadHeader, va: int) -> bool {
    h.align <= 1 || {
        let mask = (h.align as int - 1) as usize;
        (h.align & mask) == 0 && h.offset as int % h.align as int == va % h.align as int
    }
}

// ELF meanings and arithmetic in unbounded integers. In particular the
// reference uses page numbers for rounding before comparing byte addresses.
spec fn load_spec(w: Window, h: LoadHeader, len: usize) -> Result<Segment, Error> {
    let va = w.base as int + h.va as int;
    let page_lo = (va / 4096) * 4096;
    let end = va + h.memsz as int;
    let page_hi = ((end + 4095) / 4096) * 4096;
    let file_end = h.offset as int + h.filesz as int;
    if va > usize::MAX as int {
        Err(Error::Overflow)
    } else if h.flags != 4 && h.flags != 5 && h.flags != 6 {
        Err(Error::Unsupported)
    } else if h.memsz == 0 || h.filesz > h.memsz || !elf_aligned(h, va)
            || h.offset as int % 4096 != va % 4096 {
        Err(Error::Invalid)
    } else if file_end > usize::MAX as int {
        Err(Error::Overflow)
    } else if file_end > len as int {
        Err(Error::Truncated)
    } else if end + 4095 > usize::MAX as int {
        Err(Error::Overflow)
    } else if page_lo < w.low as int || page_hi > w.high as int {
        Err(Error::Unsupported)
    } else {
        Ok(Segment {
            va: va as usize,
            memsz: h.memsz,
            offset: h.offset,
            filesz: h.filesz,
            write: h.flags == 6,
            execute: h.flags == 5,
            page_lo: page_lo as usize,
            page_hi: page_hi as usize,
            file_end: file_end as usize,
        })
    }
}

spec fn well_placed(w: Window, h: LoadHeader, len: usize, s: Segment) -> bool {
    let va = s.va as int;
    let end = va + s.memsz as int;
    let lo = s.page_lo as int;
    let hi = s.page_hi as int;
    let file_lo = s.offset as int - (va - lo);
    let file_hi = s.file_end as int;
    let init_len = if s.filesz == 0 { 0int } else { file_hi - file_lo };
    &&& va == w.base as int + h.va as int
    &&& w.low as int <= lo <= va < end <= hi <= w.high as int
    &&& lo % 4096 == 0 && hi % 4096 == 0
    &&& va - lo < 4096 && hi - end < 4096
    &&& s.offset as int % 4096 == va % 4096
    &&& elf_aligned(h, va)
    &&& 0 <= file_lo <= s.offset as int <= file_hi <= len as int
    &&& file_lo % 4096 == 0
    &&& file_hi == s.offset as int + s.filesz as int
    &&& 0 <= init_len <= hi - lo
    &&& !(s.write && s.execute)
}

spec fn apart(a: Segment, b: Segment) -> bool {
    a.page_hi <= b.page_lo || b.page_hi <= a.page_lo
}

spec fn fit_spec(previous: Seq<Segment>, next: Segment) -> Result<(), Error> {
    if exists |i: int| 0 <= i < previous.len() && !apart(#[trigger] previous[i], next) {
        Err(Error::Conflict)
    } else if previous.len() >= 16 {
        Err(Error::Unsupported)
    } else {
        Ok(())
    }
}

} // verus!
}
