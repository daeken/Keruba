//! Checked subset of flattened device tree used by the single-bank boot profile.

// The standalone geometry tests include this file by path. Keep the FDT
// decoder distinct from the bare-metal MMU backend in src/platform.rs.
#[path = "fdt/platform.rs"]
mod platform;

use platform::Platform;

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

#[cfg(feature = "disk")]
impl Boot<'_> {
    /// A missing initramfs is accepted only with an explicit, unambiguous
    /// raw ext4 root, init path and access mode.
    pub fn disk_root(&self) -> Option<bool> {
        if (self.initrd_start, self.initrd_end) != (0, 0) {
            return None;
        }
        disk_args(self.bootargs)
    }
}

#[cfg(feature = "disk")]
pub(crate) fn disk_args(args: &[u8]) -> Option<bool> {
    let mut root = None;
    let mut kind = None;
    let mut init = None;
    let mut readonly = None;
    for arg in args.split(u8::is_ascii_whitespace) {
        if let Some(v) = arg.strip_prefix(b"root=") {
            set(&mut root, v).ok()?;
        } else if let Some(v) = arg.strip_prefix(b"rootfstype=") {
            set(&mut kind, v).ok()?;
        } else if let Some(v) = arg.strip_prefix(b"init=") {
            set(&mut init, v).ok()?;
        } else if matches!(arg, b"ro" | b"rw") {
            set(&mut readonly, arg == b"ro").ok()?;
        } else if arg.starts_with(b"rdinit=") || arg.starts_with(b"rootflags=") {
            return None;
        }
    }
    if root? == b"/dev/vda" && kind? == b"ext4" && init? == b"/sbin/init" {
        readonly
    } else {
        None
    }
}

