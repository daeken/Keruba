//! NVIDIA R32 GV11B handoff on the AGX Xavier developer kit.
//! The synchronization aperture is read-only. No counter is claimed.
use super::{Board, Visitor, board, cells, spans};

pub const BASE: usize = 0x1700_0000;
// Keep the TOP, status and diagnostic pages read-only on the boot CPU.
const COMMON: [usize; 14] = [
    COUNTER_PAGE,
    BASE,
    BASE + 0x1000,
    BASE + 0x2000,
    BASE + 0x3000,
    BASE + 0x22000,
    BASE + 0x44000,
    BASE + 0x70000,
    BASE + 0x100000,
    BASE + 0x104000,
    BASE + 0x120000,
    BASE + 0x122000,
    BASE + 0x800000,
    BASE + 0x810000,
];
#[cfg(keruba_gv11b_gr)]
const GR: &[usize] = &[
    0x21000, 0x40000, 0x42000, 0x10a000, 0x128000, 0x400000, 0x404000, 0x405000, 0x406000,
    0x407000, 0x408000, 0x409000, 0x40a000, 0x418000, 0x419000, 0x41a000, 0x41b000, 0x481000,
    0x500000, 0x502000, 0x503000, 0x504000, 0x505000,
];
#[cfg(not(keruba_gv11b_gr))]
const GR: &[usize] = &[];

pub const PAGES: [usize; COMMON.len() + GR.len()] = {
    let mut pages = [0; COMMON.len() + GR.len()];
    let mut i = 0;
    while i < pages.len() {
        pages[i] = if i < COMMON.len() {
            COMMON[i]
        } else {
            BASE + GR[i - COMMON.len()]
        };
        i += 1;
    }
    pages
};

pub fn read_only(pa: usize) -> bool {
    pa == COUNTER_PAGE
        || PAGES.contains(&pa)
            && matches!(
                pa - BASE,
                0x3000 | 0x21000 | 0x22000 | 0x40000 | 0x42000 | 0x44000 | 0x104000 | 0x502000
            )
}
// T194 guest aperture, host1x_sync_syncpt_0_r() in NVIDIA's R32
// hw_host1x6_sync.h. All 704 words are on this single read-only page.
const COUNTER_PAGE: usize = 0x13e1_8000;
pub const HOST_CLOCK: u16 = 46;
pub const SYNCPOINTS: u32 = 704;

pub const fn syncpoint_pa(id: u32) -> Option<usize> {
    if id >= SYNCPOINTS {
        return None;
    }
    Some(COUNTER_PAGE + 0x80 + id as usize * 4)
}

pub const FUSE_CLOCK: u16 = 40;
pub const GPC_CLOCK: u16 = 41;
pub const POWER_CLOCK: u16 = 42;

const GPU: u8 = 1;
const FUSE: u8 = 2;
const CHOSEN: u8 = 4;
const HOST: u8 = 8;
const ALL: u32 = (1 << 18) - 1;

