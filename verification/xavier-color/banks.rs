//! Per-byte model of the four NEON LUT banks in xavier/kms/neon.rs.
//! This checks table selection and channel routing, with no model of
//! instruction execution, registers, memory access, or calibration.
#![no_std]
#![allow(dead_code)]

use vstd::prelude::*;

verus! {

// SUB .16b wraps independently in each byte.
spec fn sub64(index: int) -> int {
    (index - 64) % 256
}

// Each bank contains 64 consecutive bytes of the 256-byte transfer table.
// TBL supplies zero on a miss. TBX supplies the previous destination byte.
spec fn tbx(lut: Seq<u8>, base: int, index: int, prior: u8) -> u8 {
    if 0 <= index < 64 { lut[base + index] } else { prior }
}

spec fn table_byte(lut: Seq<u8>, input: u8) -> u8 {
    let i0 = input as int;
    let i1 = sub64(i0);
    let i2 = sub64(i1);
    let i3 = sub64(i2);
    let first = tbx(lut, 0, i0, 0);
    let second = tbx(lut, 64, i1, first);
    let third = tbx(lut, 128, i2, second);
    tbx(lut, 192, i3, third)
}

proof fn table_byte_matches(lut: Seq<u8>, input: u8)
    requires lut.len() == 256,
    ensures table_byte(lut, input) == lut[input as int],
{
    let i0 = input as int;
    let i1 = sub64(i0);
    let i2 = sub64(i1);
    let i3 = sub64(i2);
    // Exactly one bank hits, at the offset of this input within that bank.
    if i0 < 64 {
        assert(i1 >= 64 && i2 >= 64 && i3 >= 64);
    } else if i0 < 128 {
        assert(i1 == i0 - 64 && i2 >= 64 && i3 >= 64);
    } else if i0 < 192 {
        assert(i1 >= 64 && i2 == i0 - 128 && i3 >= 64);
    } else {
        assert(i1 >= 64 && i2 >= 64 && i3 == i0 - 192);
    }
}

spec fn upload_pixel(lut: Seq<u8>, b: u8, g: u8, r: u8, _x: u8) -> (u8, u8, u8, u8) {
    (table_byte(lut, r), table_byte(lut, g), table_byte(lut, b), 255)
}

proof fn xrgb_upload_matches_shared_transfer(lut: Seq<u8>, b: u8, g: u8, r: u8, x: u8)
    requires lut.len() == 256,
    ensures upload_pixel(lut, b, g, r, x) == (lut[r as int], lut[g as int], lut[b as int], 255),
{
    table_byte_matches(lut, r);
    table_byte_matches(lut, g);
    table_byte_matches(lut, b);
}

} // verus!
