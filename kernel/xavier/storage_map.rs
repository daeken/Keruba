//! Admit only the CBoot resource layout used by the AGX Xavier kit.
//! Byte comparisons keep malformed, disabled and repeated nodes out.
use super::board::{self, Board, Visitor};
pub const MMC: usize = 0x0346_0000;
pub const APPL: usize = 0x1418_0000;
pub const DBI: usize = 0x3800_0000;
pub const ATU: usize = 0x3804_0000;

#[derive(Default)]
struct Map {
    item: u8,
    seen: u8,
    fields: u8,
}

fn spans(value: &[u8], ranges: &[(usize, usize)]) -> bool {
    value.len() == 16 * ranges.len()
        && value
            .chunks_exact(16)
            .zip(ranges)
            .all(|(cell, &(base, len))| {
                board::word(cell, 0) == Some(0)
                    && board::word(cell, 4) == Some(base)
                    && board::word(cell, 8) == Some(0)
                    && board::word(cell, 12) == Some(len)
            })
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.fields = 0;
            self.item = match name {
                b"tegra-hsp@3c00000" => 1,
                b"bpmp" => 2,
                b"sdhci@3460000" => 4,
                b"pcie@14180000" => 8,
                _ => 0,
            };
            if self.seen & self.item != 0 {
                return None;
            }
        }
        Some(())
    }

    fn property(&mut self, depth: usize, key: &[u8], v: &[u8]) -> Option<()> {
        if depth != 2 || self.item == 0 {
            return Some(());
        }
        let b = match key {
            b"compatible" => {
                let ok = match self.item {
                    1 => board::includes(v, b"nvidia,tegra186-hsp"),
                    2 => board::includes(v, b"nvidia,tegra186-bpmp"),
                    4 => board::includes(v, b"nvidia,tegra194-sdhci"),
                    _ => board::includes(v, b"nvidia,tegra194-pcie"),
                };
                ok.then_some(1)?
            }
            b"reg" => {
                let ok = match self.item {
                    1 => spans(v, &[(0x03c0_0000, 0xa0000)]),
                    2 => spans(
                        v,
                        &[
                            (0x0d00_0000, 0x800000),
                            (0x4004_e000, 0x1000),
                            (0x4004_f000, 0x1000),
                        ],
                    ),
                    4 => spans(v, &[(MMC, 0x20000)]),
                    _ => spans(v, &[(APPL, 0x20000), (DBI, 0x40000), (ATU, 0x40000)]),
                };
                ok.then_some(2)?
            }
            b"status" => matches!(v, b"okay\0" | b"ok\0").then_some(4)?,
            _ => return Some(()),
        };
        if self.fields & b != 0 {
            return None;
        }
        self.fields |= b;
        Some(())
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 2 && self.item != 0 {
            if self.fields & 3 != 3 {
                return None;
            }
            self.seen |= self.item;
        }
        Some(())
    }
}

pub fn available(dtb: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(dtb, &mut map) == Some(Board::Xavier) && map.seen == 15
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_or_disabled_controller_is_not_admitted() {
        let mut m = Map::default();
        m.begin(2, b"pcie@14180000").unwrap();
        assert_eq!(m.property(2, b"status", b"disabled\0"), None);
        assert_eq!(m.property(2, b"reg", &[0; 48]), None);
        assert_eq!(
            m.property(2, b"compatible", b"nvidia,tegra194-pcie-ep\0"),
            None
        );
        m.property(2, b"status", b"okay\0").unwrap();
        assert_eq!(m.property(2, b"status", b"okay\0"), None);
        assert_eq!(m.end(2), None);
    }
}
