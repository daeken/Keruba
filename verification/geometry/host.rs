//! Host tests of the same public layout entry points used at boot.
#[path = "../../kernel/linux/src/fdt.rs"]
pub mod fdt;
#[path = "../../kernel/linux/src/layout.rs"]
pub mod layout;

use fdt::Boot;
use layout::*;
use std::ops::Range;

fn boot(start: usize, end: usize) -> Boot<'static> {
    Boot {
        ram_start: RAM.start,
        ram_size: RAM.len(),
        initrd_start: start,
        initrd_end: end,
        bootargs: b"",
    }
}

#[test]
fn dtb_may_start_inside_a_page_at_eight_byte_alignment() {
    let addr = INPUTS.start + 8;
    let archive = boot(INPUTS.start + PAGE, INPUTS.start + PAGE + 1);
    assert_eq!(dtb_range(addr, 40), Ok(addr..addr + 40));
    let plan = admit(&archive, IMAGE.end, addr, 40).unwrap();
    assert_eq!(plan.pool, POOL);
    assert_eq!(plan.pool.len() / PAGE, 16_384);
    assert_eq!(plan.archive, archive.initrd_start..archive.initrd_end);
    assert_eq!(dtb_range(addr + 4, 40), Err(Error::Dtb));
}

#[test]
fn disjoint_byte_ranges_cannot_share_a_page() {
    let archive = boot(INPUTS.start, INPUTS.start + 40);
    assert_eq!(
        admit(&archive, IMAGE.end, archive.initrd_end, 40).unwrap_err(),
        Error::Conflict
    );
    assert!(admit(&archive, IMAGE.end, INPUTS.start + PAGE, 40).is_ok());
    let archive = boot(INPUTS.start + PAGE, INPUTS.start + PAGE + 40);
    assert!(admit(&archive, IMAGE.end, archive.initrd_start - 40, 40).is_ok());
}

#[test]
fn the_inputs_can_end_at_ram_end_but_cannot_cross_it() {
    let archive = boot(INPUTS.end - PAGE, INPUTS.end);
    let dtb = archive.initrd_start - 40;
    // Server reserves all but the final page of this high region for text.
    // The archive fits on the last page. Its preceding DTB must move.
    assert!(admit(&archive, IMAGE.end, INPUTS.start, 40).is_ok());
    let adjacent = admit(&archive, IMAGE.end, dtb, 40);
    if cfg!(feature = "server-root") {
        assert_eq!(adjacent.unwrap_err(), Error::Dtb);
    } else {
        assert!(adjacent.is_ok());
    }
    assert_eq!(
        admit(&archive, IMAGE.end, dtb, 48).unwrap_err(),
        Error::Conflict
    );
    assert_eq!(
        dtb_range(INPUTS.end - 40, 40),
        Ok(INPUTS.end - 40..INPUTS.end)
    );
    assert_eq!(dtb_range(INPUTS.end - 40, 41), Err(Error::Dtb));
    assert_eq!(dtb_range(usize::MAX - 7, 40), Err(Error::Dtb));
    assert_eq!(
        admit(&boot(INPUTS.end - PAGE, usize::MAX), IMAGE.end, dtb, 40).unwrap_err(),
        Error::Initrd
    );
}

#[test]
fn errors_keep_the_original_early_rejection_order() {
    let mut input = boot(0, 0);
    input.ram_start += PAGE;
    assert_eq!(admit(&input, 0, 0, 0).unwrap_err(), Error::Ram);
    input.ram_start = RAM.start;
    assert_eq!(admit(&input, 0, 0, 0).unwrap_err(), Error::Image);
    assert_eq!(admit(&input, IMAGE.end, 0, 0).unwrap_err(), Error::Dtb);
    assert_eq!(
        admit(&input, IMAGE.end, INPUTS.start, 40).unwrap_err(),
        Error::Initrd
    );
}

#[test]
fn low_bank_is_reserved_only_in_small_images_and_ram_errors_still_win() {
    let mut input = boot(INPUTS.start + PAGE, INPUTS.start + PAGE + 1);
    let end = POOL.start - 2 * 1024 * 1024;
    assert!(admit(&input, end, INPUTS.start, 40).is_ok());
    for image in [end + PAGE, POOL.start] {
        let plan = admit(&input, image, INPUTS.start, 40);
        if cfg!(keruba_shared) {
            assert_eq!(plan.unwrap().pool, POOL);
        } else {
            assert_eq!(plan.unwrap_err(), Error::Image);
            assert_eq!(admit(&input, image, 0, 0).unwrap_err(), Error::Image);
        }
    }
    input.ram_size -= PAGE;
    assert_eq!(admit(&input, end + PAGE, 0, 0).unwrap_err(), Error::Ram);
}

