// Geometry over checked byte and page bounds for the fixed AArch64 profile.
// One source supplies both the kernel implementation and the Verus proof.

macro_rules! geometry_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub const PAGE: usize = 4096;
            pub const MAX_DTB: usize = 2 << 20;
            pub const MAX_ARCHIVE: usize = 16 << 20;
            pub(super) const RAM_START: usize = 0x4000_0000;
            pub(super) const RAM_END: usize = 0x6000_0000;
            pub(super) const IMAGE_START: usize = 0x4008_0000;
            pub(super) const IMAGE_END: usize = 0x4400_0000;
            pub(super) const LOW_SHARED_START: usize = 0x43e0_0000;
            pub(super) const POOL_START: usize = IMAGE_END;
            pub(super) const POOL_END: usize = 0x4800_0000;
            pub(super) const INPUTS_START: usize = POOL_END;
            pub(super) const INPUTS_END: usize = RAM_END;

            #[derive(Debug, PartialEq, Eq)]
            pub enum Error {
                Ram,
                Image,
                Dtb,
                Initrd,
                Conflict,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Extent {
                pub(super) start: usize,
                pub(super) end: usize,
            }

            #[derive(Clone, Copy)]
            pub(super) struct Candidate {
                pub(super) ram_start: usize,
                pub(super) ram_size: usize,
                pub(super) image_end: usize,
                pub(super) low_shared: bool,
                pub(super) dtb: usize,
                pub(super) dtb_len: usize,
                pub(super) archive: Option<Extent>,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Accepted {
                pub(super) pool: Extent,
                pub(super) archive: Extent,
            }
        }

        $step! {
            #[allow(clippy::manual_range_contains, reason = "Verus verifies the explicit integer bounds")]
            pub(super) fn dtb_range(addr: usize, len: usize) -> (out: Result<Extent, Error>)
            [
                ensures out == if dtb_ok(addr, len) {
                    Ok(Extent { start: addr, end: (addr as int + len as int) as usize })
                } else {
                    Err(Error::Dtb)
                },
            ]
            {
                if addr < INPUTS_START || addr > INPUTS_END || addr % 8 != 0
                    || len < 40 || len > MAX_DTB || len > INPUTS_END - addr
                {
                    return Err(Error::Dtb);
                }
                Ok(Extent { start: addr, end: addr + len })
            }
        }

        $step! {
            fn page_end(addr: usize) -> (out: usize)
            [ensures out as int == exclusive_page(addr as int),]
            {
                let index = addr / PAGE;
                if addr % PAGE == 0 { index } else { index + 1 }
            }
        }

        $step! {
            fn occupied_pages(extent: Extent) -> (out: Extent)
            [
                ensures
                    out.start as int == first_page(extent.start as int),
                    out.end as int == exclusive_page(extent.end as int),
            ]
            {
                Extent { start: extent.start / PAGE, end: page_end(extent.end) }
            }
        }

        $step! {
            #[allow(clippy::manual_range_contains, reason = "Verus verifies the explicit integer bounds")]
            pub(super) fn admit(input: Candidate) -> (out: Result<Accepted, Error>)
            [
                ensures
                    out == acceptance(input),
                    match out {
                        Ok(plan) => reserved_geometry(input, plan),
                        Err(_) => true,
                    },
            ]
            {
                if input.ram_start != RAM_START || input.ram_size != RAM_END - RAM_START {
                    return Err(Error::Ram);
                }
                if input.image_end <= IMAGE_START || input.image_end > IMAGE_END
                    || (input.low_shared && input.image_end > LOW_SHARED_START)
                    || input.image_end % PAGE != 0
                {
                    return Err(Error::Image);
                }
                let Ok(dtb) = dtb_range(input.dtb, input.dtb_len) else {
                    return Err(Error::Dtb);
                };
                let pool = Extent { start: POOL_START, end: POOL_END };
                let Some(archive) = input.archive else {
                    return Ok(Accepted { pool, archive: Extent { start: 0, end: 0 } });
                };
                if archive.start < INPUTS_START || archive.end > INPUTS_END
                    || archive.end <= archive.start || archive.start % PAGE != 0
                    || archive.end - archive.start > MAX_ARCHIVE
                {
                    return Err(Error::Initrd);
                }
                let dtb_pages = occupied_pages(dtb);
                let archive_pages = occupied_pages(archive);
                if dtb_pages.start < archive_pages.end && archive_pages.start < dtb_pages.end {
                    return Err(Error::Conflict);
                }
                Ok(Accepted { pool, archive })
            }
        }
    };
}

macro_rules! geometry_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! geometry_step {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

geometry_source!(geometry_data, geometry_step);
