//! Contracts for the process membership operations linked into both guests.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/process/members.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_items {
    ($($items:item)*) => {
        verus! { $($items)* }
    };
}

macro_rules! checked_step {
    ([$($qual:tt)*] $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! {
            impl Members {
                fn $name($($args)*) -> ($out: $ret) $($contract)* $body
            }
        }
    };
}

macro_rules! checked_scan {
    ($vis:vis fn $name:ident $(<$op:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($init:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($finish:tt)* }) => {
        verus! {
            impl Members {
                fn $name $(<$op: $bound>)? ($($args)*) -> ($out: $ret) $($contract)* {
                    $($init)*
                    while $($condition)* $($invariants)* $body
                    $($finish)*
                }
            }
        }
    };
}

macro_rules! facts {
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

members_source!(checked_items, checked_step, checked_scan, facts);

verus! {

impl Members {
    spec fn owns(self, slot: usize) -> bool {
        self.bits & (1u32 << slot) != 0
    }

    spec fn accounts_for(self, active: Seq<bool>) -> bool {
        active.len() <= 32 &&
        forall |n: usize| n < 32 ==> #[trigger] self.owns(n)
            == (n < active.len() && active[n as int])
    }
}

// Ghost bookkeeping for callbacks, independent of how the kernel
// represents a pending futex or a reserved leader. Each flag records
// one call and cannot be set twice. No removal may run while a wait
// cancellation is outstanding, or receive the wrong post-removal word.
trait SiblingOps {
    spec fn remaining(&self) -> Seq<bool>;
    spec fn canceled(&self) -> Seq<bool>;

    fn cancel_wait(&mut self, slot: usize)
        requires
            slot < old(self).remaining().len(), old(self).remaining()[slot as int],
            slot < old(self).canceled().len(), !old(self).canceled()[slot as int],
        ensures
            final(self).remaining() == old(self).remaining(),
            final(self).canceled() == old(self).canceled().update(slot as int, true);

    fn retire_sibling(&mut self, slot: usize, remaining: Members)
        requires
            slot < old(self).remaining().len(), old(self).remaining()[slot as int],
            old(self).canceled().len() == old(self).remaining().len(),
            forall |n: usize| n < old(self).remaining().len() && #[trigger] old(self).remaining()[n as int]
                ==> old(self).canceled()[n as int],
            remaining.accounts_for(old(self).remaining().update(slot as int, false)),
            remaining.bits != 0,
        ensures
            final(self).remaining() == old(self).remaining().update(slot as int, false),
            final(self).canceled() == old(self).canceled();
}

spec fn fresh<O: SiblingOps>(ops: &O, active: Seq<bool>) -> bool {
    &&& ops.remaining() == active
    &&& ops.canceled().len() == active.len()
    &&& forall |n: usize| n < active.len() ==> !#[trigger] ops.canceled()[n as int]
}

// The equations below relate the executable word to the identity of
// every member, not only to the population count.
proof fn install_bit(word: u32, slot: usize, n: usize)
    requires slot < 32, n < 32,
    ensures
        ((word | (1u32 << slot)) & (1u32 << n) != 0)
            == (n == slot || word & (1u32 << n) != 0),
        ((1u32 << slot) & (1u32 << n) != 0) == (n == slot),
{
    assert(((word | (1u32 << slot)) & (1u32 << n) != 0)
            == (n == slot || word & (1u32 << n) != 0)) by (bit_vector)
        requires slot < 32, n < 32;
    assert(((1u32 << slot) & (1u32 << n) != 0) == (n == slot)) by (bit_vector)
        requires slot < 32, n < 32;
}

proof fn remove_bit(word: u32, slot: usize, n: usize)
    requires slot < 32, n < 32,
    ensures
        ((word & !(1u32 << slot)) & (1u32 << n) != 0)
            == (n != slot && word & (1u32 << n) != 0),
{
    assert(((word & !(1u32 << slot)) & (1u32 << n) != 0)
            == (n != slot && word & (1u32 << n) != 0)) by (bit_vector)
        requires slot < 32, n < 32;
}

fn publish(members: Members, slot: usize, Ghost(active): Ghost<Seq<bool>>) -> (out: Members)
    requires
        members.accounts_for(active), slot < active.len(), !active[slot as int],
    ensures
        out.accounts_for(active.update(slot as int, true)),
        out.owns(slot),
        forall |n: usize| n < 32 && n != slot ==> #[trigger] out.owns(n) == members.owns(n),
{
    let out = members.join(slot).unwrap();
    proof {
        assert forall |n: usize| n < 32 implies
            #[trigger] out.owns(n) == (n == slot || members.owns(n)) by {
            install_bit(members.bits, slot, n);
        }
    }
    out
}

proof fn checked_removal(before: Members, after: Members, active: Seq<bool>, slot: usize)
    requires
        before.accounts_for(active), slot < active.len(), active[slot as int],
        after.bits == (before.bits & !(1u32 << slot)),
    ensures
        after.accounts_for(active.update(slot as int, false)),
        forall |n: usize| n < 32 ==> #[trigger] after.owns(n)
            == (n != slot && before.owns(n)),
{
    assert forall |n: usize| n < 32 implies #[trigger] after.owns(n)
        == (n != slot && before.owns(n)) by {
        remove_bit(before.bits, slot, n);
    }
}

fn withdraw(members: Members, slot: usize, Ghost(active): Ghost<Seq<bool>>) -> (out: Members)
    requires
        members.accounts_for(active), slot < active.len(), active[slot as int],
    ensures
        out.accounts_for(active.update(slot as int, false)),
        !out.owns(slot),
        forall |n: usize| n < 32 && n != slot ==> #[trigger] out.owns(n) == members.owns(n),
{
    let out = members.retire(slot).unwrap();
    proof { checked_removal(members, out, active, slot); }
    out
}

// Agreement on all positions is sufficient for the zero and singleton
// fast paths used by exit. Grow the compared prefix by one position.
proof fn prefix(a: u32, b: u32, n: usize)
    requires
        n < 32,
        forall |i: usize| i <= n ==> (a & #[trigger] (1u32 << i) != 0) == (b & (1u32 << i) != 0),
    ensures
        (a & (0xffff_ffffu32 >> ((31 - n) as usize))) ==
        (b & (0xffff_ffffu32 >> ((31 - n) as usize))),
    decreases n,
{
    assert((a & (1u32 << n) != 0) == (b & (1u32 << n) != 0));
    if n == 0 {
        assert((a & 1u32) == (b & 1u32)) by (bit_vector)
            requires (a & (1u32 << 0usize) != 0) == (b & (1u32 << 0usize) != 0);
        assert((0xffff_ffffu32 >> 31usize) == 1u32) by (bit_vector);
    } else {
        prefix(a, b, (n - 1) as usize);
        let shift = (31 - n) as usize;
        let previous = (32 - n) as usize;
        assert((a & (0xffff_ffffu32 >> shift)) == (b & (0xffff_ffffu32 >> shift)))
            by (bit_vector)
            requires
                0 < n, n < 32, shift == 31usize - n, previous == 32usize - n,
                (a & (0xffff_ffffu32 >> previous)) == (b & (0xffff_ffffu32 >> previous)),
                (a & (1u32 << n) != 0) == (b & (1u32 << n) != 0);
    }
}

proof fn extensional(a: Members, b: Members)
    requires forall |i: usize| i < 32 ==> #[trigger] a.owns(i) == b.owns(i),
    ensures a.bits == b.bits,
{
    let x = a.bits;
    let y = b.bits;
    assert forall |i: usize| i <= 31 implies
        (x & #[trigger] (1u32 << i) != 0) == (y & (1u32 << i) != 0) by {
        assert(a.owns(i) == b.owns(i));
    }
    prefix(x, y, 31);
    assert(x & (0xffff_ffffu32 >> 0usize) == x) by (bit_vector);
    assert(y & (0xffff_ffffu32 >> 0usize) == y) by (bit_vector);
}

spec fn only(active: Seq<bool>, slot: usize) -> bool {
    slot < active.len() && forall |n: usize| n < active.len() ==>
        #[trigger] active[n as int] == (n == slot)
}

proof fn singleton(m: Members, slot: usize, active: Seq<bool>)
    requires m.accounts_for(active), slot < active.len(),
    ensures (m.bits == (1u32 << slot)) == only(active, slot),
{
    let one = Members { bits: 1u32 << slot };
    assert forall |i: usize| i < 32 implies #[trigger] one.owns(i) == (i == slot) by {
        install_bit(0, slot, i);
    }
    if only(active, slot) {
        assert forall |n: usize| n < 32 implies
            #[trigger] m.owns(n) == one.owns(n) by {
            if n < active.len() {
                assert(active[n as int] == (n == slot));
            }
        }
        extensional(m, one);
    }
    if m.bits == one.bits {
        assert forall |i: usize| i < active.len() implies
            #[trigger] active[i as int] == (i == slot) by {
            assert(m.owns(i) == one.owns(i));
        }
    }
}

