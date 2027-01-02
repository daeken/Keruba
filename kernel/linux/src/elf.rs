//! Checked native ELF64 mapping plans for the 4 KiB user profile.

use core::ops::Range;

#[path = "elf_load.rs"]
mod load;

/// End of the main executable and brk window, before the first possible device.
pub const MAIN_END: usize = load::HIGH;
pub use load::{Error, INTERP_BASE, INTERP_END, Segment};
use load::{LoadHeader, MAX_SEGMENTS, biased, check_fit, load_geometry, placement};
#[cfg(test)]
use load::{PAGE, PIE_BASE};

const MACHINE: u16 = if cfg!(keruba_x86) { 62 } else { 183 };
const PATH_MAX: usize = 4096;
const EMPTY: Segment = Segment {
    va: 0,
    memsz: 0,
    offset: 0,
    filesz: 0,
    write: false,
    execute: false,
    page_lo: 0,
    page_hi: 0,
    file_end: 0,
};

#[derive(Debug)]
pub struct Plan {
    pub base: usize,
    pub entry: usize,
    pub phdr: usize,
    pub phnum: usize,
    pub brk: usize,
    interp: Option<Range<usize>>,
    segments: [Segment; MAX_SEGMENTS],
    count: usize,
}
impl Plan {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }

    /// The checked file range of the interpreter path, excluding its final NUL.
    pub fn interpreter_range(&self) -> Option<Range<usize>> {
        self.interp.clone()
    }

    pub fn interpreter<'a>(&self, data: &'a [u8]) -> Result<Option<&'a [u8]>, Error> {
        self.interpreter_range()
            .map(|range| data.get(range).ok_or(Error::Truncated))
            .transpose()
    }
}

fn checked_range(file_len: usize, at: usize, len: usize) -> Result<Range<usize>, Error> {
    let end = at.checked_add(len).ok_or(Error::Overflow)?;
    if end > file_len {
        return Err(Error::Truncated);
    }
    Ok(at..end)
}

struct Reader<'a> {
    len: usize,
    read: &'a mut dyn FnMut(usize, &mut [u8]) -> Result<(), Error>,
}

impl Reader<'_> {
    fn range(&self, at: usize, len: usize) -> Result<Range<usize>, Error> {
        checked_range(self.len, at, len)
    }

    fn read_at(&mut self, at: usize, dest: &mut [u8]) -> Result<(), Error> {
        self.range(at, dest.len())?;
        if !dest.is_empty() {
            (self.read)(at, dest)?;
        }
        Ok(())
    }
}

