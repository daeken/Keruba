//! Verify the same tally, validation, increments and creation of an
//! unbound Fds as the runtime. Only the untouched Ofd fields are opaque.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/fd/copy.rs"]
mod production;

use vstd::prelude::*;

macro_rules! step {
    (fn $name:ident ($($args:tt)*) -> ($out:ident: $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

macro_rules! scan {
    (while ($cond:expr) [$($invariants:tt)*] $body:block) => {
        ::vstd::prelude::verus_exec_expr! { while $cond $($invariants)* $body }
    };
}

macro_rules! facts {
    (snapshot $name:ident, $state:expr) => {
        let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Seq<u32>>($state@));
    };
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

macro_rules! limit {
    ($name:ident, $normal:literal, $server:literal) => {
        verus! {
            #[cfg(not(server_root))]
            const $name: usize = $normal;
            #[cfg(server_root)]
            const $name: usize = $server;
        }
    };
}
macro_rules! data {
    ($($declarations:tt)*) => { verus! { $($declarations)* } };
}

copy_schema!(limit, data);
copy_table_source!(step, scan, facts);

verus! {

const EBADF: i32 = 9;
const ENFILE: i32 = 23;

#[derive(Clone, Copy)]
struct Ofd {
    refs: u32,
    rest: u64,
}

spec fn valid_indices(fds: &Fds, n: nat) -> bool {
    forall|k: int| 0 <= k < n && (#[trigger] fds.entries@[k]).is_some() ==>
        fds.entries@[k].unwrap().ofd < MAX_OFD
}

spec fn count(fds: &Fds, id: int, n: nat) -> nat
    decreases n,
{
    if n == 0 {
        0
    } else {
        let d = fds.entries@[n - 1];
        count(fds, id, (n - 1) as nat) + if d.is_some() && d.unwrap().ofd == id { 1nat } else { 0nat }
    }
}

spec fn total(fds: &Fds, id: int) -> nat {
    count(fds, id, MAX_FDS as nat)
}

spec fn tally(fds: &Fds, counts: Seq<u32>, n: nat) -> bool {
    forall|id: int| 0 <= id < MAX_OFD ==> {
        &&& (#[trigger] counts[id]) == count(fds, id, n)
        &&& counts[id] <= n
    }
}

proof fn advance_counts(fds: &Fds, before: Seq<u32>, after: Seq<u32>, n: nat)
    requires
        n < MAX_FDS,
        before.len() == MAX_OFD,
        after.len() == MAX_OFD,
        tally(fds, before, n),
        ({
            let d = fds.entries@[n as int];
            if d.is_some() {
                let id = d.unwrap().ofd as int;
                &&& id < MAX_OFD
                &&& after == before.update(id, (before[id] + 1) as u32)
            } else {
                after == before
            }
        }),
    ensures tally(fds, after, n + 1),
{
    assert forall|id: int| 0 <= id < MAX_OFD implies {
        &&& (#[trigger] after[id]) == count(fds, id, n + 1)
        &&& after[id] <= n + 1
    } by {
        assert(before[id] == count(fds, id, n));
        let d = fds.entries@[n as int];
        assert(count(fds, id, n + 1) == count(fds, id, n)
            + if d.is_some() && d.unwrap().ofd == id { 1nat } else { 0nat });
    }
}

spec fn fits(slot: Option<Ofd>, extra: nat) -> bool {
    extra == 0 || (slot.is_some() && slot.unwrap().refs != 0 && slot.unwrap().refs + extra <= u32::MAX)
}

spec fn ready(pool: Seq<Option<Ofd>>, fds: &Fds, n: nat) -> bool {
    forall|id: int| 0 <= id < n ==> fits(#[trigger] pool[id], total(fds, id))
}

spec fn admissible(fds: &Fds, pool: Seq<Option<Ofd>>) -> bool {
    valid_indices(fds, MAX_FDS as nat) && ready(pool, fds, MAX_OFD as nat)
}

spec fn failure(fds: &Fds, pool: Seq<Option<Ofd>>, code: i32) -> bool {
    if !valid_indices(fds, MAX_FDS as nat) {
        code == EBADF
    } else {
        exists|id: int| {
            &&& 0 <= id < MAX_OFD
            &&& ready(pool, fds, id as nat)
            &&& !fits(#[trigger] pool[id], total(fds, id))
            &&& code == if pool[id].is_none() || pool[id].unwrap().refs == 0 { EBADF } else { ENFILE }
        }
    }
}

proof fn reject(fds: &Fds, pool: Seq<Option<Ofd>>, id: int, code: i32)
    requires
        valid_indices(fds, MAX_FDS as nat),
        0 <= id < MAX_OFD,
        ready(pool, fds, id as nat),
        !fits(pool[id], total(fds, id)),
        code == if pool[id].is_none() || pool[id].unwrap().refs == 0 { EBADF } else { ENFILE },
    ensures
        !admissible(fds, pool),
        failure(fds, pool, code),
{
    assert(!fits(pool[id], total(fds, id)));
}

spec fn raised(before: Option<Ofd>, after: Option<Ofd>, extra: nat) -> bool {
    if extra == 0 {
        after == before
    } else {
        &&& before.is_some()
        &&& after.is_some()
        &&& after.unwrap().refs == before.unwrap().refs + extra
        &&& after.unwrap().rest == before.unwrap().rest
    }
}

spec fn copied_through(before: Seq<Option<Ofd>>, after: Seq<Option<Ofd>>, fds: &Fds, n: nat) -> bool {
    forall|id: int| 0 <= id < MAX_OFD ==>
        raised(before[id], #[trigger] after[id], if id < n { total(fds, id) } else { 0nat })
}

spec fn retained(before: Seq<Option<Ofd>>, after: Seq<Option<Ofd>>, fds: &Fds) -> bool {
    forall|id: int| 0 <= id < MAX_OFD ==>
        raised(before[id], #[trigger] after[id], total(fds, id))
}

} // verus!
