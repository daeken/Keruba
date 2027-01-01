//! Exclusive, synchronous access to the physical Xavier disks.
use keruba_linux::vfs::Result;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Disk {
    #[cfg_attr(feature = "xavier-root", allow(dead_code))]
    Mmc,
    Nvme,
}

/// Zero sectors means the device is absent. All transfers are 1..8
/// logical sectors, with a caller-owned buffer and no partial DMA.
pub trait Media {
    fn sectors(&self, disk: Disk) -> u64;
    fn read(&mut self, disk: Disk, lba: u64, out: &mut [u8]) -> Result<()>;
    fn stop(&mut self) -> Result<()>;
}