fn bytes(data: &[u8], at: usize, len: usize) -> Result<&[u8], Error> {
    Ok(&data[checked_range(data.len(), at, len)?])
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
/// Plan the executable named by exec. Native ET_EXEC and PIE can delegate
/// relocation to PT_INTERP, and a self-relocating ET_DYN can enter directly.
/// Static ET_EXEC must be ready to enter as mapped. Its own startup code
/// can resolve indirect functions before calling main.
pub fn parse(data: &[u8]) -> Result<Plan, Error> {
    parse_slice(data, false)
}

/// Plan a self-relocating native ELF interpreter in its separate window.
pub fn parse_interpreter(data: &[u8]) -> Result<Plan, Error> {
    parse_slice(data, true)
}

fn parse_slice(data: &[u8], interpreter: bool) -> Result<Plan, Error> {
    parse_reader(data.len(), interpreter, |at, dest| {
        dest.copy_from_slice(bytes(data, at, dest.len())?);
        Ok(())
    })
}

/// Plan an executable or interpreter using exact reads of its ELF metadata.
/// The reader fills each buffer starting at the given byte offset. The file
/// length and contents must be stable across reads.
pub fn parse_reader(
    file_len: usize,
    interpreter: bool,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<(), Error>,
) -> Result<Plan, Error> {
    parse_image(
        Reader {
            len: file_len,
            read: &mut read,
        },
        interpreter,
    )
}

fn parse_image(mut file: Reader<'_>, interpreter: bool) -> Result<Plan, Error> {
    let mut header = [0; 64];
    // Decode short headers in the same order as complete headers.
    let data = &mut header[..file.len.min(64)];
    file.read_at(0, data)?;
    let ident = bytes(data, 0, 16)?;
    if &ident[..4] != b"\x7fELF" || ident[4] != 2 || ident[5] != 1 || ident[6] != 1 {
        return Err(Error::Invalid);
    }
    if u16le(data, 18)? != MACHINE || u32le(data, 20)? != 1 {
        return Err(Error::Unsupported);
    }
    let window = placement(u16le(data, 16)?, interpreter)?;
    let base = window.base;
    if u16le(data, 52)? != 64 || u16le(data, 54)? != 56 {
        return Err(Error::Invalid);
    }
    let entry = biased(base, num(data, 24)?)?;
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
    let phend = file.range(phoff, phlen)?.end;
    // An ET_EXEC keeps its specified addresses even when an interpreter
    // performs relocation. Only an ET_EXEC without PT_INTERP is static.
    let mut dynamic_image = base != 0;
    if !dynamic_image {
        let mut kind = [0; 4];
        for p in (phoff..phend).step_by(56) {
            file.read_at(p, &mut kind)?;
            if kind == [3, 0, 0, 0] {
                dynamic_image = true;
                break;
            }
        }
    }
    if !dynamic_image {
        check_static_sections(&mut file, data)?;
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
    let mut ph = [0; 56];
    for p in (phoff..phend).step_by(56) {
        file.read_at(p, &mut ph)?;
        let kind = u32le(&ph, 0)?;
        let flags = u32le(&ph, 4)?;
        let offset = num(&ph, 8)?;
        let va = num(&ph, 16)?;
        // The PT_LOAD geometry check takes the unrelocated header address.
        let va = if kind == 1 { va } else { biased(base, va)? };
        let filesz = num(&ph, 32)?;
        let memsz = num(&ph, 40)?;
        let align = num(&ph, 48)?;
        match kind {
            0 => {}
            2 if dynamic_image => {
                if filesz < 16 || filesz > memsz || filesz % 16 != 0 {
                    return Err(Error::Invalid);
                }
                file.range(offset, filesz)?;
                if dynamic.replace((offset, va, filesz, memsz)).is_some() {
                    return Err(Error::Conflict);
                }
            }
            3 if dynamic_image && !interpreter => {
                let path = check_interpreter_path(&mut file, offset, filesz)?;
                if plan.interp.replace(path).is_some() {
                    return Err(Error::Conflict);
                }
            }
            // Notes and GNU EH_FRAME, RELRO, PROPERTY and SFRAME carry
            // metadata. Only PT_LOAD creates mappings.
            4 | 0x6474e550 | 0x6474e552..=0x6474e554 => {
                file.range(offset, filesz)?;
            }
            6 => {
                if declared_phdr.replace((offset, va, filesz, memsz)).is_some() {
                    return Err(Error::Conflict);
                }
                file.range(offset, filesz)?;
            }
            7 => {
                if filesz > memsz || (align > 1 && !align.is_power_of_two()) {
                    return Err(Error::Invalid);
                }
                file.range(offset, filesz)?;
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
                let segment = load_geometry(
                    window,
                    LoadHeader {
                        flags,
                        offset,
                        va,
                        filesz,
                        memsz,
                        align,
                    },
                    file.len,
                )?;
                check_fit(plan.segments(), segment)?;
                if phoff >= offset && phend <= segment.file_end {
                    let location = biased(segment.va, phoff - offset)?;
                    if phdr.replace(location).is_some() {
                        return Err(Error::Conflict);
                    }
                }
                if segment.execute && entry >= segment.va && entry < biased(segment.va, filesz)? {
                    executable_entry = true;
                }
                plan.segments[plan.count] = segment;
                plan.count += 1;
                plan.brk = plan.brk.max(segment.page_hi);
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
    // PT_TLS describes a template copied to per-thread storage. Only
    // its initialized bytes need a mapping. In particular a pure .tbss
    // TLS image may start outside every PT_LOAD and needs no source at all.
    let template = if let Some((off, va, filesz, memsz)) = tls {
        va.checked_add(memsz).ok_or(Error::Overflow)?;
        (filesz != 0).then_some((off, va, filesz, filesz))
    } else {
        None
    };
    for (off, va, filesz, memsz) in [template, dynamic].into_iter().flatten() {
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
    if dynamic_image {
        if dynamic.is_none() || (base != 0 && entry == base) {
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

fn check_interpreter_path(
    file: &mut Reader<'_>,
    offset: usize,
    size: usize,
) -> Result<Range<usize>, Error> {
    if !(2..=PATH_MAX).contains(&size) {
        return Err(Error::Invalid);
    }
    let range = file.range(offset, size)?;
    let mut buf = [0; 128];
    for at in range.clone().step_by(buf.len()) {
        let remaining = range.end - at;
        let len = remaining.min(buf.len());
        let chunk = &mut buf[..len];
        file.read_at(at, chunk)?;
        let last = len == remaining;
        let content_len = len - usize::from(last);
        if (at == offset && chunk[0] != b'/')
            || (last && chunk[content_len] != 0)
            || chunk[..content_len].contains(&0)
        {
            return Err(Error::Invalid);
        }
    }
    Ok(offset..range.end - 1)
}

fn check_static_sections(file: &mut Reader<'_>, data: &[u8]) -> Result<(), Error> {
    // A static ET_EXEC must omit PT_DYNAMIC. Static glibc can still have a
    // RELA table of symbol-free IRELATIVE records for its own IFUNC startup.
    // Only the process reads the resolver and destination addresses. The
    // kernel neither calls a resolver nor modifies any loaded segment.
    const IRELATIVE: u64 = if cfg!(keruba_x86) { 37 } else { 1032 };
    const RELA: usize = 24;
    let mut budget = file.len;
    let shoff = num(data, 40)?;
    let shentsize = u16le(data, 58)? as usize;
    let shnum = u16le(data, 60)? as usize;
    if shoff == 0 && shnum == 0 {
        return Ok(());
    }
    if shoff == 0 || shnum == 0 || shentsize != 64 {
        return Err(Error::Unsupported);
    }
    let sections = file.range(shoff, shnum.checked_mul(64).ok_or(Error::Overflow)?)?;
    let mut sh = [0; 64];
    for off in sections.step_by(sh.len()) {
        file.read_at(off, &mut sh)?;
        let kind = u32le(&sh, 4)?;
        let flags = u64le(&sh, 8)?;
        let size = num(&sh, 32)?;
        if !matches!(kind, 4 | 9 | 19) || flags & 2 == 0 || size == 0 {
            continue;
        }
        if kind != 4 || num(&sh, 56)? != RELA || !size.is_multiple_of(RELA) {
            return Err(Error::Unsupported);
        }
        // Bound the total scan even if section headers refer to the same bytes.
        budget = budget.checked_sub(size).ok_or(Error::Unsupported)?;
        let table = file.range(num(&sh, 24)?, size)?;
        let mut kind = [0; 8];
        for record in table.step_by(RELA) {
            file.read_at(record + 8, &mut kind)?;
            if u64::from_le_bytes(kind) != IRELATIVE {
                return Err(Error::Unsupported);
            }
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
    fn tls_maps_only_the_initialized_part_of_the_thread_template() {
        let mut bytes = image();
        w16(&mut bytes, 56, 2);
        let tls = 64 + 56;
        w32(&mut bytes, tls, 7);
        w64(&mut bytes, tls + 8, 0xff8);
        w64(&mut bytes, tls + 16, 0x401ff8);
        w64(&mut bytes, tls + 40, 0x3c0);
        w64(&mut bytes, tls + 48, 8);
        // Pure zero-fill has no source. Adding an initialized prefix
        // requires both the file bytes and their exact load address.
        assert_eq!(parse(&bytes).unwrap().segments().len(), 1);
        w64(&mut bytes, tls + 32, 8);
        assert!(matches!(parse(&bytes), Err(Error::Conflict)));
        w64(&mut bytes, tls + 16, 0x400ff8);
        assert!(parse(&bytes).is_ok());
        w64(&mut bytes, tls + 32, 9);
        assert!(matches!(parse(&bytes), Err(Error::Truncated)));
        w64(&mut bytes, tls + 32, 0);
        w64(&mut bytes, tls + 16, u64::MAX - 4);
        assert!(matches!(parse(&bytes), Err(Error::Overflow)));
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
    fn main_load_can_reach_but_never_cross_first_device() {
        let limit = if cfg!(keruba_xavier) { 160 } else { 128 } << 20;
        assert_eq!(MAIN_END, limit);
        for mut v in [image(), pie(), fixed_dynamic(), shared_object()] {
            // The pinned AArch64 musl rust-lld ends in the former GIC window.
            w64(&mut v, 104, 0x0845_4338 - 0x400000);
            assert_eq!(parse(&v).is_ok(), cfg!(keruba_xavier));
            w64(&mut v, 104, (limit - 0x400000) as u64);
            assert_eq!(parse(&v).unwrap().brk, limit);
            w64(&mut v, 104, (limit - 0x400000 + 1) as u64);
            assert!(matches!(parse(&v), Err(Error::Unsupported)));
        }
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
        w64(&mut v, 80, MAIN_END as u64);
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
    fn unaligned_load_checks_the_page_prefix_and_the_last_file_byte() {
        let mut bytes = image();
        let file_end = 0x1083;
        bytes.resize(file_end, 0);
        w16(&mut bytes, 56, 2);
        w32(&mut bytes, 120, 1);
        w32(&mut bytes, 124, 6);
        w64(&mut bytes, 128, 0x107b);
        w64(&mut bytes, 136, 0x40307b);
        w64(&mut bytes, 152, 8);
        w64(&mut bytes, 160, 0xf86);
        w64(&mut bytes, 168, 4096);
        let plan = parse(&bytes).unwrap();
        let segment = plan.segments()[1];
        assert_eq!(segment.page_lo, 0x403000);
        assert_eq!(segment.page_hi, 0x405000);
        assert_eq!(segment.file_end, file_end);
        assert_eq!(segment.offset - (segment.va - segment.page_lo), 0x1000);
        assert!(segment.write && !segment.execute);
        assert!(matches!(
            parse(&bytes[..file_end - 1]),
            Err(Error::Truncated)
        ));
        w64(&mut bytes, 168, 1);
        w64(&mut bytes, 128, 0x107a);
        assert!(matches!(parse(&bytes), Err(Error::Invalid)));
    }

    #[test]
    fn adjacent_pages_fit_up_to_the_segment_limit() {
        let mut bytes = image();
        for i in 1..=MAX_SEGMENTS {
            let header = 64 + i * 56;
            w32(&mut bytes, header, 1);
            w32(&mut bytes, header + 4, 6);
            w64(&mut bytes, header + 16, (0x400000 + i * PAGE) as u64);
            w64(&mut bytes, header + 40, PAGE as u64);
        }
        w16(&mut bytes, 56, MAX_SEGMENTS as u16);
        let plan = parse(&bytes).unwrap();
        assert_eq!(plan.segments().len(), MAX_SEGMENTS);
        assert_eq!(plan.brk, 0x400000 + MAX_SEGMENTS * PAGE);
        w16(&mut bytes, 56, MAX_SEGMENTS as u16 + 1);
        assert!(matches!(parse(&bytes), Err(Error::Unsupported)));
    }

    #[test]
    fn gnu_sframe_is_bounded_file_metadata() {
        let mut v = image();
        w16(&mut v, 56, 2);
        w32(&mut v, 120, 0x6474e554);
        w64(&mut v, 128, 4096 - 65);
        w64(&mut v, 152, 65);
        assert_eq!(parse(&v).unwrap().segments().len(), 1);
        w64(&mut v, 152, 66);
        assert!(matches!(parse(&v), Err(Error::Truncated)));
    }

    #[test]
    fn rejects_dynamic_stack_and_overlap() {
        let mut v = image();
        w16(&mut v, 56, 2);
        w32(&mut v, 120, 2);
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
    fn rejects_unspecified_allocatable_relocations() {
        let mut v = image();
        w64(&mut v, 40, 0x200);
        w16(&mut v, 58, 64);
        w16(&mut v, 60, 1);
        w32(&mut v, 0x204, 4);
        w64(&mut v, 0x208, 2);
        w64(&mut v, 0x220, 24);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
    }

    #[test]
    fn static_glibc_resolves_its_own_native_ifuncs() {
        let mut v = image();
        w64(&mut v, 40, 0x200);
        w16(&mut v, 58, 64);
        w16(&mut v, 60, 1);
        w32(&mut v, 0x204, 4);
        w64(&mut v, 0x208, 2);
        w64(&mut v, 0x218, 0x300);
        w64(&mut v, 0x220, 48);
        w64(&mut v, 0x238, 24);
        let native = if cfg!(keruba_x86) { 37 } else { 1032 };
        w64(&mut v, 0x308, native);
        w64(&mut v, 0x320, native);
        assert_eq!(parse(&v).unwrap().entry, 0x400080);
        for other in [0, 37 + 1032 - native, native | (1 << 32)] {
            w64(&mut v, 0x320, other);
            assert!(matches!(parse(&v), Err(Error::Unsupported)));
        }
        w64(&mut v, 0x320, native);
        for kind in [9, 19] {
            w32(&mut v, 0x204, kind);
            assert!(matches!(parse(&v), Err(Error::Unsupported)));
        }
        w32(&mut v, 0x204, 4);
        w64(&mut v, 0x220, 47);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        w64(&mut v, 0x220, 48);
        w64(&mut v, 0x218, 4096 - 47);
        assert!(matches!(parse(&v), Err(Error::Truncated)));
    }

    const INTERP_PATH: &[u8] = if cfg!(keruba_x86) {
        b"/lib64/ld-linux-x86-64.so.2"
    } else {
        b"/lib/ld-musl-aarch64.so.1"
    };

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

    fn fixed_dynamic() -> Vec<u8> {
        let mut v = pie();
        w16(&mut v, 16, 2);
        w64(&mut v, 24, 0x400300);
        w64(&mut v, 80, 0x400000);
        w64(&mut v, 136, 0x400200);
        w64(&mut v, 192, 0x400220);
        v
    }

    #[test]
    fn fixed_dynamic_executable_uses_its_link_addresses() {
        let mut v = fixed_dynamic();
        // Allocatable RELA is valid when the interpreter handles it.
        w64(&mut v, 40, 0x400);
        w16(&mut v, 58, 64);
        w16(&mut v, 60, 1);
        w32(&mut v, 0x404, 4);
        w64(&mut v, 0x408, 2);
        w64(&mut v, 0x420, 24);
        let plan = parse(&v).unwrap();
        assert_eq!(plan.base, 0);
        assert_eq!(plan.entry, 0x400300);
        assert_eq!(plan.phdr, 0x400040);
        assert_eq!(plan.brk, 0x401000);
        assert_eq!(plan.interpreter(&v), Ok(Some(INTERP_PATH)));
        assert!(matches!(parse_interpreter(&v), Err(Error::Unsupported)));
    }

    #[test]
    fn fixed_dynamic_executable_requires_bounded_dynamic_and_interp_headers() {
        let mut v = fixed_dynamic();
        w32(&mut v, 176, 0);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
        w32(&mut v, 176, 3);
        w32(&mut v, 120, 0);
        assert!(matches!(parse(&v), Err(Error::Missing)));
        w32(&mut v, 120, 2);
        w64(&mut v, 136, 0x401200);
        assert!(matches!(parse(&v), Err(Error::Conflict)));
        w64(&mut v, 136, 0x400200);
        v[0x220 + INTERP_PATH.len()] = b'x';
        assert!(matches!(parse(&v), Err(Error::Invalid)));
    }

    #[test]
    fn pie_and_interpreter_use_separate_biases() {
        let program = pie();
        let loader = shared_object();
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
    fn reader_reads_only_metadata_for_a_large_executable() {
        let mut v = pie();
        let file_len = 80 << 20;
        w64(&mut v, 96, file_len as u64);
        w64(&mut v, 104, file_len as u64);
        let mut reads = Vec::new();
        let plan = parse_reader(file_len, false, |at, dest| {
            reads.push((at, dest.len()));
            dest.copy_from_slice(&v[at..at + dest.len()]);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            reads,
            [
                (0, 64),
                (64, 56),
                (120, 56),
                (176, 56),
                (0x220, INTERP_PATH.len() + 1)
            ]
        );
        assert_eq!(plan.entry, PIE_BASE + 0x300);
        assert_eq!(plan.segments()[0].file_end, file_len);
        assert_eq!(
            plan.interpreter_range(),
            Some(0x220..0x220 + INTERP_PATH.len())
        );
        assert_eq!(plan.interpreter(&v), Ok(Some(INTERP_PATH)));
        assert_eq!(plan.interpreter(&v[..0x220]), Err(Error::Truncated));
    }

    #[test]
    fn reader_checks_the_full_interpreter_path_and_excludes_its_nul() {
        let mut v = pie();
        let start = v.len() + 17;
        let end = start + PATH_MAX;
        v.resize(end, b'x');
        w64(&mut v, 184, start as u64);
        w64(&mut v, 208, PATH_MAX as u64);
        v[start] = b'/';
        v[end - 1] = 0;
        assert_eq!(parse(&v).unwrap().interpreter_range(), Some(start..end - 1));
        assert!(matches!(parse(&v[..end - 1]), Err(Error::Truncated)));
        for at in [start + 1, start + 128, end - 2] {
            v[at] = 0;
            assert!(matches!(parse(&v), Err(Error::Invalid)));
            v[at] = b'x';
        }
    }

    #[test]
    fn reader_propagates_read_errors() {
        let v = shared_object();
        let mut reads = Vec::new();
        let result = parse_reader(v.len(), true, |at, dest| {
            reads.push(at);
            if at == 120 {
                return Err(Error::Truncated);
            }
            dest.copy_from_slice(&v[at..at + dest.len()]);
            Ok(())
        });
        assert_eq!(reads, [0, 64, 120]);
        assert!(matches!(result, Err(Error::Truncated)));
    }

    #[test]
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
        w64(&mut v, 104, (MAIN_END - PIE_BASE + 1) as u64);
        assert!(matches!(parse(&v), Err(Error::Unsupported)));
    }
}
