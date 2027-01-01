//! Modern VirtIO PCI on the SeaBIOS-initialized QEMU q35 root bus.
//!
//! The transport uses VirtIO 1.2 §4.1 and PCI configuration mechanism 1.
//! CPU 0 owns configuration access, including the shared address/data ports.

#[cfg(all(feature = "disk", not(test)))]
use super::BLOCK;
use super::EIO;
#[cfg(not(test))]
use super::{Devices, Reg};
#[cfg(all(keruba_network, not(test)))]
use super::{ENTROPY, NET};
#[cfg(not(test))]
use core::{
    arch::asm,
    cell::Cell,
    ptr::{read_volatile, write_volatile},
};

#[cfg(keruba_high_pci)]
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
#[cfg(all(keruba_high_pci, feature = "bootstrap"))]
use keruba_linux::layout::BOOTSTRAP_PCI as PCI_WINDOW;
#[cfg(all(keruba_high_pci, keruba_runtime))]
use keruba_linux::layout::RUNTIME_PCI as PCI_WINDOW;

#[cfg(keruba_high_pci)]
static HIGH_APERTURE: AtomicU64 = AtomicU64::new(0);

const BAR_COUNT: usize = 6;
const MMIO_START: u64 = 0xc000_0000;
const MMIO_END: u64 = 0x1_0000_0000;
const CAPABILITIES_PRESENT: u32 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    base: usize,
    len: usize,
}

impl Window {
    fn from_bar(base: u64, mask: u64, wide: bool) -> Result<Self, i32> {
        let width_mask = if wide { u64::MAX } else { u64::from(u32::MAX) };
        let len = ((!mask) & width_mask).checked_add(1).ok_or(EIO)?;
        if !len.is_power_of_two() || !base.is_multiple_of(len) {
            return Err(EIO);
        }
        let end = base.checked_add(len).ok_or(EIO)?;
        let address = if MMIO_START <= base && end <= MMIO_END {
            base as usize
        } else {
            #[cfg(keruba_high_pci)]
            {
                let aperture = HIGH_APERTURE.load(Relaxed);
                if !wide
                    || aperture == 0
                    || base < aperture
                    || end > aperture + PCI_WINDOW.len() as u64
                {
                    return Err(EIO);
                }
                PCI_WINDOW.start + (base - aperture) as usize
            }
            #[cfg(not(keruba_high_pci))]
            return Err(EIO);
        };
        Ok(Self {
            base: address,
            len: len as usize,
        })
    }

    fn subset(self, offset: usize, len: usize, alignment: usize) -> Result<Self, i32> {
        let base = self.base.checked_add(offset).ok_or(EIO)?;
        if offset.checked_add(len).ok_or(EIO)? > self.len || base % alignment != 0 {
            return Err(EIO);
        }
        Ok(Self { base, len })
    }

    #[cfg(not(test))]
    fn ptr<T>(self, offset: usize) -> Result<*mut T, i32> {
        let field = self.subset(
            offset,
            core::mem::size_of::<T>(),
            core::mem::align_of::<T>(),
        )?;
        Ok(field.base as *mut T)
    }

    fn overlaps(self, other: Self) -> bool {
        self.base < other.base + other.len && other.base < self.base + self.len
    }
}

#[derive(Clone, Copy)]
struct Capability {
    bar: usize,
    offset: usize,
    len: usize,
}

struct Capabilities {
    common: Capability,
    notify: Capability,
    isr: Capability,
    device: Option<Capability>,
    notify_multiplier: usize,
}

