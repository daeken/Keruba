//! Strict board handoff for the optional HDMI loopback test. CBoot
//! describes one contiguous scanout and a separate LUT.
//! Keep the LUT, unused padding and unrelated reservations unmapped.
use super::{
    MemoryMap,
    board::{self, Board, Visitor},
};
use crate::layout::PAGE;

#[path = "loopback/chart.rs"]
pub mod chart;
#[cfg(feature = "xavier-kms")]
#[path = "loopback/head.rs"]
pub mod head;
#[cfg(feature = "xavier-kms")]
#[path = "loopback/refresh.rs"]
pub mod refresh;
#[cfg(feature = "xavier-gpu")]
#[path = "loopback/sunset.rs"]
pub mod sunset;

pub const BASE: usize = 0xa06a_a000;
const RESERVED: usize = 0x80_0000;
pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;
pub const BYTES: usize = WIDTH * HEIGHT * 4;
pub const PAGES: usize = BYTES / PAGE;
const _: () = assert!(BYTES.is_multiple_of(PAGE) && BYTES <= RESERVED);

#[derive(Default)]
struct Handoff {
    memory: bool,
    framebuffer: bool,
    fields: u16,
    host: bool,
    head: bool,
}

impl Visitor<'_> for Handoff {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.memory = name == b"reserved-memory";
            self.host = name == b"host1x";
        } else if depth == 3 {
            self.framebuffer = self.memory && name == b"fb0_carveout";
            self.head = self.host && name == b"nvdisplay@15200000";
            if self.framebuffer && self.fields & 7 != 0 || self.head && self.fields & !7 != 0 {
                return None;
            }
        }
        Some(())
    }
    fn property(&mut self, depth: usize, key: &[u8], data: &[u8]) -> Option<()> {
        if depth != 3 || !(self.framebuffer || self.head) {
            return Some(());
        }
        let (mask, valid) = match (self.framebuffer, key) {
            (true, b"reg") => (
                1,
                data.len() == 32
                    && [0, BASE, 0, RESERVED, 0, 0xa06a_5000, 0, 0x2008]
                        .into_iter()
                        .enumerate()
                        .all(|(i, word)| board::word(data, i * 4) == Some(word)),
            ),
            (true, b"reg-names") => (2, data == b"surface\0lut\0"),
            (true, b"no-map") => (4, data.is_empty()),
            (true, b"status") => return (data == b"okay\0").then_some(()),
            (true, b"reusable" | b"size") => return None,
            #[cfg(feature = "xavier-kms")]
            (false, b"reg") => (
                64,
                data == [0, head::BASE as u32, 0, 0x10000]
                    .map(u32::to_be_bytes)
                    .as_flattened(),
            ),
            #[cfg(feature = "xavier-kms")]
            (false, b"compatible") => (128, data == b"nvidia,tegra194-dc\0"),
            #[cfg(feature = "xavier-kms")]
            (false, b"nvidia,fb-win") => (256, data == 0u32.to_be_bytes()),
            #[cfg(feature = "xavier-kms")]
            (false, b"clocks") => (
                512,
                data.starts_with(
                    [4u32, 85, 4, 84, 4, 86]
                        .map(u32::to_be_bytes)
                        .as_flattened(),
                ),
            ),
            #[cfg(feature = "xavier-kms")]
            (false, b"iommus") => (1024, data == [2u32, 9].map(u32::to_be_bytes).as_flattened()),
            (false, b"status") => (8, data == b"okay\0"),
            (false, b"nvidia,fb-bpp") => (16, data == 32u32.to_be_bytes()),
            (false, b"nvidia,dc-ctrlnum") => (32, data == 0u32.to_be_bytes()),
            _ => return Some(()),
        };
        if !valid || self.fields & mask != 0 {
            return None;
        }
        self.fields |= mask;
        Some(())
    }
}

fn matches_args(args: &[u8]) -> bool {
    let mut words = args
        .split(u8::is_ascii_whitespace)
        .filter(|word| word.starts_with(b"tegra_fbmem="));
    words.next() == Some(&b"tegra_fbmem=0x800000@0xa06aa000"[..]) && words.next().is_none()
}

/// Only after normal board identity and memory-map checks have succeeded.
pub fn admitted(tree: &[u8], args: &[u8], map: &MemoryMap) -> bool {
    let mut handoff = Handoff::default();
    matches_args(args)
        && map
            .ranges()
            .iter()
            .all(|r| r.end <= BASE || r.start >= BASE + RESERVED)
        && board::inspect(tree, &mut handoff) == Some(Board::Xavier)
        && handoff.fields
            == if cfg!(feature = "xavier-kms") {
                0x7ff
            } else {
                0x3f
            }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_does_not_extend_into_padding_or_lut() {
        assert_eq!(PAGES, 2025);
        assert_eq!(BASE + BYTES, 0xa0e9_3000);
        let mut f = Handoff::default();
        f.begin(2, b"reserved-memory").unwrap();
        f.begin(3, b"fb0_carveout").unwrap();
        let mut cells = [
            0u32,
            BASE as u32,
            0,
            RESERVED as u32,
            0,
            0xa06a_5000,
            0,
            0x2008,
        ]
        .map(u32::to_be_bytes);
        for i in 0..cells.len() {
            cells[i][2] ^= 1;
            assert!(f.property(3, b"reg", cells.as_flattened()).is_none());
            cells[i][2] ^= 1;
        }
        f.property(3, b"reg", cells.as_flattened()).unwrap();
        assert!(f.property(3, b"reg", cells.as_flattened()).is_none());
        assert!(f.property(3, b"reg-names", b"lut\0surface\0").is_none());
        assert!(f.property(3, b"reusable", b"").is_none());
        assert!(f.property(3, b"status", b"disabled\0").is_none());
        assert!(f.begin(3, b"fb0_carveout").is_none());
    }

    #[test]
    #[ignore = "set XAVIER_DTB to a private R32 handoff"]
    fn captured_handoff_reserves_the_entire_scanout() {
        let original = std::fs::read(std::env::var_os("XAVIER_DTB").unwrap()).unwrap();
        let (_, boot, _, map) =
            crate::xavier::parse_memory(&original, 0x83d6_9000, 0x9100_0000).unwrap();
        assert!(admitted(&original, boot.bootargs, &map));
        #[cfg(feature = "xavier-kms")]
        for name in [b"nvidia,tegra194-dc\0".as_slice(), b"nvdisplay@15200000\0"] {
            let mut changed = original.clone();
            let offset = changed
                .windows(name.len())
                .position(|data| data == name)
                .unwrap();
            changed[offset] ^= 1;
            assert!(!admitted(&changed, boot.bootargs, &map));
        }
        let mut changed = original.clone();
        let offset = changed
            .windows(12)
            .position(|bytes| bytes == b"surface\0lut\0")
            .unwrap();
        changed[offset] ^= 1;
        assert!(!admitted(&changed, boot.bootargs, &map));
    }

    #[test]
    fn ambiguous_or_changed_fbmem_is_refused() {
        assert!(matches_args(b"a tegra_fbmem=0x800000@0xa06aa000 b"));
        assert!(!matches_args(b""));
        assert!(!matches_args(b"tegra_fbmem=0x800000@0xa06ab000"));
        assert!(!matches_args(
            b"tegra_fbmem=0x800000@0xa06aa000 tegra_fbmem=0x800000@0xa06aa000"
        ));
    }
}
