//! Safe, host-testable parts of the AArch64 external-initramfs image.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod elf;
pub mod fd;
pub mod fdt;
pub mod layout;
pub mod newc;
pub mod pty;
pub mod signal;
pub mod tty;
pub mod vfs;