impl Capabilities {
    fn parse(read: impl Fn(u16) -> u32) -> Result<Self, i32> {
        if read(0x04) & CAPABILITIES_PRESENT == 0 {
            return Err(EIO);
        }
        let mut offset = read(0x34) as u8 as u16;
        let mut seen = 0u64;
        let mut regions = [None; 4];
        let mut notify_multiplier = 0;
        while offset != 0 {
            if !(0x40..=0xfc).contains(&offset) || !offset.is_multiple_of(4) {
                return Err(EIO);
            }
            let bit = 1u64 << (offset / 4);
            if seen & bit != 0 {
                return Err(EIO);
            }
            seen |= bit;
            let [id, next, len, kind] = read(offset).to_le_bytes();
            match id {
                // The polled profile admits no firmware-enabled MSI/MSI-X.
                0x05 if len & 1 != 0 => return Err(EIO),
                0x11 if kind & 0x80 != 0 => return Err(EIO),
                0x09 if (1..=4).contains(&kind) => {
                    let slot = &mut regions[usize::from(kind - 1)];
                    let min_len = if kind == 2 { 20 } else { 16 };
                    if slot.is_some() || len < min_len || offset + u16::from(len) > 0x100 {
                        return Err(EIO);
                    }
                    let bar = usize::from(read(offset + 4) as u8);
                    if bar >= BAR_COUNT {
                        return Err(EIO);
                    }
                    *slot = Some(Capability {
                        bar,
                        offset: read(offset + 8) as usize,
                        len: read(offset + 12) as usize,
                    });
                    if kind == 2 {
                        notify_multiplier = read(offset + 16) as usize;
                        if notify_multiplier != 0
                            && (notify_multiplier < 2 || !notify_multiplier.is_power_of_two())
                        {
                            return Err(EIO);
                        }
                    }
                }
                _ => {}
            }
            offset = u16::from(next);
        }
        let [common, notify, isr, device] = regions;
        Ok(Self {
            common: common.ok_or(EIO)?,
            notify: notify.ok_or(EIO)?,
            isr: isr.ok_or(EIO)?,
            device,
            notify_multiplier,
        })
    }

    #[cfg(not(test))]
    fn uses_bar(&self, index: usize) -> bool {
        [
            Some(self.common),
            Some(self.notify),
            Some(self.isr),
            self.device,
        ]
        .into_iter()
        .flatten()
        .any(|cap| cap.bar == index)
    }

    fn map(self, bars: [Option<Window>; BAR_COUNT], config_len: usize) -> Result<Mappings, i32> {
        let region = |cap: Capability, min_len, alignment| {
            if cap.len < min_len {
                return Err(EIO);
            }
            bars[cap.bar]
                .ok_or(EIO)?
                .subset(cap.offset, cap.len, alignment)
        };
        let common = region(self.common, 0x38, 4)?;
        let notify = region(self.notify, 2, 2)?;
        let isr = region(self.isr, 1, 1)?;
        let device = match self.device {
            Some(cap) => Some(region(cap, config_len.max(1), 4)?),
            None if config_len == 0 => None,
            None => return Err(EIO),
        };
        let windows = [Some(common), Some(notify), Some(isr), device];
        for (i, a) in windows.into_iter().enumerate() {
            if let Some(a) = a
                && windows[i + 1..].iter().flatten().any(|b| a.overlaps(*b))
            {
                return Err(EIO);
            }
        }
        Ok(Mappings {
            common,
            notify,
            isr,
            device,
            notify_multiplier: self.notify_multiplier,
        })
    }
}

struct Mappings {
    common: Window,
    notify: Window,
    isr: Window,
    device: Option<Window>,
    notify_multiplier: usize,
}

impl Mappings {
    fn notification(&self, queue_notify_off: u16) -> Result<Window, i32> {
        let offset = usize::from(queue_notify_off)
            .checked_mul(self.notify_multiplier)
            .ok_or(EIO)?;
        self.notify.subset(offset, 2, 2)
    }
}

#[cfg(not(test))]
const PCI_VENDOR: u16 = 0x1af4;
#[cfg(not(test))]
const MODERN_START: u16 = 0x1040;
#[cfg(not(test))]
const PCI_COMMAND_IO: u16 = 1;
#[cfg(not(test))]
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
#[cfg(not(test))]
const PCI_COMMAND_MASTER: u16 = 1 << 2;
#[cfg(not(test))]
const PCI_COMMAND_INTX_DISABLE: u16 = 1 << 10;

#[cfg(not(test))]
#[derive(Clone, Copy)]
struct Function(u8);

#[cfg(not(test))]
impl Function {
    fn address(self, offset: u16) -> u32 {
        debug_assert!(offset <= 0xfc && offset.is_multiple_of(4));
        0x8000_0000 | (u32::from(self.0) << 8) | u32::from(offset)
    }

    fn read(self, offset: u16) -> u32 {
        let value;
        // SAFETY: CPU 0 owns CF8/CFC, and the address names one aligned
        // register in the root bus's conventional configuration space.
        unsafe {
            asm!(
                "out dx, eax",
                "mov dx, 0xcfc",
                "in eax, dx",
                inout("dx") 0xcf8u16 => _,
                inout("eax") self.address(offset) => value,
                options(nostack, preserves_flags)
            );
        }
        value
    }

