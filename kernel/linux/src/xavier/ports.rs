//! Trusted Tegra storage boundary. Only CPU 0 owns these mappings and
//! accesses the fixed, privileged DMA area. No user pointers reach MMIO.
use super::{Uart, counter_hz};
use crate::transport::{Disk, Media};
use bpmp::Io;
use host::{Bus, Drive, Mmc};
use keruba_linux::{
    vfs::Result,
    xavier::{storage_map, storage_window as window},
};

#[path = "../../../xavier/bpmp.rs"]
pub(super) mod bpmp;
#[path = "../../../xavier/emmc.rs"]
mod emmc;
#[path = "../../../xavier/host.rs"]
pub(super) mod host;
#[path = "../../../xavier/nvme.rs"]
mod nvme;
#[path = "../../../xavier/pcie.rs"]
mod pcie;

const EIO: i32 = 5;
const ENXIO: i32 = 6;
#[repr(align(4096))]
struct Dma([u8; host::DMA_BYTES]);
// Linker-owned BSS belongs to the kernel image, outside all frame pools.
// These bytes remain pinned until PSCI reset even if a device fails.
static mut DMA: Dma = Dma([0; host::DMA_BYTES]);

pub struct Ports {
    bus: Bus,
    card: Option<emmc::Card>,
    ssd: Option<(pcie::Endpoint, nvme::Controller<Drive>, nvme::Namespace)>,
    attempted: bool,
}

fn translate(pa: usize) -> usize {
    window::alias(pa).expect("unmapped storage register")
}

impl Ports {
    /// # Safety
    /// Called once during CPU 0 boot on a verified board. The DT, device
    /// mappings and exclusive DMA storage must remain valid until reset.
    pub(super) unsafe fn claim() -> Self {
        Self {
            // SAFETY: part of the same one-time platform claim.
            bus: unsafe { Bus::new(counter_hz(), translate) },
            card: None,
            ssd: None,
            attempted: false,
        }
    }

    pub fn open(&mut self, uart: &Uart) {
        assert!(!self.attempted);
        self.attempted = true;
        if self.bus.read(0x03c0_0380) & 0xffff != 0x8228 {
            uart.write_line("Keruba storage skipped unexpected HSP layout");
            return;
        }
        let mut fw = match bpmp::Channel::open(&mut self.bus) {
            Ok(fw) => fw,
            Err(e) => {
                uart.write_args(format_args!("Keruba BPMP {e:?}\n"));
                return;
            }
        };
        let rate = fw.clock_enabled(&mut self.bus, 123).and_then(|on| {
            if on {
                fw.rate(&mut self.bus, 123)
            } else {
                Ok(0)
            }
        });
        match rate {
            Ok(rate) if (1..=u32::MAX as u64).contains(&rate) => {
                let mut host = Mmc {
                    bus: &mut self.bus,
                    last_command: None,
                };
                let mut result = emmc::Card::from_firmware(&mut host, rate as u32);
                if matches!(
                    result,
                    Err(emmc::Error::Interrupt(_) | emmc::Error::Timeout(emmc::Wait::Command))
                ) {
                    result = emmc::Card::initialize(&mut host, rate as u32);
                }
                match result {
                    Ok(card) => {
                        uart.write_args(format_args!(
                            "Keruba eMMC USER clock={} Hz\n",
                            card.clock_hz()
                        ));
                        self.card = Some(card);
                    }
                    Err(e) => uart.write_args(format_args!(
                        "Keruba SDMMC4 {:?} {e:?}\n",
                        host.last_command
                    )),
                }
            }
            _ => uart.write_args(format_args!("Keruba SDMMC4 rate {rate:?}\n")),
        }
        let ep = match pcie::open(&mut self.bus, &mut fw, |label, v| {
            if label == b"PCIe link status" {
                uart.write_args(format_args!(
                    "Keruba PCIe C0 Gen{} x{}\n",
                    v & 15,
                    (v >> 4) & 63
                ));
            }
        }) {
            Ok(ep) => ep,
            Err(e) => {
                uart.write_args(format_args!("Keruba PCIe C0 {e:?}\n"));
                return;
            }
        };
        if ep.bytes > window::BAR_BYTES {
            uart.write_line("Keruba NVMe BAR exceeds the mapped window");
            return;
        }
        // SAFETY: address only, no reference. The image is identity-mapped
        // and DMA-coherent on this board, as required by storage_map.
        let dma = unsafe { (&raw mut DMA.0).addr() };
        assert!(dma.is_multiple_of(nvme::PAGE_SIZE));
        if let Err(e) = ep.master(&mut self.bus, true) {
            uart.write_args(format_args!("Keruba NVMe PCI command {e:?}\n"));
            return;
        }
        // SAFETY: C0 is the sole owner of the five dedicated BSS pages.
        let host = unsafe { Drive::new(&self.bus, &ep, dma) };
        let mut driver = nvme::Controller::new(host);
        match driver.initialize() {
            Ok(ns) => {
                uart.write_args(format_args!(
                    "Keruba NVMe {:04x}:{:04x} namespace={}\n",
                    ep.id as u16,
                    ep.id >> 16,
                    ns.id
                ));
                self.ssd = Some((ep, driver, ns));
            }
            Err(e) => {
                let _ = driver.disable();
                let _ = ep.master(&mut self.bus, false);
                uart.write_args(format_args!("Keruba NVMe {e:?}\n"));
            }
        }
    }
}

