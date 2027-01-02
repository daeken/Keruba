//! Resource map for the developer kit's C5 root port and the HD60 Pro.
use super::super::board::{self, Board, Visitor};
use super::{cells, spans};

pub const APPL: usize = 0x141a_0000;
pub const DBI: usize = 0x3a00_0000;
pub const CONFIG: usize = DBI + 0x20000;
pub const ATU: usize = 0x3a04_0000;
pub const P2U: [usize; 8] = [
    0x03eb_0000,
    0x03ec_0000,
    0x03ed_0000,
    0x03ee_0000,
    0x03ef_0000,
    0x03f0_0000,
    0x03f1_0000,
    0x03f2_0000,
];
pub const SLOT_3V3: usize = 0x0221_2440; // Main GPIO Z.2, active high
pub const SLOT_12V: usize = 0x0221_1420; // Main GPIO A.1, active low
pub const REFCLK_SEL: usize = 0x0c2f_16a0; // AON GPIO AA.5, low for RP
pub const BAR0: usize = 0x1f_4000_0000;
pub const BUS_BAR0: usize = 0x4000_0000;
pub const BAR5: usize = BAR0 + BAR0_SIZE;
pub const BAR0_SIZE: usize = 0x10_0000;
pub const BAR5_SIZE: usize = 0x1000;

pub const PAGES: [usize; 17] = [
    APPL,
    DBI,
    CONFIG,
    ATU,
    P2U[0],
    P2U[1],
    P2U[2],
    P2U[3],
    P2U[4],
    P2U[5],
    P2U[6],
    P2U[7],
    SLOT_3V3 & !0xfff,
    SLOT_12V & !0xfff,
    REFCLK_SEL & !0xfff,
    BAR0,
    BAR5,
];

const PHY_NAMES: [&[u8]; 8] = [
    b"p2u@03eb0000",
    b"p2u@03ec0000",
    b"p2u@03ed0000",
    b"p2u@03ee0000",
    b"p2u@03ef0000",
    b"p2u@03f00000",
    b"p2u@03f10000",
    b"p2u@03f20000",
];

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Node {
    #[default]
    Other,
    RootPort,
    Endpoint,
    Nvhs,
    MainGpio,
    AonGpio,
    Regulators,
    RefclkLow,
    RefclkHigh,
    Slot3v3,
    Slot12v,
    Phy(usize),
}

impl Node {
    fn at_root(name: &[u8]) -> Self {
        match name {
            b"pcie@141a0000" => Self::RootPort,
            b"pcie_ep@141a0000" => Self::Endpoint,
            b"nvhs_p2u" => Self::Nvhs,
            b"gpio@2200000" => Self::MainGpio,
            b"gpio@c2f0000" => Self::AonGpio,
            b"fixed-regulators" => Self::Regulators,
            _ => Self::Other,
        }
    }

    fn child(self, name: &[u8]) -> Self {
        match (self, name) {
            (Self::Nvhs, _) => PHY_NAMES
                .iter()
                .position(|&phy| phy == name)
                .map_or(Self::Other, Self::Phy),
            (Self::AonGpio, b"pex-refclk-sel-low") => Self::RefclkLow,
            (Self::AonGpio, b"pex-refclk-sel-high") => Self::RefclkHigh,
            (Self::Regulators, b"regulator@115") => Self::Slot3v3,
            (Self::Regulators, b"regulator@116") => Self::Slot12v,
            _ => Self::Other,
        }
    }

    fn id(self) -> u16 {
        match self {
            Self::Other => 0,
            Self::RootPort => 1 << 0,
            Self::Endpoint => 1 << 1,
            Self::Nvhs => 1 << 2,
            Self::MainGpio => 1 << 3,
            Self::AonGpio => 1 << 4,
            Self::Regulators => 1 << 5,
            Self::RefclkLow => 1 << 6,
            Self::RefclkHigh => 1 << 7,
            Self::Slot3v3 => 1 << 8,
            Self::Slot12v => 1 << 9,
            Self::Phy(_) => 0,
        }
    }

    fn required(self) -> u32 {
        let fields = match self {
            Self::Other => 0,
            Self::RootPort => 25,
            Self::Endpoint | Self::RefclkHigh => 1,
            Self::Nvhs | Self::Regulators => 4,
            Self::MainGpio | Self::AonGpio => 5,
            Self::RefclkLow => 4,
            Self::Slot3v3 | Self::Slot12v | Self::Phy(_) => 5,
        };
        (1 << fields) - 1
    }

