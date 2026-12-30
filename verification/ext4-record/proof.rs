//! Local safety and exact acceptance of the linked ext4 record decisions.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/vfs/disk/record.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            ::vstd::prelude::verus! {
                fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }
    record_source!(checked_step);

    verus! {
    spec fn position(at: usize, limit: usize) -> bool {
        &&& limit == 4084 || limit == 4096
        &&& at <= limit
        &&& at % 4 == 0
    }

    spec fn legal(at:usize,len:usize,count:usize,limit:usize) -> bool {
        &&& position(at,limit)
        &&& count <= 255
        &&& len as int >= 8 + count as int
        &&& len % 4 == 0
        &&& at as int + len as int <= limit as int
    }

    spec fn encodable(at:usize,count:usize,limit:usize) -> bool {
        position(at, limit) && 1 <= count <= 255
    }

    spec fn width(count:usize) -> int {
        ((8 + count as int + 3) / 4) * 4
    }
    }
}
