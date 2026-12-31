//! QEMU virt-10.0 VirtIO MMIO aperture.

#[cfg(feature = "disk")]
use super::BLOCK;
use super::{Devices, EIO, Reg};
#[cfg(keruba_network)]
use super::{ENTROPY, NET};
use core::ptr::{read_volatile, write_volatile};

const TRANSPORT_BASE: usize = 0x0a00_0000;
const TRANSPORT_STRIDE: usize = 0x200;
const TRANSPORTS: usize = 32;
const CONFIG: usize = 0x100;
const MAGIC: u32 = 0x7472_6976;
const QEMU_VENDOR: u32 = 0x554d_4551;

pub(super) struct Endpoint(usize);

impl Endpoint {
    pub(super) fn open(self) -> Result<Transport, i32> {
        Ok(Transport(self.0))
    }
}

pub(super) struct Transport(usize);

impl Transport {
    fn read_word(&self, offset: usize) -> u32 {
        // SAFETY: the fixed, aligned offset lies inside the transport's
        // admitted privileged, identity-mapped MMIO page.
        u32::from_le(unsafe { read_volatile((self.0 + offset) as *const u32) })
    }

    fn write_word(&self, offset: usize, value: u32) {
        // SAFETY: same fixed mapping. The private callers use only writable
        // control registers while CPU 0 owns the device.
        unsafe { write_volatile((self.0 + offset) as *mut u32, value.to_le()) }
    }

    pub(super) fn read(&self, reg: Reg) -> u32 {
        self.read_word(reg as usize)
    }

    pub(super) fn write(&self, reg: Reg, value: u32) {
        self.write_word(reg as usize, value);
    }

    pub(super) fn notify(&self, queue: u32) {
        self.write_word(0x050, queue);
    }

    #[cfg(keruba_network)]
    pub(super) fn config_byte(&self, offset: usize) -> Result<u8, i32> {
        if offset >= TRANSPORT_STRIDE - CONFIG {
            return Err(EIO);
        }
        // SAFETY: bounded byte within the fixed device config window.
        Ok(unsafe { read_volatile((self.0 + CONFIG + offset) as *const u8) })
    }

    #[cfg(feature = "disk")]
    pub(super) fn config_word(&self, offset: usize) -> Result<u32, i32> {
        if offset > TRANSPORT_STRIDE - CONFIG - 4 || !offset.is_multiple_of(4) {
            return Err(EIO);
        }
        Ok(self.read_word(CONFIG + offset))
    }
}

pub(super) fn discover() -> Result<Devices, i32> {
    let mut found = Devices::default();
    for slot in 0..TRANSPORTS {
        let base = TRANSPORT_BASE + slot * TRANSPORT_STRIDE;
        let device = Transport(base);
        if device.read_word(0x000) != MAGIC {
            continue;
        }
        let target = match device.read_word(0x008) {
            0 => continue,
            #[cfg(keruba_network)]
            NET => &mut found.net,
            #[cfg(keruba_network)]
            ENTROPY => &mut found.rng,
            #[cfg(feature = "disk")]
            BLOCK => &mut found.block,
            _ => return Err(EIO),
        };
        if target.is_some()
            || device.read_word(0x004) != 2
            || device.read_word(0x00c) != QEMU_VENDOR
        {
            return Err(EIO);
        }
        *target = Some(Endpoint(base));
    }
    Ok(found)
}
