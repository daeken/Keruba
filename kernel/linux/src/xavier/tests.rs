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
        self.prop(
            "reg",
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
        self.node("psci");
        self.prop("compatible", b"arm,psci-1.0\0");
        self.prop("method", b"smc\0");
        self.token(2);
        self.node("combined-uart");
        self.prop("compatible", b"nvidia,tegra186-combined-uart\0");
        self.reg(&[0x03c10000, 4, 0x0c168000, 4]);
        self.fields.insert("uart".into(), self.fields["reg"]);
        self.token(2);
        self.node("interrupt-controller@3881000");
        self.prop("compatible", b"arm,cortex-a15-gic\0");
        self.reg(&[0x03881000, 4096, 0x03882000, 8192]);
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
        self.token(2);
        self.token(9);
        let len = self.body.len() as u32;
        let names = self.names.len() as u32;
        let header = [
            0xd00dfeed,
            72 + len + names,
            72,
            72 + len,
            40,
            17,
            16,
            0,
            names,
            len,
        ];
        let mut blob: Vec<u8> = header.into_iter().flat_map(u32::to_be_bytes).collect();
        blob.extend(0x80000000u64.to_be_bytes());
        blob.extend(0x10000u64.to_be_bytes());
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
    let mut f = Fixture::default();
    let exact = f.machine(&[0x101, 1, 0, 0x100], ARGS);
    assert_eq!(parse(&exact).unwrap().2, 4);
    for field in ["enable-method", "status"] {
        let mut changed = exact.clone();
        changed[f.fields[field]] = b'x';
        assert!(parse(&changed).is_none());
    }
}