    fn write(self, offset: u16, value: u32) {
        // SAFETY: CPU 0 owns CF8/CFC. Callers use dword writes only for BARs.
        unsafe {
            asm!(
                "out dx, eax",
                "mov dx, 0xcfc",
                "mov eax, ecx",
                "out dx, eax",
                inout("dx") 0xcf8u16 => _,
                inout("eax") self.address(offset) => _,
                in("ecx") value,
                options(nostack, preserves_flags)
            );
        }
    }

    fn write_command(self, command: u16) -> Result<(), i32> {
        // SAFETY: CPU 0 owns CF8/CFC. The 16-bit write preserves the PCI
        // status half of this dword, including its write-one-to-clear bits.
        unsafe {
            asm!(
                "out dx, eax",
                "mov dx, 0xcfc",
                "mov ax, cx",
                "out dx, ax",
                inout("dx") 0xcf8u16 => _,
                inout("eax") self.address(0x04) => _,
                in("cx") command,
                options(nostack, preserves_flags)
            );
        }
        if self.read(0x04) as u16 != command {
            return Err(EIO);
        }
        Ok(())
    }

    fn bars(self, caps: &Capabilities) -> Result<[Option<Window>; BAR_COUNT], i32> {
        let mut bars = [None; BAR_COUNT];
        let mut index = 0;
        while index < BAR_COUNT {
            let offset = 0x10 + index as u16 * 4;
            let low = self.read(offset);
            let memory_type = low & 7;
            let wide = memory_type == 4;
            if wide && index + 1 >= BAR_COUNT {
                return Err(EIO);
            }
            if caps.uses_bar(index) {
                if memory_type != 0 && !wide {
                    return Err(EIO);
                }
                let high = if wide { self.read(offset + 4) } else { 0 };
                // PCI IO/memory decoding and bus mastering are disabled by
                // open(). Probe the size, restoring the original BAR pair
                // before validating the result or enabling MMIO.
                self.write(offset, u32::MAX);
                if wide {
                    self.write(offset + 4, u32::MAX);
                }
                let low_mask = self.read(offset) & !0xf;
                let high_mask = if wide { self.read(offset + 4) } else { 0 };
                self.write(offset, low);
                if wide {
                    self.write(offset + 4, high);
                }
                if self.read(offset) != low || (wide && self.read(offset + 4) != high) {
                    return Err(EIO);
                }
                let base = (u64::from(high) << 32) | u64::from(low & !0xf);
                let mask = (u64::from(high_mask) << 32) | u64::from(low_mask);
                bars[index] = Some(Window::from_bar(base, mask, wide)?);
            }
            index += 1 + usize::from(wide);
        }
        Ok(bars)
    }
}

#[cfg(not(test))]
pub(super) struct Endpoint {
    function: Function,
    config_len: usize,
}

#[cfg(not(test))]
impl Endpoint {
    pub(super) fn open(self) -> Result<Transport, i32> {
        let function = self.function;
        let caps = Capabilities::parse(|offset| function.read(offset))?;
        let command = (function.read(0x04) as u16 | PCI_COMMAND_INTX_DISABLE)
            & !(PCI_COMMAND_IO | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER);
        function.write_command(command)?;
        let bars = function.bars(&caps)?;
        let maps = caps.map(bars, self.config_len)?;
        let command = command | PCI_COMMAND_MEMORY;
        function.write_command(command)?;
        Ok(Transport {
            function,
            command,
            maps,
            pending: Cell::new(0),
            notifications: [None; 2],
        })
    }
}

