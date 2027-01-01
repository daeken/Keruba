//! 512 MiB bank geometry. On Arm these are physical addresses. On q35
//! they name the same regions above the 1 GiB supervisor offset. The
//! platform translates them and checks the firmware map before use.
//! Only the single bootstrap entry may consume a plan to mint a RAM bank.

use crate::fdt::Boot;
use core::ops::Range;

#[cfg(not(feature = "large-root"))]
#[path = "anonymous_geometry.rs"]
mod anonymous;
#[path = "geometry.rs"]
mod geometry;
#[cfg(feature = "large-root")]
#[path = "shared_cache_geometry.rs"]
mod shared_cache;

pub use geometry::{Error, MAX_ARCHIVE, MAX_DTB, PAGE};

pub const RAM: Range<usize> = geometry::RAM_START..geometry::RAM_END;
#[cfg(feature = "large-root")]
pub const IMAGE: Range<usize> = geometry::IMAGE_START..geometry::IMAGE_END;
#[cfg(not(feature = "large-root"))]
pub const IMAGE: Range<usize> = geometry::IMAGE_START..anonymous::START;
pub const POOL: Range<usize> = geometry::POOL_START..geometry::POOL_END;
pub const INPUTS: Range<usize> = geometry::INPUTS_START..geometry::INPUTS_END;
#[cfg(feature = "large-root")]
pub const POOL_EXTRA: Range<usize> = 0x4a00_0000..0x4e00_0000;
// Small kernels have no high file cache. Withhold the final block of
// the kernel reservation without moving the private bank or the inputs.
#[cfg(not(feature = "large-root"))]
pub const SHARED: Range<usize> = anonymous::START..anonymous::END;
#[cfg(not(feature = "large-root"))]
const _: () = {
    assert!(IMAGE.end == SHARED.start && SHARED.end == POOL.start);
    assert!(SHARED.start == geometry::LOW_SHARED_START);
    assert!(SHARED.start.is_multiple_of(2 * 1024 * 1024));
    assert!(SHARED.end - SHARED.start == 2 * 1024 * 1024);
    assert!(PAGE == anonymous::PAGE);
};
#[cfg(not(feature = "large-root"))]
pub fn shared_cache_address(index: usize) -> Option<usize> {
    anonymous::address(index)
}

/// File cache frames are distinct from private leases and the linked image.
#[cfg(feature = "large-root")]
pub const SHARED: Range<usize> = POOL_EXTRA.end..0x4f00_0000;
#[cfg(feature = "large-root")]
const _: () = assert!(SHARED.start < SHARED.end && SHARED.end <= RAM.end);
/// Server can lend this region to the file cache after checking the loader inputs.
#[cfg(feature = "large-root")]
pub const SHARED_EXTRA: Range<usize> = if cfg!(feature = "server-root") {
    0x4820_0000..0x4a00_0000
} else {
    POOL_EXTRA.start..POOL_EXTRA.start
};
#[cfg(feature = "large-root")]
const _: () = {
    assert!(INPUTS.start + MAX_DTB <= SHARED_EXTRA.start);
    assert!(SHARED_EXTRA.start <= SHARED_EXTRA.end);
    assert!(SHARED_EXTRA.end <= POOL_EXTRA.start && POOL_EXTRA.end <= SHARED.start);
    assert!(SHARED_EXTRA.start.is_multiple_of(PAGE) && SHARED_EXTRA.end.is_multiple_of(PAGE));
    assert!(PAGE == shared_cache::PAGE);
    assert!(SHARED.start == shared_cache::BASE_START && SHARED.end == shared_cache::BASE_END);
    assert!(SHARED_EXTRA.end == shared_cache::EXTRA_END);
    if cfg!(feature = "server-root") {
        assert!(SHARED_EXTRA.start == shared_cache::EXTRA_START);
    } else {
        assert!(SHARED_EXTRA.start == SHARED_EXTRA.end);
    }
};

/// Physical page for a cache index. The caller must enable the optional bank
/// before using indices beyond the ordinary cache.
#[cfg(feature = "large-root")]
pub fn shared_cache_address(index: usize) -> Option<usize> {
    shared_cache::address(index, cfg!(feature = "server-root"))
}

