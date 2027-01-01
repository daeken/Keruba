//! The Xavier's first bank starts 1 GiB above the virt profile. Normalize
//! physical inputs before calling the checked small-image geometry. Restore
//! physical addresses only for a successful, bounded plan.
use crate::{fdt::Boot, layout as virt};
use core::ops::Range;
use virt::{Error, Plan};
pub use virt::{FILE_ARENA, PAGE, user_pool_bytes};

#[path = "bias.rs"]
mod bias;
pub use bias::BIAS;

const fn physical(range: Range<usize>) -> Range<usize> {
    range.start + BIAS..range.end + BIAS
}

pub const RAM: Range<usize> = physical(virt::RAM);
pub const IMAGE: Range<usize> = physical(virt::IMAGE);
pub const SHARED: Range<usize> = physical(virt::SHARED);
pub const POOL: Range<usize> = physical(virt::POOL);
pub const INPUTS: Range<usize> = physical(virt::INPUTS);

pub fn shared_cache_address(index: usize) -> Option<usize> {
    virt::shared_cache_address(index)?.checked_add(BIAS)
}

pub fn dtb_range(addr: usize, len: usize) -> Result<Range<usize>, Error> {
    virt::dtb_range(addr.checked_sub(BIAS).ok_or(Error::Dtb)?, len).map(physical)
}

pub fn admit(boot: &Boot<'_>, image_end: usize, dtb: usize, len: usize) -> Result<Plan, Error> {
    let no_initrd = (boot.initrd_start, boot.initrd_end) == (0, 0);
    let (initrd_start, initrd_end) = match (boot.initrd_start, boot.initrd_end) {
        (0, 0) if super::allows_disk_root(boot.bootargs) => (0, 0),
        (start, end) if start < end => (
            start.checked_sub(BIAS).ok_or(Error::Initrd)?,
            end.checked_sub(BIAS).ok_or(Error::Initrd)?,
        ),
        _ => return Err(Error::Initrd),
    };
    let normalized = Boot {
        initrd_start,
        initrd_end,
        ram_start: boot.ram_start.checked_sub(BIAS).ok_or(Error::Ram)?,
        ..*boot
    };
    let plan = virt::admit(
        &normalized,
        image_end.checked_sub(BIAS).ok_or(Error::Image)?,
        dtb.checked_sub(BIAS).ok_or(Error::Dtb)?,
        len,
    )?;
    Ok(Plan {
        pool: physical(plan.pool),
        archive: if no_initrd {
            0..0
        } else {
            physical(plan.archive)
        },
    })
}
