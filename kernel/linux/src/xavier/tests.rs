use super::*;

// A small, synthetic CBoot tree. No device serial, command line from a
// personal machine or random seed is needed to exercise the parser.
#[derive(Default)]
struct Fixture {
    body: Vec<u8>,
    names: Vec<u8>,
    fields: std::collections::BTreeMap<String, usize>,
}
impl Fixture {
    fn token(&mut self, value: u32) {
        self.body.extend(value.to_be_bytes());
    }
    fn bytes(&mut self, bytes: &[u8]) {
        self.body.extend(bytes);
        self.body.resize(self.body.len().next_multiple_of(4), 0);
    }
    fn node(&mut self, name: &str) {
        self.token(1);
        self.bytes(format!("{name}\0").as_bytes());
    }
    fn prop(&mut self, name: &str, value: &[u8]) {
        self.token(3);
        self.token(value.len() as u32);
        self.token(self.names.len() as u32);
        self.names.extend(format!("{name}\0").as_bytes());
        self.fields.insert(name.into(), 72 + self.body.len());
        self.bytes(value);
    }
    fn reg(&mut self, cells: &[u64]) {
        self.wide_prop("reg", cells);
    }
    fn wide_prop(&mut self, name: &str, cells: &[u64]) {
        self.prop(
            name,
            &cells
                .iter()
                .copied()
                .flat_map(u64::to_be_bytes)
                .collect::<Vec<_>>(),
        );
    }
    fn widths(&mut self) {
        self.prop("#address-cells", &2u32.to_be_bytes());
        self.prop("#size-cells", &2u32.to_be_bytes());
    }
    fn build(&mut self) -> Vec<u8> {
        self.machine(&[], b"rdinit=/init\0\0\0\0")
    }
    fn machine(&mut self, processors: &[u64], args: &[u8]) -> Vec<u8> {
        self.node("");
        self.widths();
        self.prop("compatible", b"nvidia,jetson-xavier\0nvidia,tegra194\0");
        self.node("memory");
        self.prop("device_type", b"memory\0");
        self.reg(&[
            0x80000000,
            0x2c000000,
            0xac200000,
            0x44800000,
            1 << 32,
            7 << 32,
        ]);
        self.fields.insert("ram".into(), self.fields["reg"]);
        self.token(2);
        if !processors.is_empty() {
            self.node("cpus");
            self.prop("#address-cells", &2u32.to_be_bytes());
            self.prop("#size-cells", &0u32.to_be_bytes());
            for &id in processors {
                self.node(&format!("cpu@{id:x}"));
                self.prop("device_type", b"cpu\0");
                self.prop("reg", &id.to_be_bytes());
                self.prop("compatible", b"nvidia,carmel\0arm,armv8\0");
                self.prop("enable-method", b"psci\0");
                self.prop("status", b"okay\0");
                self.token(2);
            }
            self.token(2);
        }
        self.platform(false);
        self.node("reserved-memory");
        self.widths();
        self.prop("ranges", &[]);
        self.node("display");
        self.reg(&[0xa06aa000, 0x800000]);
        self.token(2);
        self.token(2);
        self.node("chosen");
        self.prop("linux,initrd-start", &0x93000000u64.to_be_bytes());
        self.prop("linux,initrd-end", &0x93143400u64.to_be_bytes());
        self.prop("bootargs", args);
        self.token(2);
        self.finish(&[(0x80000000, 0x10000)])
    }
    fn platform(&mut self, virt: bool) {
        self.node("psci");
        self.prop("compatible", b"arm,psci-1.0\0");
        self.prop("method", b"smc\0");
        self.token(2);
        if virt {
            self.node("pl011@9000000");
            self.prop("compatible", b"arm,pl011\0");
            self.reg(&[0x09000000, 4096]);
        } else {
            self.node("combined-uart");
            self.prop("compatible", b"nvidia,tegra186-combined-uart\0");
            self.reg(&[0x03c10000, 4, 0x0c168000, 4]);
        }
        self.fields.insert("uart".into(), self.fields["reg"]);
        self.token(2);
        if virt {
            self.node("intc@8000000");
            self.prop("compatible", b"arm,cortex-a15-gic\0");
            self.reg(&[0x08000000, 65536, 0x08010000, 65536]);
        } else {
            self.node("interrupt-controller@3881000");
            self.prop("compatible", b"arm,cortex-a15-gic\0");
            self.reg(&[0x03881000, 4096, 0x03882000, 8192]);
        }
        self.fields.insert("gic".into(), self.fields["reg"]);
        self.token(2);
        self.node("timer");
        self.prop("compatible", b"arm,armv8-timer\0");
        self.prop(
            "interrupts",
            &[1u32, 13, 0xff08, 1, 14, 0xff08]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        self.token(2);
    }
    fn finish(&mut self, reservations: &[(u64, u64)]) -> Vec<u8> {
        self.token(2);
        self.token(9);
        let len = self.body.len() as u32;
        let names = self.names.len() as u32;
        let structure = 40 + 16 * (1 + reservations.len() as u32);
        let header = [
            0xd00dfeed,
            structure + len + names,
            structure,
            structure + len,
            40,
            17,
            16,
            0,
            names,
            len,
        ];
        let mut blob: Vec<u8> = header.into_iter().flat_map(u32::to_be_bytes).collect();
        for &(base, size) in reservations {
            blob.extend(base.to_be_bytes());
            blob.extend(size.to_be_bytes());
        }
        blob.extend([0; 16]);
        blob.extend(&self.body);
        blob.extend(&self.names);
        blob
    }
}

#[test]
fn cboot_small_bank_and_loader_inputs() {
    let bytes = Fixture::default().build();
    let (board, boot, count) = parse(&bytes).unwrap();
    assert_eq!(count, 1);
    assert_eq!(board, Board::Xavier);
    assert!(board.accepts(0x4e0f0040));
    assert!(!board.accepts(0x410fd083));
    assert_eq!(boot.bootargs, b"rdinit=/init");
    let admit = |dtb| layout::admit(&boot, 0x83000000, dtb, bytes.len());
    let plan = admit(0x91000000).unwrap();
    assert_eq!(plan.archive, 0x93000000..0x93143400);
    assert_eq!(plan.pool, 0x84000000..0x88000000);
    assert_eq!(layout::shared_cache_address(511), Some(0x83fff000));
    assert_eq!(layout::shared_cache_address(512), None);
    for dtb in [0, 0x48000000, 0x84000000, 0x93000000, usize::MAX] {
        assert!(admit(dtb).is_err());
    }
    for image in [0, 0x83e01000, 0x84000000] {
        assert!(layout::admit(&boot, image, 0x91000000, bytes.len()).is_err());
    }
}

#[test]
fn refuse_incompatible_nodes_and_padding() {
    let mut f = Fixture::default();
    let bytes = f.build();
    for (name, offset) in [
        ("ram", 4),
        ("uart", 5),
        ("uart", 21),
        ("gic", 4),
        ("gic", 20),
        ("method", 0),
        ("interrupts", 19),
        ("bootargs", 14),
    ] {
        let mut altered = bytes.clone();
        altered[f.fields[name] + offset] ^= 1;
        assert!(parse(&altered).is_none(), "{name} at {offset}");
    }
    for n in 0..bytes.len() {
        assert!(parse(&bytes[..n]).is_none());
    }
}

#[test]
fn keep_both_kinds_of_firmware_reservation_outside_the_bank() {
    let mut f = Fixture::default();
    let bytes = f.build();
    for start in [40, f.fields["reg"]] {
        for base in [0x8007ffff, 0x84000000, 0x91000000, 0x9fffffff, u64::MAX] {
            let mut changed = bytes.clone();
            changed[start..start + 8].copy_from_slice(&base.to_be_bytes());
            assert!(parse(&changed).is_none());
        }
    }
}

#[test]
fn clustered_cpu_prefix_is_opt_in_and_complete() {
    const ARGS: &[u8] = b"rdinit=/init keruba.cpus=4\0\0\0";
    let all = [0, 1, 0x100, 0x101, 0x200, 0x201, 0x300, 0x301];
    for (args, count) in [
        (b"rdinit=/init\0".as_slice(), 1),
        (b"keruba.cpus=2\0", 2),
        (ARGS, 4),
        (b"keruba.cpus=8\0", 8),
    ] {
        let data = Fixture::default().machine(&all, args);
        assert_eq!(parse(&data).unwrap().2, count);
    }
    for wrong in [
        &[][..],
        &all[..3],
        &[0, 1, 2, 3],
        &[0, 1, 0x100, 0x101, 0x100],
    ] {
        assert!(parse(&Fixture::default().machine(wrong, ARGS)).is_none());
    }
    for absent in 0..all.len() {
        let mut missing = all;
        missing[absent] = 0x400;
        assert!(parse(&Fixture::default().machine(&missing, b"keruba.cpus=8\0")).is_none());
    }
    let mut f = Fixture::default();
    let exact = f.machine(&[0x101, 1, 0, 0x100], ARGS);
    assert_eq!(parse(&exact).unwrap().2, 4);
    for field in ["enable-method", "status"] {
        let mut changed = exact.clone();
        changed[f.fields[field]] = b'x';
        assert!(parse(&changed).is_none());
    }
}

const MAP_IMAGE_END: usize = 0x8300_0000;
const MAP_DTB: usize = 0x9100_0000;
const MAP_INITRD: [u64; 2] = [0x9300_0123, 0x9300_2345];
const LIMIT: u64 = 1 << 40;

impl Fixture {
    fn map(virt: bool, initrd: [u64; 2]) -> Self {
        Self::with_inputs(
            virt,
            Some(&initrd[0].to_be_bytes()),
            Some(&initrd[1].to_be_bytes()),
            b"rdinit=/init\0",
        )
    }