/// Optional supervisor-only VFS tables and staging arena. Contiguous with
/// the shared pool so both loader inputs can be checked against one span.
#[cfg(feature = "large-root")]
pub const WORKSPACE: Range<usize> = if cfg!(feature = "server-root") {
    SHARED.end..0x55c0_0000
} else {
    SHARED.end..SHARED.end
};
#[cfg(feature = "large-root")]
const _: () = assert!(WORKSPACE.start <= WORKSPACE.end && WORKSPACE.end <= RAM.end);
/// Two more private 64 MiB banks above the CPU 0 workspace on Server.
/// They are never identity mapped in a supervisor page table.
#[cfg(feature = "large-root")]
pub const SERVER_POOL: Range<usize> = if cfg!(feature = "server-root") {
    WORKSPACE.end..WORKSPACE.end + 128 * 1024 * 1024
} else {
    WORKSPACE.end..WORKSPACE.end
};
#[cfg(feature = "large-root")]
const _: () = assert!(SERVER_POOL.end <= RAM.end);
/// Put the Server writeback staging area above the private banks. The
/// file arena can then hold shared-library contents across process starts
/// without moving the private banks or changing loader archive limits.
#[cfg(feature = "large-root")]
pub const WRITEBACK: Range<usize> = if cfg!(feature = "server-root") {
    SERVER_POOL.end..SERVER_POOL.end + 20 * 1024 * 1024
} else {
    SERVER_POOL.end..SERVER_POOL.end
};
#[cfg(feature = "large-root")]
const _: () = assert!(WRITEBACK.end <= RAM.end);
/// Immutable file-text snapshots. Keep the last page outside the store
/// so the tagged 13-bit index can also represent an empty entry.
#[cfg(feature = "large-root")]
pub const TEXT: Range<usize> = if cfg!(feature = "server-root") {
    WRITEBACK.end..RAM.end - PAGE
} else {
    WRITEBACK.end..WRITEBACK.end
};
#[cfg(feature = "large-root")]
const _: () = assert!(TEXT.start <= TEXT.end && TEXT.end <= RAM.end);

/// Virtual extent reserved for linked bootstrap page tables and accounting.
#[cfg(feature = "bootstrap")]
pub const BOOTSTRAP_STATE: Range<usize> = 0x6400_0000..0x8000_0000;
/// Supervisor work area borrowed by the CPU 0 VM service during remap.
#[cfg(feature = "bootstrap")]
pub const REMAP_SCRATCH: Range<usize> = 0x8000_0000..0x9000_0000;
/// Supervisor alias for the high prefetchable BARs assigned by SeaBIOS.
#[cfg(all(keruba_x86, feature = "bootstrap"))]
pub const BOOTSTRAP_PCI: Range<usize> = 0x2_0000_0000..0x2_0020_0000;
// CPU 0's supervisor-only directory, immediately before the heap.
#[cfg(all(keruba_runtime, keruba_high_pci))]
pub const RUNTIME_PCI: Range<usize> = (767 << 30)..(767 << 30) + (2 << 20);
/// Physical banks. q35 splits 3 GiB into 2 GiB low RAM and 1 GiB above 4 GiB.
/// Keep 64 MiB at the end of low RAM outside the required firmware span.
#[cfg(all(keruba_x86, feature = "bootstrap"))]
pub const BOOTSTRAP_POOLS: [Range<usize>; 2] =
    [0x5000_0000..0x7c00_0000, 0x1_0000_0000..0x1_4000_0000];
#[cfg(all(keruba_x86, feature = "bootstrap"))]
pub const BOOTSTRAP_POOL_BYTES: usize = BOOTSTRAP_POOLS[0].end - BOOTSTRAP_POOLS[0].start
    + BOOTSTRAP_POOLS[1].end
    - BOOTSTRAP_POOLS[1].start;

/// The developer Arm guest has one 3 GiB bank starting at `RAM.start`.
/// Its 27 additional frame banks begin after the CPU 0 writeback arena.
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
pub const ARM_BOOTSTRAP_POOL: Range<usize> = 0x9000_0000..0xfc00_0000;
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
pub const ARM_BOOTSTRAP_RAM_END: usize = 0x1_0000_0000;
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
pub const BOOTSTRAP_POOL_BYTES: usize = ARM_BOOTSTRAP_POOL.end - ARM_BOOTSTRAP_POOL.start;
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
const _: () = {
    assert!(RAM.end < BOOTSTRAP_STATE.start);
    assert!(BOOTSTRAP_STATE.start.is_multiple_of(2 << 20));
    assert!(BOOTSTRAP_STATE.end.is_multiple_of(1 << 30));
    assert!(BOOTSTRAP_STATE.end == REMAP_SCRATCH.start);
    assert!(REMAP_SCRATCH.end == ARM_BOOTSTRAP_POOL.start);
    assert!(ARM_BOOTSTRAP_POOL.end <= ARM_BOOTSTRAP_RAM_END);
    assert!(ARM_BOOTSTRAP_POOL.start.is_multiple_of(64 << 20));
    assert!(BOOTSTRAP_POOL_BYTES == 27 * (64 << 20));
};

