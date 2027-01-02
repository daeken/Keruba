//! Safe, host-testable parts of the Linux images.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Linux includes the terminating NUL in the task name limit.
pub const TASK_COMM_LEN: usize = 16;

#[cfg(feature = "xavier-kms")]
pub mod drm;
pub mod elf;
#[cfg(feature = "disk")]
pub mod ext4;
pub mod fd;
pub mod fdt;
#[cfg(feature = "xavier-kms")]
pub mod input;
pub mod layout;
pub mod newc;
#[cfg(any(test, keruba_gv11b_gr))]
pub mod nouveau;
#[cfg(any(test, keruba_gv11b_gr))]
pub mod nvgpu;
pub mod pty;
#[cfg(any(test, keruba_x86))]
pub mod pvh;
pub mod signal;
pub mod tty;
pub mod vfs;
#[cfg(keruba_xavier)]
pub mod xavier;
#[cfg(all(keruba_dynamic_ram, not(keruba_xavier)))]
pub mod xavier {
    mod frames;
    mod ram;
    pub use frames::FrameMap;
    pub use ram::MemoryMap;
}