    fn with_inputs(virt: bool, start: Option<&[u8]>, end: Option<&[u8]>, bootargs: &[u8]) -> Self {
        let mut f = Fixture::default();
        f.node("");
        f.widths();
        let compatible = if virt {
            b"linux,dummy-virt\0".as_slice()
        } else {
            b"nvidia,jetson-xavier\0nvidia,tegra194\0"
        };
        f.prop("compatible", compatible);
        f.platform(virt);
        f.node("chosen");
        if let Some(start) = start {
            f.prop("linux,initrd-start", start);
        }
        if let Some(end) = end {
            f.prop("linux,initrd-end", end);
        }
        f.prop("bootargs", bootargs);
        f.token(2);
        f
    }

    fn ram(&mut self, name: &str, spans: &[u64]) {
        self.node(name);
        self.prop("device_type", b"memory\0");
        self.reg(spans);
        self.token(2);
    }

    fn reserved_bus(&mut self) {
        self.node("reserved-memory");
        self.widths();
        self.prop("ranges", &[]);
    }
}

fn discover(data: &[u8]) -> Option<MemoryMap> {
    memory_map(data, MAP_IMAGE_END, MAP_DTB)
}

const DISK_ARGS: &[u8] = b"root=/dev/vda rootfstype=ext4 ro init=/sbin/init\0";

#[test]
fn only_opted_in_disk_root_can_omit_the_archive() {
    for (board, virt, ram) in [
        (Board::Xavier, false, [0x80000000, 0x20000000]),
        (Board::Virt, true, [0x40000000, 0x80000000]),
    ] {
        let mut initrd = Fixture::map(virt, MAP_INITRD);
        initrd.ram("memory", &ram);
        let baseline = discover(&initrd.finish(&[])).unwrap();

        let mut root = Fixture::with_inputs(virt, None, None, DISK_ARGS);
        root.ram("memory", &ram);
        let tree = root.finish(&[]);
        let parsed = parse_memory(&tree, MAP_IMAGE_END, MAP_DTB);
        if !cfg!(all(feature = "xavier-root", feature = "disk")) {
            assert!(parsed.is_none());
            continue;
        }

        let (observed, boot, cpus, map) = parsed.unwrap();
        assert_eq!(observed, board);
        assert_eq!(cpus, 1);
        assert_eq!((boot.initrd_start, boot.initrd_end), (0, 0));
        #[cfg(feature = "disk")]
        assert_eq!(boot.disk_root(), Some(true));
        let plan = layout::admit(&boot, MAP_IMAGE_END, MAP_DTB, tree.len()).unwrap();
        assert_eq!(plan.archive, 0..0);
        assert_eq!(map.total_bytes(), baseline.total_bytes());
        let start = MAP_INITRD[0] as usize / layout::PAGE * layout::PAGE;
        let end = (MAP_INITRD[1] as usize).next_multiple_of(layout::PAGE);
        assert_eq!(map.usable_bytes() - baseline.usable_bytes(), end - start);
        let frames = FrameMap::new(&map).unwrap();
        assert!(frames.frame(start as u64).is_some());
        assert!(frames.frame((end - layout::PAGE) as u64).is_some());
        assert!(frames.frame(MAP_DTB as u64).is_none());
    }
}

#[test]
fn cboot_empty_ramdisk_pair_needs_a_physical_disk_root() {
    let z = [0u8; 8];
    for virt in [false, true] {
        for args in [DISK_ARGS, b"rdinit=/init\0", b"root=/dev/vda rw\0"] {
            let mut f = Fixture::with_inputs(virt, Some(&z), Some(&z), args);
            let ram = if virt {
                [0x40000000, 0x80000000]
            } else {
                [0x80000000, 0x20000000]
            };
            f.ram("memory", &ram);
            let accepted = !virt && args == DISK_ARGS && cfg!(feature = "xavier-root");
            assert_eq!(discover(&f.finish(&[])).is_some(), accepted);
        }
    }
}

#[test]
fn disk_arguments_do_not_rescue_invalid_archive_properties() {
    let start = MAP_INITRD[0].to_be_bytes();
    let end = MAP_INITRD[1].to_be_bytes();
    let zero = 0u64.to_be_bytes();
    for (start, end) in [
        (None, Some(&end[..])),
        (Some(&start[..]), None),
        (Some(&[][..]), Some(&end[..])),
        (Some(&start[..]), Some(&end[..4])),
        (Some(&start[..]), Some(&start[..])),
        (Some(&zero[..]), Some(&end[..])),
        (Some(&end[..]), Some(&start[..])),
    ] {
        let mut f = Fixture::with_inputs(false, start, end, DISK_ARGS);
        f.ram("memory", &[0x80000000, 0x20000000]);
        let tree = f.finish(&[]);
        assert!(parse(&tree).is_none(), "{start:?} {end:?}");
        assert!(discover(&tree).is_none(), "{start:?} {end:?}");
    }
}

#[test]
fn absent_archive_still_requires_unambiguous_disk_arguments() {
    for args in [
        b"rdinit=/init\0".as_slice(),
        b"root=/dev/vda rootfstype=ext4 init=/sbin/init\0",
        b"root=/dev/vda rootfstype=ext4 ro rw init=/sbin/init\0",
        b"root=/dev/vdb rootfstype=ext4 ro init=/sbin/init\0",
    ] {
        let mut f = Fixture::with_inputs(false, None, None, args);
        f.ram("memory", &[0x80000000, 0x20000000]);
        assert!(discover(&f.finish(&[])).is_none(), "{args:?}");
    }
}

#[test]
fn whole_ram_includes_all_banks_and_uses_exact_loader_footprints() {
    let mut f = Fixture::map(false, MAP_INITRD);
    // Adjacent fragments share a page. A gap between other fragments does not.
    f.ram("other-bank@100000000", &[1 << 32, 0x6000]);
    f.ram("memory@90003001", &[0x90003001, 0x1000, 0x90000000, 0x3001]);
    f.ram("memory@80000000", &[0x80000000, 0x10000000]);
    f.ram("memory@90100000", &[0x90100800, 0x10000]);
    f.ram("memory@91000000", &[0x91000000, 0x01000000]);
    f.ram("memory@93000000", &[0x93000000, 0x01000000]);
    f.node("memory@1");
    f.prop("device_type", b"memory\0");
    f.prop("status", b"disabled\0");
    f.prop("reg", b"ignored");
    f.token(2);
    f.reserved_bus();
    f.node("across-banks");
    f.reg(&[0x90003fff, 0x100803]);
    f.prop("no-map", &[]);
    f.token(2);
    f.node("other-owners");
    f.reg(&[0, 0, 0x9ff00000, 0x10000]);
    f.wide_prop("size", &[LIMIT]); // The supplied reg wins.
    f.wide_prop("alignment", &[3]);
    f.token(2);
    f.token(2);
    let mut blob = f.finish(&[(0x830021ff, 0x101), (0x830021fe, 0x500), (0x91000001, 1)]);
    assert!(blob.len() < layout::PAGE);
    blob.extend([0xff; layout::PAGE * 2]);

    let map = discover(&blob).unwrap();
    let expected = [
        0x83000000..0x83002000,
        0x83003000..0x83e00000,
        0x84000000..0x90003000,
        0x90105000..0x90110000,
        0x91001000..0x92000000,
        0x93003000..0x94000000,
        0x1_00000000..0x1_00006000,
    ];
    assert_eq!(map.ranges(), expected);
    assert_eq!(map.total_bytes(), 0x12000000 + 0x4000 + 0xf000 + 0x6000);
    let usable = expected.iter().map(core::ops::Range::len).sum::<usize>();
    assert_eq!(map.usable_bytes(), usable);
    assert_eq!(map.reserved_bytes(), map.total_bytes() - usable);
    assert_eq!(discover(&blob).as_ref(), Some(&map));
}

#[test]
fn dynamic_reservations_respect_static_claims_windows_and_alignment() {
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000, 1 << 32, 0x20000]);
    f.reserved_bus();
    f.node("dynamic-nomap");
    f.wide_prop("size", &[0x1001]);
    f.wide_prop("alignment", &[0x4000]);
    // The first tuple lists a higher address. The lower tuple may use
    // the old fixed pool when the boot-time map can honor that request.
    f.wide_prop("alloc-ranges", &[1 << 32, 0x20000, 0x84000001, 0x4008000]);
    f.prop("no-map", &[]);
    f.token(2);
    f.node("dynamic-reusable");
    f.wide_prop("size", &[0x2000]);
    f.wide_prop("alloc-ranges", &[0x88003000, 0x9000]);
    f.prop("reusable", &[]);
    f.token(2);
    f.node("static@88000000");
    f.reg(&[0x88000000, 0x2001]);
    f.token(2);
    f.node("disabled");
    f.prop("status", b"fail-firmware\0");
    f.wide_prop("size", &[u64::MAX]);
    f.token(2);
    f.token(2);
    let blob = f.finish(&[]);
    let map = discover(&blob).unwrap();
    assert_eq!(discover(&blob).as_ref(), Some(&map));
    assert!(map.ranges().contains(&(0x84000000..0x84004000)));
    assert!(map.ranges().contains(&(0x84006000..0x88000000)));
    assert!(map.ranges().contains(&(0x88005000..MAP_DTB)));
    assert!(map.ranges().contains(&(0x1_00000000..0x1_00020000)));
}