    fn field(self, key: &[u8], v: &[u8]) -> Option<(u32, bool)> {
        let enabled = matches!(v, b"okay\0" | b"ok\0");
        let empty = v.is_empty();
        Some(match (self, key) {
            (Self::RootPort, _) => return root_field(key, v),
            (Self::Endpoint | Self::RefclkHigh, b"status") => (0, v == b"disabled\0"),
            (Self::Nvhs | Self::Regulators, b"compatible") => (0, v == b"simple-bus\0"),
            (Self::Nvhs | Self::Regulators, b"#address-cells") => {
                (1, cells(v, &[if self == Self::Nvhs { 2 } else { 1 }]))
            }
            (Self::Nvhs | Self::Regulators, b"#size-cells") => {
                (2, cells(v, &[if self == Self::Nvhs { 2 } else { 0 }]))
            }
            (Self::Nvhs, b"ranges") => (3, empty),
            (Self::Regulators, b"device_type") => (3, v == b"fixed-regulators\0"),
            (Self::MainGpio, b"compatible") => (0, v == b"nvidia,tegra194-gpio\0"),
            (Self::AonGpio, b"compatible") => (0, v == b"nvidia,tegra194-gpio-aon\0"),
            (Self::MainGpio, b"reg") => (
                1,
                spans(v, &[(0x0220_0000, 0x10000), (0x0221_0000, 0x10000)]),
            ),
            (Self::AonGpio, b"reg") => (
                1,
                spans(
                    v,
                    &[
                        (0x0c2f_0000, 0x1000),
                        (0x0c2f_1000, 0x1000),
                        (0x0c1e_0000, 0x10000),
                    ],
                ),
            ),
            (Self::MainGpio | Self::AonGpio, b"phandle") => (
                2,
                cells(v, &[if self == Self::MainGpio { 0x12 } else { 0x2d }]),
            ),
            (Self::MainGpio | Self::AonGpio, b"gpio-controller") => (3, empty),
            (Self::MainGpio | Self::AonGpio, b"#gpio-cells") => (4, cells(v, &[2])),
            (Self::RefclkLow, b"status") => (0, enabled),
            (Self::RefclkLow, b"gpio-hog") => (1, empty),
            (Self::RefclkLow, b"gpios") => (2, cells(v, &[5, 0])),
            (Self::RefclkLow, b"output-low") => (3, empty),
            (Self::RefclkLow, b"output-high" | b"input") => (31, false),
            (Self::Slot3v3 | Self::Slot12v, b"compatible") => (0, v == b"regulator-fixed\0"),
            (Self::Slot3v3, b"phandle") => (1, cells(v, &[0x1b])),
            (Self::Slot12v, b"phandle") => (1, cells(v, &[0x1c])),
            (Self::Slot3v3, b"gpio") => (2, cells(v, &[0x12, 0xca, 0])),
            (Self::Slot12v, b"gpio") => (2, cells(v, &[0x12, 1, 1])),
            (Self::Slot3v3, b"enable-active-high") | (Self::Slot12v, b"enable-active-low") => {
                (3, empty)
            }
            (Self::Slot3v3, b"enable-active-low") | (Self::Slot12v, b"enable-active-high") => {
                (31, false)
            }
            (Self::Slot3v3 | Self::Slot12v, b"regulator-boot-on") => (4, empty),
            (Self::Phy(_), b"compatible") => (0, v == b"nvidia,phy-p2u\0"),
            (Self::Phy(lane), b"reg") => (1, spans(v, &[(P2U[lane], 0x10000)])),
            (Self::Phy(lane), b"phandle") => (2, cells(v, &[0x0a + lane])),
            (Self::Phy(lane), b"nvidia,uphy-id") => (3, cells(v, &[12 + lane])),
            (Self::Phy(_), b"#phy-cells") => (4, cells(v, &[0])),
            (Self::Other, _) => return None,
            (_, b"status") => (31, enabled),
            _ => return None,
        })
    }
}

