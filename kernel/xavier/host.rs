//! Physical storage adapters. The boot CPU owns the controller mappings
//! and DMA memory exclusively during setup. MMIO is mapped as Device
//! memory or accessed at EL2 with address translation disabled.
use super::bpmp::Io;
use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

pub struct Bus {
    hz: u64,
    map: fn(usize) -> usize,
}

fn tick() -> u64 {
    let now;
    // SAFETY: the boot CPU can sample the architectural counter.
    unsafe {
        asm!("isb","mrs {}, cntpct_el0",out(reg) now,options(nostack,preserves_flags));
    }
    now
}

impl Bus {
    /// # Safety
    /// The boot CPU must exclusively own the resource ranges admitted
    /// by storage_map. The map must translate each register to its
    /// privileged Device mapping and preserve alignment. CPU accesses
    /// must stop if the owning clock is gated or power is lost.
    pub unsafe fn new(hz: u64, map: fn(usize) -> usize) -> Self {
        Self { hz, map }
    }
}

impl Io for Bus {
    fn read(&mut self, pa: usize) -> u32 {
        // SAFETY: only the controller modules call this adapter, with an
        // aligned register or mailbox word in an admitted range.
        unsafe { read_volatile((self.map)(pa) as *const u32) }
    }
    fn write(&mut self, pa: usize, value: u32) {
        // SAFETY: same controlled register ranges as read.
        unsafe {
            write_volatile((self.map)(pa) as *mut u32, value);
        }
    }
    fn barrier(&mut self) {
        // SAFETY: order Device and DMA accesses across the whole system.
        unsafe {
            asm!("dsb sy", options(nostack, preserves_flags));
        }
    }
    fn delay_us(&mut self, us: u32) {
        let duration = (self.hz * u64::from(us)).div_ceil(1_000_000);
        let start = tick();
        while tick().wrapping_sub(start) < duration {
            core::hint::spin_loop();
        }
    }
}

#[cfg(any(disk_read, feature = "xavier-storage"))]
pub use access::*;

#[cfg(any(disk_read, feature = "xavier-storage"))]
mod access {
    use super::super::{emmc, nvme, pcie, storage_map};
    use super::*;

    impl pcie::Host for Bus {
        fn write16(&mut self, pa: usize, val: u16) {
            // SAFETY: PCI command at offset four, on the root or its endpoint.
            unsafe {
                write_volatile((self.map)(pa) as *mut u16, val);
            }
        }
    }

    pub struct Mmc<'a> {
        pub bus: &'a mut Bus,
        pub last_command: Option<u8>,
        #[cfg(feature = "xavier-storage-write")]
        pub write_setup: Option<(emmc::WriteSetup, u32)>,
        #[cfg(feature = "xavier-storage-write")]
        pub write_samples: [Option<emmc::WriteSample>; 4],
    }

    impl<'a> Mmc<'a> {
        pub fn new(bus: &'a mut Bus) -> Self {
            Self {
                bus,
                last_command: None,
                #[cfg(feature = "xavier-storage-write")]
                write_setup: None,
                #[cfg(feature = "xavier-storage-write")]
                write_samples: [None; 4],
            }
        }
    }

    impl emmc::Io for Mmc<'_> {
        fn read8(&mut self, o: usize) -> u8 {
            // SAFETY: the driver uses byte access only for byte registers.
            unsafe { read_volatile((self.bus.map)(emmc::BASE + o) as *const u8) }
        }
        fn read16(&mut self, o: usize) -> u16 {
            // SAFETY: naturally aligned SDHCI halfword.
            unsafe { read_volatile((self.bus.map)(emmc::BASE + o) as *const u16) }
        }
        fn read32(&mut self, o: usize) -> u32 {
            self.bus.read(emmc::BASE + o)
        }
        fn write8(&mut self, o: usize, val: u8) {
            // SAFETY: naturally aligned byte inside the host.
            unsafe {
                write_volatile((self.bus.map)(emmc::BASE + o) as *mut u8, val);
            }
        }
        fn write16(&mut self, o: usize, val: u16) {
            // SAFETY: naturally aligned SDHCI halfword.
            unsafe {
                write_volatile((self.bus.map)(emmc::BASE + o) as *mut u16, val);
            }
        }
        fn write32(&mut self, o: usize, val: u32) {
            self.bus.write(emmc::BASE + o, val);
        }
        fn delay_us(&mut self, us: u32) {
            self.bus.delay_us(us);
        }
        fn trace(&mut self, event: emmc::Event) {
            if let emmc::Event::Command(cmd) = event {
                self.last_command = Some(cmd);
            }
            #[cfg(feature = "xavier-storage-write")]
            if let emmc::Event::WritePrepared(setup, status) = event {
                self.write_setup = Some((setup, status));
            }
            #[cfg(feature = "xavier-storage-write")]
            if let emmc::Event::WriteSample(sample) = event {
                self.write_samples[sample.point as usize] = Some(sample);
            }
        }
    }

    pub const DMA_BYTES: usize = nvme::DMA_PAGES * nvme::PAGE_SIZE;

    pub struct Drive {
        bus: Bus,
        dma: usize,
        size: usize,
    }

    impl Drive {
        /// # Safety
        /// The complete DMA window must be coherent, disjoint, pinned, aligned
        /// and visible to C0 at its physical address until shutdown or reset.
        pub unsafe fn new(bus: &Bus, ep: &pcie::Endpoint, dma: usize) -> Self {
            Self {
                bus: Bus {
                    hz: bus.hz,
                    map: bus.map,
                },
                dma,
                size: ep.bytes,
            }
        }
        fn word(&self, page: usize, index: usize) -> usize {
            assert!(page < nvme::DMA_PAGES && index < nvme::PAGE_SIZE / 4);
            self.dma + page * nvme::PAGE_SIZE + index * 4
        }
    }

    impl nvme::Host for Drive {
        fn read32(&mut self, o: usize) -> u32 {
            assert!(o < self.size && o & 3 == 0);
            self.bus.read(storage_map::MEM + o)
        }
        fn write32(&mut self, o: usize, val: u32) {
            assert!(o < self.size && o & 3 == 0);
            self.bus.write(storage_map::MEM + o, val);
        }
        fn dma_address(&self, page: usize) -> u64 {
            self.word(page, 0) as u64
        }
        fn dma_read32(&mut self, page: usize, index: usize) -> u32 {
            // SAFETY: coherent aligned word in the exclusive DMA window.
            unsafe { read_volatile(self.word(page, index) as *const u32) }
        }
        fn dma_write32(&mut self, page: usize, index: usize, val: u32) {
            // SAFETY: same as dma_read32. No references alias these pages.
            unsafe {
                write_volatile(self.word(page, index) as *mut u32, val);
            }
        }
        fn barrier(&mut self) {
            self.bus.barrier();
        }
        fn delay_us(&mut self, us: u32) {
            self.bus.delay_us(us);
        }
        fn mmio_bytes(&self) -> usize {
            self.size
        }
    }

    const _: () = assert!(emmc::BASE == storage_map::MMC);
}