#[test]
fn larger_virt_keeps_its_trampoline_and_returns_all_higher_ram() {
    for gib in [2, 3, 6, 32] {
        let mut f = Fixture::map(true, [0x93000000, MAP_INITRD[1]]);
        f.ram("memory@40000000", &[0x40000000, gib << 30]);
        let blob = f.finish(&[]);
        assert_eq!(parse(&blob).unwrap().0, Board::Virt);
        let map = discover(&blob).unwrap();
        assert_eq!(map.total_bytes(), (gib << 30) as usize);
        assert_eq!(map.ranges()[0], 0x4020_0000..0x8000_0000);
        assert_eq!(map.ranges()[1].start, MAP_IMAGE_END);
        assert_eq!(
            map.ranges().last().unwrap().end,
            0x40000000 + (gib << 30) as usize
        );
        assert_eq!(map.usable_bytes() + map.reserved_bytes(), map.total_bytes());
        assert!(map.reserved_bytes() < 128 << 20);
    }
}

#[test]
fn consume_only_available_aligned_ranges_for_kernel_metadata() {
    let mut map = discover(&Fixture::default().build()).unwrap();
    let total = map.total_bytes();
    let usable = map.usable_bytes();
    for extent in [
        0..0,
        0x83000000..0x83001001,
        0x83dff000..0x83e01000,
        0..0x1000,
    ] {
        assert!(map.reserve(extent).is_none());
        assert_eq!(map.usable_bytes(), usable);
    }
    assert_eq!(map.reserve(0x83001000..0x83002000), Some(()));
    assert_eq!(
        map.ranges()[..2],
        [0x83000000..0x83001000, 0x83002000..0x83e00000]
    );
    assert_eq!(map.total_bytes(), total);
    assert_eq!(map.usable_bytes(), usable - 4096);
    assert_eq!(map.reserved_bytes(), total - usable + 4096);
    assert!(map.reserve(0x83001000..0x83002000).is_none());
}

