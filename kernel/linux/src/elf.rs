//! Checked native ELF64 mapping plans for the 4 KiB user profile.

const PAGE: usize = 4096;
const MACHINE: u16 = if cfg!(keruba_x86) { 62 } else { 183 };
const LOW: usize = 0x10000;
const HIGH: usize = 0x8000000;
const PIE_BASE: usize = 0x0040_0000;
// AArch64 device blocks and the VirtIO transport table live below this
// window. The mmap arena begins at its end.
pub const INTERP_BASE: usize = 0x0c00_0000;
pub const INTERP_END: usize = 0x1000_0000;
const PATH_MAX: usize = 4096;
const MAX_SEGMENTS: usize = 16;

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
}
const EMPTY: Segment = Segment {
    va: 0,
    memsz: 0,
    offset: 0,
    filesz: 0,
    write: false,
    execute: false,
};

#[derive(Debug)]
pub struct Plan {
    pub base: usize,
    pub entry: usize,
    pub phdr: usize,
    pub phnum: usize,
    pub brk: usize,
    interp: Option<(usize, usize)>,
    segments: [Segment; MAX_SEGMENTS],
    count: usize,
}
impl Plan {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }

    pub fn interpreter<'a>(&self, data: &'a [u8]) -> Result<Option<&'a [u8]>, Error> {
        self.interp
            .map(|(off, len)| bytes(data, off, len))
            .transpose()
    }
}

