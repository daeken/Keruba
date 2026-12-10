#![no_std]

use vstd::prelude::*;

verus! {

/// Exclusive end of a nonempty byte range, when the end fits in u64.
/// This is numeric validation only: it grants no access to memory.
pub fn checked_byte_end(start: u64, len: u64) -> (result: Option<u64>)
    ensures
        result.is_some() <==> 0 < len && start as int + len as int <= u64::MAX as int,
        match result {
            Some(end) => start < end && end as int == start as int + len as int,
            None => true,
        },
{
    if len == 0 || len > u64::MAX - start {
        None
    } else {
        Some(start + len)
    }
}

} // verus!