#[test]
fn gr_dma_rounds_up_and_excludes_all_pinned_frames() {
    let pool = layout::POOL;
    let block = 2 << 20;
    let hole = pool.start + block;
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    let mut map = discover(&f.finish(&[(hole as u64, 1)])).unwrap();
    let total = map.total_bytes();
    let usable = map.usable_bytes();
    let expected = pool.start + 2 * block..pool.start + 4 * block;
    assert_eq!(map.reserve_gr_dma(block + 1), Some(expected.clone()));
    assert_eq!(map.total_bytes(), total);
    assert_eq!(map.usable_bytes(), usable - expected.len());
    let frames = FrameMap::new(&map).unwrap();
    assert_eq!(frames.len() * layout::PAGE, map.usable_bytes());
    for page in expected.clone().step_by(layout::PAGE) {
        assert_eq!(frames.frame(page as u64), None);
    }
    assert!(frames.frame(hole as u64).is_none());
    assert!(
        frames
            .frame((expected.start - layout::PAGE) as u64)
            .is_some()
    );
    assert!(frames.frame(expected.end as u64).is_some());
}

#[test]
fn gr_dma_refuses_fragmentation_and_out_of_pool_space_without_mutating_map() {
    let pool = layout::POOL;
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    let half = pool.len() / 2;
    let blob = f.finish(&[((pool.start + half) as u64, 1)]);
    let mut map = discover(&blob).unwrap();
    for bytes in [0, half + 1, pool.len(), pool.len() + 1, usize::MAX] {
        assert_eq!(map.reserve_gr_dma(bytes), None);
        assert_eq!(map, discover(&blob).unwrap());
    }
    assert_eq!(
        map.reserve_gr_dma(half),
        Some(pool.start..pool.start + half)
    );
    assert_eq!(map.reserve_gr_dma(half), None);
}

