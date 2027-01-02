//! CBoot handoff for Tegra194 and its EL2 rehearsal on QEMU.
//! These two machines share the kernel image and its low physical layout.
#[path = "../../xavier/board.rs"]
mod board;
#[path = "xavier/cpus.rs"]
mod cpus;
pub use cpus::MAX_CPUS;
#[cfg(feature = "xavier-ethernet")]
#[path = "xavier/ethernet_mac.rs"]
mod ethernet_mac;
#[cfg(feature = "xavier-ethernet")]
pub use ethernet_mac::ethernet_mac;
#[path = "xavier/frames.rs"]
mod frames;
#[cfg(feature = "xavier-storage")]
#[path = "../../xavier/gpt.rs"]
pub mod gpt;
#[path = "xavier/layout.rs"]
pub mod layout;
#[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
#[path = "xavier/loopback.rs"]
pub mod loopback;
#[cfg(feature = "xavier-storage")]
#[path = "xavier/pmic_map.rs"]
mod pmic_map;
#[path = "xavier/ram.rs"]
mod ram;
#[cfg(feature = "xavier-storage")]
#[path = "../../xavier/rtc.rs"]
pub mod rtc;
#[cfg(feature = "xavier-storage")]
#[path = "xavier/rtc_map.rs"]
mod rtc_map;
#[cfg(feature = "xavier-storage")]
pub struct Clocks {
    pub tegra: bool,
    pub pmic: bool,
}

#[cfg(feature = "xavier-storage")]
impl Clocks {
    pub fn admit(board: Board, tree: &[u8]) -> Self {
        Self {
            tegra: board == Board::Xavier && rtc_map::rtc_available(tree),
            pmic: board == Board::Xavier && pmic_map::pmic_available(tree),
        }
    }
}
#[cfg(feature = "xavier-storage")]
#[path = "../../xavier/storage_map.rs"]
pub mod storage_map;
#[cfg(feature = "xavier-storage")]
#[path = "xavier/storage_window.rs"]
pub mod storage_window;

use crate::fdt::Boot;
pub use board::{Board, identify};
use board::{Visitor, includes, word};
pub use frames::FrameMap;
use layout::{IMAGE, RAM};
pub use ram::{MemoryMap, memory_map, parse_memory};

impl Board {
    pub fn accepts(self, midr: u64) -> bool {
        // Ignore variant, architecture and revision. Check implementer and part.
        let part = match self {
            Self::Xavier => 0x4e00_0040,
            Self::Virt => 0x4100_d080,
        };
        midr & 0xff00_fff0 == part
    }

    /// TX, RX (the PL011 shares its data register), distributor, CPU interface.
    /// Only the first page of each register window is needed.
    pub const fn devices(self) -> [usize; 4] {
        match self {
            Self::Xavier => [board::TX, 0x03c1_0000, 0x0388_1000, 0x0388_2000],
            Self::Virt => [board::PL011, board::PL011, 0x0800_0000, 0x0801_0000],
        }
    }
}

fn wide(bytes: &[u8]) -> Option<usize> {
    Some(u64::from_be_bytes(bytes.try_into().ok()?) as usize)
}

fn pair(bytes: &[u8]) -> Option<(usize, usize)> {
    Some((wide(bytes.get(..8)?)?, wide(bytes.get(8..16)?)?))
}

fn outside(base: usize, size: usize) -> Option<()> {
    // The first 512 KiB belong to the loader, including CBoot's 64 KiB
    // reservation at the base of RAM. No descriptor maps that prefix.
    let end = base.checked_add(size)?;
    (size == 0 || end <= IMAGE.start || base >= RAM.end).then_some(())
}

fn reservations(blob: &[u8]) -> Option<()> {
    let start = word(blob, 16)?;
    if start < 40 || !start.is_multiple_of(8) {
        return None;
    }
    for entry in blob.get(start..word(blob, 8)?)?.as_chunks::<16>().0 {
        let (base, size) = pair(entry)?;
        if (base, size) == (0, 0) {
            return Some(());
        }
        outside(base, size)?;
    }
    None
}

#[derive(Default)]
struct Node<'a> {
    reg: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    compatible: Option<&'a [u8]>,
    kind: Option<&'a [u8]>,
    enable_method: Option<&'a [u8]>,
    interrupts: Option<&'a [u8]>,
    args: Option<&'a [u8]>,
    start: Option<&'a [u8]>,
    end: Option<&'a [u8]>,
    addresses: Option<&'a [u8]>,
    sizes: Option<&'a [u8]>,
    ranges: Option<&'a [u8]>,
}

