//! Arithmetic of moving a packed cache extent to the tail by slice rotation.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/vfs/disk/cache/packing.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_function {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
}

cache_packing_source!(checked_function);

verus! {

spec fn active(target: int, capacity: int, used: int) -> bool {
    0 <= target && 0 < capacity && target + capacity < used
}

spec fn valid_start(start: int, target: int, capacity: int, used: int) -> bool {
    0 <= start < used && (start <= target || target + capacity <= start)
}

spec fn live_extent(start: int, len: int, target: int, capacity: int, used: int) -> bool {
    &&& 0 <= start && 0 < len && start + len <= used
    &&& if start < target {
        start + len <= target
    } else if start < target + capacity {
        start == target && len == capacity
    } else {
        true
    }
}

spec fn mapped_start(start: int, target: int, capacity: int, used: int) -> int {
    if start < target {
        start
    } else if target + capacity <= start {
        start - capacity
    } else {
        used - capacity
    }
}

// Inside the rotated slice, the destination is the unique byte position
// congruent to the source position minus the rotation amount. Since the
// amount is shorter than the slice, at most one wrap is needed.
spec fn rotates_to(source: int, destination: int, target: int, capacity: int, used: int) -> bool {
    if source < target {
        destination == source
    } else {
        &&& target <= destination < used
        &&& destination == source - capacity || destination == source - capacity + (used - target)
    }
}

proof fn start_in_domain(start: int, len: int, target: int, capacity: int, used: int)
    requires active(target, capacity, used), live_extent(start, len, target, capacity, used),
    ensures valid_start(start, target, capacity, used),
{}

proof fn relocates_every_byte(start: int, len: int, target: int, capacity: int, used: int)
    requires active(target, capacity, used), live_extent(start, len, target, capacity, used),
    ensures
        0 <= mapped_start(start, target, capacity, used),
        mapped_start(start, target, capacity, used) + len <= used,
        forall |offset: int| 0 <= offset < len ==>
            #[trigger] rotates_to(start + offset,
                                 mapped_start(start, target, capacity, used) + offset,
                                 target, capacity, used),
{
    assert forall |offset: int| 0 <= offset < len implies
        #[trigger] rotates_to(start + offset, mapped_start(start, target, capacity, used) + offset,
                             target, capacity, used) by {}
}

proof fn unique_rotated_position(source: int, a: int, b: int, target: int, capacity: int, used: int)
    requires active(target, capacity, used), 0 <= source < used,
        rotates_to(source, a, target, capacity, used),
        rotates_to(source, b, target, capacity, used),
    ensures a == b,
{}

proof fn ordered_disjoint_extents_remain_disjoint(first: int, first_len: int,
                                                   second: int, second_len: int,
                                                   target: int, capacity: int, used: int)
    requires active(target, capacity, used),
        live_extent(first, first_len, target, capacity, used),
        live_extent(second, second_len, target, capacity, used),
        first + first_len <= second,
    ensures
        mapped_start(first, target, capacity, used) + first_len
            <= mapped_start(second, target, capacity, used)
        || mapped_start(second, target, capacity, used) + second_len
            <= mapped_start(first, target, capacity, used),
{}

} // verus!