#[test]
fn reject_ambiguous_banks_bad_addresses_and_header_reservations() {
    for (name, spans) in [
        ("duplicate-bank", [0x9fffffff, 0x2000]),
        ("memory", [0x1_00000000, 0x1000]),
        ("empty-bank", [0x1_00000000, 0]),
        ("overflow", [u64::MAX - 0x1000, 0x2000]),
        ("outside-pa", [LIMIT - 0x1000, 0x1001]),
    ] {
        let mut f = Fixture::map(false, MAP_INITRD);
        f.ram("memory", &[0x80000000, 0x20000000]);
        f.ram(name, &spans);
        assert!(discover(&f.finish(&[])).is_none(), "{name}");
    }
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000, LIMIT - 0x1000, 0x1000]);
    let good = f.finish(&[(0x80000000, 0x10000)]);
    assert_eq!(
        discover(&good).unwrap().ranges().last(),
        Some(&((LIMIT as usize - 4096)..LIMIT as usize))
    );
    for n in 0..good.len() {
        assert!(discover(&good[..n]).is_none());
    }
    for (offset, value) in [(16, 39u32), (16, 44), (16, 72), (24, 18)] {
        let mut bad = good.clone();
        bad[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        assert!(discover(&bad).is_none());
    }
    let mut bad = good.clone();
    bad[56..64].copy_from_slice(&0x80010000u64.to_be_bytes());
    assert!(discover(&bad).is_none()); // No terminator in the reserve block.
    let mut bad = good;
    bad[40..48].copy_from_slice(&u64::MAX.to_be_bytes());
    assert!(discover(&bad).is_none());
}