#[derive(Default)]
struct Map {
    node: u8,
    seen: u8,
    fields: u32,
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.node = match name {
                b"gv11b" => GPU,
                b"efuse@3820000" => FUSE,
                b"chosen" => CHOSEN,
                b"host1x" => HOST,
                _ => 0,
            };
            if self.seen & self.node != 0 {
                return None;
            }
            self.seen |= self.node;
        }
        Some(())
    }

    fn property(&mut self, depth: usize, key: &[u8], v: &[u8]) -> Option<()> {
        if depth != 2 {
            return Some(());
        }
        let (field, matches) = match (self.node, key) {
            (GPU, b"compatible") => (0, v == b"nvidia,gv11b\0"),
            (GPU, b"reg") => (
                1,
                spans(
                    v,
                    &[
                        (BASE, 0x100_0000),
                        (0x1800_0000, 0x100_0000),
                        (0x03b4_1000, 0x1000),
                    ],
                ),
            ),
            (GPU, b"interrupts") => (2, cells(v, &[0, 70, 4, 0, 71, 4])),
            (GPU, b"interrupt-names") => (3, v == b"stall\0nonstall\0"),
            (GPU, b"clocks") => (
                4,
                cells(v, &[4, GPC_CLOCK as usize, 4, POWER_CLOCK as usize]),
            ),
            (GPU, b"clock-names") => (5, v == b"gpu\0gpu_sys\0"),
            (GPU, b"resets") => (6, cells(v, &[5, 19])),
            (GPU, b"dma-coherent") => (7, v.is_empty()),
            (GPU, b"status") => (8, v == b"okay\0"),
            (FUSE, b"compatible") => (9, v == b"nvidia,tegra194-efuse\0"),
            (FUSE, b"clocks") => (10, cells(v, &[4, FUSE_CLOCK as usize, 4, 14])),
            (FUSE, b"clock-names") => (11, v == b"fuse\0clk_m\0"),
            (FUSE, b"status") => (12, v == b"okay\0"),
            (HOST, b"compatible") => (13, v == b"nvidia,tegra194-host1x\0simple-bus\0"),
            (HOST, b"reg") => (
                14,
                spans(
                    v,
                    &[
                        (0x13e1_0000, 0x1_0000),
                        (0x13e0_0000, 0x1_0000),
                        (0x13ec_0000, 0x4_0000),
                        (0x6000_0000, 0x40_0000),
                    ],
                ),
            ),
            (HOST, b"reg-names") => (15, v == b"guest\0hypervisor\0actmon\0sem-syncpt-shim\0"),
            (HOST, b"nvidia,vmid") => (16, cells(v, &[1])),
            (HOST, b"clocks") => (17, cells(v, &[4, HOST_CLOCK as usize, 4, 1])),
            (HOST, b"status") if v != b"okay\0" => return None,
            // Different power or address-space owners need a different driver.
            (CHOSEN, b"nvidia,tegra-joint_xpu_rail")
            | (GPU, b"iommus" | b"power-domains" | b"vdd-supply") => return None,
            _ => return Some(()),
        };
        let bit = 1 << field;
        if !matches || self.fields & bit != 0 {
            return None;
        }
        self.fields |= bit;
        Some(())
    }
}

pub fn valid(tree: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(tree, &mut map) == Some(Board::Xavier)
        && map.seen == GPU | FUSE | CHOSEN | HOST
        && map.fields == ALL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_readable_guest_words() {
        assert!(read_only(COUNTER_PAGE));
        assert!(!read_only(COUNTER_PAGE - 0x1000));
        assert_eq!(syncpoint_pa(0), Some(0x13e1_8080));
        assert_eq!(syncpoint_pa(703), Some(0x13e1_8b7c));
        assert_eq!(syncpoint_pa(704), None);
        assert_eq!(syncpoint_pa(u32::MAX), None);
    }

    #[test]
    fn reject_mismatched_resources_and_a_joint_rail() {
        let mut m = Map::default();
        m.begin(2, b"gv11b").unwrap();
        assert!(m.property(2, b"reg", &[0; 48]).is_none());
        assert!(m.property(2, b"status", b"disabled\0").is_none());
        assert!(m.property(2, b"clocks", &[0; 16]).is_none());
        assert!(m.property(2, b"iommus", b"").is_none());
        m.property(2, b"clock-names", b"gpu\0gpu_sys\0").unwrap();
        assert!(m.property(2, b"clock-names", b"gpu\0gpu_sys\0").is_none());
        assert!(m.begin(2, b"gv11b").is_none());
        m.begin(2, b"chosen").unwrap();
        assert!(m.property(2, b"nvidia,tegra-joint_xpu_rail", b"").is_none());
        assert!(!valid(&[]));
    }

    #[test]
    #[ignore = "requires the AGX Xavier CBoot FDT"]
    fn captured_gpu_resources_and_altered_boot_trees() {
        let tree = std::fs::read(std::env::var("XAVIER_DTB").unwrap()).unwrap();
        assert!(valid(&tree));
        for needle in [
            b"nvidia,gv11b\0".as_slice(),
            b"gpu\0gpu_sys\0",
            b"stall\0nonstall\0",
            b"guest\0hypervisor\0actmon\0sem-syncpt-shim\0",
            b"nvidia,tegra194-efuse\0",
            b"fuse\0clk_m\0",
        ] {
            let at = tree
                .windows(needle.len())
                .position(|w| w == needle)
                .unwrap();
            let mut changed = tree.clone();
            changed[at] ^= 1;
            assert!(!valid(&changed));
        }
    }
}