// Keep the Cargo executable, linker and active build products resident
// together. Shared libraries too large for the arena stream from ext4.
pub const FILE_ARENA: usize = if cfg!(feature = "bootstrap") {
    128 * 1024 * 1024
} else if cfg!(feature = "server-root") {
    44 * 1024 * 1024
} else {
    MAX_ARCHIVE
};

#[cfg(feature = "large-root")]
const _: () = assert!(POOL.end < POOL_EXTRA.start && POOL_EXTRA.end <= RAM.end);

pub const fn user_pool_bytes() -> usize {
    #[cfg(feature = "large-root")]
    let extra = POOL_EXTRA.end - POOL_EXTRA.start + (SERVER_POOL.end - SERVER_POOL.start);
    #[cfg(not(feature = "large-root"))]
    let extra = 0;
    #[cfg(feature = "bootstrap")]
    let extra = extra + BOOTSTRAP_POOL_BYTES;
    POOL.end - POOL.start + extra
}

#[derive(Debug)]
pub struct Plan {
    pub pool: Range<usize>,
    #[cfg(feature = "large-root")]
    pub extra_pool: Range<usize>,
    #[cfg(feature = "server-root")]
    pub extra_shared: bool,
    pub archive: Range<usize>,
}

pub fn dtb_range(addr: usize, len: usize) -> Result<Range<usize>, Error> {
    let tree = geometry::dtb_range(addr, len)?;
    #[cfg(feature = "large-root")]
    if extra_overlaps(tree.start, tree.end) {
        return Err(Error::Dtb);
    }
    Ok(tree.start..tree.end)
}

#[cfg(feature = "large-root")]
fn extra_overlaps(start: usize, end: usize) -> bool {
    start < end && start < TEXT.end && POOL_EXTRA.start < end
}

#[cfg(feature = "server-root")]
fn shared_extra_available(dtb: Range<usize>, supplied_initrd: Range<usize>) -> bool {
    shared_cache::extra_available(
        dtb.start,
        dtb.end,
        supplied_initrd.start,
        supplied_initrd.end,
    )
}

/// The whole linked image, including tables, RAM filesystem arena, guard,
/// and kernel stack, is withheld. The loader prefix and every byte outside
/// the admitted user banks stay reserved after the archive has been copied.
pub fn admit(boot: &Boot<'_>, image_end: usize, dtb: usize, len: usize) -> Result<Plan, Error> {
    #[cfg(feature = "disk")]
    let disk_root = boot.disk_root().is_some();
    #[cfg(not(feature = "disk"))]
    let disk_root = false;
    let checked = geometry::admit(geometry::Candidate {
        ram_start: boot.ram_start,
        ram_size: boot.ram_size,
        image_end,
        low_shared: !cfg!(feature = "large-root"),
        dtb,
        dtb_len: len,
        archive: (!disk_root).then_some(geometry::Extent {
            start: boot.initrd_start,
            end: boot.initrd_end,
        }),
    })?;
    #[cfg(feature = "large-root")]
    {
        dtb_range(dtb, len)?;
        // Even a loader-supplied archive unused by disk-root startup must
        // never occupy storage handed to the frame allocator.
        if extra_overlaps(boot.initrd_start, boot.initrd_end) {
            return Err(Error::Initrd);
        }
    }
    Ok(Plan {
        pool: checked.pool.start..checked.pool.end,
        #[cfg(feature = "large-root")]
        extra_pool: POOL_EXTRA,
        // Use the supplied initrd extent even when the archive is unused.
        #[cfg(feature = "server-root")]
        extra_shared: shared_extra_available(dtb..dtb + len, boot.initrd_start..boot.initrd_end),
        archive: checked.archive.start..checked.archive.end,
    })
}

