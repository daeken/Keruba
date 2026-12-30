//! Checked subset of flattened device tree used by the single-bank boot profile.

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    Header,
    Structure,
    Unsupported,
    Missing,
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Boot<'a> {
    pub initrd_start: usize,
    pub initrd_end: usize,
    pub ram_start: usize,
    pub ram_size: usize,
    /// Command line without its terminating NUL.
    pub bootargs: &'a [u8],
}

fn u32be(data: &[u8], off: usize) -> Result<u32, Error> {
    let b = data
        .get(off..off.checked_add(4).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
fn span(data: &[u8], off: usize, len: usize) -> Result<&[u8], Error> {
    data.get(off..off.checked_add(len).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)
}
fn align4(n: usize) -> Result<usize, Error> {
    Ok(n.checked_add(3).ok_or(Error::Truncated)? & !3)
}
fn cstr(b: &[u8]) -> Result<&[u8], Error> {
    let end = b.iter().position(|&x| x == 0).ok_or(Error::Structure)?;
    Ok(&b[..end])
}
fn one_string(b: &[u8]) -> Result<&[u8], Error> {
    let s = cstr(b)?;
    if s.len() + 1 != b.len() {
        return Err(Error::Structure);
    }
    Ok(s)
}
fn number(b: &[u8]) -> Result<usize, Error> {
    let v = match b.len() {
        4 => u32be(b, 0)? as u64,
        8 => ((u32be(b, 0)? as u64) << 32) | u32be(b, 4)? as u64,
        _ => return Err(Error::Structure),
    };
    usize::try_from(v).map_err(|_| Error::Unsupported)
}
fn set<T>(slot: &mut Option<T>, v: T) -> Result<(), Error> {
    if slot.is_some() {
        return Err(Error::Conflict);
    }
    *slot = Some(v);
    Ok(())
}

/// Accepts one available root memory bank, one chosen node, empty reserve map, and no
/// reserved-memory children. The caller separately validates physical layout.
pub fn parse(blob: &[u8]) -> Result<Boot<'_>, Error> {
    if u32be(blob, 0)? != 0xd00dfeed {
        return Err(Error::Header);
    }
    let total = u32be(blob, 4)? as usize;
    if total < 40 {
        return Err(Error::Header);
    }
    let blob = span(blob, 0, total)?;
    let so = u32be(blob, 8)? as usize;
    let stro = u32be(blob, 12)? as usize;
    let ro = u32be(blob, 16)? as usize;
    let version = u32be(blob, 20)?;
    let compatible = u32be(blob, 24)?;
    if version < 17
        || compatible > 17
        || compatible > version
        || !so.is_multiple_of(4)
        || !ro.is_multiple_of(8)
    {
        return Err(Error::Header);
    }
    let strings_len = u32be(blob, 32)? as usize;
    let struct_len = u32be(blob, 36)? as usize;
    let structure = span(blob, so, struct_len)?;
    let strings = span(blob, stro, strings_len)?;
    let reserve = span(blob, ro, 16)?;
    if reserve.iter().any(|&v| v != 0) {
        return Err(Error::Unsupported);
    }
    let se = so.checked_add(struct_len).ok_or(Error::Header)?;
    let ste = stro.checked_add(strings_len).ok_or(Error::Header)?;
    let re = ro.checked_add(16).ok_or(Error::Header)?;
    if so < 40
        || stro < 40
        || ro < 40
        || (so < ste && stro < se)
        || (so < re && ro < se)
        || (stro < re && ro < ste)
    {
        return Err(Error::Header);
    }

    let mut pos = 0usize;
    let mut depth = 0usize;
    let mut root_seen = false;
    let mut ended = false;
    let mut chosen = false;
    let mut reserved = false;
    let mut seen_chosen = false;
    let mut seen_reserved = false;
    let mut candidate = false;
    let mut type_memory = None;
    let mut status = None;
    let mut reg = None;
    let mut memory = None;
    let mut addr_cells = None;
    let mut size_cells = None;
    let mut init_start = None;
    let mut init_end = None;
    let mut bootargs = None;
    while pos < structure.len() {
        let token = u32be(structure, pos)?;
        pos += 4;
        match token {
            1 => {
                let tail = structure.get(pos..).ok_or(Error::Truncated)?;
                let name = cstr(tail)?;
                pos = align4(pos.checked_add(name.len() + 1).ok_or(Error::Truncated)?)?;
                if pos > structure.len() {
                    return Err(Error::Truncated);
                }
                if depth == 0 {
                    if root_seen || !name.is_empty() {
                        return Err(Error::Structure);
                    }
                    root_seen = true;
                } else if depth == 1 {
                    chosen = name == b"chosen";
                    reserved = name == b"reserved-memory" || name.starts_with(b"reserved-memory@");
                    if chosen {
                        if seen_chosen {
                            return Err(Error::Conflict);
                        }
                        seen_chosen = true;
                    }
                    if reserved {
                        if seen_reserved {
                            return Err(Error::Conflict);
                        }
                        seen_reserved = true;
                    }
                    candidate = name == b"memory" || name.starts_with(b"memory@");
                    type_memory = None;
                    status = None;
                    reg = None;
                } else if depth == 2 && reserved {
                    return Err(Error::Unsupported);
                }
                depth = depth.checked_add(1).ok_or(Error::Structure)?;
            }
            2 => {
                if depth == 0 {
                    return Err(Error::Structure);
                }
                if depth == 2 {
                    if candidate && type_memory == Some(false) {
                        return Err(Error::Conflict);
                    }
                    if candidate || type_memory == Some(true) {
                        // A bank may also be identified by a late device_type.
                        // Only absent or explicitly available status is usable.
                        if let Some(raw) = status
                            && !matches!(one_string(raw)?, b"okay" | b"ok")
                        {
                            return Err(Error::Unsupported);
                        }
                        let r = reg.ok_or(Error::Missing)?;
                        set(&mut memory, r)?;
                    }
                    chosen = false;
                    reserved = false;
                    candidate = false;
                    type_memory = None;
                    reg = None;
                }
                depth -= 1;
            }
            3 => {
                if depth == 0 {
                    return Err(Error::Structure);
                }
                let len = u32be(structure, pos)? as usize;
                let off = u32be(structure, pos.checked_add(4).ok_or(Error::Truncated)?)? as usize;
                pos = pos.checked_add(8).ok_or(Error::Truncated)?;
                let value = span(structure, pos, len)?;
                pos = align4(pos.checked_add(len).ok_or(Error::Truncated)?)?;
                if pos > structure.len() {
                    return Err(Error::Truncated);
                }
                let name = cstr(strings.get(off..).ok_or(Error::Structure)?)?;
                if depth == 1 {
                    match name {
                        b"#address-cells" => {
                            if value.len() != 4 {
                                return Err(Error::Structure);
                            }
                            set(&mut addr_cells, number(value)?)?
                        }
                        b"#size-cells" => {
                            if value.len() != 4 {
                                return Err(Error::Structure);
                            }
                            set(&mut size_cells, number(value)?)?
                        }
                        _ => {}
                    }
                } else if depth == 2 && chosen {
                    match name {
                        b"linux,initrd-start" => set(&mut init_start, number(value)?)?,
                        b"linux,initrd-end" => set(&mut init_end, number(value)?)?,
                        b"bootargs" => set(&mut bootargs, one_string(value)?)?,
                        _ => {}
                    }
                } else if depth == 2 && !reserved {
                    match name {
                        b"device_type" => {
                            set(&mut type_memory, one_string(value)? == b"memory")?;
                        }
                        b"status" => set(&mut status, value)?,
                        b"reg" => set(&mut reg, value)?,
                        _ => {}
                    }
                }
            }
            4 => {} // NOP
            9 => {
                if depth != 0 || !root_seen {
                    return Err(Error::Structure);
                }
                ended = true;
                break;
            }
            _ => return Err(Error::Structure),
        }
    }
    if !ended || structure[pos..].iter().any(|&x| x != 0) {
        return Err(Error::Structure);
    }
    let ac = addr_cells.ok_or(Error::Missing)?;
    let sc = size_cells.ok_or(Error::Missing)?;
    if !(1..=2).contains(&ac) || !(1..=2).contains(&sc) {
        return Err(Error::Unsupported);
    }
    let reg = memory.ok_or(Error::Missing)?;
    if reg.len() != (ac + sc) * 4 {
        return Err(Error::Unsupported);
    }
    let ram_start = number(&reg[..ac * 4])?;
    let ram_size = number(&reg[ac * 4..])?;
    let initrd_start = init_start.ok_or(Error::Missing)?;
    let initrd_end = init_end.ok_or(Error::Missing)?;
    if ram_size == 0 || ram_start.checked_add(ram_size).is_none() || initrd_start >= initrd_end {
        return Err(Error::Structure);
    }
    Ok(Boot {
        initrd_start,
        initrd_end,
        ram_start,
        ram_size,
        bootargs: bootargs.unwrap_or(b""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(v: u32, out: &mut Vec<u8>) {
        out.extend(v.to_be_bytes());
    }
    fn node(name: &[u8], out: &mut Vec<u8>) {
        word(1, out);
        out.extend(name);
        out.push(0);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    fn prop(name_off: u32, value: &[u8], out: &mut Vec<u8>) {
        word(3, out);
        word(value.len() as u32, out);
        word(name_off, out);
        out.extend(value);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    fn tree(extra_reserved: bool) -> Vec<u8> {
        tree_with_status(extra_reserved, &[])
    }
    fn tree_with_status(extra_reserved: bool, statuses: &[&[u8]]) -> Vec<u8> {
        let names =
            b"#address-cells\0#size-cells\0reg\0linux,initrd-start\0linux,initrd-end\0bootargs\0status\0";
        let mut s = Vec::new();
        node(b"", &mut s);
        prop(0, &2u32.to_be_bytes(), &mut s);
        prop(15, &2u32.to_be_bytes(), &mut s);
        node(b"memory@40000000", &mut s);
        let mut reg = Vec::new();
        for x in [0, 0x40000000, 0, 0x20000000] {
            word(x, &mut reg);
        }
        prop(27, &reg, &mut s);
        for status in statuses {
            prop(76, status, &mut s);
        }
        word(2, &mut s);
        node(b"chosen", &mut s);
        prop(31, &0x48000000u32.to_be_bytes(), &mut s);
        prop(50, &0x48100000u32.to_be_bytes(), &mut s);
        prop(67, b"test=1\0", &mut s);
        word(2, &mut s);
        if extra_reserved {
            node(b"reserved-memory", &mut s);
            node(b"carveout", &mut s);
            word(2, &mut s);
            word(2, &mut s);
        }
        word(2, &mut s);
        word(9, &mut s);
        let mut b = Vec::new();
        for x in [
            0xd00dfeed,
            (56 + s.len() + names.len()) as u32,
            56,
            (56 + s.len()) as u32,
            40,
            17,
            16,
            0,
            names.len() as u32,
            s.len() as u32,
        ] {
            word(x, &mut b);
        }
        b.extend([0; 16]);
        b.extend(s);
        b.extend(names);
        b
    }
    #[test]
    fn valid_tree() {
        let b = tree(false);
        let boot = parse(&b).unwrap();
        assert_eq!((boot.ram_start, boot.ram_size), (0x40000000, 0x20000000));
        assert_eq!(
            (boot.initrd_start, boot.initrd_end),
            (0x48000000, 0x48100000)
        );
        assert_eq!(boot.bootargs, b"test=1");
    }
    #[test]
    fn a_bank_must_be_available() {
        for status in [b"ok\0".as_slice(), b"okay\0"] {
            assert!(parse(&tree_with_status(false, &[status])).is_ok());
        }
        for status in [
            b"disabled\0".as_slice(),
            b"reserved\0",
            b"fail\0",
            b"other\0",
        ] {
            assert_eq!(
                parse(&tree_with_status(false, &[status])),
                Err(Error::Unsupported)
            );
        }
        for status in [b"okay".as_slice(), b"okay\0disabled\0"] {
            assert_eq!(
                parse(&tree_with_status(false, &[status])),
                Err(Error::Structure)
            );
        }
        assert_eq!(
            parse(&tree_with_status(false, &[b"okay\0", b"ok\0"])),
            Err(Error::Conflict)
        );
    }
    #[test]
    fn rejects_reserved_and_truncation() {
        assert_eq!(parse(&tree(true)), Err(Error::Unsupported));
        let b = tree(false);
        for n in 0..b.len() {
            assert!(parse(&b[..n]).is_err());
        }
        let mut b = b;
        b[47] = 1;
        assert_eq!(parse(&b), Err(Error::Unsupported));
    }
    #[test]
    fn rejects_overlap_and_bad_tokens() {
        let mut b = tree(false);
        b[12..16].copy_from_slice(&56u32.to_be_bytes());
        assert_eq!(parse(&b), Err(Error::Header));
        let mut b = tree(false);
        b[56..60].copy_from_slice(&2u32.to_be_bytes());
        assert_eq!(parse(&b), Err(Error::Structure));
    }
}