#[test]
fn reject_boot_footprints_that_collide_or_are_not_in_ram() {
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    let data = f.finish(&[]);
    for dtb in [
        0x7ffff000,
        0x83000001,
        0x83e00000,
        0x84000000,
        0x93000000,
        0xa0000000,
        usize::MAX - 7,
    ] {
        assert!(memory_map(&data, MAP_IMAGE_END, dtb).is_none(), "{dtb:x}");
    }
    for end in [layout::IMAGE.start, 0x83e00001, usize::MAX] {
        assert!(memory_map(&data, end, MAP_DTB).is_none());
    }
    for initrd in [
        [0, 0],
        [0x92ff0000, 0x92fe0000],
        [0x83dff000, 0x83e00001],
        [LIMIT, LIMIT + 1],
    ] {
        let mut f = Fixture::map(false, initrd);
        f.ram("memory", &[0x80000000, 0x20000000]);
        assert!(discover(&f.finish(&[])).is_none(), "{initrd:x?}");
    }
}

#[test]
fn reserved_memory_rejects_unsupported_or_impossible_constraints() {
    for (name, data) in [
        ("reg", vec![0; 8]),
        (
            "reg",
            [LIMIT - 0x1000, 0x2000]
                .into_iter()
                .flat_map(u64::to_be_bytes)
                .collect(),
        ),
        ("size", vec![0; 8]),
        ("alignment", 3u64.to_be_bytes().to_vec()),
        ("alignment", vec![0; 4]),
        ("alloc-ranges", vec![]),
        ("alloc-ranges", vec![0; 16]),
        (
            "alloc-ranges",
            [0x83e00000u64, 0x200000]
                .into_iter()
                .flat_map(u64::to_be_bytes)
                .collect(),
        ),
        (
            "alloc-ranges",
            [0x88000000u64, 0x1000]
                .into_iter()
                .flat_map(u64::to_be_bytes)
                .collect(),
        ),
        ("status", b"nok\0".to_vec()),
        ("no-map", vec![0]),
    ] {
        let mut f = Fixture::map(false, MAP_INITRD);
        f.ram("memory", &[0x80000000, 0x20000000]);
        f.reserved_bus();
        f.node("reservation");
        if name != "size" {
            f.wide_prop("size", &[0x2000]);
        }
        f.prop(name, &data);
        f.token(2);
        f.token(2);
        assert!(discover(&f.finish(&[])).is_none(), "{name} {data:x?}");
    }
    for name in ["#address-cells", "#size-cells", "ranges"] {
        let mut f = Fixture::map(false, MAP_INITRD);
        f.ram("memory", &[0x80000000, 0x20000000]);
        f.node("reserved-memory");
        for (field, valid) in [
            ("#address-cells", &2u32.to_be_bytes()[..]),
            ("#size-cells", &2u32.to_be_bytes()[..]),
            ("ranges", &[]),
        ] {
            f.prop(field, if name == field { &[1] } else { valid });
        }
        f.token(2);
        assert!(discover(&f.finish(&[])).is_none(), "{name}");
    }
}

