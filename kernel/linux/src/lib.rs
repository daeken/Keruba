//! Safe, host-testable parts of the AArch64 external-initramfs image.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Linux includes the terminating NUL in the task name limit.
pub const TASK_COMM_LEN: usize = 16;

pub mod elf;
#[cfg(feature = "disk")]
pub mod ext4;
pub mod fd;
pub mod fdt;
pub mod layout;
pub mod newc;
pub mod pty;
pub mod signal;
pub mod tty;
pub mod vfs;
