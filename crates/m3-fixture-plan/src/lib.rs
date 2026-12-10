//! Pure, bounded host-side planning for the one M3 static ELF fixture.
//!
//! [`inspect`] reads an immutable candidate byte slice and returns either a
//! closed rejection reason or a [`Plan`] describing the prospective two-page user
//! image and the fixed initial stack. It performs no load, copy, mapping, hashing,
//! file I/O or authority transfer. The library is `no_std`, safe Rust, uses only
//! `core`, has no dependencies and performs no heap allocation.
//!
//! A successful [`Plan`] is structural geometry only. It is not fixture
//! admission: the explicit host witness separately requires the pinned full-file
//! digest on the same snapshot that was inspected. See `README.md`.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Largest candidate accepted by [`inspect`].
pub const MAX_CANDIDATE: usize = 0x1000;
/// The only page size this closed profile plans for.
pub const PAGE_SIZE: u64 = 0x1000;
/// Start of the private proposed user VA aperture.
pub const APERTURE_LO: u64 = 0x400000;
/// End of the private proposed user VA aperture.
pub const APERTURE_HI: u64 = 0x403000;
/// Fixed unmapped guard page between the code page and the stack page.
pub const GUARD: Extent = Extent::new(0x401000, 0x402000);
/// Fixed user RW/NX stack page.
pub const STACK: Extent = Extent::new(0x402000, 0x403000);
/// Fixed file name placed on the initial stack, including its terminating NUL.
pub const STACK_STRING: [u8; STACK_STRING_LEN] = *b"/fixture\0";
/// Length of [`STACK_STRING`], including the NUL.
pub const STACK_STRING_LEN: usize = 9;
/// Number of little-endian `u64` words in the fixed initial stack suffix.
pub const STACK_WORDS: usize = 16;

const EHDR_SIZE: u64 = 64;
const PHDR_SIZE: u64 = 56;
const PT_LOAD: u32 = 1;
const PF_R: u32 = 4;
const PF_X: u32 = 1;
const ET_EXEC: u16 = 2;
const EM_AARCH64: u16 = 183;

/// A half-open byte or virtual-address interval `[lo, hi)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    /// Inclusive start.
    pub lo: u64,
    /// Exclusive end.
    pub hi: u64,
}

impl Extent {
    /// Construct a half-open interval. Emptiness is not rejected here.
    pub const fn new(lo: u64, hi: u64) -> Self {
        Self { lo, hi }
    }

    /// Length, or `None` when `hi < lo`.
    pub const fn len(self) -> Option<u64> {
        self.hi.checked_sub(self.lo)
    }

    /// Whether the interval contains no bytes.
    ///
    /// A reversed interval (`hi < lo`) is also empty by this test: it denotes no
    /// byte and is never a valid geometry.
    pub const fn is_empty(self) -> bool {
        self.lo >= self.hi
    }

    /// Whether `other` is wholly inside `self`.
    ///
    /// A reversed `other` contains nothing, so this is false. An empty `other`
    /// is contained at any point inside `self`, and an empty `self` therefore
    /// contains only empty extents at its own point.
    pub const fn contains(self, other: Self) -> bool {
        other.lo <= other.hi && self.lo <= other.lo && other.hi <= self.hi
    }

    /// Whether the two intervals share any byte.
    ///
    /// Empty and reversed intervals designate no byte and so overlap nothing:
    /// `Extent::new(5, 5).overlaps(Extent::new(0, 10))` is false. Adjacent
    /// intervals do not overlap either.
    pub const fn overlaps(self, other: Self) -> bool {
        self.lo < self.hi && other.lo < other.hi && self.lo < other.hi && other.lo < self.hi
    }
}

/// Closed reason set for structural rejection.
///
/// A multiply malformed candidate may produce any applicable variant; there is
/// deliberately no ordering promise between unrelated faults. Tests assert a
/// precise variant only for single-fault inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// Empty input or longer than [`MAX_CANDIDATE`].
    InputSize,
    /// Fewer than 64 bytes, so no complete `Elf64_Ehdr`.
    EhdrTruncated,
    /// `e_ident` is not the closed ELF64/LE/version-1/System-V identity.
    BadIdent,
    /// A checked header field other than identity or program-header shape.
    BadHeader,
    /// `e_phentsize`, `e_phnum` or `e_phoff` is outside the one-record profile.
    BadPhdrShape,
    /// `e_phoff + 56` overflowed `u64`.
    PhdrTableOverflow,
    /// The decoded program-header record lies outside the input.
    PhdrTableOutOfBounds,
    /// The only program header is not `PT_LOAD`.
    BadSegmentType,
    /// Flags are not exactly `PF_R | PF_X`.
    BadFlags,
    /// `p_filesz` is zero or exceeds `p_memsz`.
    BadSizes,
    /// `p_offset + p_filesz` overflowed `u64`.
    FileRangeOverflow,
    /// `p_vaddr + p_memsz` overflowed `u64`.
    MemRangeOverflow,
    /// The file interval is not wholly inside the input.
    FileOutsideInput,
    /// The file offset and load VA differ modulo 4096.
    CongruenceMismatch,
    /// `p_align` is not a power of two or its residue rule fails.
    BadAlign,
    /// EHDR or PHDR bytes are not covered by the load and initialized VAs.
    HeadersNotLoaded,
    /// The rounded page end overflowed `u64`.
    PageExtentOverflow,
    /// The rounded load extent is not exactly one 4 KiB page.
    NotOnePage,
    /// The page is not wholly inside the proposed VA aperture.
    PageOutsideAperture,
    /// The page overlaps the fixed guard or stack page.
    PageCollides,
    /// The entry point is not 4-byte aligned.
    MisalignedEntry,
    /// The entry instruction span is outside initialized executable bytes.
    EntryOutOfRange,
    /// The entry instruction span overlaps a translated ELF header.
    EntryOverlapsHeaders,
    /// The fixed initial stack could not be placed in the fixed stack page.
    StackLayout,
    /// A derived copy/zero range or stack referent failed its final check.
    Recipe,
}