#[cfg(not(test))]
pub(super) fn discover() -> Result<Devices, i32> {
    let mut found = Devices::default();
    for slot in 0..32 {
        let first = Function(slot << 3);
        if first.read(0) as u16 == u16::MAX {
            continue;
        }
        let num_functions = if first.read(0x0c) & (1 << 23) != 0 {
            8
        } else {
            1
        };
        for function in 0..num_functions {
            let function = Function((slot << 3) | function);
            let id = function.read(0);
            let vendor = id as u16;
            let device = (id >> 16) as u16;
            if vendor != PCI_VENDOR || !(0x1000..=0x107f).contains(&device) {
                continue;
            }
            let (target, config_len) = match u32::from(device).checked_sub(u32::from(MODERN_START))
            {
                #[cfg(keruba_network)]
                Some(NET) => (&mut found.net, 6),
                #[cfg(keruba_network)]
                Some(ENTROPY) => (&mut found.rng, 0),
                #[cfg(feature = "disk")]
                Some(BLOCK) => (&mut found.block, 8),
                _ => return Err(EIO),
            };
            // BAR layout and capability pointer are for a normal endpoint.
            if target.is_some() || function.read(0x0c) & (0x7f << 16) != 0 {
                return Err(EIO);
            }
            *target = Some(Endpoint {
                function,
                config_len,
            });
        }
    }
    Ok(found)
}

/// Observe the SeaBIOS assignments before enabling any kernel-owned queue.
/// The fixed q35 topology places the modern configuration BARs together.
#[cfg(all(keruba_high_pci, not(test)))]
pub(crate) fn high_aperture() -> Result<Option<core::ops::Range<usize>>, i32> {
    let found = discover()?;
    let mut aperture = None;
    for endpoint in [
        #[cfg(feature = "disk")]
        found.block,
        #[cfg(keruba_network)]
        found.net,
        #[cfg(keruba_network)]
        found.rng,
    ]
    .into_iter()
    .flatten()
    {
        let function = endpoint.function;
        let caps = Capabilities::parse(|offset| function.read(offset))?;
        let mut index = 0;
        while index < BAR_COUNT {
            let offset = 0x10 + index as u16 * 4;
            let low = function.read(offset);
            let wide = low & 7 == 4;
            if wide {
                if index + 1 >= BAR_COUNT {
                    return Err(EIO);
                }
                let high = function.read(offset + 4);
                if caps.uses_bar(index) && high != 0 {
                    let base = (high as usize) << 32 | (low & !0xf) as usize;
                    let start = base & !(PCI_WINDOW.len() - 1);
                    let end = start.checked_add(PCI_WINDOW.len()).ok_or(EIO)?;
                    #[cfg(feature = "bootstrap")]
                    let min = keruba_linux::layout::BOOTSTRAP_POOLS[1].end;
                    #[cfg(keruba_runtime)]
                    let min = 1usize << 32;
                    if start < min
                        || end > 1 << 52
                        || aperture
                            .as_ref()
                            .is_some_and(|existing| *existing != (start..end))
                    {
                        return Err(EIO);
                    }
                    aperture = Some(start..end);
                }
            }
            index += 1 + usize::from(wide);
        }
    }
    Ok(aperture)
}

/// Publish the translation after installing the admitted MMIO mapping.
#[cfg(all(keruba_high_pci, not(test)))]
pub(crate) fn bind_high_aperture(physical: usize) {
    assert!(
        HIGH_APERTURE
            .compare_exchange(0, physical as u64, Relaxed, Relaxed)
            .is_ok()
    );
}

#[cfg(not(test))]
pub(super) struct Transport {
    function: Function,
    command: u16,
    maps: Mappings,
    pending: Cell<u32>,
    notifications: [Option<Window>; 2],
}

#[cfg(not(test))]
impl Transport {
    pub(super) fn read(&self, reg: Reg) -> u32 {
        let common = self.maps.common;
        match reg {
            Reg::Features => read_word(common, 0x04),
            Reg::QueueNumMax => u32::from(self.read_half(0x18)),
            Reg::QueueReady => u32::from(self.read_half(0x1c)),
            Reg::Status => u32::from(read_byte(common, 0x14)),
            Reg::ConfigGeneration => u32::from(read_byte(common, 0x15)),
            Reg::InterruptStatus => {
                // ISR is read-to-clear. Preserve both bits until their
                // respective logical acknowledgements on the polling path.
                let pending = self.pending.get() | u32::from(read_byte(self.maps.isr, 0));
                self.pending.set(pending);
                pending
            }
            _ => unreachable!("VirtIO PCI write-only register"),
        }
    }

