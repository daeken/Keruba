//! Identify only the two handoffs this probe accepts. This is a board
//! identity check, not a RAM allocator or a general device enumerator.

const MAGIC: u32 = 0xd00d_feed;
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const TX: usize = 0x0c16_8000;
pub const PL011: usize = 0x0900_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Board {
    Xavier,
    Virt,
}

pub(super) fn word(s: &[u8], off: usize) -> Option<usize> {
    Some(u32::from_be_bytes(*s.get(off..)?.first_chunk::<4>()?) as usize)
}

pub fn length(header: &[u8]) -> Option<usize> {
    let len = word(header, 4)?;
    (word(header, 0)? == MAGIC as usize && (40..=MAX_BYTES).contains(&len)).then_some(len)
}

fn split_at_nul(data: &[u8]) -> Option<&[u8]> {
    data.get(..data.iter().position(|b| *b == 0)?)
}

pub(super) fn includes(data: &[u8], need: &[u8]) -> bool {
    data.ends_with(&[0]) && data.split(|c| *c == 0).any(|s| s == need)
}

#[derive(Default)]
struct Node<'a> {
    compatible: Option<&'a [u8]>,
    reg: Option<&'a [u8]>,
    method: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    address_cells: Option<&'a [u8]>,
    size_cells: Option<&'a [u8]>,
}

impl<'a> Node<'a> {
    fn field(&mut self, name: &[u8], data: &'a [u8]) -> Option<()> {
        let field = match name {
            b"compatible" => &mut self.compatible,
            b"reg" => &mut self.reg,
            b"method" => &mut self.method,
            b"status" => &mut self.status,
            b"#address-cells" => &mut self.address_cells,
            b"#size-cells" => &mut self.size_cells,
            _ => return Some(()),
        };
        field.replace(data).is_none().then_some(())
    }

    fn enabled_for(&self, device: &[u8]) -> bool {
        matches!(self.status, None | Some(b"okay\0" | b"ok\0"))
            && self.compatible.is_some_and(|v| includes(v, device))
    }

    fn has_region(&self, n: usize, address: usize, size: usize) -> bool {
        let Some(reg) = self.reg else { return false };
        let off = 16 * n;
        reg.len().is_multiple_of(16)
            && word(reg, off) == Some(0)
            && word(reg, off + 4) == Some(address)
            && word(reg, off + 8) == Some(0)
            && word(reg, off + 12) == Some(size)
    }
}

#[derive(Default)]
struct Devices<'a> {
    root: Node<'a>,
    psci: Option<Node<'a>>,
    tcu: Option<Node<'a>>,
    pl011: Option<Node<'a>>,
}

impl<'a> Devices<'a> {
    fn finish(self) -> Option<Board> {
        if self.root.address_cells? != 2u32.to_be_bytes()
            || self.root.size_cells? != 2u32.to_be_bytes()
        {
            return None;
        }
        let psci = self.psci?;
        if !psci.enabled_for(b"arm,psci-1.0") || psci.method? != b"smc\0" {
            return None;
        }
        let id = self.root.compatible?;
        match (
            includes(id, b"nvidia,tegra194"),
            includes(id, b"linux,dummy-virt"),
        ) {
            (true, false) if includes(id, b"nvidia,jetson-xavier") => {
                let tcu = self.tcu?;
                (tcu.enabled_for(b"nvidia,tegra186-combined-uart") && tcu.has_region(1, TX, 4))
                    .then_some(Board::Xavier)
            }
            (false, true) => {
                let serial = self.pl011?;
                (serial.enabled_for(b"arm,pl011") && serial.has_region(0, PL011, 4096))
                    .then_some(Board::Virt)
            }
            _ => None,
        }
    }
}

/// Read only root properties and the immediate children named below.
/// Nested nodes cannot supply a console or change the PSCI method.
#[allow(dead_code)] // The full kernel installs a visitor instead.
pub fn identify(blob: &[u8]) -> Option<Board> {
    inspect(blob, &mut ())
}

/// The kernel also needs the memory map, devices and boot inputs. Keep
/// token boundaries and the checks on direct children shared with the probe.
pub(super) trait Visitor<'a> {
    fn begin(&mut self, _depth: usize, _name: &'a [u8]) -> Option<()> {
        Some(())
    }
    fn property(&mut self, _depth: usize, _name: &[u8], _value: &'a [u8]) -> Option<()> {
        Some(())
    }
    fn end(&mut self, _depth: usize) -> Option<()> {
        Some(())
    }
}

impl Visitor<'_> for () {}

pub(super) fn inspect<'a>(blob: &'a [u8], visitor: &mut impl Visitor<'a>) -> Option<Board> {
    let blob = blob.get(..length(blob)?)?;
    let structure = word(blob, 8)?;
    let strings = word(blob, 12)?;
    let end = structure.checked_add(word(blob, 36)?)?;
    if word(blob, 20)? != 17 || structure < 40 || !structure.is_multiple_of(4) || end > strings {
        return None;
    }
    let names = blob.get(strings..)?.get(..word(blob, 32)?)?;
    let mut input = blob.get(structure..end)?;
    let mut devices = Devices::default();
    let mut depth = 0usize;
    let mut seen_root = false;
    let mut child = None;
    let mut properties = false;
    loop {
        let tag = word(input, 0)?;
        input = input.get(4..)?;
        match tag {
            1 => {
                let name = split_at_nul(input)?;
                input = input.get((name.len() + 1).next_multiple_of(4)..)?;
                if depth == 0 {
                    if seen_root || !name.is_empty() {
                        return None;
                    }
                    seen_root = true;
                } else if depth == 1 {
                    child = match name {
                        b"combined-uart" => Some(&mut devices.tcu),
                        b"pl011@9000000" => Some(&mut devices.pl011),
                        b"psci" => Some(&mut devices.psci),
                        _ => None,
                    };
                    if let Some(node) = &mut child
                        && node.replace(Node::default()).is_some()
                    {
                        return None;
                    }
                }
                depth += 1;
                visitor.begin(depth, name)?;
                properties = true;
            }
            2 => {
                visitor.end(depth)?;
                depth = depth.checked_sub(1)?;
                if depth < 2 {
                    child = None;
                }
                properties = false;
            }
            3 if properties => {
                let size = word(input, 0)?;
                let name = split_at_nul(names.get(word(input, 4)?..)?)?;
                input = input.get(8..)?;
                let value = input.get(..size)?;
                input = input.get(size.next_multiple_of(4)..)?;
                visitor.property(depth, name, value)?;
                match depth {
                    1 => devices.root.field(name, value)?,
                    2 => {
                        if let Some(node) = &mut child {
                            node.as_mut()?.field(name, value)?;
                        }
                    }
                    _ => (),
                }
            }
            4 => (),
            9 if depth == 0 && seen_root && input.is_empty() => return devices.finish(),
            _ => return None,
        }
    }
}