/// Prospective, non-authoritative geometry and population recipe.
///
/// All address fields are proposed private VAs, never pointers. Every interval is
/// half-open. No field grants a mapping, a frame, a capability or a receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// First instruction virtual address.
    pub entry: u64,
    /// `[entry, entry + 4)`.
    pub entry_span: Extent,
    /// The one user RX page.
    pub rx_page: Extent,
    /// Exact file bytes to copy into the RX page.
    pub copy_file: Extent,
    /// Destination offset of `copy_file` within `rx_page`.
    pub copy_page_offset: u64,
    /// Initialized executable VA bytes, copied from `copy_file`.
    pub initialized: Extent,
    /// Declared load VA extent `[p_vaddr, p_vaddr + p_memsz)`.
    pub declared_load: Extent,
    /// Declared zero-fill VA tail `[initialized.hi, declared_load.hi)`.
    pub declared_zero: Extent,
    /// RX page bytes that are zero after the copy: `[initialized.hi, rx_page.hi)`.
    pub rx_zero: Extent,
    /// Translated EHDR VA span.
    pub ehdr_va: Extent,
    /// Translated PHDR table VA span.
    pub phdr_va: Extent,
    /// Program-header entry size (`56`).
    pub phdr_entsize: u64,
    /// Program-header count (`1`).
    pub phdr_count: u64,
    /// Reserved unmapped guard page.
    pub guard: Extent,
    /// User RW/NX stack page.
    pub stack_page: Extent,
    /// Zeroed stack-page prefix `[stack_page.lo, stack_sp)`.
    pub stack_zero: Extent,
    /// Written stack suffix `[stack_sp, stack_page.hi)`.
    pub stack_suffix: Extent,
    /// Initial stack pointer.
    pub stack_sp: u64,
    /// `argv[0]` string span, including the terminating NUL.
    pub argv0: Extent,
    /// Fixed sixteen `u64` words written at `stack_sp`.
    pub stack_words: [u64; STACK_WORDS],
    /// Fixed `argv[0]` bytes written after the word vector.
    pub stack_string: [u8; STACK_STRING_LEN],
}

#[derive(Clone, Copy, Debug)]
struct StackLayout {
    sp: u64,
    word_bytes: u64,
    string_lo: u64,
    string_hi: u64,
}

/// Place the fixed-size word vector and string at the bottom of an aligned top.
///
/// This is a pure placement helper, not a configurable loader interface. It
/// returns `None` rather than a partial result when any checked step fails.
fn place_stack(lo: u64, top: u64, words: u64, string_len: u64) -> Option<StackLayout> {
    if top & 15 != 0 {
        return None;
    }
    let word_bytes = words.checked_mul(8)?;
    let used = word_bytes.checked_add(string_len)?;
    let padded = used.checked_add(15)? & !15u64;
    let sp = top.checked_sub(padded)?;
    if sp < lo || sp >= top || sp & 15 != 0 {
        return None;
    }
    let string_lo = sp.checked_add(word_bytes)?;
    let string_hi = string_lo.checked_add(string_len)?;
    if string_hi > top || top - string_hi >= 16 {
        return None;
    }
    Some(StackLayout {
        sp,
        word_bytes,
        string_lo,
        string_hi,
    })
}

fn bytes_at<const N: usize>(input: &[u8], off: usize) -> Option<[u8; N]> {
    let end = off.checked_add(N)?;
    input.get(off..end)?.try_into().ok()
}

fn u16_at(input: &[u8], off: u64) -> Option<u16> {
    let bytes: [u8; 2] = bytes_at(input, usize::try_from(off).ok()?)?;
    Some(u16::from_le_bytes(bytes))
}

fn u32_at(input: &[u8], off: u64) -> Option<u32> {
    let bytes: [u8; 4] = bytes_at(input, usize::try_from(off).ok()?)?;
    Some(u32::from_le_bytes(bytes))
}

fn u64_at(input: &[u8], off: u64) -> Option<u64> {
    let bytes: [u8; 8] = bytes_at(input, usize::try_from(off).ok()?)?;
    Some(u64::from_le_bytes(bytes))
}

fn le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = bytes_at(bytes, off)?;
    Some(u32::from_le_bytes(bytes))
}

fn le_u64(bytes: &[u8], off: usize) -> Option<u64> {
    let bytes: [u8; 8] = bytes_at(bytes, off)?;
    Some(u64::from_le_bytes(bytes))
}

