//! Ext4 extent record length bounds and both directions of the codec round trip.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/extents/length.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_item {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
    ($($item:tt)*) => { verus! { $($item)* } };
}

extent_length_source!(checked_item);

verus! {

spec fn limit(unwritten: bool) -> int {
    if unwritten { 32767int } else { 32768int }
}

spec fn valid_length(len: int, unwritten: bool) -> bool {
    1 <= len <= limit(unwritten)
}

spec fn represents(raw: u16, len: u16, unwritten: bool) -> bool {
    &&& valid_length(len as int, unwritten)
    &&& unwritten == (32769 <= raw)
    &&& raw as int == len as int + if unwritten { 32768int } else { 0int }
}

// Map::add_mapping uses this predicate before appending a block to a run.
fn room_for_one_more(len: u16, unwritten: bool) -> (fits: bool)
    requires valid_length(len as int, unwritten),
    ensures fits == valid_length(len as int + 1, unwritten),
{
    len < maximum(unwritten)
}

fn decode_after_encode(len: u16, unwritten: bool) -> (decoded: Option<(u16, bool)>)
    requires valid_length(len as int, unwritten),
    ensures decoded == Some((len, unwritten)),
{
    decode(encode(len, unwritten))
}

fn encode_after_decode(raw: u16) -> (encoded: Option<u16>)
    ensures encoded == if raw == 0 { None } else { Some(raw) },
{
    match decode(raw) {
        Some((len, unwritten)) => Some(encode(len, unwritten)),
        None => None,
    }
}

} // verus!
