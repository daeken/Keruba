//! The R32 tree selects the Tegra power I²C bus and MAX20024 multifunction
//! device. The calendar function has a separate address fixed by the chip.
use super::{Board, Visitor, board, includes, word};

#[derive(Default)]
struct Pmic {
    seen: bool,
    bus: bool,
    bus_fields: u8,
    chip: bool,
    chip_seen: bool,
    chip_fields: u8,
}

impl Visitor<'_> for Pmic {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 && name == b"bpmp_i2c" {
            if self.seen {
                return None;
            }
            self.seen = true;
            self.bus = true;
        } else if depth == 3 && self.bus && name == b"spmic@3c" {
            if self.chip_seen {
                return None;
            }
            self.chip_seen = true;
            self.chip = true;
        }
        Some(())
    }
    fn property(&mut self, depth: usize, key: &[u8], value: &[u8]) -> Option<()> {
        let cell = |expected| value.len() == 4 && word(value, 0) == Some(expected);
        let enabled = matches!(value, b"ok\0" | b"okay\0");
        let (fields, bit, valid) = if depth == 2 && self.bus {
            let (bit, valid) = match key {
                b"compatible" => (1, includes(value, b"nvidia,tegra186-bpmp-i2c")),
                b"adapter" => (2, cell(5)),
                b"nvidia,hw-instance-id" => (4, cell(4)),
                b"status" => (8, enabled),
                b"#address-cells" => (16, cell(1)),
                b"#size-cells" => (32, cell(0)),
                _ => return Some(()),
            };
            (&mut self.bus_fields, bit, valid)
        } else if depth == 3 && self.chip {
            let (bit, valid) = match key {
                b"compatible" => (1, includes(value, b"maxim,max20024")),
                b"reg" => (2, cell(0x3c)),
                b"status" => (4, enabled),
                _ => return Some(()),
            };
            (&mut self.chip_fields, bit, valid)
        } else {
            return Some(());
        };
        if !valid || *fields & bit != 0 {
            return None;
        }
        *fields |= bit;
        Some(())
    }
    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 3 && self.chip {
            self.chip = false;
            return self.complete_chip().then_some(());
        }
        if depth == 2 && self.bus {
            self.bus = false;
            return self.complete().then_some(());
        }
        Some(())
    }
}

impl Pmic {
    fn complete_chip(&self) -> bool {
        self.chip_seen && !self.chip && self.chip_fields & 3 == 3
    }
    fn complete(&self) -> bool {
        self.seen && !self.bus && self.bus_fields == 63 && self.complete_chip()
    }
}

pub fn pmic_available(tree: &[u8]) -> bool {
    let mut dev = Pmic::default();
    board::inspect(tree, &mut dev) == Some(Board::Xavier) && dev.complete()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_the_enabled_power_bus_and_board_pmic_together() {
        let mut p = Pmic::default();
        p.begin(3, b"spmic@3c").unwrap();
        assert!(!p.chip_seen);
        p.begin(2, b"bpmp_i2c").unwrap();
        assert_eq!(p.property(2, b"status", b"disabled\0"), None);
        assert_eq!(p.property(2, b"adapter", &4u32.to_be_bytes()), None);
        p.property(2, b"compatible", b"nvidia,tegra186-bpmp-i2c\0")
            .unwrap();
        p.property(2, b"adapter", &5u32.to_be_bytes()).unwrap();
        p.property(2, b"nvidia,hw-instance-id", &4u32.to_be_bytes())
            .unwrap();
        p.property(2, b"#address-cells", &1u32.to_be_bytes())
            .unwrap();
        p.property(2, b"#size-cells", &0u32.to_be_bytes()).unwrap();
        p.property(2, b"status", b"okay\0").unwrap();
        p.begin(3, b"spmic@3c").unwrap();
        assert_eq!(p.property(3, b"compatible", b"maxim,max77620\0"), None);
        assert_eq!(p.property(3, b"reg", &0x68u32.to_be_bytes()), None);
        assert_eq!(p.property(3, b"status", b"disabled\0"), None);
        p.property(3, b"compatible", b"maxim,max20024\0").unwrap();
        p.property(3, b"reg", &0x3cu32.to_be_bytes()).unwrap();
        assert_eq!(p.property(3, b"reg", &0x3cu32.to_be_bytes()), None);
        p.end(3).unwrap();
        assert_eq!(p.begin(3, b"spmic@3c"), None);
        p.end(2).unwrap();
        assert!(p.complete());
        assert_eq!(p.begin(2, b"bpmp_i2c"), None);
    }
}