/// Inspect an immutable candidate snapshot against the closed M3 profile.
///
/// Success carries only prospective geometry and a copy/zero recipe. It does not
/// admit the bytes as the M3 fixture, does not hash them and does not make their
/// claimed origin trusted.
pub fn inspect(input: &[u8]) -> Result<Plan, Reject> {
    // Stage 1: candidate bound, complete EHDR, closed identity, one PHDR.
    if input.is_empty() || input.len() > MAX_CANDIDATE {
        return Err(Reject::InputSize);
    }
    if input.len() < EHDR_SIZE as usize {
        return Err(Reject::EhdrTruncated);
    }
    let ident: [u8; 16] = bytes_at(input, 0).ok_or(Reject::EhdrTruncated)?;
    if ident[..4] != [0x7f, b'E', b'L', b'F']
        || ident[4] != 2
        || ident[5] != 1
        || ident[6] != 1
        || ident[7] != 0
        || ident[8] != 0
    {
        return Err(Reject::BadIdent);
    }

    let e_type = u16_at(input, 16).ok_or(Reject::EhdrTruncated)?;
    let e_machine = u16_at(input, 18).ok_or(Reject::EhdrTruncated)?;
    let e_version = u32_at(input, 20).ok_or(Reject::EhdrTruncated)?;
    let e_entry = u64_at(input, 24).ok_or(Reject::EhdrTruncated)?;
    let e_phoff = u64_at(input, 32).ok_or(Reject::EhdrTruncated)?;
    let e_flags = u32_at(input, 48).ok_or(Reject::EhdrTruncated)?;
    let e_ehsize = u16_at(input, 52).ok_or(Reject::EhdrTruncated)?;
    let e_phentsize = u16_at(input, 54).ok_or(Reject::EhdrTruncated)?;
    let e_phnum = u16_at(input, 56).ok_or(Reject::EhdrTruncated)?;

    if e_type != ET_EXEC
        || e_machine != EM_AARCH64
        || e_version != 1
        || e_flags != 0
        || e_ehsize != EHDR_SIZE as u16
    {
        return Err(Reject::BadHeader);
    }
    if e_phentsize != PHDR_SIZE as u16 || e_phnum != 1 {
        return Err(Reject::BadPhdrShape);
    }
    if e_phoff < EHDR_SIZE {
        return Err(Reject::BadPhdrShape);
    }
    let phend = e_phoff
        .checked_add(PHDR_SIZE)
        .ok_or(Reject::PhdrTableOverflow)?;
    let input_len = u64::try_from(input.len()).map_err(|_| Reject::InputSize)?;
    if phend > input_len {
        return Err(Reject::PhdrTableOutOfBounds);
    }
    let phoff = usize::try_from(e_phoff).map_err(|_| Reject::PhdrTableOutOfBounds)?;
    let phdr: [u8; PHDR_SIZE as usize] =
        bytes_at(input, phoff).ok_or(Reject::PhdrTableOutOfBounds)?;

    let p_type = le_u32(&phdr, 0).ok_or(Reject::PhdrTableOutOfBounds)?;
    let p_flags = le_u32(&phdr, 4).ok_or(Reject::PhdrTableOutOfBounds)?;
    let p_offset = le_u64(&phdr, 8).ok_or(Reject::PhdrTableOutOfBounds)?;
    let p_vaddr = le_u64(&phdr, 16).ok_or(Reject::PhdrTableOutOfBounds)?;
    // p_paddr at offset 24 is deliberately not read: it is not a destination.
    let p_filesz = le_u64(&phdr, 32).ok_or(Reject::PhdrTableOutOfBounds)?;
    let p_memsz = le_u64(&phdr, 40).ok_or(Reject::PhdrTableOutOfBounds)?;
    let p_align = le_u64(&phdr, 48).ok_or(Reject::PhdrTableOutOfBounds)?;

    // Stage 2: the only load record, its checked file/memory extents and the
    // file-offset/VA congruence rules.
    if p_type != PT_LOAD {
        return Err(Reject::BadSegmentType);
    }
    if p_flags != (PF_R | PF_X) {
        return Err(Reject::BadFlags);
    }
    if p_filesz == 0 || p_filesz > p_memsz {
        return Err(Reject::BadSizes);
    }
    let file_hi = p_offset
        .checked_add(p_filesz)
        .ok_or(Reject::FileRangeOverflow)?;
    let mem_hi = p_vaddr
        .checked_add(p_memsz)
        .ok_or(Reject::MemRangeOverflow)?;
    let init_hi = p_vaddr
        .checked_add(p_filesz)
        .ok_or(Reject::MemRangeOverflow)?;
    if file_hi > input_len {
        return Err(Reject::FileOutsideInput);
    }
    if p_offset & (PAGE_SIZE - 1) != p_vaddr & (PAGE_SIZE - 1) {
        return Err(Reject::CongruenceMismatch);
    }
    if p_align > 1 {
        if !p_align.is_power_of_two() {
            return Err(Reject::BadAlign);
        }
        if p_offset % p_align != p_vaddr % p_align {
            return Err(Reject::BadAlign);
        }
    }

    // Stage 3: both headers are inside the load file interval and both
    // translated spans are inside initialized bytes.
    let file = Extent::new(p_offset, file_hi);
    let ehdr_file = Extent::new(0, EHDR_SIZE);
    let phdr_file = Extent::new(e_phoff, phend);
    if !file.contains(ehdr_file) || !file.contains(phdr_file) {
        return Err(Reject::HeadersNotLoaded);
    }
    let ehdr_delta = ehdr_file
        .lo
        .checked_sub(p_offset)
        .ok_or(Reject::HeadersNotLoaded)?;
    let ehdr_va_lo = p_vaddr
        .checked_add(ehdr_delta)
        .ok_or(Reject::HeadersNotLoaded)?;
    let ehdr_va = Extent::new(
        ehdr_va_lo,
        ehdr_va_lo
            .checked_add(EHDR_SIZE)
            .ok_or(Reject::HeadersNotLoaded)?,
    );
    let phdr_delta = phdr_file
        .lo
        .checked_sub(p_offset)
        .ok_or(Reject::HeadersNotLoaded)?;
    let phdr_va_lo = p_vaddr
        .checked_add(phdr_delta)
        .ok_or(Reject::HeadersNotLoaded)?;
    let phdr_va = Extent::new(
        phdr_va_lo,
        phdr_va_lo
            .checked_add(PHDR_SIZE)
            .ok_or(Reject::HeadersNotLoaded)?,
    );
    let initialized = Extent::new(p_vaddr, init_hi);
    let declared_load = Extent::new(p_vaddr, mem_hi);
    if !initialized.contains(ehdr_va) || !initialized.contains(phdr_va) {
        return Err(Reject::HeadersNotLoaded);
    }

    // Stage 4: exactly one rounded page inside the fixed aperture, disjoint from
    // the whole guard and stack pages.
    let last = mem_hi.checked_sub(1).ok_or(Reject::PageExtentOverflow)?;
    let page_lo = p_vaddr & !(PAGE_SIZE - 1);
    let page_hi = (last & !(PAGE_SIZE - 1))
        .checked_add(PAGE_SIZE)
        .ok_or(Reject::PageExtentOverflow)?;
    let rx_page = Extent::new(page_lo, page_hi);
    if rx_page.len() != Some(PAGE_SIZE) {
        return Err(Reject::NotOnePage);
    }
    if rx_page.lo < APERTURE_LO || rx_page.hi > APERTURE_HI {
        return Err(Reject::PageOutsideAperture);
    }
    if rx_page.overlaps(GUARD) || rx_page.overlaps(STACK) {
        return Err(Reject::PageCollides);
    }

    // Stage 5: the first instruction is wholly within initialized executable
    // bytes and does not overlap either translated header.
    if e_entry & 3 != 0 {
        return Err(Reject::MisalignedEntry);
    }
    let entry_hi = e_entry.checked_add(4).ok_or(Reject::EntryOutOfRange)?;
    let entry_span = Extent::new(e_entry, entry_hi);
    if !initialized.contains(entry_span) {
        return Err(Reject::EntryOutOfRange);
    }
    if entry_span.overlaps(ehdr_va) || entry_span.overlaps(phdr_va) {
        return Err(Reject::EntryOverlapsHeaders);
    }

    // Stage 6: fixed downward stack placement and const-sized recipe data.
    let stack = place_stack(
        STACK.lo,
        STACK.hi,
        STACK_WORDS as u64,
        STACK_STRING_LEN as u64,
    )
    .ok_or(Reject::StackLayout)?;
    let argv0 = Extent::new(stack.string_lo, stack.string_hi);
    let stack_suffix = Extent::new(stack.sp, STACK.hi);
    let stack_zero = Extent::new(STACK.lo, stack.sp);
    if !stack_suffix.contains(argv0) || stack.word_bytes != STACK_WORDS as u64 * 8 {
        return Err(Reject::StackLayout);
    }
    let copy_page_offset = initialized
        .lo
        .checked_sub(rx_page.lo)
        .ok_or(Reject::Recipe)?;
    let declared_zero = Extent::new(initialized.hi, declared_load.hi);
    let rx_zero = Extent::new(initialized.hi, rx_page.hi);

    let plan = Plan {
        entry: e_entry,
        entry_span,
        rx_page,
        copy_file: file,
        copy_page_offset,
        initialized,
        declared_load,
        declared_zero,
        rx_zero,
        ehdr_va,
        phdr_va,
        phdr_entsize: PHDR_SIZE,
        phdr_count: 1,
        guard: GUARD,
        stack_page: STACK,
        stack_zero,
        stack_suffix,
        stack_sp: stack.sp,
        argv0,
        stack_words: [
            1,
            stack.string_lo,
            0,
            0,
            3,
            phdr_va.lo,
            4,
            PHDR_SIZE,
            5,
            1,
            6,
            PAGE_SIZE,
            9,
            e_entry,
            0,
            0,
        ],
        stack_string: STACK_STRING,
    };
    if !recipe_valid(&plan) {
        return Err(Reject::Recipe);
    }
    Ok(plan)
}