// Exit uses sole(current) before withdrawal and is_empty() afterwards.
// Both tests must match the identity of the last live member.
fn leave(members: Members, slot: usize, Ghost(active): Ghost<Seq<bool>>) -> (out: (Members, bool))
    requires members.accounts_for(active), slot < active.len(), active[slot as int],
    ensures
        out.0.accounts_for(active.update(slot as int, false)),
        out.1 == only(active, slot),
        out.1 == (out.0.bits == 0),
{
    let sole = members.sole(slot);
    let remaining = withdraw(members, slot, Ghost(active));
    let release = remaining.is_empty();
    proof {
        singleton(members, slot, active);
        let zero = Members { bits: 0 };
        assert forall |i: usize| i < 32 implies !#[trigger] zero.owns(i) by {
            assert((0u32 & (1u32 << i)) == 0u32) by (bit_vector);
        }
        if sole {
            assert forall |n: usize| n < 32 implies
                #[trigger] remaining.owns(n) == zero.owns(n) by {
                if n < active.len() {
                    assert(active[n as int] == (n == slot));
                }
            }
            extensional(remaining, zero);
        }
        if release {
            assert forall |n: usize| n < active.len() implies
                #[trigger] active[n as int] == (n == slot) by {
                assert(!remaining.owns(n));
                assert(members.owns(n) == active[n as int]);
            }
        }
        assert(sole == release);
    }
    (remaining, release)
}