    pub(super) fn write(&self, reg: Reg, value: u32) {
        let offset = match reg {
            Reg::FeaturesSel => 0x00,
            Reg::DriverFeaturesSel => 0x08,
            Reg::DriverFeatures => 0x0c,
            Reg::QueueSel => return self.write_half(0x16, value),
            Reg::QueueNum => return self.write_half(0x18, value),
            Reg::QueueReady => return self.write_half(0x1c, value),
            Reg::DescLo => 0x20,
            Reg::DescHi => 0x24,
            Reg::DriverLo => 0x28,
            Reg::DriverHi => 0x2c,
            Reg::DeviceLo => 0x30,
            Reg::DeviceHi => 0x34,
            Reg::Status => {
                let field = self.maps.common.ptr::<u8>(0x14).expect("VirtIO PCI status");
                // SAFETY: writable common config byte in the validated BAR.
                return unsafe { write_volatile(field, value as u8) };
            }
            Reg::InterruptAck => return self.pending.set(self.pending.get() & !value),
            _ => unreachable!("VirtIO PCI read-only register"),
        };
        let field = self
            .maps
            .common
            .ptr::<u32>(offset)
            .expect("VirtIO PCI write");
        // SAFETY: aligned writable common config word in the validated BAR.
        unsafe { write_volatile(field, value.to_le()) };
    }

    fn read_half(&self, offset: usize) -> u16 {
        let field = self
            .maps
            .common
            .ptr::<u16>(offset)
            .expect("VirtIO PCI read");
        // SAFETY: aligned common config halfword in the validated BAR.
        u16::from_le(unsafe { read_volatile(field) })
    }

    fn write_half(&self, offset: usize, value: u32) {
        let field = self
            .maps
            .common
            .ptr::<u16>(offset)
            .expect("VirtIO PCI write");
        // SAFETY: aligned writable common config halfword, with fixed values
        // for queue select, size and enable that fit their wire widths.
        unsafe { write_volatile(field, (value as u16).to_le()) };
    }

    pub(super) fn set_bus_master(&self, enabled: bool) -> Result<(), i32> {
        let master = if enabled { PCI_COMMAND_MASTER } else { 0 };
        let command = self.command | master;
        if self.function.read(0x04) as u16 == command {
            return Ok(());
        }
        self.function.write_command(command)
    }

    pub(super) fn clear_pending(&mut self) {
        self.pending.set(0);
        self.notifications = [None; 2];
    }

    pub(super) fn setup_notify(&mut self, queue: u32) -> Result<(), i32> {
        if queue >= u32::from(self.read_half(0x12)) {
            return Err(EIO);
        }
        let address = self.maps.notification(self.read_half(0x1e))?;
        *self.notifications.get_mut(queue as usize).ok_or(EIO)? = Some(address);
        Ok(())
    }

    pub(super) fn notify(&self, queue: u32) {
        let address = self.notifications[queue as usize].expect("VirtIO PCI notification");
        let field = address.ptr::<u16>(0).expect("VirtIO PCI doorbell");
        // SAFETY: setup validated this queue's two-byte notification window.
        unsafe { write_volatile(field, (queue as u16).to_le()) };
    }

    #[cfg(keruba_network)]
    pub(super) fn config_byte(&self, offset: usize) -> Result<u8, i32> {
        let field = self.maps.device.ok_or(EIO)?.ptr::<u8>(offset)?;
        // SAFETY: bounded readable byte in the device config capability.
        Ok(unsafe { read_volatile(field) })
    }

    #[cfg(feature = "disk")]
    pub(super) fn config_word(&self, offset: usize) -> Result<u32, i32> {
        let field = self.maps.device.ok_or(EIO)?.ptr::<u32>(offset)?;
        // SAFETY: bounded aligned readable word in the device config capability.
        Ok(u32::from_le(unsafe { read_volatile(field) }))
    }
}

#[cfg(not(test))]
fn read_byte(window: Window, offset: usize) -> u8 {
    let field = window.ptr::<u8>(offset).expect("VirtIO PCI read");
    // SAFETY: validated byte field in the read-capable window.
    unsafe { read_volatile(field) }
}

