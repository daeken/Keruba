//! Exact arithmetic classification of verified host1x timeline samples.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/nvgpu/syncpoint_math.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

syncpoint_math_source!(checked_step);

verus! {

/// The outstanding interval is open at the observed counter and closed at
/// the last issued threshold. If the endpoints coincide it is empty.
spec fn host_pending(threshold: u32, current: u32, issued: u32) -> bool {
    if current <= issued {
        current < threshold && threshold <= issued
    } else {
        current < threshold || threshold <= issued
    }
}

/// The forward half-circle starting at threshold, split at zero when it
/// wraps. It includes threshold and excludes its antipodal point.
spec fn client_reached(threshold: u32, current: u32) -> bool {
    let end = threshold as int + 0x8000_0000;
    if end <= 0x1_0000_0000 {
        threshold <= current && (current as int) < end
    } else {
        threshold <= current || (current as int) < end - 0x1_0000_0000
    }
}

spec fn deadline_expired(threshold: u32, current: u32, issued: Option<u32>) -> bool {
    match issued {
        Some(max) => !host_pending(threshold, current, max),
        None => client_reached(threshold, current),
    }
}

/// A difference of one in integer space, or one crossing the sole wrap.
spec fn one_step(before: u32, live: u32) -> bool {
    live as int - before as int == 1 || live as int - before as int == 1 - 0x1_0000_0000
}

proof fn preserves_original_signed_comparison(distance: u32)
    ensures
        ((distance as i32) >= 0) == (distance < 0x8000_0000u32),
{
    assert(((distance as i32) >= 0i32) == (distance < 0x8000_0000u32)) by (bit_vector);
}

proof fn host_endpoints_and_wrap(current: u32, issued: u32, threshold: u32)
    ensures
        !host_pending(current, current, issued),
        current != issued ==> host_pending(issued, current, issued),
        !host_pending(threshold, current, current),
        host_pending(u32::MAX, 0xffff_fffe, 1),
        host_pending(0, 0xffff_fffe, 1),
        host_pending(1, 0xffff_fffe, 1),
        !host_pending(2, 0xffff_fffe, 1),
{
}

spec fn antipode(value: u32) -> u32 {
    if value < 0x8000_0000 {
        (value as int + 0x8000_0000) as u32
    } else {
        (value as int - 0x8000_0000) as u32
    }
}

proof fn client_endpoints_and_antipodes(threshold: u32)
    ensures
        client_reached(threshold, threshold),
        !client_reached(threshold, antipode(threshold)),
        !client_reached(antipode(threshold), threshold),
        client_reached(u32::MAX, 0),
        !client_reached(0, u32::MAX),
{
}

proof fn one_step_endpoints(before: u32, live: u32)
    ensures
        one_step(u32::MAX, 0),
        !one_step(before, before),
        before < u32::MAX ==> (one_step(before, live) <==> live as int == before as int + 1),
        before == u32::MAX ==> (one_step(before, live) <==> live == 0),
{
}

// Interpret samples of the same counter under a bounded physical advance.
// A full additional turn of the 32-bit counter is unobservable in the samples.
proof fn one_step_is_one_tick(before: u32, live: u32, ticks: int)
    requires
        0 <= ticks < 0x1_0000_0000,
        live as int == (before as int + ticks) % 0x1_0000_0000,
    ensures one_step(before, live) <==> ticks == 1,
{
    let sum = before as int + ticks;
    if sum < 0x1_0000_0000 {
        assert(sum % 0x1_0000_0000 == sum);
    } else {
        assert(sum % 0x1_0000_0000 == sum - 0x1_0000_0000);
    }
}

} // verus!