impl Media for Ports {
    fn sectors(&self, disk: Disk) -> u64 {
        match disk {
            Disk::Mmc => self.card.as_ref().map_or(0, |c| c.sectors().into()),
            Disk::Nvme => self.ssd.as_ref().map_or(0, |(_, _, ns)| ns.blocks),
        }
    }
    fn read(&mut self, disk: Disk, lba: u64, out: &mut [u8]) -> Result<()> {
        let n = out.len();
        if !(512..=4096).contains(&n)
            || n % 512 != 0
            || lba
                .checked_add((n / 512) as u64)
                .is_none_or(|end| end > self.sectors(disk))
        {
            return Err(EIO);
        }
        match disk {
            Disk::Mmc => {
                let mut host = Mmc {
                    bus: &mut self.bus,
                    last_command: None,
                };
                let card = self.card.as_ref().ok_or(ENXIO)?;
                for (i, sector) in out.chunks_exact_mut(512).enumerate() {
                    card.read_sector(&mut host, lba + i as u64, sector.try_into().unwrap())
                        .map_err(|_| EIO)?;
                }
                Ok(())
            }
            Disk::Nvme => {
                let (_, drive, _) = self.ssd.as_mut().ok_or(ENXIO)?;
                if n == 512 {
                    drive.read_sector(lba, out.try_into().unwrap())
                } else {
                    drive.read_sectors(lba, out)
                }
                .map_err(|_| EIO)
            }
        }
    }

    fn stop(&mut self) -> Result<()> {
        self.card = None;
        if let Some((ep, mut drive, _)) = self.ssd.take() {
            let result = drive.shutdown();
            if result.is_err() {
                let _ = drive.disable();
            }
            ep.master(&mut self.bus, false).map_err(|_| EIO)?;
            result.map_err(|_| EIO)?;
        }
        Ok(())
    }
}

#[cfg(feature = "xavier-root")]
impl crate::xavier_root::Controller for Ports {
    fn write_nvme(&mut self, lba: u64, page: &keruba_linux::ext4::Block) -> Result<()> {
        let (_, drive, _) = self.ssd.as_mut().ok_or(ENXIO)?;
        drive.write_sectors(lba, page).map_err(|_| EIO)
    }
    fn flush_nvme(&mut self) -> Result<()> {
        let (_, drive, _) = self.ssd.as_mut().ok_or(ENXIO)?;
        drive.flush().map_err(|_| EIO)
    }
    fn report(&self, reads: u64, writes: u64, flushes: u64, result: Result<()>) {
        super::runtime::driver_log(format_args!(
            "Keruba NVMe root reads={reads} writes={writes} flushes={flushes} stop={result:?}\n"
        ));
    }
}