/// Check the narrow read-only FDT window before inspecting any loader bytes.
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
pub fn arm_bootstrap_dtb_range(addr: usize, len: usize) -> Result<Range<usize>, Error> {
    let tree = dtb_range(addr, len)?;
    if tree.end > INPUTS.start + MAX_DTB {
        return Err(Error::Dtb);
    }
    Ok(tree)
}

/// The platform FDT parser has already excluded reserve-map entries and
/// reserved-memory children. Require the complete usable 3 GiB bank and an
/// explicit disk root before admitting the separate bootstrap extents.
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
pub fn admit_arm_bootstrap(
    boot: &Boot<'_>,
    image_end: usize,
    dtb: usize,
    len: usize,
) -> Result<Plan, Error> {
    if boot.ram_start != RAM.start || boot.ram_size != ARM_BOOTSTRAP_RAM_END - RAM.start {
        return Err(Error::Ram);
    }
    if boot.disk_root().is_none() {
        return Err(Error::Initrd);
    }
    arm_bootstrap_dtb_range(dtb, len)?;
    // Reuse the checked low layout with its legacy reservation boundaries.
    let low = Boot {
        ram_size: RAM.len(),
        ..*boot
    };
    admit(&low, image_end, dtb, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(not(keruba_x86), feature = "bootstrap"))]
    #[test]
    fn arm_bootstrap_admits_only_disk_root_with_the_full_ram_and_low_fdt() {
        let mut boot = Boot {
            ram_start: RAM.start,
            ram_size: ARM_BOOTSTRAP_RAM_END - RAM.start,
            initrd_start: 0,
            initrd_end: 0,
            bootargs: b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init",
        };
        let plan = |boot: &Boot<'_>| admit_arm_bootstrap(boot, IMAGE.end, INPUTS.start, MAX_DTB);
        assert_eq!(plan(&boot).unwrap().pool, POOL);
        assert_eq!(user_pool_bytes(), 31 * (64 << 20));
        boot.ram_size -= PAGE;
        assert_eq!(plan(&boot).unwrap_err(), Error::Ram);
        boot.ram_size += PAGE;
        boot.initrd_start = INPUTS.start + MAX_DTB;
        boot.initrd_end = boot.initrd_start + PAGE;
        assert_eq!(plan(&boot).unwrap_err(), Error::Initrd);
        assert_eq!(
            arm_bootstrap_dtb_range(INPUTS.start + MAX_DTB - 40, 40)
                .unwrap()
                .end,
            INPUTS.start + MAX_DTB
        );
        assert_eq!(
            arm_bootstrap_dtb_range(INPUTS.start + MAX_DTB - 32, 40),
            Err(Error::Dtb)
        );
        assert_eq!(
            arm_bootstrap_dtb_range(ARM_BOOTSTRAP_POOL.start, 40),
            Err(Error::Dtb)
        );
    }

    #[cfg(not(feature = "large-root"))]
    #[test]
    fn low_shared_frames_fill_one_block_and_cannot_overlap_the_image_or_private_pool() {
        assert_eq!(SHARED, 0x43e0_0000..0x4400_0000);
        assert_eq!(SHARED.start, IMAGE.end);
        assert_eq!(SHARED.end, POOL.start);
        assert_eq!(user_pool_bytes(), 64 * 1024 * 1024);
        for i in 0..512 {
            assert_eq!(shared_cache_address(i), Some(IMAGE.end + i * PAGE));
        }
        for i in [512, 513, usize::MAX] {
            assert_eq!(shared_cache_address(i), None);
        }
        assert_eq!(dtb_range(SHARED.start, 40), Err(Error::Dtb));
    }

    #[cfg(feature = "large-root")]
    #[test]
    fn cache_indices_end_at_each_banks_last_page() {
        #[cfg(feature = "server-root")]
        assert_eq!(SHARED_EXTRA, 0x4820_0000..0x4a00_0000);
        #[cfg(not(feature = "server-root"))]
        assert!(SHARED_EXTRA.is_empty());
        let ordinary = SHARED.len() / PAGE;
        assert_eq!(shared_cache_address(0), Some(SHARED.start));
        assert_eq!(shared_cache_address(ordinary - 1), Some(SHARED.end - PAGE));
        if SHARED_EXTRA.is_empty() {
            assert_eq!(shared_cache_address(ordinary), None);
        } else {
            let end = ordinary + SHARED_EXTRA.len() / PAGE;
            assert_eq!(shared_cache_address(ordinary), Some(SHARED_EXTRA.start));
            assert_eq!(shared_cache_address(end - 1), Some(SHARED_EXTRA.end - PAGE));
            assert_eq!(shared_cache_address(end), None);
        }
        assert_eq!(shared_cache_address(usize::MAX), None);
    }

    #[cfg(feature = "server-root")]
    #[test]
    fn overlapping_loader_inputs_disable_the_optional_cache_without_rejecting_boot() {
        let mut boot = Boot {
            ram_start: RAM.start,
            ram_size: RAM.len(),
            initrd_start: 0,
            initrd_end: 0,
            bootargs: b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init",
        };
        let plan = |boot: &Boot<'_>, dtb, len| admit(boot, IMAGE.end, dtb, len).unwrap();
        assert!(plan(&boot, INPUTS.start, MAX_DTB).extra_shared);
        assert!(!plan(&boot, SHARED_EXTRA.start - 8, 40).extra_shared);
        assert!(!plan(&boot, SHARED_EXTRA.end - 40, 40).extra_shared);

        boot.bootargs = b"rdinit=/init";
        boot.initrd_start = SHARED_EXTRA.start - PAGE;
        boot.initrd_end = SHARED_EXTRA.start;
        assert!(plan(&boot, INPUTS.start, 40).extra_shared);
        boot.initrd_end += 1;
        let overlapping = plan(&boot, INPUTS.start, 40);
        assert!(!overlapping.extra_shared);
        assert_eq!(overlapping.archive, boot.initrd_start..boot.initrd_end);

        boot.initrd_start = SHARED_EXTRA.end - PAGE;
        boot.initrd_end = SHARED_EXTRA.end;
        assert!(!plan(&boot, INPUTS.start, 40).extra_shared);
        let dtb = INPUTS.start..INPUTS.start + 40;
        // The eligibility test sees the raw reservation, independently of
        // whether boot selection passes that initrd to the personality.
        assert!(!shared_extra_available(
            dtb.clone(),
            boot.initrd_start..boot.initrd_end
        ));
        assert!(shared_extra_available(
            dtb,
            SHARED_EXTRA.end..SHARED_EXTRA.end + PAGE
        ));
    }

    #[cfg(feature = "large-root")]
    #[test]
    fn boot_inputs_cannot_cover_the_supplemental_bank() {
        let mut boot = Boot {
            ram_start: RAM.start,
            ram_size: RAM.len(),
            initrd_start: 0,
            initrd_end: 0,
            bootargs: b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init",
        };
        let plan = admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap();
        assert_eq!(plan.pool, POOL);
        assert_eq!(plan.extra_pool, POOL_EXTRA);
        let extra = POOL_EXTRA.len() + SERVER_POOL.len();
        #[cfg(feature = "bootstrap")]
        let extra = extra + BOOTSTRAP_POOL_BYTES;
        assert_eq!(user_pool_bytes(), POOL.len() + extra);
        assert_eq!(dtb_range(POOL_EXTRA.start - 32, 40), Err(Error::Dtb));
        assert_eq!(dtb_range(POOL_EXTRA.end - 8, 40), Err(Error::Dtb));
        assert_eq!(dtb_range(SHARED.start, 40), Err(Error::Dtb));
        assert_eq!(dtb_range(SHARED.end - 32, 40), Err(Error::Dtb));
        if !WORKSPACE.is_empty() {
            assert_eq!(dtb_range(WORKSPACE.start, 40), Err(Error::Dtb));
            assert_eq!(dtb_range(WORKSPACE.end - 8, 40), Err(Error::Dtb));
        }
        if !SERVER_POOL.is_empty() {
            assert_eq!(dtb_range(SERVER_POOL.start, 40), Err(Error::Dtb));
            assert_eq!(dtb_range(SERVER_POOL.end - 8, 40), Err(Error::Dtb));
        }
        if !WRITEBACK.is_empty() {
            assert_eq!(dtb_range(WRITEBACK.start, 40), Err(Error::Dtb));
            assert_eq!(dtb_range(WRITEBACK.end - 8, 40), Err(Error::Dtb));
        }
        if !TEXT.is_empty() {
            assert_eq!(dtb_range(TEXT.start, 40), Err(Error::Dtb));
            assert_eq!(dtb_range(TEXT.end - 8, 40), Err(Error::Dtb));
        }
        assert_eq!(dtb_range(TEXT.end, 40).unwrap().start, TEXT.end);
        assert_eq!(
            admit(&boot, IMAGE.end, POOL_EXTRA.start, 40).unwrap_err(),
            Error::Dtb
        );

        for bootargs in [boot.bootargs, b"rdinit=/init".as_slice()] {
            boot.bootargs = bootargs;
            boot.initrd_start = POOL_EXTRA.start - PAGE;
            boot.initrd_end = POOL_EXTRA.start;
            assert!(admit(&boot, IMAGE.end, INPUTS.start, 40).is_ok());
            boot.initrd_end += 1;
            assert_eq!(
                admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                Error::Initrd
            );
            boot.initrd_start = SHARED.start;
            boot.initrd_end = SHARED.start + PAGE;
            assert_eq!(
                admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                Error::Initrd
            );
            if !WORKSPACE.is_empty() {
                boot.initrd_start = WORKSPACE.end - 1;
                boot.initrd_end = WORKSPACE.end + PAGE;
                assert_eq!(
                    admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                    Error::Initrd
                );
            }
            if !SERVER_POOL.is_empty() {
                boot.initrd_start = SERVER_POOL.start;
                boot.initrd_end = SERVER_POOL.end;
                assert_eq!(
                    admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                    Error::Initrd
                );
            }
            if !WRITEBACK.is_empty() {
                boot.initrd_start = WRITEBACK.end - PAGE;
                boot.initrd_end = WRITEBACK.end + PAGE;
                assert_eq!(
                    admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                    Error::Initrd
                );
            }
            if !TEXT.is_empty() {
                boot.initrd_start = TEXT.end - PAGE;
                boot.initrd_end = TEXT.end;
                assert_eq!(
                    admit(&boot, IMAGE.end, INPUTS.start, 40).unwrap_err(),
                    Error::Initrd
                );
            }
            boot.initrd_start = TEXT.end;
            boot.initrd_end = TEXT.end + PAGE;
            assert!(admit(&boot, IMAGE.end, INPUTS.start, 40).is_ok());
        }
    }

    #[cfg(feature = "disk")]
    #[test]
    fn disk_boot_retains_the_whole_input_reservation() {
        let mut boot = Boot {
            ram_start: RAM.start,
            ram_size: RAM.len(),
            initrd_start: 0,
            initrd_end: 0,
            bootargs: b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init",
        };
        let plan = admit(&boot, IMAGE.end, POOL.end, 40).unwrap();
        assert_eq!(plan.pool, POOL);
        assert!(plan.archive.is_empty());
        assert_eq!(
            admit(&boot, IMAGE.end + PAGE, POOL.end, 40).unwrap_err(),
            Error::Image
        );
        assert_eq!(
            admit(&boot, IMAGE.end, POOL.end - 8, 40).unwrap_err(),
            Error::Dtb
        );
        boot.ram_size -= PAGE;
        assert_eq!(
            admit(&boot, IMAGE.end, POOL.end, 40).unwrap_err(),
            Error::Ram
        );
        boot.ram_size += PAGE;
        boot.initrd_end = INPUTS.start + PAGE;
        assert_eq!(
            admit(&boot, IMAGE.end, POOL.end, 40).unwrap_err(),
            Error::Initrd
        );
    }

    #[test]
    fn pool_never_clips_boot_inputs() {
        let mut b = Boot {
            ram_start: RAM.start,
            ram_size: RAM.len(),
            initrd_start: POOL.end,
            initrd_end: POOL.end + 1,
            bootargs: b"",
        };
        let plan = |b: &Boot<'_>| admit(b, IMAGE.end, POOL.end + PAGE, 1024);
        assert_eq!(plan(&b).unwrap().pool, POOL);
        b.initrd_end += PAGE;
        assert_eq!(plan(&b).unwrap_err(), Error::Conflict);
        b.initrd_start -= PAGE;
        assert_eq!(plan(&b).unwrap_err(), Error::Initrd);
        b.initrd_start = b.initrd_end;
        assert_eq!(plan(&b).unwrap_err(), Error::Initrd);
        b.ram_size -= 1;
        assert_eq!(plan(&b).unwrap_err(), Error::Ram);
        b.ram_size += 1;
        assert_eq!(
            admit(&b, IMAGE.end + PAGE, POOL.end, 512).unwrap_err(),
            Error::Image
        );
        assert!(dtb_range(usize::MAX - 7, 80).is_err());
        assert!(dtb_range(POOL.start, 80).is_err());
    }
}
