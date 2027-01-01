//! Synthetic CBoot handoff shared by the index and descriptor tests.

#[derive(Default)]
struct Fdt {
    body: Vec<u8>,
    names: Vec<u8>,
}

impl Fdt {
    fn word(&mut self, value: u32) {
        self.body.extend(value.to_be_bytes());
    }

    fn data(&mut self, value: &[u8]) {
        self.body.extend(value);
        self.body.resize(self.body.len().next_multiple_of(4), 0);
    }

    fn node(&mut self, name: &str) {
        self.word(1);
        self.data(format!("{name}\0").as_bytes());
    }

    fn property(&mut self, name: &str, value: &[u8]) {
        self.word(3);
        self.word(value.len() as u32);
        self.word(self.names.len() as u32);
        self.names.extend(format!("{name}\0").as_bytes());
        self.data(value);
    }

    fn reg(&mut self, cells: &[u64]) {
        let value = cells
            .iter()
            .flat_map(|cell| cell.to_be_bytes())
            .collect::<Vec<_>>();
        self.property("reg", &value);
    }
}

pub(super) fn blob() -> Vec<u8> {
    let mut fdt = Fdt::default();
    let pa_end = 1 << 40;
    fdt.node("");
    fdt.property("#address-cells", &2u32.to_be_bytes());
    fdt.property("#size-cells", &2u32.to_be_bytes());
    fdt.property("compatible", b"nvidia,jetson-xavier\0nvidia,tegra194\0");
    fdt.node("memory");
    fdt.property("device_type", b"memory\0");
    fdt.reg(&[
        0x8000_0000,
        0x2000_0000,
        1 << 32,
        0x4000,
        pa_end - 0x2000,
        0x2000,
    ]);
    fdt.word(2);
    fdt.node("chosen");
    fdt.property("bootargs", b"rdinit=/init\0");
    fdt.property("linux,initrd-start", &0x9300_0000u64.to_be_bytes());
    fdt.property("linux,initrd-end", &0x9300_1000u64.to_be_bytes());
    fdt.word(2);
    fdt.node("psci");
    fdt.property("compatible", b"arm,psci-1.0\0");
    fdt.property("method", b"smc\0");
    fdt.word(2);
    fdt.node("combined-uart");
    fdt.property("compatible", b"nvidia,tegra186-combined-uart\0");
    fdt.reg(&[0x03c1_0000, 4, 0x0c16_8000, 4]);
    fdt.word(2);
    fdt.node("interrupt-controller@3881000");
    fdt.property("compatible", b"arm,cortex-a15-gic\0");
    fdt.reg(&[0x0388_1000, 4096, 0x0388_2000, 8192]);
    fdt.word(2);
    fdt.node("timer");
    fdt.property("compatible", b"arm,armv8-timer\0");
    let interrupts = [1u32, 13, 0xff08, 1, 14, 0xff08]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    fdt.property("interrupts", &interrupts);
    fdt.word(2);
    fdt.word(2);
    fdt.word(9);

    let structure = fdt.body.len() as u32;
    let names = fdt.names.len() as u32;
    let header = [
        0xd00d_feed,
        56 + structure + names,
        56,
        56 + structure,
        40,
        17,
        16,
        0,
        names,
        structure,
    ];
    let mut blob: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
    blob.extend([0; 16]);
    blob.extend(fdt.body);
    blob.extend(fdt.names);
    blob
}
