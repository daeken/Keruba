//! Physical planning for the 512 MiB virt profile. This checks geometry only.
//! Only the single bootstrap entry may consume a plan to mint a RAM bank.

use crate::fdt::Boot;
use core::ops::Range;

#[path = "geometry.rs"]
mod geometry;

pub use geometry::{Error, MAX_ARCHIVE, MAX_DTB, PAGE};

pub const RAM: Range<usize> = geometry::RAM_START..geometry::RAM_END;
pub const IMAGE: Range<usize> = geometry::IMAGE_START..geometry::IMAGE_END;
pub const POOL: Range<usize> = geometry::POOL_START..geometry::POOL_END;
pub const INPUTS: Range<usize> = geometry::INPUTS_START..geometry::INPUTS_END;

#[derive(Debug)]
pub struct Plan {
    pub pool: Range<usize>,
    pub archive: Range<usize>,
}

pub fn dtb_range(addr: usize, len: usize) -> Result<Range<usize>, Error> {
    let tree = geometry::dtb_range(addr, len)?;
    Ok(tree.start..tree.end)
}

/// The whole linked image, including tables, RAM filesystem arena, guard,
/// and kernel stack, is withheld. So are the loader prefix and every byte
/// beyond the pool, even after the archive has been copied.
pub fn admit(boot: &Boot<'_>, image_end: usize, dtb: usize, len: usize) -> Result<Plan, Error> {
    #[cfg(feature = "disk")]
    if boot.disk_root().is_some() {
        if boot.ram_start != RAM.start || boot.ram_size != RAM.len() {
            return Err(Error::Ram);
        }
        if image_end <= IMAGE.start || image_end > IMAGE.end || !image_end.is_multiple_of(PAGE) {
            return Err(Error::Image);
        }
        dtb_range(dtb, len)?;
        return Ok(Plan {
            pool: POOL,
            archive: 0..0,
        });
    }
    let checked = geometry::admit(geometry::Candidate {
        ram_start: boot.ram_start,
        ram_size: boot.ram_size,
        image_end,
        dtb,
        dtb_len: len,
        archive: geometry::Extent {
            start: boot.initrd_start,
            end: boot.initrd_end,
        },
    })?;
    Ok(Plan {
        pool: checked.pool.start..checked.pool.end,
        archive: checked.archive.start..checked.archive.end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
