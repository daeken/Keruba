//! Xen HVM start_info v1 as emitted by the QEMU PVH option ROM for q35.
//! Decode little-endian fields by value. Firmware buffers may be unaligned.
//! Only the immutable initrd survives the switch out of the bootstrap root.
use crate::layout::{MAX_ARCHIVE, PAGE};
use core::ops::Range;

#[path = "pvh_ram.rs"]
mod ram;
#[cfg(any(test, keruba_runtime))]
pub use ram::admit_runtime;
pub use ram::{MemoryMap, memory_map};

// Firmware inputs must remain inside the temporary boot map, including in
// the larger disk-root profile. RAM descriptors can name physical pages above it.
pub const RAM_END: usize = 512 << 20;
// End of uninterrupted RAM required above the 1 MiB bootstrap. The
// Server profile leaves the last 2 MiB to q35 firmware and ACPI tables.
#[cfg(not(all(keruba_x86, feature = "bootstrap")))]
const BANK_END: usize = if cfg!(feature = "server-root") {
    510 << 20
} else if cfg!(feature = "large-root") {
    240 << 20
} else {
    128 << 20
};
#[cfg(all(keruba_x86, feature = "bootstrap"))]
const EXTRA_RAM: Range<usize> = {
    let [_, high] = crate::layout::BOOTSTRAP_POOLS;
    high
};
#[cfg(all(keruba_x86, feature = "bootstrap"))]
const BANK_END: usize = crate::layout::BOOTSTRAP_POOLS[0].end;
const MAX_CMDLINE: usize = 4096;
const MAGIC: u32 = 0x336e_c578;

#[derive(Debug, Eq, PartialEq)]
pub struct Plan {
    pub cmdline: crate::vfs::info::CommandLine,
    pub archive: Range<usize>,
    pub root: Option<bool>,
    pub audit: bool,
}
type Result<T> = core::result::Result<T, &'static str>;

/// The caller supplies the physical-byte reader for the temporary RAM map.
pub fn admit(base: usize, byte: impl Fn(usize) -> u8) -> Result<Plan> {
    admit_with_mmio(base, byte, None)
}

/// Retain the firmware RAM inventory alongside the admitted boot inputs.
#[cfg(any(test, keruba_pvh_ram))]
pub fn admit_with_ram(
    base: usize,
    byte: impl Fn(usize) -> u8,
    high_mmio: Option<Range<usize>>,
    inherited: &[Range<usize>],
) -> Result<(Plan, MemoryMap)> {
    let plan = admit_with_mmio(base, &byte, high_mmio)?;
    let ram = memory_map(base, byte, inherited)?;
    Ok((plan, ram))
}

