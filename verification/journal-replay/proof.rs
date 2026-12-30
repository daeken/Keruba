//! Pointwise location semantics for committed JBD2 replay.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/journal/recovery/locations.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_item {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
        };
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }

    journal_locations_source!(checked_item, facts);

    verus! {

    enum Pending {
        Absent,
        Revoke,
        Write(u16, bool),
    }

    spec fn view(raw: u16) -> Option<(u16, bool)> {
        if raw == 0 {
            None
        } else if raw < 32768 {
            Some((raw, false))
        } else {
            Some(((raw - 32768) as u16, true))
        }
    }

    spec fn pending_value(raw: u16) -> Pending {
        if raw == 32768 {
            Pending::Revoke
        } else {
            match view(raw) {
                Some((offset, escaped)) => Pending::Write(offset, escaped),
                None => Pending::Absent,
            }
        }
    }

    spec fn with_descriptor(previous: Pending, offset: u16, escaped: bool) -> Pending {
        match previous {
            Pending::Revoke => Pending::Revoke,
            _ => Pending::Write(offset, escaped),
        }
    }

    spec fn apply_update(previous: Option<(u16, bool)>, pending: Pending) -> Option<(u16, bool)> {
        match pending {
            Pending::Absent => previous,
            Pending::Revoke => None,
            Pending::Write(offset, escaped) => Some((offset, escaped)),
        }
    }

    proof fn stage_bits(offset: u16, escaped: bool)
        requires 0 < offset < 32768,
        ensures pending_value(offset | if escaped { ESCAPED } else { 0 })
            == Pending::Write(offset, escaped),
    {
        if escaped {
            assert(offset | 32768u16 == (offset + 32768) as u16) by (bit_vector)
                requires offset < 32768;
        } else {
            assert(offset | 0u16 == offset) by (bit_vector);
        }
    }

    proof fn decode_bits(location: u16)
        requires location != 0, location != 32768,
        ensures Some((location & !ESCAPED, location & ESCAPED != 0)) == view(location),
    {
        assert(!32768u16 == 32767u16) by (bit_vector);
        assert((location & 32768u16 != 0) == (location >= 32768)) by (bit_vector);
        assert(location & 32767u16 == if location < 32768 {
            location
        } else {
            (location - 32768) as u16
        }) by (bit_vector);
    }

    // One home block across three transactions, including an arbitrary
    // sequence of descriptors for it after the middle transaction's revoke.
    fn replay_after_revoke(first: u16, middle: u16, later: u16, escaped: bool,
                           following: &[(u16, bool)]) -> (result: Option<(u16, bool)>)
        requires 0 < first < 32768, 0 < middle < 32768, 0 < later < 32768,
            forall |i: int| 0 <= i < following@.len() ==> 0 < (#[trigger] following@[i]).0 < 32768,
        ensures result == Some((later, escaped)),
    {
        let mut pending = 0;
        let mut committed = 0;
        stage(&mut pending, first, true);
        let before = decode(committed);
        assert(before.is_none());
        commit(&mut committed, &mut pending);

        stage(&mut pending, middle, false);
        revoke(&mut pending);
        let mut i = 0;
        while i < following.len()
            invariant
                i <= following@.len(),
                pending_value(pending) == Pending::Revoke,
                forall |j: int| 0 <= j < following@.len() ==> 0 < (#[trigger] following@[j]).0 < 32768,
            decreases following@.len() - i,
        {
            let (offset, flag) = following[i];
            stage(&mut pending, offset, flag);
            i += 1;
        }
        let before_revoke = decode(committed);
        assert(before_revoke == Some((first, true)));
        commit(&mut committed, &mut pending);
        let after_revoke = decode(committed);
        assert(after_revoke.is_none());

        stage(&mut pending, later, escaped);
        let still_revoked = decode(committed);
        assert(still_revoked.is_none());
        commit(&mut committed, &mut pending);
        commit(&mut committed, &mut pending); // No update to this home block.
        decode(committed)
    }

    } // verus!
}