#[test]
fn map_capacity_fails_closed_and_metadata_errors_are_atomic() {
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    // The ordinary Image and boot inputs leave four ranges. Limit the
    // metadata reservation test to the exact array capacity of 64.
    for i in 0..60 {
        f.ram(
            &format!("memory@{i:x}"),
            &[0x1_00000000 + 0x2000 * i, 0x1000],
        );
    }
    let blob = f.finish(&[]);
    let mut full = discover(&blob).unwrap();
    assert_eq!(full.ranges().len(), 64);
    assert_eq!(full.reserve(0x83001000..0x83002000), None);
    assert_eq!(discover(&blob).as_ref(), Some(&full));

    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    let reservations = (0..64)
        .map(|i| (0x84000000 + 0x2000 * i, 0x1000))
        .collect::<Vec<_>>();
    assert!(discover(&f.finish(&reservations)).is_none());
}

#[test]
fn unsupported_memory_topology_and_conflicting_reservations_are_rejected() {
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    f.node("nested-bus");
    f.ram("memory@100000000", &[1 << 32, 0x10000]);
    f.token(2);
    assert!(discover(&f.finish(&[])).is_none());

    let mut f = Fixture::map(false, MAP_INITRD);
    f.node("memory");
    f.prop("device_type", b"memory\0");
    f.reg(&[0x80000000, 0x20000000]);
    f.wide_prop("linux,usable-memory", &[0x80000000, 0x10000000]);
    f.token(2);
    assert!(discover(&f.finish(&[])).is_none());

    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    f.reserved_bus();
    f.node("reservation");
    f.reg(&[0x88000000, 0x2000]);
    f.prop("no-map", &[]);
    f.prop("reusable", &[]);
    f.token(2);
    f.token(2);
    assert!(discover(&f.finish(&[])).is_none());

    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    f.reserved_bus();
    for start in [0x88000000, 0x88004000] {
        f.node("duplicate");
        f.reg(&[start, 0x2000]);
        f.token(2);
    }
    f.token(2);
    assert!(discover(&f.finish(&[])).is_none());
}