impl<'a> Node<'a> {
    fn set(&mut self, name: &[u8], data: &'a [u8]) -> Option<()> {
        let field = match name {
            b"reg" => &mut self.reg,
            b"status" => &mut self.status,
            b"compatible" => &mut self.compatible,
            b"device_type" => &mut self.kind,
            b"enable-method" => &mut self.enable_method,
            b"interrupts" => &mut self.interrupts,
            b"bootargs" => &mut self.args,
            b"linux,initrd-start" => &mut self.start,
            b"linux,initrd-end" => &mut self.end,
            b"#address-cells" => &mut self.addresses,
            b"#size-cells" => &mut self.sizes,
            b"ranges" => &mut self.ranges,
            _ => return Some(()),
        };
        field.replace(data).is_none().then_some(())
    }

    fn enabled(&self) -> bool {
        matches!(self.status, None | Some(b"ok\0" | b"okay\0"))
    }

    fn regions(&self) -> Option<&'a [[u8; 16]]> {
        let data = self.reg?;
        let (entries, tail) = data.as_chunks::<16>();
        (!entries.is_empty() && tail.is_empty()).then_some(entries)
    }

    fn mapped(&self, index: usize, address: usize, size: usize) -> Option<()> {
        (self.enabled() && pair(self.regions()?.get(index)?)? == (address, size)).then_some(())
    }

    fn memory(&self) -> Option<()> {
        if !self.enabled() || self.kind? != b"memory\0" {
            return None;
        }
        let mut top = 0;
        let mut found = false;
        for entry in self.regions()? {
            let (base, size) = pair(entry)?;
            if size == 0 || base < top {
                return None;
            }
            top = base.checked_add(size)?;
            found |= base <= RAM.start && RAM.end <= top;
        }
        found.then_some(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Chosen,
    Cpus,
    Ram,
    Uart,
    Gic,
    Timer,
    Reserved,
}

#[derive(Default)]
struct Tree<'a> {
    fixed_ram: bool,
    key: Option<Key>,
    chosen: Option<Node<'a>>,
    ram: Option<Node<'a>>,
    uart: Option<Node<'a>>,
    gic: Option<Node<'a>>,
    timer: Option<Node<'a>>,
    reserved: Option<Node<'a>>,
    region: Node<'a>,
    cpus: Option<Node<'a>>,
    processors: [Option<Node<'a>>; MAX_CPUS],
    processor: Option<Node<'a>>,
}

impl<'a> Tree<'a> {
    fn current(&mut self) -> Option<&mut Option<Node<'a>>> {
        Some(match self.key? {
            Key::Chosen => &mut self.chosen,
            Key::Cpus => &mut self.cpus,
            Key::Ram => &mut self.ram,
            Key::Uart => &mut self.uart,
            Key::Gic => &mut self.gic,
            Key::Timer => &mut self.timer,
            Key::Reserved => &mut self.reserved,
        })
    }
}

impl<'a> Visitor<'a> for Tree<'a> {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.key = match name {
                b"chosen" => Some(Key::Chosen),
                b"cpus" => Some(Key::Cpus),
                b"memory" | b"memory@40000000" | b"memory@80000000" if self.fixed_ram => {
                    Some(Key::Ram)
                }
                b"combined-uart" | b"pl011@9000000" => Some(Key::Uart),
                b"interrupt-controller@3881000" | b"intc@8000000" => Some(Key::Gic),
                b"timer" => Some(Key::Timer),
                b"reserved-memory" if self.fixed_ram => Some(Key::Reserved),
                _ => None,
            };
            if let Some(slot) = self.current() {
                slot.replace(Node::default()).is_none().then_some(())?;
            }
        } else if depth == 3 && self.key == Some(Key::Reserved) {
            self.region = Node::default();
        } else if depth == 3 && self.key == Some(Key::Cpus) && name.starts_with(b"cpu@") {
            self.processor = Some(Node::default());
        }
        Some(())
    }

    fn property(&mut self, depth: usize, name: &[u8], value: &'a [u8]) -> Option<()> {
        if depth == 2 {
            if let Some(slot) = self.current() {
                slot.as_mut()?.set(name, value)?;
            }
        } else if depth == 3 && self.key == Some(Key::Reserved) {
            self.region.set(name, value)?;
        } else if depth == 3
            && let Some(cpu) = &mut self.processor
        {
            cpu.set(name, value)?;
        }
        Some(())
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 3
            && let Some(cpu) = self.processor.take()
        {
            *self.processors.iter_mut().find(|node| node.is_none())? = Some(cpu);
        }
        if depth == 3 && self.key == Some(Key::Reserved) {
            // A size-only request is for a Linux driver to allocate later.
            // We start none of those drivers. Keep all fixed carveouts out.
            if self.region.enabled() && self.region.reg.is_some() {
                for entry in self.region.regions()? {
                    let (base, size) = pair(entry)?;
                    outside(base, size)?;
                }
            }
        }
        Some(())
    }
}

