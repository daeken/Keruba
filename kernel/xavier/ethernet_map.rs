//! Check the specific R32 AGX wiring before touching pads or starting DMA.
//! Only direct children of the root are translated as physical resources.
use super::{Board, Visitor, board, cells, spans};

pub const EQOS: usize = 0x0249_0000;
pub const PADS: usize = 0x0244_5000;
pub const GPIO: usize = 0x0221_4000; // main controller bank 4

#[derive(Default)]
struct Map {
    device: u8,
    seen: u8,
    fields: u16,
    mdio: bool,
    phy: bool,
    child: u8,
}

const MAC: u8 = 1;
const PINS: u8 = 2;
const MAIN: u8 = 4;

impl Map {
    fn record(&mut self, bit: u16, matches: bool) -> Option<()> {
        if !matches || self.fields & bit != 0 {
            return None;
        }
        self.fields |= bit;
        Some(())
    }
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        match depth {
            2 => {
                self.device = match name {
                    b"ether_qos@2490000" => MAC,
                    b"pinmux@2430000" => PINS,
                    b"gpio@2200000" => MAIN,
                    _ => 0,
                };
                self.fields = 0;
                if self.seen & self.device != 0 {
                    return None;
                }
            }
            3 if self.device == MAC && name == b"mdio" => {
                if self.child != 0 {
                    return None;
                }
                self.mdio = true;
                self.child = 1;
            }
            4 if self.mdio && name == b"ethernet-phy@0" => {
                if self.child & 2 != 0 {
                    return None;
                }
                self.phy = true;
                self.child |= 2;
            }
            _ => {}
        }
        Some(())
    }

    fn property(&mut self, depth: usize, key: &[u8], v: &[u8]) -> Option<()> {
        let enabled = matches!(v, b"okay\0" | b"ok\0");
        if (depth == 4 && self.phy) || (depth == 3 && self.mdio) {
            let (bit, ok) = match (depth, key) {
                (3, b"compatible") => (4, board::includes(v, b"nvidia,eqos-mdio")),
                (4, b"reg") => (8, cells(v, &[0])),
                (4, b"phandle") => (16, cells(v, &[0x1f])),
                (3, b"status") => (32, enabled),
                (4, b"status") => (64, enabled),
                _ => return Some(()),
            };
            if !ok || self.child & bit != 0 {
                return None;
            }
            self.child |= bit;
            return Some(());
        }
        if depth != 2 || self.device == 0 {
            return Some(());
        }
        let (bit, ok) = match (self.device, key) {
            (MAC, b"compatible") => (1, board::includes(v, b"nvidia,eqos")),
            (PINS, b"compatible") => (1, board::includes(v, b"nvidia,tegra194-pinmux")),
            (MAIN, b"compatible") => (1, board::includes(v, b"nvidia,tegra194-gpio")),
            (MAC, b"reg") => (2, spans(v, &[(EQOS, 0x10000)])),
            (PINS, b"reg") => (
                2,
                spans(v, &[(0x0243_0000, 0x17000), (0x0c30_0000, 0x4000)]),
            ),
            (MAIN, b"reg") => (
                2,
                spans(v, &[(0x0220_0000, 0x10000), (0x0221_0000, 0x10000)]),
            ),
            (_, b"status") => (4, enabled),
            (MAIN, b"phandle") => (8, cells(v, &[0x12])),
            (MAC, b"clocks") => (8, cells(v, &[4, 288, 4, 32, 4, 34, 4, 33, 4, 35, 4, 8])),
            (MAC, b"resets") => (16, cells(v, &[5, 17])),
            (MAC, b"nvidia,phy-reset-gpio") => (32, cells(v, &[0x12, 53, 0])),
            (MAC, b"phy-mode") => (64, v == b"rgmii-id\0"),
            (MAC, b"phy-handle") => (128, cells(v, &[0x1f])),
            (MAC, b"dma-coherent") => (256, v.is_empty()),
            (MAC, b"iommus") => (512, cells(v, &[2, 20])),
            _ => return Some(()),
        };
        self.record(bit, ok)
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        match depth {
            4 => self.phy = false,
            3 => self.mdio = false,
            2 => {
                let required = match self.device {
                    MAC => 1023,
                    PINS => 7,
                    MAIN => 15,
                    _ => 0,
                };
                if self.fields != required {
                    return None;
                }
                self.seen |= self.device;
            }
            _ => {}
        }
        Some(())
    }
}

pub fn available(tree: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(tree, &mut map) == Some(Board::Xavier)
        && map.seen == MAC | PINS | MAIN
        && map.child & 31 == 31
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_changed_wiring_and_duplicate_fields() {
        let mut m = Map::default();
        m.begin(2, b"ether_qos@2490000").unwrap();
        assert_eq!(m.property(2, b"phy-mode", b"rgmii\0"), None);
        assert_eq!(m.property(2, b"nvidia,phy-reset-gpio", &[0; 12]), None);
        assert_eq!(m.property(2, b"status", b"disabled\0"), None);
        assert_eq!(m.property(2, b"dma-coherent", &[]), Some(()));
        assert_eq!(m.property(2, b"dma-coherent", &[]), None);
        m.begin(3, b"mdio").unwrap();
        m.begin(4, b"ethernet-phy@0").unwrap();
        assert_eq!(m.property(4, b"reg", &1u32.to_be_bytes()), None);
        assert_eq!(m.property(4, b"reg", &0u32.to_be_bytes()), Some(()));
        assert_eq!(m.property(4, b"status", b"disabled\0"), None);
        assert_eq!(m.end(2), None);
    }
}
