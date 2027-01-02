//! Admit only the single enabled, root-level Tegra194 RTC in the R32 tree.
use super::{Board, Visitor, board, includes, rtc, storage_map};

#[derive(Default)]
struct Clock {
    seen: bool,
    active: bool,
    fields: u8,
}

impl Visitor<'_> for Clock {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 && name == b"rtc@c2a0000" {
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
        let (bit, valid) = match key {
            b"compatible" => (1, includes(value, rtc::COMPATIBLE)),
            b"reg" => (2, storage_map::spans(value, &[(rtc::BASE, rtc::SIZE)])),
            b"status" => (4, matches!(value, b"okay\0" | b"ok\0")),
            _ => return Some(()),
        };
        if !valid || self.fields & bit != 0 {
            return None;
        }
        self.fields |= bit;
        Some(())
    }
    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 2 && self.active {
            self.active = false;
            return (self.fields == 7).then_some(());
        }
        Some(())
    }
}

pub fn rtc_available(tree: &[u8]) -> bool {
    let mut clock = Clock::default();
    board::inspect(tree, &mut clock) == Some(Board::Xavier)
        && clock.seen
        && clock.fields == 7
        && !clock.active
}

#[cfg(test)]
mod tests {
    use super::*;
    const NODE: &[u8] = b"rtc@c2a0000";
    const REG: [u8; 16] = [0, 0, 0, 0, 12, 42, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0];

    #[test]
    fn requires_one_live_compatible_rtc_and_its_whole_range() {
        let mut dev = Clock::default();
        dev.begin(3, NODE).unwrap();
        assert!(!dev.seen);
        dev.begin(2, NODE).unwrap();
        assert_eq!(dev.property(2, b"status", b"disabled\0"), None);
        assert_eq!(dev.property(2, b"reg", &REG[..12]), None);
        let mut other = REG;
        other[6] = 1;
        assert_eq!(dev.property(2, b"reg", &other), None);
        assert_eq!(
            dev.property(2, b"compatible", b"nvidia,tegra20-rtc\0"),
            None
        );
        dev.property(2, b"compatible", b"nvidia,tegra18-rtc\0")
            .unwrap();
        dev.property(2, b"reg", &REG).unwrap();
        dev.property(2, b"status", b"okay\0").unwrap();
        assert_eq!(dev.property(2, b"reg", &REG), None);
        dev.end(2).unwrap();
        assert_eq!(dev.begin(2, NODE), None);
        let mut missing = Clock::default();
        missing.begin(2, NODE).unwrap();
        missing.property(2, b"reg", &REG).unwrap();
        assert_eq!(missing.end(2), None);
    }
}