fn root_field(key: &[u8], v: &[u8]) -> Option<(u32, bool)> {
    Some(match key {
        b"compatible" => (0, v == b"nvidia,tegra194-pcie\0snps,dw-pcie\0"),
        b"reg" => (
            1,
            spans(v, &[(APPL, 0x20000), (DBI, 0x40000), (ATU, 0x40000)]),
        ),
        b"reg-names" => (2, v == b"appl\0config\0atu_dma\0"),
        b"status" => (3, matches!(v, b"okay\0" | b"ok\0")),
        b"clocks" => (4, cells(v, &[4, 225, 4, 324])),
        b"resets" => (5, cells(v, &[5, 130, 5, 129])),
        b"power-domains" => (6, cells(v, &[3, 17])),
        b"nvidia,controller-id" => (7, cells(v, &[3, 5])),
        b"linux,pci-domain" => (8, cells(v, &[5])),
        b"num-lanes" => (9, cells(v, &[8])),
        b"phys" => (
            10,
            cells(v, &[0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11]),
        ),
        b"ranges" => (
            11,
            cells(
                v,
                &[
                    0x8100_0000,
                    0,
                    0x3a10_0000,
                    0,
                    0x3a10_0000,
                    0,
                    0x10_0000,
                    0x8200_0000,
                    0,
                    BUS_BAR0,
                    BAR0 >> 32,
                    BAR0 & 0xffff_ffff,
                    0,
                    0xc000_0000,
                    0xc300_0000,
                    0x1c,
                    0,
                    0x1c,
                    0,
                    3,
                    0x4000_0000,
                ],
            ),
        ),
        b"vpcie3v3-supply" => (12, cells(v, &[0x1b])),
        b"vpcie12v-supply" => (13, cells(v, &[0x1c])),
        b"vddio-pex-ctl-supply" => (14, cells(v, &[0x13])),
        b"pinctrl-0" => (15, cells(v, &[0x1a])),
        b"pinctrl-1" => (16, cells(v, &[8])),
        b"nvidia,disable-clock-request" => (17, v.is_empty()),
        b"dma-coherent" => (18, v.is_empty()),
        b"iommus" => (19, cells(v, &[2, 0x5b])),
        b"#address-cells" => (20, cells(v, &[3])),
        b"#size-cells" => (21, cells(v, &[2])),
        b"device_type" => (22, v == b"pci\0"),
        b"bus-range" => (23, cells(v, &[0, 0xff])),
        b"nvidia,disable-aspm-states" => (24, cells(v, &[0x0f])),
        _ => return None,
    })
}

#[derive(Default)]
struct Map {
    root: Node,
    child: Node,
    fields: [u32; 2],
    seen: u16,
    phys: u8,
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        let node = match depth {
            2 => {
                self.root = Node::at_root(name);
                self.root
            }
            3 => {
                self.child = self.root.child(name);
                self.child
            }
            _ => return Some(()),
        };
        self.fields[depth - 2] = 0;
        match node {
            Node::Phy(lane) => (self.phys & (1 << lane) == 0).then_some(()),
            _ => (self.seen & node.id() == 0).then_some(()),
        }
    }

    fn property(&mut self, depth: usize, key: &[u8], v: &[u8]) -> Option<()> {
        let node = match depth {
            2 => self.root,
            3 => self.child,
            _ => return Some(()),
        };
        if let Some((index, ok)) = node.field(key, v) {
            let mask = 1 << index;
            let fields = &mut self.fields[depth - 2];
            if !ok || *fields & mask != 0 {
                return None;
            }
            *fields |= mask;
        }
        Some(())
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        let node = match depth {
            2 => self.root,
            3 => self.child,
            _ => return Some(()),
        };
        let required = node.required();
        if self.fields[depth - 2] & required != required {
            return None;
        }
        self.seen |= node.id();
        if let Node::Phy(lane) = node {
            self.phys |= 1 << lane;
        }
        Some(())
    }
}

/// Call after the common storage and BPMP handoff validation.
pub fn valid(fdt: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(fdt, &mut map) == Some(Board::Xavier) && map.seen == 0x3ff && map.phys == 0xff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_duplicate_lanes_and_disabled_root_port() {
        let mut map = Map::default();
        map.begin(2, b"pcie@141a0000").unwrap();
        assert_eq!(map.property(2, b"status", b"disabled\0"), None);
        assert_eq!(map.property(2, b"status", b"okay\0"), Some(()));
        assert_eq!(map.property(2, b"status", b"okay\0"), None);
        assert_eq!(map.end(2), None);

        map.begin(2, b"nvhs_p2u").unwrap();
        map.begin(3, PHY_NAMES[0]).unwrap();
        assert_eq!(map.property(3, b"phandle", &0x0bu32.to_be_bytes()), None);
        map.fields[1] = Node::Phy(0).required();
        assert_eq!(map.end(3), Some(()));
        assert_eq!(map.begin(3, PHY_NAMES[0]), None);
        assert_eq!(map.begin(3, PHY_NAMES[1]), Some(()));
    }
}