// The former public rule is a regression oracle independent of the
// executable core's guarded addition and page-end calculation.
fn prior_dtb_end(addr: usize, len: usize) -> Result<usize, Error> {
    let end = addr.checked_add(len).ok_or(Error::Dtb)?;
    if addr < INPUTS.start
        || !addr.is_multiple_of(8)
        || !(40..=MAX_DTB).contains(&len)
        || end > INPUTS.end
    {
        return Err(Error::Dtb);
    }
    Ok(end)
}

fn prior_inputs(
    addr: usize,
    len: usize,
    archive: Range<usize>,
) -> Result<(Range<usize>, Range<usize>), Error> {
    let end = prior_dtb_end(addr, len)?;
    if archive.start < INPUTS.start
        || archive.end > INPUTS.end
        || archive.is_empty()
        || !archive.start.is_multiple_of(PAGE)
        || archive.len() > MAX_ARCHIVE
    {
        return Err(Error::Initrd);
    }
    if addr / PAGE < archive.end.div_ceil(PAGE) && archive.start / PAGE < end.div_ceil(PAGE) {
        return Err(Error::Conflict);
    }
    Ok((POOL, archive))
}

#[test]
fn disk_root_uses_the_common_geometry_and_requires_the_disk_feature() {
    let mut input = boot(0, 0);
    input.bootargs = b"root=/dev/vda rootfstype=ext4 rw init=/sbin/init";
    for (ram_start, ram_size) in [
        (RAM.start, RAM.len()),
        (RAM.start - PAGE, RAM.len()),
        (RAM.start, RAM.len() + PAGE),
    ] {
        input.ram_start = ram_start;
        input.ram_size = ram_size;
        for image_end in [
            IMAGE.start,
            IMAGE.start + PAGE,
            IMAGE.end - 1,
            IMAGE.end,
            IMAGE.end + PAGE,
            POOL.start,
            usize::MAX,
        ] {
            for addr in [
                INPUTS.start - 8,
                INPUTS.start,
                INPUTS.start + 4,
                INPUTS.end - 40,
                usize::MAX - 7,
            ] {
                for len in [0, 39, 40, 41, MAX_DTB, MAX_DTB + 1, usize::MAX] {
                    let expected = if (ram_start, ram_size) != (RAM.start, RAM.len()) {
                        Err(Error::Ram)
                    } else if !(IMAGE.start + PAGE..=IMAGE.end).contains(&image_end)
                        || !image_end.is_multiple_of(PAGE)
                    {
                        Err(Error::Image)
                    } else {
                        prior_dtb_end(addr, len).and_then(|_| {
                            if cfg!(feature = "disk") {
                                Ok((POOL, 0..0))
                            } else {
                                Err(Error::Initrd)
                            }
                        })
                    };
                    let actual =
                        admit(&input, image_end, addr, len).map(|plan| (plan.pool, plan.archive));
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}

#[test]
fn boundary_matrix_matches_the_previous_acceptance_and_errors() {
    let points = [
        INPUTS.start - 8,
        INPUTS.start,
        INPUTS.start + 4,
        INPUTS.start + 8,
        INPUTS.start + PAGE - 40,
        INPUTS.start + PAGE,
        INPUTS.start + PAGE + 8,
        INPUTS.end - PAGE,
        INPUTS.end - 40,
        INPUTS.end,
        INPUTS.end + PAGE,
        usize::MAX - 7,
        usize::MAX,
    ];
    let lengths = [0, 39, 40, 41, PAGE, MAX_DTB, MAX_DTB + 1, usize::MAX];
    for addr in points {
        for len in lengths {
            for low in points {
                for high in points {
                    let actual = admit(&boot(low, high), IMAGE.end, addr, len)
                        .map(|plan| (plan.pool, plan.archive));
                    assert_eq!(actual, prior_inputs(addr, len, low..high));
                }
            }
        }
    }
}