fn bytes(data: &[u8], at: usize, len: usize) -> Result<&[u8], Error> {
    data.get(at..at.checked_add(len).ok_or(Error::Overflow)?)
        .ok_or(Error::Truncated)
}
fn u16le(d: &[u8], p: usize) -> Result<u16, Error> {
    let b = bytes(d, p, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}
fn u32le(d: &[u8], p: usize) -> Result<u32, Error> {
    let b = bytes(d, p, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}
fn u64le(d: &[u8], p: usize) -> Result<u64, Error> {
    let b = bytes(d, p, 8)?;
    Ok(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}
fn num(d: &[u8], p: usize) -> Result<usize, Error> {
    usize::try_from(u64le(d, p)?).map_err(|_| Error::Overflow)
}
fn up(n: usize) -> Result<usize, Error> {
    Ok(n.checked_add(PAGE - 1).ok_or(Error::Overflow)? & !(PAGE - 1))
}

/// Plan the executable named by exec. AArch64 PIE can delegate relocation
/// to its PT_INTERP loader or enter directly as a self-relocating image.
/// Static ET_EXEC must be ready to enter as mapped.
pub fn parse(data: &[u8]) -> Result<Plan, Error> {
    parse_image(data, false)
}

/// Plan a self-relocating AArch64 ELF interpreter in its separate window.
pub fn parse_interpreter(data: &[u8]) -> Result<Plan, Error> {
    parse_image(data, true)
}

fn parse_image(data: &[u8], interpreter: bool) -> Result<Plan, Error> {
    let ident = bytes(data, 0, 16)?;
    if &ident[..4] != b"\x7fELF" || ident[4] != 2 || ident[5] != 1 || ident[6] != 1 {
        return Err(Error::Invalid);
    }
    if u16le(data, 18)? != MACHINE || u32le(data, 20)? != 1 {
        return Err(Error::Unsupported);
    }
    let (base, low, high) = match u16le(data, 16)? {
        2 if !interpreter => (0, LOW, HIGH),
        3 if !cfg!(keruba_x86) && !interpreter => (PIE_BASE, PIE_BASE, HIGH),
        3 if !cfg!(keruba_x86) => (INTERP_BASE, INTERP_BASE, INTERP_END),
        _ => return Err(Error::Unsupported),
    };
    if u16le(data, 52)? != 64 || u16le(data, 54)? != 56 {
        return Err(Error::Invalid);
    }
    let entry = base.checked_add(num(data, 24)?).ok_or(Error::Overflow)?;
    if (!cfg!(keruba_x86) && entry % 4 != 0) || u32le(data, 48)? != 0 {
        return Err(Error::Invalid);
    }
    let phoff = num(data, 32)?;
    if phoff < 64 {
        return Err(Error::Invalid);
    }
    let phnum = u16le(data, 56)? as usize;
    if phnum == 0 || phnum > 128 {
        return Err(Error::Unsupported);
    }
    let phlen = phnum.checked_mul(56).ok_or(Error::Overflow)?;
    let phend = phoff.checked_add(phlen).ok_or(Error::Overflow)?;
    bytes(data, phoff, phlen)?;
    if base == 0 {
        check_static_sections(data)?;
    }
    let mut plan = Plan {
        base,
        entry,
        phdr: 0,
        phnum,
        brk: 0,
        interp: None,
        segments: [EMPTY; MAX_SEGMENTS],
        count: 0,
    };
    let mut phdr = None;
    let mut declared_phdr = None;
    let mut tls = None;
    let mut dynamic = None;
    let mut executable_entry = false;
    for i in 0..phnum {
        let p = phoff + i * 56;
        let kind = u32le(data, p)?;
        let flags = u32le(data, p + 4)?;
        let offset = num(data, p + 8)?;
        let va = base
            .checked_add(num(data, p + 16)?)
            .ok_or(Error::Overflow)?;
        let filesz = num(data, p + 32)?;
        let memsz = num(data, p + 40)?;
        let align = num(data, p + 48)?;
        match kind {
            0 => {}
            2 if base != 0 => {
                if filesz < 16 || filesz > memsz || filesz % 16 != 0 {
                    return Err(Error::Invalid);
                }
                bytes(data, offset, filesz)?;
                if dynamic.replace((offset, va, filesz, memsz)).is_some() {
                    return Err(Error::Conflict);
                }
            }
            3 if base != 0 && !interpreter => {
                if !(2..=PATH_MAX).contains(&filesz) {
                    return Err(Error::Invalid);
                }
                let name = bytes(data, offset, filesz)?;
                let len = filesz - 1;
                if name[0] != b'/' || name[len] != 0 || name[..len].contains(&0) {
                    return Err(Error::Invalid);
                }
                if plan.interp.replace((offset, len)).is_some() {
                    return Err(Error::Conflict);
                }
            }
            4 | 0x6474e550 | 0x6474e552 | 0x6474e553 => {
                bytes(data, offset, filesz)?;
            }
            6 => {
                if declared_phdr.replace((offset, va, filesz, memsz)).is_some() {
                    return Err(Error::Conflict);
                }
                bytes(data, offset, filesz)?;
            }
            7 => {
                if filesz > memsz || (align > 1 && !align.is_power_of_two()) {
                    return Err(Error::Invalid);
                }
                bytes(data, offset, filesz)?;
                if tls.replace((offset, va, filesz, memsz)).is_some() {
                    return Err(Error::Conflict);
                }
            }
            0x6474e551 => {
                if flags & 1 != 0 {
                    return Err(Error::Unsupported);
                }
            }
            1 => {
                if flags & !7 != 0 || flags & 4 == 0 || flags & 3 == 3 {
                    return Err(Error::Unsupported);
                }
                if filesz > memsz || memsz == 0 {
                    return Err(Error::Invalid);
                }
                if align > 1 && (!align.is_power_of_two() || offset % align != va % align) {
                    return Err(Error::Invalid);
                }
                if offset % PAGE != va % PAGE {
                    return Err(Error::Invalid);
                }
                bytes(data, offset, filesz)?;
                let end = va.checked_add(memsz).ok_or(Error::Overflow)?;
                let page_lo = va & !(PAGE - 1);
                let page_hi = up(end)?;
                if page_lo < low || page_hi > high {
                    return Err(Error::Unsupported);
                }
                for other in plan.segments() {
                    let other_lo = other.va & !(PAGE - 1);
                    let other_hi = up(other.va.checked_add(other.memsz).ok_or(Error::Overflow)?)?;
                    if page_lo < other_hi && other_lo < page_hi {
                        return Err(Error::Conflict);
                    }
                }
                if plan.count == MAX_SEGMENTS {
                    return Err(Error::Unsupported);
                }
                let file_end = offset.checked_add(filesz).ok_or(Error::Overflow)?;
                if phoff >= offset && phend <= file_end {
                    let location = va.checked_add(phoff - offset).ok_or(Error::Overflow)?;
                    if phdr.replace(location).is_some() {
                        return Err(Error::Conflict);
                    }
                }
                if flags & 1 != 0
                    && entry >= va
                    && entry < va.checked_add(filesz).ok_or(Error::Overflow)?
                {
                    executable_entry = true;
                }
                plan.segments[plan.count] = Segment {
                    va,
                    memsz,
                    offset,
                    filesz,
                    write: flags & 2 != 0,
                    execute: flags & 1 != 0,
                };
                plan.count += 1;
                plan.brk = plan.brk.max(page_hi);
            }
            _ => return Err(Error::Unsupported),
        }
    }
    if !executable_entry {
        return Err(Error::Missing);
    }
    plan.phdr = phdr.ok_or(Error::Missing)?;
    if let Some((off, va, filesz, memsz)) = declared_phdr
        && (off != phoff || va != plan.phdr || filesz < phlen || memsz < phlen)
    {
        return Err(Error::Conflict);
    }
    for (off, va, filesz, memsz) in [tls, dynamic].into_iter().flatten() {
        let end = va.checked_add(memsz).ok_or(Error::Overflow)?;
        let file_end = off.checked_add(filesz).ok_or(Error::Overflow)?;
        let contained = plan.segments().iter().any(|s| {
            let seg_end = s.va.checked_add(s.memsz);
            let seg_file_end = s.offset.checked_add(s.filesz);
            va >= s.va
                && seg_end.is_some_and(|e| end <= e)
                && off >= s.offset
                && seg_file_end.is_some_and(|e| file_end <= e)
                && va.checked_sub(s.va) == off.checked_sub(s.offset)
        });
        if !contained {
            return Err(Error::Conflict);
        }
    }
    if base != 0 {
        if dynamic.is_none() || entry == base {
            return Err(Error::Missing);
        }
        // A directly executed dynamic loader (for example, ldd) has
        // AT_BASE=0. It uses its own program headers to locate the image.
        // In both modes require the ELF header at the bias.
        if plan.interp.is_none()
            && !plan
                .segments()
                .iter()
                .any(|s| s.va == base && s.offset == 0 && s.filesz >= 64)
        {
            return Err(Error::Missing);
        }
    }
    Ok(plan)
}

fn check_static_sections(data: &[u8]) -> Result<(), Error> {
    // A present section table can expose relocations that the kernel cannot
    // apply. Section-less ET_EXEC files still cannot use PT_DYNAMIC.
    let shoff = num(data, 40)?;
    let shentsize = u16le(data, 58)? as usize;
    let shnum = u16le(data, 60)? as usize;
    if shoff == 0 && shnum == 0 {
        return Ok(());
    }
    if shoff == 0 || shnum == 0 || shentsize != 64 {
        return Err(Error::Unsupported);
    }
    bytes(data, shoff, shnum.checked_mul(64).ok_or(Error::Overflow)?)?;
    for i in 0..shnum {
        let off = shoff + i * 64;
        let kind = u32le(data, off + 4)?;
        let flags = u64le(data, off + 8)?;
        let size = num(data, off + 32)?;
        if (kind == 4 || kind == 9 || kind == 19) && flags & 2 != 0 && size != 0 {
            return Err(Error::Unsupported);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w16(v: &mut [u8], p: usize, n: u16) {
        v[p..p + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn w32(v: &mut [u8], p: usize, n: u32) {
        v[p..p + 4].copy_from_slice(&n.to_le_bytes());
    }
    fn w64(v: &mut [u8], p: usize, n: u64) {
        v[p..p + 8].copy_from_slice(&n.to_le_bytes());
    }
    fn image() -> Vec<u8> {
        let mut v = vec![0u8; 4096];
        v[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        w16(&mut v, 16, 2);
        w16(&mut v, 18, MACHINE);
        w32(&mut v, 20, 1);
        w64(&mut v, 24, 0x400080);
        w64(&mut v, 32, 64);
        w16(&mut v, 52, 64);
        w16(&mut v, 54, 56);
        w16(&mut v, 56, 1);
        w32(&mut v, 64, 1);
        w32(&mut v, 68, 5);
        w64(&mut v, 80, 0x400000);
        w64(&mut v, 96, 4096);
        w64(&mut v, 104, 4096);
        w64(&mut v, 112, 4096);
        v
    }
    #[test]
    fn fixture_and_valid_plan() {
        let fixture = include_bytes!("../../m3-fixture-probe/fixture/fixture");
        if cfg!(keruba_x86) {
            assert!(matches!(parse(fixture), Err(Error::Unsupported)));
        } else {
            let p = parse(fixture).unwrap();
            assert_eq!(p.entry, 0x400078);
            assert_eq!(p.phdr, 0x400040);
            assert_eq!(p.phnum, 1);
            assert_eq!(p.brk, 0x401000);
        }
        let p = parse(&image()).unwrap();
        assert_eq!(p.segments().len(), 1);
        assert!(!p.segments()[0].write && p.segments()[0].execute);
    }
    #[test]
    fn instruction_alignment_and_machine_follow_the_target() {
        let mut bytes = image();
        w64(&mut bytes, 24, 0x400083);
        assert_eq!(parse(&bytes).is_ok(), cfg!(keruba_x86));
        w64(&mut bytes, 24, 0x400080);
        w16(&mut bytes, 18, if MACHINE == 62 { 183 } else { 62 });
        assert!(matches!(parse(&bytes), Err(Error::Unsupported)));
    }
    #[test]
    fn rejects_unsafe_mapping_and_truncation() {
        let mut v = image();
        w32(&mut v, 68, 7);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        let mut v = image();
        w64(&mut v, 104, 1);
        assert!(matches!(parse(&v), Err(Error::Invalid)));
        let mut v = image();
        w64(&mut v, 80, 0x8000000);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        let mut v = image();
        w64(&mut v, 24, 0x500000);
        assert!(matches!(parse(&v), Err(Error::Missing)));
        let mut v = image();
        w64(&mut v, 32, 0x1000);
        assert!(matches!(parse(&v), Err(Error::Truncated)));
        let v = image();
        for n in 0..120 {
            assert!(parse(&v[..n]).is_err());
        }
    }
    #[test]
    fn rejects_dynamic_stack_and_overlap() {
        let mut v = image();
        w16(&mut v, 56, 2);
        w32(&mut v, 120, 3);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        w32(&mut v, 120, 0x6474e551);
        w32(&mut v, 124, 7);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        let mut v = image();
        w16(&mut v, 56, 2);
        v.copy_within(64..120, 120);
        assert!(matches!(parse(&v), Err(Error::Conflict)));
    }
    #[test]
    fn rejects_allocatable_relocations() {
        let mut v = image();
        w64(&mut v, 40, 0x200);
        w16(&mut v, 58, 64);
        w16(&mut v, 60, 1);
        w32(&mut v, 0x204, 4);
        w64(&mut v, 0x208, 2);
        w64(&mut v, 0x220, 24);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
    }

    const INTERP_PATH: &[u8] = b"/lib/ld-musl-aarch64.so.1";

    fn shared_object() -> Vec<u8> {
        let mut v = image();
        w16(&mut v, 16, 3);
        w64(&mut v, 24, 0x300);
        w64(&mut v, 80, 0);
        w16(&mut v, 56, 2);
        // PT_DYNAMIC and a terminating DT_NULL.
        w32(&mut v, 120, 2);
        w64(&mut v, 128, 0x200);
        w64(&mut v, 136, 0x200);
        w64(&mut v, 152, 16);
        w64(&mut v, 160, 16);
        v
    }

    fn pie() -> Vec<u8> {
        let mut v = shared_object();
        w16(&mut v, 56, 3);
        w32(&mut v, 176, 3);
        w64(&mut v, 184, 0x220);
        w64(&mut v, 208, (INTERP_PATH.len() + 1) as u64);
        v[0x220..][..INTERP_PATH.len()].copy_from_slice(INTERP_PATH);
        v
    }

    #[test]
    fn pie_and_interpreter_use_separate_biases() {
        let program = pie();
        let loader = shared_object();
        if cfg!(keruba_x86) {
            assert!(matches!(parse(&program), Err(Error::Unsupported)));
            assert!(matches!(
                parse_interpreter(&loader),
                Err(Error::Unsupported)
            ));
            return;
        }
        let p = parse(&program).unwrap();
        assert_eq!(p.base, PIE_BASE);
        assert_eq!(p.entry, PIE_BASE + 0x300);
        assert_eq!(p.phdr, PIE_BASE + 64);
        assert_eq!(p.phnum, 3);
        assert_eq!(p.brk, PIE_BASE + PAGE);
        assert_eq!(p.interpreter(&program).unwrap(), Some(INTERP_PATH));
        let p = parse_interpreter(&loader).unwrap();
        assert_eq!(p.base, INTERP_BASE);
        assert_eq!(p.entry, INTERP_BASE + 0x300);
        assert_eq!(p.phdr, INTERP_BASE + 64);
        assert_eq!(p.brk, INTERP_BASE + PAGE);
        assert_eq!(p.interpreter(&loader).unwrap(), None);
        let direct = parse(&loader).unwrap();
        assert_eq!(direct.interpreter(&loader).unwrap(), None);
        assert_eq!(direct.entry, PIE_BASE + 0x300);
        assert_eq!(direct.phdr, PIE_BASE + 64);
        assert_eq!(direct.brk, PIE_BASE + PAGE);
        assert!(matches!(
            parse_interpreter(&program),
            Err(Error::Unsupported)
        ));
    }

    #[test]
    #[cfg(not(keruba_x86))]
    fn direct_dynamic_image_still_requires_entry_and_dynamic_table() {
        let mut no_entry = shared_object();
        w64(&mut no_entry, 24, 0);
        let mut no_dyn = shared_object();
        w16(&mut no_dyn, 56, 1);
        for v in [no_entry, no_dyn] {
            assert!(matches!(parse(&v), Err(Error::Missing)));
            assert!(matches!(parse_interpreter(&v), Err(Error::Missing)));
        }
    }

    #[test]
    #[cfg(not(keruba_x86))]
    fn rejects_malformed_elf_interpreter_and_wrapped_loads() {
        let mut v = pie();
        v[0x220 + INTERP_PATH.len()] = b'x';
        assert!(matches!(parse(&v), Err(Error::Invalid)));
        v[0x220 + INTERP_PATH.len()] = 0;
        v[0x220] = b'x';
        assert!(matches!(parse(&v), Err(Error::Invalid)));
        let mut v = pie();
        w16(&mut v, 56, 4);
        v.copy_within(176..232, 232);
        assert!(matches!(parse(&v), Err(Error::Conflict)));
        let mut v = pie();
        w64(&mut v, 136, 0x1200);
        assert!(matches!(parse(&v), Err(Error::Conflict)));
        let mut v = pie();
        w64(&mut v, 24, u64::MAX);
        assert!(matches!(parse(&v), Err(Error::Overflow)));
        let mut v = pie();
        w64(&mut v, 104, (HIGH - PIE_BASE + 1) as u64);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
    }
}
