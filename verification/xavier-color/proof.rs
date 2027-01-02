//! Numeric equivalence for complete XRGB words and arbitrary CRTC and transfer
//! tables. Production's iteration and standard Rust LE boundary are outside
//! this proof. No calibration or display behavior is modeled.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/drm/rgb_math.rs"]
mod production;

use vstd::arithmetic::{power::pow, power2::pow2};
use vstd::prelude::*;

macro_rules! checked_step {
    ($vis:vis const fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

macro_rules! checked_facts {
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

rgb_math_source!(checked_step, checked_facts);

verus! {

spec fn weight(lane: int) -> int {
    if lane == 0 { 1 }
    else if lane == 1 { 256 }
    else if lane == 2 { 65536 }
    else { 16777216 }
}

/// The base-256 digit interpretation of a little-endian word.
spec fn byte(word: u32, lane: int) -> int {
    (word as int / weight(lane)) % 256
}

proof fn little_endian_digits(b0: u8, b1: u8, b2: u8, b3: u8)
    ensures
        byte((b0 as int + 256 * b1 as int + 65536 * b2 as int + 16777216 * b3 as int) as u32, 0) == b0,
        byte((b0 as int + 256 * b1 as int + 65536 * b2 as int + 16777216 * b3 as int) as u32, 1) == b1,
        byte((b0 as int + 256 * b1 as int + 65536 * b2 as int + 16777216 * b3 as int) as u32, 2) == b2,
        byte((b0 as int + 256 * b1 as int + 65536 * b2 as int + 16777216 * b3 as int) as u32, 3) == b3,
{
}

spec fn packed_sample(linear: Seq<u8>, ramp: u16, channel: int) -> int {
    linear[ramp as int / 256] as int * weight(channel)
}

spec fn packed_tables(
    channels: Seq<[u32; 256]>, ramps: Seq<[u16; 256]>, linear: Seq<u8>,
) -> bool {
    forall |c: int, i: int| 0 <= c < 3 && 0 <= i < 256 ==>
        (#[trigger] channels[c]@[i]) as int == packed_sample(linear, ramps[c]@[i], c)
}

spec fn lane_word(word: u32, lane: int) -> bool {
    word as int % weight(lane) == 0 && (word as int) < 256 * weight(lane)
}

spec fn selected_lanes_are_valid(channels: Seq<[u32; 256]>, input: u32) -> bool {
    lane_word(channels[0]@[byte(input, 2)], 0)
    && lane_word(channels[1]@[byte(input, 1)], 1)
    && lane_word(channels[2]@[byte(input, 0)], 2)
}

spec fn selected_lanes_sum(channels: Seq<[u32; 256]>, input: u32) -> int {
    channels[0]@[byte(input, 2)] as int
    + channels[1]@[byte(input, 1)] as int
    + channels[2]@[byte(input, 0)] as int
    + 255 * 16777216
}

proof fn ramp_index(ramp: u16)
    ensures (ramp >> 8u16) as int == ramp as int / 256,
{
    assert(ramp >> 8u16 == ramp / 256u16) by (bit_vector);
}

proof fn position_sample(value: u8, channel: usize)
    requires channel < 3,
    ensures ((value as u32) << (channel * 8)) as int == value as int * weight(channel as int),
{
    let v = value as u32;
    let shift = (channel * 8) as u32;
    assert(pow2(0) == 1 && pow2(8) == 256 && pow2(16) == 65536) by { reveal_with_fuel(pow, 17); };
    assert(pow2(shift as nat) == weight(channel as int));
    vstd::bits::lemma_u32_shl_is_mul(v, shift);
}

proof fn input_indices(word: u32)
    ensures
        (word & 0xffu32) as int == byte(word, 0),
        (word >> 8u32 & 0xffu32) as int == byte(word, 1),
        (word >> 16u32 & 0xffu32) as int == byte(word, 2),
{
    assert(word & 0xffu32 == word % 256u32) by (bit_vector);
    assert(word >> 8u32 & 0xffu32 == word / 256u32 % 256u32) by (bit_vector);
    assert(word >> 16u32 & 0xffu32 == word / 65536u32 % 256u32) by (bit_vector);
}

proof fn assemble_rgb(red: u32, green: u32, blue: u32)
    requires lane_word(red, 0), lane_word(green, 1), lane_word(blue, 2),
    ensures (red | green | blue | 0xff00_0000u32) as int ==
        red as int + green as int + blue as int + 255 * 16777216,
{
    assert(
        (red | green | blue | 0xff00_0000u32) as u64
            == (red as u64 + green as u64 + blue as u64 + 0xff00_0000u64) as u64
    ) by (bit_vector)
        requires
            red <= 0xffu32,
            green <= 0xff00u32, green % 256u32 == 0,
            blue <= 0xff0000u32, blue % 65536u32 == 0;
}

spec fn lit(ramps: Seq<[u16; 256]>, linear: Seq<u8>, channel: int, source: int) -> int {
    linear[ramps[channel]@[source] as int / 256] as int
}

fn fused_matches_two_stages(
    channels: &[[u32; 256]; 3], ramps: &[[u16; 256]; 3], linear: &[u8; 256], input: u32,
) -> (out: u32)
    requires packed_tables(channels@, ramps@, linear@),
    ensures
        byte(out, 0) == lit(ramps@, linear@, 0, byte(input, 2)),
        byte(out, 1) == lit(ramps@, linear@, 1, byte(input, 1)),
        byte(out, 2) == lit(ramps@, linear@, 2, byte(input, 0)),
        byte(out, 3) == 255,
{
    proof {
        let r = byte(input, 2);
        let g = byte(input, 1);
        let b = byte(input, 0);
        assert(channels@[0]@[r] as int == lit(ramps@, linear@, 0, r));
        assert(channels@[1]@[g] as int == 256 * lit(ramps@, linear@, 1, g));
        assert(channels@[2]@[b] as int == 65536 * lit(ramps@, linear@, 2, b));
    }
    pixel_word(channels, input)
}

} // verus!