fn recipe_valid(plan: &Plan) -> bool {
    let Some(page_len) = plan.rx_page.len() else {
        return false;
    };
    let Some(init_len) = plan.initialized.len() else {
        return false;
    };
    let Some(copy_len) = plan.copy_file.len() else {
        return false;
    };
    let Some(copy_dest_lo) = plan.rx_page.lo.checked_add(plan.copy_page_offset) else {
        return false;
    };
    let Some(copy_dest_hi) = plan.copy_page_offset.checked_add(copy_len) else {
        return false;
    };
    let Some(stack_len) = plan.stack_page.len() else {
        return false;
    };
    page_len == PAGE_SIZE
        && plan.guard == GUARD
        && plan.stack_page == STACK
        && stack_len == PAGE_SIZE
        && plan.entry == plan.entry_span.lo
        && plan.entry.checked_add(4) == Some(plan.entry_span.hi)
        && plan.phdr_entsize == PHDR_SIZE
        && plan.phdr_count == 1
        && copy_dest_lo == plan.initialized.lo
        && copy_dest_hi == init_len
        && copy_len == init_len
        && plan.rx_page.contains(plan.initialized)
        && plan.initialized.contains(plan.ehdr_va)
        && plan.initialized.contains(plan.phdr_va)
        && plan.initialized.contains(plan.entry_span)
        && !plan.entry_span.overlaps(plan.ehdr_va)
        && !plan.entry_span.overlaps(plan.phdr_va)
        && plan.declared_load.contains(plan.initialized)
        && plan.rx_page.contains(plan.declared_load)
        && plan.declared_zero.lo == plan.initialized.hi
        && plan.declared_zero.hi == plan.declared_load.hi
        && plan.rx_zero.lo == plan.initialized.hi
        && plan.rx_zero.hi == plan.rx_page.hi
        && !plan.rx_page.overlaps(plan.guard)
        && !plan.rx_page.overlaps(plan.stack_page)
        && plan.stack_sp >= plan.stack_page.lo
        && plan.stack_sp < plan.stack_page.hi
        && plan.stack_zero.lo == plan.stack_page.lo
        && plan.stack_zero.hi == plan.stack_sp
        && plan.stack_suffix.lo == plan.stack_sp
        && plan.stack_suffix.hi == plan.stack_page.hi
        && plan.stack_suffix.contains(plan.argv0)
        && plan.argv0.len() == Some(STACK_STRING_LEN as u64)
        && plan.stack_string == STACK_STRING
        && plan.stack_words[0] == 1
        && plan.stack_words[1] == plan.argv0.lo
        && plan.stack_words[2] == 0
        && plan.stack_words[3] == 0
        && plan.stack_words[4] == 3
        && plan.stack_words[5] == plan.phdr_va.lo
        && plan.stack_words[6] == 4
        && plan.stack_words[7] == PHDR_SIZE
        && plan.stack_words[8] == 5
        && plan.stack_words[9] == 1
        && plan.stack_words[10] == 6
        && plan.stack_words[11] == PAGE_SIZE
        && plan.stack_words[12] == 9
        && plan.stack_words[13] == plan.entry
        && plan.stack_words[14] == 0
        && plan.stack_words[15] == 0
}
#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(bytes: &mut [u8], off: usize, value: u16) {
        bytes[off..off + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], off: usize, value: u32) {
        bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], off: usize, value: u64) {
        bytes[off..off + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// Synthetic candidate with the reviewed *geometry* but deliberately
    /// different payload and non-loaded bytes. It is not the frozen fixture and
    /// no host test reads that file.
    fn base_image() -> Vec<u8> {
        let mut bytes = vec![0u8; 400];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[6] = 1;
        put_u16(&mut bytes, 16, 2);
        put_u16(&mut bytes, 18, 183);
        put_u32(&mut bytes, 20, 1);
        put_u64(&mut bytes, 24, 0x400078);
        put_u64(&mut bytes, 32, 0x40);
        put_u64(&mut bytes, 40, 0xd0);
        put_u16(&mut bytes, 52, 64);
        put_u16(&mut bytes, 54, 56);
        put_u16(&mut bytes, 56, 1);
        put_u16(&mut bytes, 58, 64);
        put_u16(&mut bytes, 60, 3);
        put_u16(&mut bytes, 62, 2);
        put_u32(&mut bytes, 0x40, 1);
        put_u32(&mut bytes, 0x44, 5);
        put_u64(&mut bytes, 0x48, 0);
        put_u64(&mut bytes, 0x50, 0x400000);
        put_u64(&mut bytes, 0x58, 0x400000);
        put_u64(&mut bytes, 0x60, 0xbb);
        put_u64(&mut bytes, 0x68, 0xbb);
        put_u64(&mut bytes, 0x70, 0x10000);
        bytes[0x78..0x7c].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        bytes[0xb0..0xbb].copy_from_slice(b"SYNTHETIC!\n");
        for byte in &mut bytes[0xbb..] {
            *byte = 0x5a;
        }
        bytes
    }

    fn mutated(edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut bytes = base_image();
        edit(&mut bytes);
        bytes
    }

    fn accepted(bytes: &[u8]) -> Plan {
        inspect(bytes).expect("synthetic candidate must plan")
    }

    fn rejected(bytes: &[u8]) -> Reject {
        match inspect(bytes) {
            Ok(plan) => panic!("expected rejection, got {plan:?}"),
            Err(reason) => reason,
        }
    }

    #[test]
    fn extent_rejects_empty_and_reversed_queries() {
        let page = Extent::new(0, 10);
        // An empty extent designates no byte, so it overlaps nothing in either
        // argument position; the same holds for a reversed extent.
        assert!(!Extent::new(5, 5).overlaps(page));
        assert!(!page.overlaps(Extent::new(5, 5)));
        assert!(!Extent::new(7, 3).overlaps(page));
        assert!(!page.overlaps(Extent::new(7, 3)));
        assert!(Extent::new(0, 1).overlaps(page));
        assert!(Extent::new(9, 11).overlaps(page));
        // Adjacency is not overlap.
        assert!(!Extent::new(10, 12).overlaps(page));
        assert!(!Extent::new(10, 5).contains(Extent::new(6, 7)));
        assert!(!page.contains(Extent::new(7, 3)));
        assert!(page.contains(Extent::new(5, 5)));
        assert!(page.contains(Extent::new(0, 10)));
        assert!(!page.contains(Extent::new(0, 11)));
    }

    #[test]
    fn valid_plan_is_the_exact_literal_geometry() {
        let plan = accepted(&base_image());
        assert_eq!(plan.entry, 0x400078);
        assert_eq!(plan.entry_span, Extent::new(0x400078, 0x40007c));
        assert_eq!(plan.rx_page, Extent::new(0x400000, 0x401000));
        assert_eq!(plan.copy_file, Extent::new(0, 0xbb));
        assert_eq!(plan.copy_page_offset, 0);
        assert_eq!(plan.initialized, Extent::new(0x400000, 0x4000bb));
        assert_eq!(plan.declared_load, Extent::new(0x400000, 0x4000bb));
        assert_eq!(plan.declared_zero, Extent::new(0x4000bb, 0x4000bb));
        assert_eq!(plan.declared_zero.len(), Some(0));
        assert_eq!(plan.rx_zero, Extent::new(0x4000bb, 0x401000));
        assert_eq!(plan.rx_zero.len(), Some(3909));
        assert_eq!(plan.ehdr_va, Extent::new(0x400000, 0x400040));
        assert_eq!(plan.phdr_va, Extent::new(0x400040, 0x400078));
        assert_eq!(plan.phdr_entsize, 56);
        assert_eq!(plan.phdr_count, 1);
        assert_eq!(plan.guard, Extent::new(0x401000, 0x402000));
        assert_eq!(plan.stack_page, Extent::new(0x402000, 0x403000));
        assert_eq!(plan.stack_sp, 0x402f70);
        assert_eq!(plan.stack_zero, Extent::new(0x402000, 0x402f70));
        assert_eq!(plan.stack_suffix, Extent::new(0x402f70, 0x403000));
        assert_eq!(plan.stack_suffix.len(), Some(0x90));
        assert_eq!(plan.argv0, Extent::new(0x402ff0, 0x402ff9));
        assert_eq!(plan.stack_string, *b"/fixture\0");
        assert_eq!(
            plan.stack_words,
            [
                1, 0x402ff0, 0, 0, 3, 0x400040, 4, 0x38, 5, 1, 6, 0x1000, 9, 0x400078, 0, 0,
            ]
        );
        assert_eq!(
            plan.phdr_va.hi, plan.entry,
            "real PHDR end is adjacent to entry"
        );
    }

    #[test]
    fn stack_referents_are_in_distinct_initialized_extents() {
        let plan = accepted(&base_image());
        assert!(plan.stack_suffix.contains(plan.argv0));
        assert!(plan.initialized.contains(plan.phdr_va));
        assert!(plan.initialized.contains(plan.entry_span));
        assert!(!plan.initialized.contains(plan.argv0));
        assert!(!plan.stack_suffix.contains(plan.phdr_va));
        assert!(!plan.stack_suffix.contains(plan.entry_span));
        assert_eq!(plan.stack_words[1], plan.argv0.lo);
        assert_eq!(plan.stack_words[5], plan.phdr_va.lo);
        assert_eq!(plan.stack_words[13], plan.entry);
    }

    #[test]
    fn non_loaded_file_suffix_does_not_change_the_plan() {
        let baseline = accepted(&base_image());
        let changed = mutated(|bytes| {
            for byte in &mut bytes[0xbb..] {
                *byte ^= 0xff;
            }
        });
        assert_ne!(&changed[..], &base_image()[..]);
        assert_eq!(inspect(&changed), Ok(baseline));
    }

    #[test]
    fn empty_and_oversized_inputs_are_rejected() {
        assert_eq!(rejected(&[]), Reject::InputSize);
        assert_eq!(rejected(&[0u8; MAX_CANDIDATE + 1]), Reject::InputSize);
    }

    #[test]
    fn truncated_ehdr_is_rejected() {
        let bytes = base_image();
        assert_eq!(rejected(&bytes[..63]), Reject::EhdrTruncated);
    }

    #[test]
    fn truncated_phdr_table_is_rejected() {
        let bytes = base_image();
        assert_eq!(rejected(&bytes[..0x70]), Reject::PhdrTableOutOfBounds);
    }

    #[test]
    fn ident_field_faults_are_rejected() {
        let magic = mutated(|bytes| bytes[0] = 0);
        assert_eq!(rejected(&magic), Reject::BadIdent);
        let cases: [(usize, u8); 5] = [(4, 1), (5, 2), (6, 2), (7, 3), (8, 1)];
        for (off, value) in cases {
            let bytes = mutated(|bytes| bytes[off] = value);
            assert_eq!(rejected(&bytes), Reject::BadIdent, "ident byte {off}");
        }
    }

    #[test]
    fn header_field_faults_are_rejected() {
        let bytes = mutated(|bytes| put_u16(bytes, 16, 3));
        assert_eq!(rejected(&bytes), Reject::BadHeader, "e_type");
        let bytes = mutated(|bytes| put_u16(bytes, 18, 62));
        assert_eq!(rejected(&bytes), Reject::BadHeader, "e_machine");
        let bytes = mutated(|bytes| put_u32(bytes, 20, 2));
        assert_eq!(rejected(&bytes), Reject::BadHeader, "e_version");
        let bytes = mutated(|bytes| put_u32(bytes, 48, 1));
        assert_eq!(rejected(&bytes), Reject::BadHeader, "e_flags");
        let bytes = mutated(|bytes| put_u16(bytes, 52, 63));
        assert_eq!(rejected(&bytes), Reject::BadHeader, "e_ehsize");
    }

    #[test]
    fn phdr_shape_faults_are_rejected() {
        let bytes = mutated(|bytes| put_u16(bytes, 54, 55));
        assert_eq!(rejected(&bytes), Reject::BadPhdrShape, "e_phentsize");
        for count in [0u16, 2, 0xffff] {
            let bytes = mutated(|bytes| put_u16(bytes, 56, count));
            assert_eq!(rejected(&bytes), Reject::BadPhdrShape, "e_phnum {count}");
        }
        let bytes = mutated(|bytes| put_u64(bytes, 32, 0x30));
        assert_eq!(rejected(&bytes), Reject::BadPhdrShape, "e_phoff below EHDR");
    }

    #[test]
    fn unsupported_program_header_types_are_rejected() {
        for kind in [2u32, 3, 7] {
            let bytes = mutated(|bytes| put_u32(bytes, 0x40, kind));
            assert_eq!(rejected(&bytes), Reject::BadSegmentType, "p_type {kind}");
        }
    }

    #[test]
    fn a_second_program_header_is_never_ignored() {
        let mut shared_page = base_image();
        put_u16(&mut shared_page, 56, 2);
        put_u32(&mut shared_page, 0x78, 1);
        put_u32(&mut shared_page, 0x7c, 5);
        put_u64(&mut shared_page, 0x80, 0);
        put_u64(&mut shared_page, 0x88, 0x4000c0);
        put_u64(&mut shared_page, 0x98, 0x10);
        put_u64(&mut shared_page, 0xa0, 0x10);
        put_u64(&mut shared_page, 0xa8, 0x1000);
        assert_eq!(rejected(&shared_page), Reject::BadPhdrShape);

        let mut page_disjoint = base_image();
        put_u16(&mut page_disjoint, 56, 2);
        put_u32(&mut page_disjoint, 0x78, 1);
        put_u32(&mut page_disjoint, 0x7c, 5);
        put_u64(&mut page_disjoint, 0x80, 0);
        put_u64(&mut page_disjoint, 0x88, 0x401000);
        put_u64(&mut page_disjoint, 0x98, 0x10);
        put_u64(&mut page_disjoint, 0xa0, 0x10);
        put_u64(&mut page_disjoint, 0xa8, 0x1000);
        assert_eq!(rejected(&page_disjoint), Reject::BadPhdrShape);
    }

    #[test]
    fn zero_oversized_and_out_of_input_file_spans_are_rejected() {
        let bytes = mutated(|bytes| put_u64(bytes, 0x60, 0));
        assert_eq!(rejected(&bytes), Reject::BadSizes, "zero filesz");
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x60, 0x100);
            put_u64(bytes, 0x68, 0xff);
        });
        assert_eq!(rejected(&bytes), Reject::BadSizes, "filesz over memsz");
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x60, 0x191);
            put_u64(bytes, 0x68, 0x191);
        });
        assert_eq!(rejected(&bytes), Reject::FileOutsideInput);
    }

    #[test]
    fn phdr_table_end_overflow_is_rejected() {
        let bytes = mutated(|bytes| put_u64(bytes, 32, 0xffff_ffff_ffff_fff8));
        assert_eq!(rejected(&bytes), Reject::PhdrTableOverflow);
    }

    #[test]
    fn file_end_overflow_is_rejected() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x48, 0xffff_ffff_ffff_f000);
            put_u64(bytes, 0x60, 0x2000);
            put_u64(bytes, 0x68, 0x2000);
        });
        assert_eq!(rejected(&bytes), Reject::FileRangeOverflow);
    }

    #[test]
    fn va_end_overflow_is_rejected() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x50, 0xffff_ffff_ffff_f000);
            put_u64(bytes, 0x60, 0xbb);
            put_u64(bytes, 0x68, 0x2000);
        });
        assert_eq!(rejected(&bytes), Reject::MemRangeOverflow);
    }

    #[test]
    fn rounded_page_end_overflow_is_rejected() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x50, 0xffff_ffff_ffff_f000);
            put_u64(bytes, 0x60, 0xbb);
            put_u64(bytes, 0x68, 0xbb);
            put_u64(bytes, 0x70, 0x1000);
        });
        assert_eq!(rejected(&bytes), Reject::PageExtentOverflow);
    }

    #[test]
    fn ordinary_page_crossing_is_not_one_page() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x60, 0xbb);
            put_u64(bytes, 0x68, 0x1001);
        });
        assert_eq!(rejected(&bytes), Reject::NotOnePage);
    }

    #[test]
    fn non_power_of_two_align_is_rejected() {
        let bytes = mutated(|bytes| put_u64(bytes, 0x70, 0x3000));
        assert_eq!(rejected(&bytes), Reject::BadAlign);
    }

    #[test]
    fn unit_alignment_is_accepted_and_does_not_bypass_page_congruence() {
        // The gABI reads `p_align` 0 and 1 as "no alignment requirement", so the
        // separate `p_align` congruence is vacuous here and the 4 KiB file/VA
        // congruence is the only residue rule left.
        for align in [0u64, 1] {
            let plan = accepted(&mutated(|bytes| put_u64(bytes, 0x70, align)));
            assert_eq!(
                plan.rx_page,
                Extent::new(0x400000, 0x401000),
                "p_align {align}"
            );
            assert_eq!(plan.entry, 0x400078, "p_align {align}");
            assert!(recipe_valid(&plan), "p_align {align}");
        }
        // `p_align = 1` cannot mask the page congruence; the isolated negative is
        // `offset_va_page_congruence_mismatch_is_rejected`.
        // The residue is not only checked but pinned: the EHDR must be covered
        // from file offset 0, so a congruent non-zero residue has no admissible
        // `p_offset` at all.
        let shifted_offset = mutated(|bytes| {
            put_u64(bytes, 0x70, 1);
            put_u64(bytes, 0x48, 1);
            put_u64(bytes, 0x50, 0x400001);
        });
        assert_eq!(rejected(&shifted_offset), Reject::HeadersNotLoaded);
    }

    #[test]
    fn offset_va_page_congruence_mismatch_is_rejected() {
        // Isolated on purpose: `p_align = 1` switches the separate alignment rule
        // off and the entry stays a clean 0x40007c, so only the 4 KiB file/VA
        // congruence can reject this candidate.
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x70, 1);
            put_u64(bytes, 0x50, 0x400001);
            put_u64(bytes, 24, 0x40007c);
        });
        assert_eq!(rejected(&bytes), Reject::CongruenceMismatch);
    }

    #[test]
    fn distinct_alignment_congruence_beyond_the_page_is_checked() {
        // The rule uses `p_align` as its own modulus, not the 4 KiB page: 2 MiB
        // divides the aperture base, so this stays admissible.
        let wide = mutated(|bytes| put_u64(bytes, 0x70, 0x200000));
        assert_eq!(accepted(&wide).rx_page, Extent::new(0x400000, 0x401000));
        // 8 MiB does not divide it. The VA residue is 0x400000 while every
        // admissible file offset is 0, so this is rejected even though the page
        // congruence in `offset_va_page_congruence_mismatch_is_rejected` holds.
        let too_wide = mutated(|bytes| put_u64(bytes, 0x70, 0x800000));
        assert_eq!(rejected(&too_wide), Reject::BadAlign);
    }

    #[test]
    fn phdr_table_beyond_eof_is_rejected() {
        let bytes = mutated(|bytes| put_u64(bytes, 32, 0x170));
        assert_eq!(rejected(&bytes), Reject::PhdrTableOutOfBounds);
    }

    #[test]
    fn code_at_the_stack_page_collides() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x50, 0x402000);
            put_u64(bytes, 24, 0x402078);
            put_u64(bytes, 0x70, 0x1000);
        });
        assert_eq!(rejected(&bytes), Reject::PageCollides);
    }

    #[test]
    fn code_at_the_guard_page_collides() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x50, 0x401000);
            put_u64(bytes, 24, 0x401078);
            put_u64(bytes, 0x70, 0x1000);
        });
        assert_eq!(rejected(&bytes), Reject::PageCollides);
    }

    #[test]
    fn non_executable_and_writable_executable_flags_are_rejected() {
        for flags in [4u32, 7] {
            let bytes = mutated(|bytes| put_u32(bytes, 0x44, flags));
            assert_eq!(rejected(&bytes), Reject::BadFlags, "p_flags {flags}");
        }
    }

    #[test]
    fn misaligned_entry_is_rejected() {
        let bytes = mutated(|bytes| put_u64(bytes, 24, 0x40007a));
        assert_eq!(rejected(&bytes), Reject::MisalignedEntry);
    }

    #[test]
    fn entry_in_translated_headers_is_rejected() {
        let ehdr = mutated(|bytes| put_u64(bytes, 24, 0x400000));
        assert_eq!(rejected(&ehdr), Reject::EntryOverlapsHeaders);
        let phdr = mutated(|bytes| put_u64(bytes, 24, 0x400060));
        assert_eq!(rejected(&phdr), Reject::EntryOverlapsHeaders);
    }

    #[test]
    fn entry_just_past_the_phdr_end_is_accepted() {
        // 0x40007c is 4-byte aligned, strictly outside both translated headers
        // and still inside initialized executable bytes. Under this profile the
        // headers are never relocated: covering the EHDR from file offset 0 pins
        // `p_vaddr` to 0x400000 and every translated span to this fixed layout.
        let plan = accepted(&mutated(|bytes| put_u64(bytes, 24, 0x40007c)));
        assert_eq!(plan.entry, 0x40007c);
        assert_eq!(plan.entry_span, Extent::new(0x40007c, 0x400080));
        assert_eq!(plan.phdr_va.hi, 0x400078);
        assert!(!plan.entry_span.overlaps(plan.ehdr_va));
        assert!(!plan.entry_span.overlaps(plan.phdr_va));
        assert!(plan.initialized.contains(plan.entry_span));
        assert_eq!(plan.stack_words[13], plan.entry);
        assert!(recipe_valid(&plan));
    }

    #[test]
    fn entry_beyond_initialized_bytes_is_rejected() {
        let aligned_past = mutated(|bytes| put_u64(bytes, 24, 0x4000bc));
        assert_eq!(rejected(&aligned_past), Reject::EntryOutOfRange);
        let straddling = mutated(|bytes| put_u64(bytes, 24, 0x4000b8));
        assert_eq!(rejected(&straddling), Reject::EntryOutOfRange);
    }

    #[test]
    fn entry_in_declared_zero_fill_is_rejected() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x68, 0x1000);
            put_u64(bytes, 24, 0x4000c0);
        });
        assert_eq!(rejected(&bytes), Reject::EntryOutOfRange);
    }

    #[test]
    fn accepted_zero_fill_is_distinct_from_page_slack() {
        // `p_memsz = 0x100` above `p_filesz = 0xbb` inside the same page. The
        // declared zero fill is the 0x45-byte tail of the load; the remaining
        // 0xf00 bytes to the page end are slack. The recipe zeroes both, but only
        // the tail is declared.
        let plan = accepted(&mutated(|bytes| put_u64(bytes, 0x68, 0x100)));
        assert_eq!(plan.initialized, Extent::new(0x400000, 0x4000bb));
        assert_eq!(plan.declared_load, Extent::new(0x400000, 0x400100));
        assert_eq!(plan.declared_zero, Extent::new(0x4000bb, 0x400100));
        assert_eq!(plan.declared_zero.len(), Some(0x45));
        // `rx_zero` deliberately starts at the *initialized* end, so it covers
        // the declared tail and the undeclared slack together.
        assert_eq!(plan.rx_zero, Extent::new(0x4000bb, 0x401000));
        assert_eq!(plan.rx_zero.len(), Some(0xf45));
        assert_eq!(plan.rx_page.hi - plan.declared_load.hi, 0xf00);
        assert_eq!(
            plan.declared_zero.len().unwrap() + 0xf00,
            plan.rx_zero.len().unwrap()
        );
        assert_eq!(plan.entry_span, Extent::new(0x400078, 0x40007c));
        assert!(recipe_valid(&plan));
    }

    #[test]
    fn alternate_phdr_location_without_relocating_the_code_page() {
        // Geometry the frozen literals do not cover: the PHDR *table* moves to file
        // offset 0x100 (still inside initialized bytes) with adjusted sizes and an
        // alternate entry, while the loaded page keeps its VA at 0x400000. Nothing
        // is relocated here; every derived field must follow the record rather than
        // a constant.
        let mut bytes = base_image();
        let record = bytes[0x40..0x78].to_vec();
        bytes[0x100..0x138].copy_from_slice(&record);
        put_u64(&mut bytes, 32, 0x100);
        // The record the loader reads is the moved copy at 0x100, so its sizes
        // are written there (0x100 + 0x20 and 0x100 + 0x28).
        put_u64(&mut bytes, 0x120, 0x160);
        put_u64(&mut bytes, 0x128, 0x160);
        put_u64(&mut bytes, 24, 0x400140);
        bytes[0x140..0x144].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        let plan = accepted(&bytes);
        assert_eq!(plan.copy_file, Extent::new(0, 0x160));
        assert_eq!(plan.initialized, Extent::new(0x400000, 0x400160));
        assert_eq!(plan.ehdr_va, Extent::new(0x400000, 0x400040));
        assert_eq!(plan.phdr_va, Extent::new(0x400100, 0x400138));
        assert_eq!(plan.entry, 0x400140);
        assert_eq!(plan.entry_span, Extent::new(0x400140, 0x400144));
        assert_eq!(plan.declared_zero, Extent::new(0x400160, 0x400160));
        assert_eq!(plan.rx_zero, Extent::new(0x400160, 0x401000));
        assert_eq!(plan.stack_words[5], 0x400100);
        assert_eq!(plan.stack_words[13], 0x400140);
        // The load page and the stack page keep the frozen layout, so this is a
        // moved header table, not a relocated image.
        assert_eq!(plan.rx_page, Extent::new(0x400000, 0x401000));
        assert_eq!(plan.stack_page, Extent::new(0x402000, 0x403000));
        assert_eq!(plan.stack_sp, 0x402f70);
        // None of these fields is the frozen literal value.
        assert_ne!(plan.phdr_va, Extent::new(0x400040, 0x400078));
        assert_ne!(plan.entry, 0x400078);
        assert_ne!(plan.initialized, Extent::new(0x400000, 0x4000bb));
        assert!(recipe_valid(&plan));
    }

    #[test]
    fn entry_end_overflow_is_rejected() {
        // The early `entry + 4` guard is defensive and subsumed: every admissible
        // entry lies in the one page at 0x400000, so an entry near `u64::MAX` is
        // already outside the aperture and outside initialized bytes. The profile
        // prescribes no public reason priority, so this pins rejection only.
        let bytes = mutated(|bytes| put_u64(bytes, 24, 0xffff_ffff_ffff_fffc));
        assert!(inspect(&bytes).is_err());
    }

    #[test]
    fn phdr_table_moved_out_of_the_load_is_rejected() {
        let mut bytes = base_image();
        let record = bytes[0x40..0x78].to_vec();
        bytes[0x100..0x138].copy_from_slice(&record);
        put_u64(&mut bytes, 32, 0x100);
        assert_eq!(rejected(&bytes), Reject::HeadersNotLoaded);
        put_u64(&mut bytes, 0x68, 0x138);
        assert_eq!(rejected(&bytes), Reject::HeadersNotLoaded);
    }

    #[test]
    fn partial_header_cover_is_rejected() {
        let bytes = mutated(|bytes| {
            put_u64(bytes, 0x48, 0x40);
            put_u64(bytes, 0x50, 0x400040);
            put_u64(bytes, 0x70, 0x1000);
        });
        assert_eq!(rejected(&bytes), Reject::HeadersNotLoaded);
    }

    #[test]
    fn stack_placement_accepts_the_exact_lower_bound() {
        let top = 0x1000;
        let layout = place_stack(top - 144, top, 16, 9).expect("144 bytes fit exactly");
        assert_eq!(layout.sp, top - 144);
        assert_eq!(layout.word_bytes, 128);
        assert_eq!(layout.string_lo, top - 16);
        assert_eq!(layout.string_hi, top - 7);
    }

    #[test]
    fn stack_placement_one_byte_short_is_rejected() {
        let top = 0x1000;
        assert!(place_stack(top - 143, top, 16, 9).is_none());
    }

    #[test]
    fn stack_placement_underflow_and_misalignment_are_rejected() {
        assert!(place_stack(0, 0x10, 16, 9).is_none());
        assert!(place_stack(0, 0x1001, 16, 9).is_none());
        assert!(place_stack(0, 0x1000, 16, 9).is_some());
    }

    #[test]
    fn stack_placement_overflowing_lengths_are_rejected() {
        assert!(place_stack(0, 0x1000, u64::MAX, 0).is_none());
        assert!(place_stack(0, 0x1000, 16, u64::MAX).is_none());
        assert!(place_stack(0, !15u64, 0x1fff_ffff_ffff_fffe, 0xe).is_none());
    }
}