#[test]
fn disabled_reservation_bus_and_nested_memory_are_ignored() {
    let mut f = Fixture::map(false, MAP_INITRD);
    f.ram("memory", &[0x80000000, 0x20000000]);
    f.node("nested-bus");
    f.prop("status", b"disabled\0");
    f.ram("memory@100000000", &[1 << 32, 0x10000]);
    f.token(2);
    f.node("reserved-memory");
    f.prop("status", b"disabled\0");
    f.node("unused");
    f.reg(&[0x84000000, 0x4000000]);
    f.token(2);
    f.token(2);
    let map = discover(&f.finish(&[])).unwrap();
    assert_eq!(map.total_bytes(), 0x20000000);
    assert!(
        map.ranges()
            .iter()
            .any(|r| r.start <= 0x84000000 && r.end >= 0x88000000)
    );
}

#[test]
fn fragmented_boot_bank_and_reserved_pages_in_the_old_pool_are_admitted() {
    let mut f = Fixture::map(false, [0x93000000, MAP_INITRD[1]]);
    f.ram("memory@80000000", &[0x80000000, 0x06000000]);
    f.ram("memory@86000000", &[0x86000000, 0x18000000]);
    f.reserved_bus();
    f.node("device");
    f.reg(&[0x85400000, 4096]);
    f.prop("no-map", &[]);
    f.token(2);
    f.token(2);
    let blob = f.finish(&[]);
    assert!(parse(&blob).is_none());
    let (_, boot, _, map) = parse_memory(&blob, MAP_IMAGE_END, MAP_DTB).unwrap();
    assert!(layout::admit(&boot, MAP_IMAGE_END, MAP_DTB, blob.len()).is_ok());
    let frames = FrameMap::new(&map).unwrap();
    assert!(frames.frame(0x85400000).is_none());
    assert!(frames.frame(0x85401000).is_some());
}

#[test]
fn refuse_device_overlap_with_mandatory_boot_aliases() {
    for base in [0x80080000, 0x83e01000, 0x91000000, 0x93000000] {
        let mut f = Fixture::map(false, MAP_INITRD);
        f.ram("memory", &[0x80000000, 0x20000000]);
        f.reserved_bus();
        f.node("device");
        f.reg(&[base, 4096]);
        f.prop("no-map", &[]);
        f.token(2);
        f.token(2);
        assert!(discover(&f.finish(&[])).is_none());
    }
}

#[cfg(feature = "xavier-ethernet")]
#[test]
fn ethernet_address_comes_from_physical_xavier_chosen() {
    fn tree(virt: bool, direct: bool, duplicates: bool) -> Vec<u8> {
        let mut f = Fixture::default();
        f.node("");
        f.widths();
        if virt {
            f.prop("compatible", b"linux,dummy-virt\0");
        } else {
            f.prop("compatible", b"nvidia,jetson-xavier\0nvidia,tegra194\0");
        }
        f.platform(virt);
        f.node("chosen");
        if !direct {
            f.node("nested");
        }
        f.prop("nvidia,ether-mac", b"48:b0:2d:0a:ff:c1\0");
        if duplicates {
            f.prop("nvidia,ether-mac", b"02:b0:2d:0a:ff:c1\0");
        }
        if !direct {
            f.token(2);
        }
        f.token(2);
        f.finish(&[])
    }
    assert_eq!(
        ethernet_mac(&tree(false, true, false)),
        Some([0x48, 0xb0, 0x2d, 0x0a, 0xff, 0xc1])
    );
    assert_eq!(ethernet_mac(&tree(true, true, false)), None);
    assert_eq!(ethernet_mac(&tree(false, false, false)), None);
    assert_eq!(ethernet_mac(&tree(false, true, true)), None);
}