// The caller supplies the original process slot and the survivor after
// the other members have withdrawn. Moving to the same slot is a no-op.
fn exec_survivor(members: Members, survivor: usize, leader: usize, Ghost(active): Ghost<Seq<bool>>)
    -> (out: Option<Members>)
    requires
        members.accounts_for(active),
        survivor < active.len(), leader < active.len(),
    ensures
        out.is_some() == only(active, survivor),
        out.is_some() ==> out.unwrap().accounts_for(
            active.update(survivor as int, false).update(leader as int, true)),
        out.is_some() ==> out.unwrap().owns(leader),
        out.is_some() && leader != survivor ==> !out.unwrap().owns(survivor),
        out.is_some() && leader == survivor ==> out.unwrap().bits == members.bits,
{
    let out = members.become_leader(survivor, leader);
    proof {
        singleton(members, survivor, active);
        if out.is_some() {
            let next = out.unwrap();
            let updated = active.update(survivor as int, false).update(leader as int, true);
            assert forall |n: usize| n < 32 implies
                #[trigger] next.owns(n) == (n < updated.len() && updated[n as int]) by {
                install_bit(0, leader, n);
                if n < active.len() {
                    assert(active[n as int] == (n == survivor));
                }
            }
        }
    }
    out
}

// A newly allocated process owns only its leader. A group reusing the
// same slot starts with no members carried over from the prior process.
fn first_member(leader: usize, Ghost(active): Ghost<Seq<bool>>) -> (out: Members)
    requires
        active.len() <= 32, leader < active.len(),
        forall |n: usize| n < active.len() ==> !#[trigger] active[n as int],
    ensures
        out.accounts_for(active.update(leader as int, true)),
        out.owns(leader), out.bits == (1u32 << leader),
{
    let vacant = Members::vacant();
    proof {
        assert forall |i: usize| i < 32 implies !#[trigger] vacant.owns(i) by {
            assert((0u32 & (1u32 << i)) == 0u32) by (bit_vector);
        }
        assert(vacant.accounts_for(active));
    }
    let out = publish(vacant, leader, Ghost(active));
    proof {
        let occupied = active.update(leader as int, true);
        assert(only(occupied, leader));
        singleton(out, leader, occupied);
    }
    out
}

// Compose the production two-pass walk and exec promotion.
fn collapse<O: SiblingOps>(ops: &mut O, members: Members, survivor: usize,
                            leader: usize, active: &[bool]) -> (out: Members)
    requires
        fresh(old(ops), active@), members.accounts_for(active@),
        survivor < active.len(), leader < active.len(), active@[survivor as int],
    ensures
        out.owns(leader), out.bits == (1u32 << leader),
        forall |n: usize| n < 32 ==> #[trigger] out.owns(n) == (n == leader),
        final(ops).canceled() == active@, only(final(ops).remaining(), survivor),
{
    let live = members.retire_others(ops, active, survivor).unwrap();
    let ghost owners = ops.remaining();
    let out = exec_survivor(live, survivor, leader, Ghost(owners)).unwrap();
    proof {
        let moved = owners.update(survivor as int, false).update(leader as int, true);
        assert(only(moved, leader));
        singleton(out, leader, moved);
        assert forall |n: usize| n < 32 implies #[trigger] out.owns(n) == (n == leader) by {
            install_bit(0, leader, n);
        }
    }
    out
}
} // verus!