// CBoot pads /chosen/bootargs with zero bytes out to 2048 bytes.
fn command_line(data: &[u8]) -> Option<&[u8]> {
    let end = data.iter().position(|b| *b == 0)?;
    (end <= 4096 && data[end..].iter().all(|b| *b == 0)).then_some(&data[..end])
}

fn allows_disk_root(bootargs: &[u8]) -> bool {
    #[cfg(all(feature = "xavier-root", feature = "disk"))]
    {
        crate::fdt::disk_args(bootargs).is_some()
    }
    #[cfg(not(all(feature = "xavier-root", feature = "disk")))]
    {
        let _ = bootargs;
        false
    }
}

/// Return exactly the 512 MiB window admitted by this kernel. Extra banks
/// are never handed to the frame allocator. SMP requires an explicit CPU count.
pub fn parse(tree: &[u8]) -> Option<(Board, Boot<'_>, usize)> {
    inspect_boot(tree, true)
}

fn inspect_boot(tree: &[u8], fixed_ram: bool) -> Option<(Board, Boot<'_>, usize)> {
    let mut nodes = Tree {
        fixed_ram,
        ..Tree::default()
    };
    let id = board::inspect(tree, &mut nodes)?;
    let bootargs = command_line(nodes.chosen.as_ref()?.args?)?;
    let count = nodes.cpu_count(id, bootargs)?;
    if fixed_ram {
        reservations(tree)?;
        nodes.ram.as_ref()?.memory()?;
        if let Some(parent) = &nodes.reserved
            && (parent.addresses? != 2u32.to_be_bytes()
                || parent.sizes? != 2u32.to_be_bytes()
                || !parent.ranges?.is_empty())
        {
            return None;
        }
    }
    let [_, rx, distributor, interface] = id.devices();
    let gic = nodes.gic?;
    let timer = nodes.timer?;
    if !includes(gic.compatible?, b"arm,cortex-a15-gic")
        || !timer.enabled()
        || !includes(timer.compatible?, b"arm,armv8-timer")
    {
        return None;
    }
    let irq = timer.interrupts?;
    if !irq.len().is_multiple_of(12)
        || word(irq, 12)? != 1
        || word(irq, 16)? != 14
        || !matches!(word(irq, 20)? & 15, 4 | 8)
    {
        return None;
    }
    match id {
        Board::Xavier => {
            nodes.uart?.mapped(0, rx, 4)?;
            gic.mapped(0, distributor, 4096)?;
            gic.mapped(1, interface, 8192)?;
        }
        Board::Virt => {
            gic.mapped(0, distributor, 65536)?;
            gic.mapped(1, interface, 65536)?;
        }
    }

    let chosen = nodes.chosen?;
    let (initrd_start, initrd_end) = match (chosen.start, chosen.end) {
        (Some(start), Some(end)) => {
            let (start, end) = (wide(start)?, wide(end)?);
            // CBoot R32 updates both DT properties even with no INITRD
            // line. Only its exact zero pair denotes an absent archive.
            match (start, end) {
                (0, 0) if id == Board::Xavier && allows_disk_root(bootargs) => (0, 0),
                (s, e) if s != 0 && s < e => (s, e),
                _ => return None,
            }
        }
        (None, None) if allows_disk_root(bootargs) => (0, 0),
        _ => return None,
    };
    Some((
        id,
        Boot {
            initrd_start,
            initrd_end,
            ram_start: RAM.start,
            ram_size: RAM.len(),
            bootargs,
        },
        count,
    ))
}

#[cfg(test)]
#[path = "xavier/tests.rs"]
mod tests;