fn u32be(data: &[u8], off: usize) -> Result<u32, Error> {
    let b = data
        .get(off..off.checked_add(4).ok_or(Error::Truncated)?)
        .ok_or(Error::Truncated)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
fn cell(value: &[u8]) -> Result<u32, Error> {
    if value.len() != 4 {
        return Err(Error::Structure);
    }
    u32be(value, 0)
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

fn require_available(status: Option<&[u8]>) -> Result<(), Error> {
    if let Some(raw) = status
        && !matches!(one_string(raw)?, b"okay" | b"ok")
    {
        return Err(Error::Unsupported);
    }
    Ok(())
}

/// Accepts one available root memory bank, one chosen node, empty reserve map, and no
/// reserved-memory children. The caller separately validates physical layout.
pub fn parse(blob: &[u8]) -> Result<Boot<'_>, Error> {
    parse_boot(blob, None)
}

/// Also checks the QEMU virt-10.0 Cortex-A72 CPU topology and PSCI HVC conduit.
/// The returned count covers contiguous affinities starting at zero.
pub fn parse_platform(blob: &[u8]) -> Result<(Boot<'_>, usize), Error> {
    let mut platform = Platform::default();
    let boot = parse_boot(blob, Some(&mut platform))?;
    Ok((boot, platform.cpu_count()?))
}

/// Discover the ordinary virt system RAM using the same FDT and CPU
/// checks as `parse_platform`. `image_end` is the exclusive physical end of
/// the linked image, and `dtb` is the physical address of `blob`.
/// Loader inputs can lie anywhere in the advertised bank. The map
/// withholds every page touched by the loader prefix, image, FDT or initrd.
#[cfg(keruba_dynamic_ram)]
pub fn parse_memory(
    blob: &[u8],
    image_end: usize,
    dtb: usize,
) -> Result<(Boot<'_>, usize, crate::xavier::MemoryMap), Error> {
    let (boot, cpus) = parse_platform(blob)?;
    let dtb_len = u32be(blob, 4)? as usize;
    let memory = crate::xavier::MemoryMap::for_virt(&boot, image_end, dtb, dtb_len)?;
    Ok((boot, cpus, memory))
}

fn parse_boot<'a>(
    blob: &'a [u8],
    mut platform: Option<&mut Platform<'a>>,
) -> Result<Boot<'a>, Error> {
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
    if platform.is_some() && u32be(blob, 28)? != 0 {
        return Err(Error::Unsupported);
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
                if let Some(p) = platform.as_deref_mut() {
                    p.begin(depth, name)?;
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
                        require_available(status)?;
                        let r = reg.ok_or(Error::Missing)?;
                        set(&mut memory, r)?;
                    }
                    chosen = false;
                    reserved = false;
                    candidate = false;
                    type_memory = None;
                    reg = None;
                }
                if let Some(p) = platform.as_deref_mut() {
                    p.end(depth)?;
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
                        b"#address-cells" => set(&mut addr_cells, cell(value)? as usize)?,
                        b"#size-cells" => set(&mut size_cells, cell(value)? as usize)?,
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
                if let Some(p) = platform.as_deref_mut() {
                    p.property(depth, name, value)?;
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
    if platform.is_some() && (ac, sc) != (2, 2) {
        return Err(Error::Unsupported);
    }
    let reg = memory.ok_or(Error::Missing)?;
    if reg.len() != (ac + sc) * 4 {
        return Err(Error::Unsupported);
    }
    let ram_start = number(&reg[..ac * 4])?;
    let ram_size = number(&reg[ac * 4..])?;
    let bootargs = bootargs.unwrap_or(b"");
    let (initrd_start, initrd_end) = match (init_start, init_end) {
        (Some(start), Some(end)) if start < end => (start, end),
        (Some(_), Some(_)) => return Err(Error::Structure),
        #[cfg(feature = "disk")]
        (None, None) if disk_args(bootargs).is_some() => (0, 0),
        _ => return Err(Error::Missing),
    };
    if ram_size == 0 || ram_start.checked_add(ram_size).is_none() {
        return Err(Error::Structure);
    }
    Ok(Boot {
        initrd_start,
        initrd_end,
        ram_start,
        ram_size,
        bootargs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: &[u8] = b"#address-cells\0#size-cells\0reg\0linux,initrd-start\0linux,initrd-end\0bootargs\0status\0compatible\0device_type\0enable-method\0method\0cpu_on\0cpu\0";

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
    fn prop(name: &[u8], value: &[u8], out: &mut Vec<u8>) {
        let name_off = NAMES
            .windows(name.len() + 1)
            .enumerate()
            .find(|(offset, entry)| {
                (*offset == 0 || NAMES[offset - 1] == 0)
                    && &entry[..name.len()] == name
                    && entry[name.len()] == 0
            })
            .unwrap()
            .0;
        word(3, out);
        word(value.len() as u32, out);
        word(name_off as u32, out);
        out.extend(value);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    fn tree(extra_reserved: bool) -> Vec<u8> {
        tree_with_status(extra_reserved, &[])
    }
    fn tree_with_status(extra_reserved: bool, statuses: &[&[u8]]) -> Vec<u8> {
        tree_with_extra(extra_reserved, statuses, &[], &[])
    }
    fn tree_with_extra(
        extra_reserved: bool,
        statuses: &[&[u8]],
        root_props: &[u8],
        root_children: &[u8],
    ) -> Vec<u8> {
        tree_with_inputs(
            extra_reserved,
            statuses,
            root_props,
            root_children,
            Inputs {
                ram: [0x4000_0000, 0x2000_0000],
                initrd: Some((&0x4800_0000u32.to_be_bytes(), &0x4810_0000u32.to_be_bytes())),
                bootargs: b"test=1\0",
            },
        )
    }

    struct Inputs<'a> {
        ram: [u64; 2],
        initrd: Option<(&'a [u8], &'a [u8])>,
        bootargs: &'a [u8],
    }

    fn tree_with_inputs(
        extra_reserved: bool,
        statuses: &[&[u8]],
        root_props: &[u8],
        root_children: &[u8],
        inputs: Inputs<'_>,
    ) -> Vec<u8> {
        let mut s = Vec::new();
        node(b"", &mut s);
        prop(b"#address-cells", &2u32.to_be_bytes(), &mut s);
        prop(b"#size-cells", &2u32.to_be_bytes(), &mut s);
        s.extend(root_props);
        node(b"memory@40000000", &mut s);
        let mut reg = Vec::new();
        for cell in inputs.ram {
            reg.extend(cell.to_be_bytes());
        }
        prop(b"reg", &reg, &mut s);
        for status in statuses {
            prop(b"status", status, &mut s);
        }
        word(2, &mut s);
        node(b"chosen", &mut s);
        if let Some((start, end)) = inputs.initrd {
            prop(b"linux,initrd-start", start, &mut s);
            prop(b"linux,initrd-end", end, &mut s);
        }
        prop(b"bootargs", inputs.bootargs, &mut s);
        word(2, &mut s);
        if extra_reserved {
            node(b"reserved-memory", &mut s);
            node(b"carveout", &mut s);
            word(2, &mut s);
            word(2, &mut s);
        }
        s.extend(root_children);
        word(2, &mut s);
        word(9, &mut s);
        let mut b = Vec::new();
        for x in [
            0xd00dfeed,
            (56 + s.len() + NAMES.len()) as u32,
            56,
            (56 + s.len()) as u32,
            40,
            17,
            16,
            0,
            NAMES.len() as u32,
            s.len() as u32,
        ] {
            word(x, &mut b);
        }
        b.extend([0; 16]);
        b.extend(s);
        b.extend(NAMES);
        b
    }
    #[cfg(feature = "disk")]
    #[test]
    fn disk_root_needs_explicit_unique_kernel_arguments() {
        let args = b"console=ttyAMA0 root=/dev/vda rootwait rootfstype=ext4 init=/sbin/init ro";
        assert_eq!(disk_args(args), Some(true));
        assert_eq!(
            disk_args(b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init"),
            Some(false)
        );
        for suffix in [
            " root=/dev/vda",
            " init=/sbin/init",
            " rdinit=/init",
            " rw",
            " ro",
            " rootflags=sync",
        ] {
            assert_eq!(disk_args(&[&args[..], suffix.as_bytes()].concat()), None);
        }
        assert_eq!(
            disk_args(b"root=/dev/vdb rootfstype=ext4 rw init=/sbin/init"),
            None
        );
        assert_eq!(disk_args(b"root=/dev/vda rw init=/sbin/init"), None);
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

    type Properties = Vec<(&'static [u8], &'static [u8])>;

    fn platform_tree(affinities: &[usize], edit: impl FnMut(&[u8], &mut Properties)) -> Vec<u8> {
        let (root, nodes) = platform_nodes(affinities, edit);
        tree_with_extra(false, &[], &root, &nodes)
    }

    fn platform_nodes(
        affinities: &[usize],
        mut edit: impl FnMut(&[u8], &mut Properties),
    ) -> (Vec<u8>, Vec<u8>) {
        const CPU_NAMES: [&[u8]; 5] = [b"cpu@0", b"cpu@1", b"cpu@2", b"cpu@3", b"cpu@4"];
        const AFFINITIES: [[u8; 4]; 5] = [
            0u32.to_be_bytes(),
            1u32.to_be_bytes(),
            2u32.to_be_bytes(),
            3u32.to_be_bytes(),
            4u32.to_be_bytes(),
        ];
        let mut props = |name, mut values: Properties, out: &mut Vec<u8>| {
            edit(name, &mut values);
            for (property, value) in values {
                prop(property, value, out);
            }
        };
        let mut root = Vec::new();
        props(b"", vec![(b"compatible", b"linux,dummy-virt\0")], &mut root);
        let mut nodes = Vec::new();
        node(b"cpus", &mut nodes);
        props(
            b"cpus",
            vec![
                (b"#address-cells", &AFFINITIES[1]),
                (b"#size-cells", &AFFINITIES[0]),
            ],
            &mut nodes,
        );
        node(b"cpu-map", &mut nodes);
        node(b"socket0", &mut nodes);
        node(b"cluster0", &mut nodes);
        node(b"core0", &mut nodes);
        prop(b"cpu", &0x8001u32.to_be_bytes(), &mut nodes);
        for _ in 0..4 {
            word(2, &mut nodes);
        }
        for &affinity in affinities {
            let name = CPU_NAMES[affinity];
            node(name, &mut nodes);
            let mut values: Properties = vec![
                (b"device_type", b"cpu\0"),
                (b"compatible", b"arm,cortex-a72\0"),
                (b"reg", &AFFINITIES[affinity]),
            ];
            if affinities.len() > 1 {
                values.push((b"enable-method", b"psci\0"));
            }
            props(name, values, &mut nodes);
            word(2, &mut nodes);
        }
        word(2, &mut nodes);
        node(b"psci", &mut nodes);
        props(
            b"psci",
            vec![
                (b"compatible", b"arm,psci-1.0\0arm,psci-0.2\0arm,psci\0"),
                (b"method", b"hvc\0"),
                (b"cpu_on", &const { 0xc4000003u32.to_be_bytes() }),
            ],
            &mut nodes,
        );
        word(2, &mut nodes);
        (root, nodes)
    }

    #[test]
    fn accepts_pinned_cpu_counts_in_any_order() {
        for (count, affinities) in [&[0][..], &[1, 0], &[2, 1, 0], &[2, 3, 1, 0]]
            .into_iter()
            .enumerate()
        {
            let blob = platform_tree(affinities, |name, props| {
                if name == b"cpu@0" {
                    props.push((b"status", b"okay\0"));
                }
            });
            let boot = parse(&blob).unwrap();
            assert_eq!(parse_platform(&blob), Ok((boot, count + 1)));
        }
        assert_eq!(parse_platform(&tree(false)), Err(Error::Missing));
    }

    #[test]
    fn generic_armv8_cpu_is_specific_to_the_developer_machine() {
        for model in [b"arm,armv8\0".as_slice(), b"arm,other\0"] {
            let blob = platform_tree(&[0, 1], |name, props| {
                if name.starts_with(b"cpu@") {
                    props.retain(|(key, _)| *key != b"compatible");
                    props.push((b"compatible", model));
                }
            });
            let actual = parse_platform(&blob).map(|(_, count)| count);
            if cfg!(feature = "bootstrap") && model == b"arm,armv8\0" {
                assert_eq!(actual, Ok(2));
            } else {
                assert_eq!(actual, Err(Error::Unsupported));
            }
        }
    }

    #[test]
    fn rejects_duplicate_holey_or_out_of_range_affinities() {
        for (affinities, error) in [
            (&[][..], Error::Missing),
            (&[0, 0][..], Error::Conflict),
            (&[0, 2][..], Error::Conflict),
            (&[1][..], Error::Conflict),
            (&[0, 1, 2, 3, 4][..], Error::Unsupported),
        ] {
            assert_eq!(
                parse_platform(&platform_tree(affinities, |_, _| {})),
                Err(error)
            );
        }
        let mut blob = platform_tree(&[0, 1], |_, _| {});
        blob[31] = 1;
        assert_eq!(parse_platform(&blob), Err(Error::Unsupported));
    }

    #[test]
    fn rejects_unusable_topology_properties() {
        type Mutation = (&'static [u8], &'static [u8], Option<&'static [u8]>, Error);
        const MUTATIONS: &[Mutation] = &[
            (b"", b"compatible", Some(b"other\0"), Error::Unsupported),
            (
                b"cpus",
                b"#address-cells",
                Some(&2u32.to_be_bytes()),
                Error::Unsupported,
            ),
            (
                b"cpus",
                b"#size-cells",
                Some(&1u32.to_be_bytes()),
                Error::Unsupported,
            ),
            (b"cpus", b"status", Some(b"disabled\0"), Error::Unsupported),
            (b"cpu@1", b"reg", Some(&2u32.to_be_bytes()), Error::Conflict),
            (
                b"cpu@1",
                b"reg",
                Some(&1u64.to_be_bytes()),
                Error::Structure,
            ),
            (b"cpu@1", b"device_type", None, Error::Missing),
            (
                b"cpu@1",
                b"compatible",
                Some(b"arm,cortex-a57\0"),
                Error::Unsupported,
            ),
            (b"cpu@1", b"status", Some(b"disabled\0"), Error::Unsupported),
            (b"cpu@1", b"status", Some(b"okay"), Error::Structure),
            (b"cpu@1", b"enable-method", None, Error::Missing),
            (
                b"cpu@1",
                b"enable-method",
                Some(b"spin-table\0"),
                Error::Unsupported,
            ),
            (
                b"psci",
                b"compatible",
                Some(b"arm,psci\0"),
                Error::Unsupported,
            ),
            (b"psci", b"method", Some(b"smc\0"), Error::Unsupported),
            (
                b"psci",
                b"cpu_on",
                Some(&0x84000003u32.to_be_bytes()),
                Error::Unsupported,
            ),
            (b"psci", b"status", Some(b"disabled\0"), Error::Unsupported),
        ];
        for (node, property, replacement, error) in MUTATIONS {
            let blob = platform_tree(&[0, 1], |name, props| {
                if name == *node {
                    props.retain(|(key, _)| key != property);
                    if let Some(value) = replacement {
                        props.push((property, value));
                    }
                }
            });
            assert_eq!(
                parse_platform(&blob).as_ref().unwrap_err(),
                error,
                "{node:?} {property:?}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_topology_property() {
        let blob = platform_tree(&[0, 1], |name, props| {
            if name == b"psci" {
                props.push((b"method", b"hvc\0"));
            }
        });
        assert_eq!(parse_platform(&blob), Err(Error::Conflict));
    }
    #[cfg(keruba_dynamic_ram)]
    #[test]
    fn runtime_memory_includes_two_four_and_six_gib_banks_and_high_inputs() {
        use crate::{layout::PAGE, xavier::FrameMap};

        let (root, nodes) = platform_nodes(&[1, 0], |_, _| {});
        let image_end = 0x4021_2345usize;
        let bank_start = 0x4000_0000usize;
        for size in [2usize, 4, 6] {
            let ram_size = size << 30;
            let ram_end = bank_start + ram_size;
            let initrd_start = ram_end - (64 << 20) + 17;
            let initrd_end = initrd_start + (20 << 20) + 24;
            // The FDT starts close enough to cross a 2 MiB boundary.
            let dtb = ram_end - (2 << 20) - 8;
            let mut blob = tree_with_inputs(
                false,
                &[],
                &root,
                &nodes,
                Inputs {
                    ram: [bank_start as u64, ram_size as u64],
                    initrd: Some((
                        &(initrd_start as u64).to_be_bytes(),
                        &(initrd_end as u64).to_be_bytes(),
                    )),
                    bootargs: b"rdinit=/init\0",
                },
            );
            let total = blob.len();
            blob.resize(total + PAGE * 3, 0xff);
            let (boot, cpus, mut free) = parse_memory(&blob, image_end, dtb).unwrap();
            assert_eq!(parse_platform(&blob), Ok((boot, cpus)));
            assert_eq!(cpus, 2);
            let expected = [
                image_end.next_multiple_of(PAGE)..initrd_start / PAGE * PAGE,
                initrd_end.next_multiple_of(PAGE)..dtb / PAGE * PAGE,
                (dtb + total).next_multiple_of(PAGE)..ram_end,
            ];
            assert_eq!(free.ranges(), &expected);
            assert_eq!(free.total_bytes(), ram_size);
            assert_eq!(
                free.usable_bytes(),
                expected.iter().map(core::ops::Range::len).sum()
            );
            let workspace = 0x4800_0000..0x4820_0000;
            assert_eq!(free.reserve(workspace.clone()), Some(()));
            assert_eq!(free.reserve(workspace.clone()), None);
            let frames = FrameMap::new(&free).unwrap();
            assert_eq!(frames.len() * PAGE, free.usable_bytes());
            for forbidden in [
                bank_start,
                image_end / PAGE * PAGE,
                initrd_start / PAGE * PAGE,
                dtb / PAGE * PAGE,
                workspace.start,
            ] {
                assert_eq!(frames.frame(forbidden as u64), None);
            }
            assert!(
                frames
                    .frame(image_end.next_multiple_of(PAGE) as u64)
                    .is_some()
            );
            assert_eq!(
                frames.address(0),
                Some((dtb + total).next_multiple_of(PAGE) as u64)
            );
            assert!(frames.frame((ram_end - PAGE) as u64).is_some());
        }
    }

    #[cfg(keruba_dynamic_ram)]
    #[test]
    fn runtime_memory_rejects_overlapping_pages_and_invalid_placement() {
        use crate::layout::{MAX_DTB, PAGE};

        let blob = platform_tree(&[0], |_, _| {});
        let start = 0x4008_0000;
        let end = 0x4030_0000;
        assert_eq!(
            parse_memory(&blob, start, 0x4900_0000),
            Err(Error::Structure)
        );
        assert_eq!(parse_memory(&blob, end, 0x4000_0000), Err(Error::Conflict));
        assert_eq!(parse_memory(&blob, end, 0x4800_0000), Err(Error::Conflict));
        assert_eq!(
            parse_memory(&blob, 0x4800_0008, 0x4900_0000),
            Err(Error::Conflict)
        );
        assert_eq!(
            parse_memory(&blob, end, 0x5000_0001),
            Err(Error::Unsupported)
        );
        assert_eq!(
            parse_memory(&blob, end, 0x6000_0000),
            Err(Error::Unsupported)
        );
        assert_eq!(
            parse_memory(&blob, 0x6000_0001, 0x4900_0000),
            Err(Error::Unsupported)
        );
        assert_eq!(
            parse_memory(&blob, end, (1usize << 40) - PAGE),
            Err(Error::Unsupported)
        );

        let (root, nodes) = platform_nodes(&[0], |_, _| {});
        let too_wide = tree_with_inputs(
            false,
            &[],
            &root,
            &nodes,
            Inputs {
                ram: [0x4000_0000, 1 << 40],
                initrd: Some((&0x4800_0000u32.to_be_bytes(), &0x4810_0000u32.to_be_bytes())),
                bootargs: b"rdinit=/init\0",
            },
        );
        assert!(parse_platform(&too_wide).is_ok());
        assert_eq!(
            parse_memory(&too_wide, end, 0x4900_0000),
            Err(Error::Unsupported)
        );

        let mut padded = blob;
        padded.resize(MAX_DTB + 1, 0);
        padded[4..8].copy_from_slice(&((MAX_DTB + 1) as u32).to_be_bytes());
        assert!(parse_platform(&padded).is_ok());
        assert_eq!(
            parse_memory(&padded, end, 0x4900_0000),
            Err(Error::Unsupported)
        );
    }

    #[cfg(all(keruba_dynamic_ram, feature = "disk"))]
    #[test]
    fn runtime_disk_root_does_not_require_or_reserve_an_initrd() {
        let (root, nodes) = platform_nodes(&[0, 1, 2, 3], |_, _| {});
        let blob = tree_with_inputs(
            false,
            &[],
            &root,
            &nodes,
            Inputs {
                ram: [0x4000_0000, 6u64 << 30],
                initrd: None,
                bootargs: b"root=/dev/vda rootfstype=ext4 ro init=/sbin/init\0",
            },
        );
        let dtb = 0x1_0000_1000;
        let (boot, cpus, map) = parse_memory(&blob, 0x4020_0000, dtb).unwrap();
        assert_eq!(boot.disk_root(), Some(true));
        assert_eq!(cpus, 4);
        assert_eq!(
            map.ranges(),
            &[0x4020_0000..dtb, 0x1_0000_2000..0x1_c000_0000]
        );
    }
}