#[cfg_attr(not(all(keruba_x86, feature = "bootstrap")), allow(dead_code))]
pub fn admit_with_mmio(
    base: usize,
    byte: impl Fn(usize) -> u8,
    high_mmio: Option<Range<usize>>,
) -> Result<Plan> {
    let field = |p: usize, n: usize| -> Result<usize> {
        if p == 0 || p > RAM_END - n {
            return Err("PVH pointer");
        }
        let mut b = [0u8; 8];
        for (j, dst) in b[..n].iter_mut().enumerate() {
            *dst = byte(p + j);
        }
        Ok(usize::from_le_bytes(b))
    };
    if field(base, 4)? != MAGIC as usize || field(base + 4, 4)? != 1 {
        return Err("PVH header");
    }
    let cmd = field(base + 24, 8)?;
    let mut args = [0; MAX_CMDLINE];
    let mut len = 0;
    loop {
        let c = field(cmd + len, 1)? as u8;
        if c == 0 {
            break;
        }
        if len == args.len() {
            return Err("command line length");
        }
        args[len] = c;
        len += 1;
    }
    let bootargs = &args[..len];
    let has = |key: &[u8]| {
        bootargs
            .split(u8::is_ascii_whitespace)
            .any(|arg| arg == key)
    };
    let audit = has(b"keruba.audit=memory");
    let (archive, root) = match field(base + 12, 4)? {
        1 if !cfg!(feature = "server-root") && has(b"rdinit=/init") => {
            let module = field(base + 16, 8)?;
            let start = field(module, 8)?;
            let len = field(module + 8, 8)?;
            if !(1..=MAX_ARCHIVE).contains(&len)
                || start < BANK_END
                || start > RAM_END - len
                || !start.is_multiple_of(PAGE)
            {
                return Err("initrd placement");
            }
            (start..start + len, None)
        }
        #[cfg(feature = "disk")]
        0 => {
            let root = crate::fdt::Boot {
                initrd_start: 0,
                initrd_end: 0,
                ram_start: 0,
                ram_size: RAM_END,
                bootargs,
            }
            .disk_root()
            .ok_or("disk root")?;
            (0..0, Some(root))
        }
        _ => return Err("initrd or rdinit"),
    };
    let mmap = field(base + 40, 8)?;
    let count = field(base + 48, 4)?;
    if !(1..=128).contains(&count) || mmap == 0 || mmap > RAM_END - 24 * count {
        return Err("PVH RAM map");
    }
    let mut low = false;
    let mut high = false;
    #[cfg(all(keruba_x86, feature = "bootstrap"))]
    let mut extra = false;
    let end = archive.end.max(BANK_END);
    for i in 0..count {
        let p = mmap + i * 24;
        let first = field(p, 8)?;
        let last = first.checked_add(field(p + 8, 8)?).ok_or("RAM extent")?;
        let available = field(p + 16, 4)? == 1;
        if available
            && high_mmio
                .as_ref()
                .is_some_and(|map| first < map.end && last > map.start)
        {
            return Err("PCI MMIO overlaps RAM");
        }
        #[cfg(all(keruba_x86, feature = "bootstrap"))]
        if available {
            extra |= first <= EXTRA_RAM.start && last >= EXTRA_RAM.end;
        } else if first < EXTRA_RAM.end && last > EXTRA_RAM.start {
            return Err("reserved bootstrap RAM");
        }
        if available {
            low |= first <= 0x8000 && last >= 0x9000;
            high |= first <= 0x10_0000 && last >= end;
        } else if (first < 0x9000 && last > 0x8000) || (first < end && last > 0x10_0000) {
            return Err("reserved boot RAM");
        }
    }
    if !low || !high {
        return Err("missing boot RAM");
    }
    #[cfg(all(keruba_x86, feature = "bootstrap"))]
    if !extra {
        return Err("missing bootstrap RAM");
    }
    Ok(Plan {
        cmdline: crate::vfs::info::CommandLine::new(bootargs),
        archive,
        root,
        audit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const CMD: &[u8] = b"rdinit=/init keruba.audit=memory";
    fn boot(args: &[u8]) -> [u8; 512] {
        let mut b = [0; 512];
        for (p, n) in [
            (8, MAGIC as u64 | (1 << 32)),
            (20, 1),
            (24, 80),
            (32, 128),
            (48, 256),
            (56, 2),
            (80, 0x1ff0_0000),
            (88, 0x100000),
            (264, 0x9fc00),
            (272, 1),
            (280, 0x10_0000),
            (288, 0x1ff0_0000),
            (296, 1),
        ] {
            b[p..p + 8].copy_from_slice(&n.to_le_bytes());
        }
        #[cfg(all(keruba_x86, feature = "bootstrap"))]
        {
            b[56] = 3;
            b[288..296].copy_from_slice(&(BANK_END - 0x10_0000).to_le_bytes());
            b[304..312].copy_from_slice(&EXTRA_RAM.start.to_le_bytes());
            b[312..320].copy_from_slice(&EXTRA_RAM.len().to_le_bytes());
            b[320] = 1;
        }
        b[128..128 + args.len()].copy_from_slice(args);
        b
    }
    #[cfg(not(feature = "server-root"))]
    #[test]
    fn checks_exact_ram_and_single_module() {
        let b = boot(CMD);
        assert_eq!(
            admit(8, |i| b[i]),
            Ok(Plan {
                cmdline: crate::vfs::info::CommandLine::new(CMD),
                archive: 0x1ff0_0000..RAM_END,
                root: None,
                audit: true
            })
        );
        for (p, v) in [
            (8, 0),
            (12, 2),
            (20, 2),
            (56, 0),
            (80, 1),
            (83, 1),
            (88, 1),
            (272, 2),
            (290, 0),
            (296, 2),
        ] {
            let mut bad = b;
            bad[p] = v;
            assert!(admit(8, |i| bad[i]).is_err(), "offset {p}");
        }
        assert!(admit(usize::MAX, |_| unreachable!()).is_err());
    }
    #[cfg(not(feature = "server-root"))]
    #[test]
    fn boot_admission_retains_actual_pvh_bounds_after_reservations() {
        const INITRD: usize = 0x1ff0_0000;
        const HIGH: usize = 0x1_0000_0000;
        let mut b = boot(CMD);
        for (p, n) in [
            (88, (2 * PAGE + 7) as u64),
            (304, HIGH as u64),
            (312, (8 * PAGE) as u64),
            (320, 1),
        ] {
            b[p..p + 8].copy_from_slice(&n.to_le_bytes());
        }
        b[56] = 3;
        let kernel = 0x10_0000..0x360_0000;
        let shared = 0x3e0_0000..0x400_0000;
        let (plan, ram) =
            admit_with_ram(8, |i| b[i], None, &[kernel.clone(), shared.clone()]).unwrap();

        assert_eq!(Ok(&plan), admit(8, |i| b[i]).as_ref());
        assert_eq!(plan.archive, INITRD..INITRD + 2 * PAGE + 7);
        assert_eq!(
            ram.ranges(),
            &[
                kernel.end..shared.start,
                shared.end..INITRD,
                INITRD + 3 * PAGE..RAM_END,
                HIGH..HIGH + 8 * PAGE,
            ],
        );
        assert_eq!(
            format!("Keruba PVH RAM {ram}"),
            "Keruba PVH RAM total_bytes=536506368 usable_bytes=478171136 reserved_bytes=58335232 banks=4",
        );

        b[304..312].copy_from_slice(&(1u64 << 40).to_le_bytes());
        assert!(admit(8, |i| b[i]).is_ok());
        assert_eq!(
            admit_with_ram(8, |i| b[i], None, &[]),
            Err("PVH RAM extent"),
        );
        b[56] = 0;
        assert!(admit_with_ram(8, |i| b[i], None, &[]).is_err());
    }

    #[cfg(all(feature = "large-root", not(feature = "server-root")))]
    #[test]
    fn large_root_archive_starts_above_private_and_cache_frames() {
        let mut b = boot(CMD);
        for (start, accepted) in [(BANK_END - PAGE, false), (BANK_END, true)] {
            b[80..88].copy_from_slice(&start.to_le_bytes());
            assert_eq!(admit(8, |i| b[i]).is_ok(), accepted);
        }
    }
    #[cfg(feature = "server-root")]
    #[test]
    fn server_reserves_firmware_space_and_requires_disk_root() {
        let module = boot(CMD);
        assert!(admit(8, |i| module[i]).is_err());
        let mut b = boot(b"root=/dev/vda rootfstype=ext4 init=/sbin/init rw");
        b[20] = 0;
        for (end, accepted) in [(BANK_END - PAGE, false), (BANK_END, true)] {
            b[288..296].copy_from_slice(&(end - 0x10_0000).to_le_bytes());
            assert_eq!(admit(8, |i| b[i]).is_ok(), accepted);
        }
    }
    #[cfg(all(keruba_x86, feature = "bootstrap"))]
    #[test]
    fn bootstrap_requires_ram_above_four_gibibytes() {
        let mut b = boot(b"root=/dev/vda rootfstype=ext4 init=/sbin/init rw");
        b[20] = 0;
        for (len, accepted) in [(EXTRA_RAM.len() - PAGE, false), (EXTRA_RAM.len(), true)] {
            b[312..320].copy_from_slice(&len.to_le_bytes());
            assert_eq!(admit(8, |i| b[i]).is_ok(), accepted);
        }
        assert_eq!(
            admit_with_mmio(8, |i| b[i], Some(EXTRA_RAM.end - PAGE..EXTRA_RAM.end)),
            Err("PCI MMIO overlaps RAM")
        );
        assert!(admit_with_mmio(8, |i| b[i], Some(EXTRA_RAM.end..EXTRA_RAM.end + PAGE)).is_ok());
        b[56] = 4;
        b[328..336].copy_from_slice(&(EXTRA_RAM.end - PAGE).to_le_bytes());
        b[336..344].copy_from_slice(&PAGE.to_le_bytes());
        b[344] = 2;
        assert_eq!(admit(8, |i| b[i]), Err("reserved bootstrap RAM"));
    }
    #[cfg(feature = "disk")]
    #[test]
    fn no_module_requires_explicit_disk_root() {
        let mut b = boot(b"root=/dev/vda rootfstype=ext4 init=/sbin/init rw");
        b[20] = 0;
        assert_eq!(admit(8, |i| b[i]).unwrap().root, Some(false));
        b[128] = 0;
        assert!(admit(8, |i| b[i]).is_err());
    }
}