#[cfg(not(test))]
fn read_word(window: Window, offset: usize) -> u32 {
    let field = window.ptr::<u32>(offset).expect("VirtIO PCI read");
    // SAFETY: validated aligned word field in the read-capable window.
    u32::from_le(unsafe { read_volatile(field) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> [u32; 64] {
        let mut words = [0; 64];
        words[1] = CAPABILITIES_PRESENT; // PCI command/status at byte 0x04
        words[0x34 / 4] = 0x40;
        for (offset, header, bar_offset, length) in [
            (0x40, [9, 0x50, 16, 1], 0, 0x38),
            (0x50, [9, 0x64, 20, 2], 0x3000, 0x20),
            (0x64, [9, 0x74, 16, 3], 0x1000, 1),
            (0x74, [9, 0, 16, 4], 0x2000, 24),
        ] {
            let slot = offset / 4;
            words[slot] = u32::from_le_bytes(header);
            words[slot + 1] = 4;
            words[slot + 2] = bar_offset;
            words[slot + 3] = length;
        }
        words[0x60 / 4] = 4;
        words
    }

    fn parse(words: &[u32; 64]) -> Result<Capabilities, i32> {
        Capabilities::parse(|offset| words[usize::from(offset) / 4])
    }

    fn bars() -> [Option<Window>; BAR_COUNT] {
        let mut bars = [None; BAR_COUNT];
        bars[4] = Some(Window::from_bar(0xe000_0000, 0xffff_ffff_ffff_c000, true).unwrap());
        bars
    }

    #[test]
    fn pci_capabilities_resolve_within_the_probed_bar() {
        let maps = parse(&config()).unwrap().map(bars(), 24).unwrap();
        assert_eq!(maps.common.base, 0xe000_0000);
        assert_eq!(maps.isr.base, 0xe000_1000);
        assert_eq!(maps.device.unwrap().base, 0xe000_2000);
        assert_eq!(maps.notification(7).unwrap().base, 0xe000_301c);
        assert_eq!(maps.notification(8).err(), Some(EIO));
    }

    #[test]
    fn pci_rejects_invalid_capability_links_or_interrupt_modes() {
        let mut words = config();
        words[0x74 / 4] = u32::from_le_bytes([9, 0x40, 16, 4]);
        assert_eq!(parse(&words).err(), Some(EIO));

        words[0x74 / 4] = u32::from_le_bytes([9, 0x85, 16, 4]);
        assert_eq!(parse(&words).err(), Some(EIO));

        words[0x74 / 4] = u32::from_le_bytes([9, 0xfc, 16, 4]);
        words[0xfc / 4] = u32::from_le_bytes([9, 0, 16, 1]);
        assert_eq!(parse(&words).err(), Some(EIO));

        words[0xfc / 4] = u32::from_le_bytes([0x11, 0, 0, 0x80]);
        assert_eq!(parse(&words).err(), Some(EIO));

        words[0xfc / 4] = u32::from_le_bytes([0x11, 0, 0, 0]);
        assert!(parse(&words).is_ok());
    }

    #[test]
    fn pci_rejects_overlapping_short_or_out_of_range_regions() {
        let mut words = config();
        words[0x7c / 4] = 0x1000;
        assert_eq!(parse(&words).unwrap().map(bars(), 0).err(), Some(EIO));

        words[0x7c / 4] = 0x3ff0;
        assert_eq!(parse(&words).unwrap().map(bars(), 0).err(), Some(EIO));

        words[0x7c / 4] = 0x2000;
        assert_eq!(parse(&words).unwrap().map(bars(), 25).err(), Some(EIO));

        words[0x78 / 4] = 5;
        assert_eq!(parse(&words).unwrap().map(bars(), 0).err(), Some(EIO));
    }

    #[test]
    fn pci_bar_mask_and_notification_multiplier_are_bounded() {
        assert_eq!(
            Window::from_bar(0xffff_c000, 0xffff_c000, false)
                .unwrap()
                .len,
            0x4000
        );
        assert_eq!(
            Window::from_bar(0xffff_e000, 0xffff_c000, false).err(),
            Some(EIO)
        );
        assert_eq!(
            Window::from_bar(0xe000_0000, 0xffff_a000, false).err(),
            Some(EIO)
        );
        assert_eq!(
            Window::from_bar(MMIO_END, 0xffff_ffff_ffff_c000, true).err(),
            Some(EIO)
        );

        let mut words = config();
        words[0x60 / 4] = 3;
        assert_eq!(parse(&words).err(), Some(EIO));

        words[0x60 / 4] = 0;
        let maps = parse(&words).unwrap().map(bars(), 0).unwrap();
        assert_eq!(maps.notification(u16::MAX).unwrap().base, 0xe000_3000);
    }
}
