//! Numeric postconditions for NvMap FROM_VA. The production body is shared.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/nvgpu/nvmap/registration.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

registration_source!(checked);

verus! {

spec fn requested(short: u32, wide: u64) -> int {
    if short == 0 { wide as int } else { short as int }
}

spec fn admission(address: u64, short: u32, wide: u64, supported: bool) -> Result<u64, i32> {
    let n = requested(short, wide);
    let span = ((n + 4095) / 4096) * 4096;
    if address == 0 || address as int % 4096 != 0 {
        Err(22)
    } else if n == 0 || !supported {
        Err(95)
    } else if address as int + span > u64::MAX as int {
        Err(75)
    } else {
        Ok(span as u64)
    }
}

/// The last page contains the last requested byte. Both the unrounded body
/// and the exclusive rounded end are representable as machine addresses.
spec fn covers(address: u64, n: int, bytes: u64) -> bool {
    let base = address as int;
    let span = bytes as int;
    &&& 0 < base && base % 4096 == 0
    &&& span >= 4096 && span % 4096 == 0
    &&& 0 < n <= span < n + 4096
    &&& base <= base + span - 4096 <= base + n - 1 < base + span <= u64::MAX as int
}

/// Every requested byte belongs to a complete page of this admitted span.
proof fn body_offset(address: u64, n: int, bytes: u64, offset: int)
    requires covers(address, n, bytes), 0 <= offset < n,
    ensures ({
        let base = address as int;
        let page = base + (offset / 4096) * 4096;
        &&& base <= page <= base + offset < page + 4096 <= base + bytes <= u64::MAX as int
        &&& page % 4096 == 0
    }),
{
}

} // verus!
