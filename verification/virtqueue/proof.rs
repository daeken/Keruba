//! Verify the executable FIFO cursor against a monotonic sequence model.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/virtqueue.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_methods {
        (impl $ty:ident {
            $($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block)*
        }) => {
            verus! {
                impl $ty {
                    $($(#[$attr])* fn $name($($args)*) -> ($result : $ret)
                        $($contracts)*
                        $body)*
                }
            }
        };
    }

    virtqueue_source!(checked_data, checked_methods);

    verus! {

    spec fn depth(cursor: &Cursor) -> int {
        cursor.posted as int - cursor.completed as int
    }

    spec fn valid(cursor: &Cursor) -> bool {
        0 <= depth(cursor) <= QUEUE_SIZE as int
    }

    spec fn position(sequence: int) -> int {
        sequence % QUEUE_SIZE as int
    }

    spec fn wire_index(sequence: int) -> int {
        sequence % 65536
    }

    spec fn reservation(cursor: &Cursor, capacity: usize) -> Result<(usize, u16), Invalid> {
        if depth(cursor) == capacity as int {
            Err(Invalid::Full)
        } else if cursor.posted == u64::MAX {
            Err(Invalid::Counter)
        } else {
            Ok((position(cursor.posted as int) as usize, wire_index(cursor.posted as int + 1) as u16))
        }
    }

    spec fn observed_depth(cursor: &Cursor, published: u16) -> int {
        (published as int - wire_index(cursor.completed as int)) % 65536
    }

    spec fn observation(cursor: &Cursor, published: u16) -> Result<Option<usize>, Invalid> {
        let delta = observed_depth(cursor, published);
        if delta > depth(cursor) {
            Err(Invalid::Index)
        } else if delta == 0 {
            Ok(None)
        } else {
            Ok(Some(position(cursor.completed as int) as usize))
        }
    }

    spec fn retirement(cursor: &Cursor, id: u32) -> Result<usize, Invalid> {
        let head = position(cursor.completed as int);
        if depth(cursor) > 0 && id as int == head {
            Ok(head as usize)
        } else {
            Err(Invalid::Identity)
        }
    }

    /// Any wire value denotes exactly the one admissible prefix with
    /// those low bits, or no admissible prefix if it is beyond posted.
    proof fn exact_prefix(cursor: &Cursor, published: u16, sequence: int)
        requires valid(cursor),
        ensures
            (cursor.completed as int <= sequence <= cursor.posted as int
                && wire_index(sequence) == published as int)
            <==>
            (sequence == cursor.completed as int + observed_depth(cursor, published)
                && observed_depth(cursor, published) <= depth(cursor)),
    {
    }

    proof fn distinct_outstanding_heads(cursor: &Cursor, earlier: int, later: int)
        requires
            valid(cursor),
            cursor.completed as int <= earlier < later < cursor.posted as int,
        ensures position(earlier) != position(later),
    {
    }

    }
}
