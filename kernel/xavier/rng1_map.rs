//! The NVIDIA R32 security engine node describes two independent banks.
//! Match both in order. Only the RNG1 register page gets a CPU alias.
use super::{Board, Visitor, board, cells, spans};

pub const BASE: usize = 0x03ae_0000;
pub const CLOCK: u16 = 124;

#[derive(Default)]
struct Map {
    active: bool,
    seen: bool,
    fields: u8,
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 && name == b"se_elp@3ad0000" {
            if self.seen {
                return None;
            }
            self.seen = true;
            self.active = true;
        }
        Some(())
    }

    fn property(&mut self, depth: usize, key: &[u8], value: &[u8]) -> Option<()> {
        if depth != 2 || !self.active {
            return Some(());
        }
        let (bit, matches) = match key {
            b"compatible" => (1, board::includes(value, b"nvidia,tegra194-se-elp")),
            b"reg" => (2, spans(value, &[(0x03ad_0000, 0x10000), (BASE, 0x10000)])),
            b"clocks" => (4, cells(value, &[4, CLOCK as usize])),
            b"clock-names" => (8, value == b"se\0"),
            b"status" => (16, matches!(value, b"okay\0" | b"ok\0")),
            _ => return Some(()),
        };
        if !matches || self.fields & bit != 0 {
            return None;
        }
        self.fields |= bit;
        Some(())
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 2 && self.active {
            self.active = false;
            return (self.fields == 31).then_some(());
        }
        Some(())
    }
}

pub fn available(tree: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(tree, &mut map) == Some(Board::Xavier) && map.seen && map.fields == 31
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_enabled_r32_rng1_with_the_right_clock() {
        let mut map = Map::default();
        let node = b"se_elp@3ad0000";
        map.begin(3, node).unwrap();
        assert!(!map.seen);
        map.begin(2, node).unwrap();
        assert_eq!(map.property(2, b"status", b"disabled\0"), None);
        assert_eq!(map.property(2, b"reg", &[0; 32]), None);
        assert_eq!(map.property(2, b"clocks", &[0; 8]), None);
        assert_eq!(
            map.property(2, b"compatible", b"nvidia,tegra186-se-elp\0"),
            None
        );
        map.property(2, b"clock-names", b"se\0").unwrap();
        assert_eq!(map.property(2, b"clock-names", b"se\0"), None);
        assert_eq!(map.end(2), None);
        assert_eq!(map.begin(2, node), None);
    }
}
