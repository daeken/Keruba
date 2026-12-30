//! Per-home-block locations for the pending transaction and committed overlay.

macro_rules! journal_locations_source {
    ($item:ident, $facts:ident) => {
        // Offset zero is reserved for the journal header. A nonzero offset
        // uses the low 15 bits, so the high bit alone can mark a pending revoke.
        $item! { pub(super) const ESCAPED: u16 = 0x8000; }
        $item! { const REVOKED: u16 = ESCAPED; }

        $item! {
            pub(super) fn stage(pending: &mut u16, offset: u16, escaped: bool) -> (result: ())
            [requires 0 < offset < 32768,
             ensures pending_value(*final(pending))
                == with_descriptor(pending_value(*old(pending)), offset, escaped),]
            {
                if *pending != REVOKED {
                    $facts! { stage_bits(offset, escaped); }
                    *pending = offset | if escaped { ESCAPED } else { 0 };
                }
            }
        }

        $item! {
            pub(super) fn revoke(pending: &mut u16) -> (result: ())
            [ensures pending_value(*final(pending)) == Pending::Revoke,]
            {
                *pending = REVOKED;
            }
        }

        $item! {
            pub(super) fn commit(committed: &mut u16, pending: &mut u16) -> (result: ())
            [requires *old(committed) != 32768,
             ensures *final(pending) == 0, *final(committed) != 32768,
                view(*final(committed))
                  == apply_update(view(*old(committed)), pending_value(*old(pending))),]
            {
                match *pending {
                    0 => return,
                    REVOKED => *committed = 0,
                    location => *committed = location,
                }
                *pending = 0;
            }
        }

        $item! {
            pub(super) fn decode(location: u16) -> (result: Option<(u16, bool)>)
            [requires location != 32768,
             ensures result == view(location),
                match result { Some((offset, _)) => 0 < offset < 32768, None => location == 0 },]
            {
                if location == 0 {
                    return None;
                }
                $facts! { decode_bits(location); }
                Some((location & !ESCAPED, location & ESCAPED != 0))
            }
        }
    };
}

macro_rules! plain_item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
    ($($item:tt)*) => { $($item)* };
}

macro_rules! no_facts {
    ($($body:tt)*) => {};
}

journal_locations_source!(plain_item, no_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materializes_the_last_descriptor_and_preserves_its_escape_bit() {
        for offset in [1, 32767] {
            for escaped in [false, true] {
                let mut pending = 0;
                let mut committed = 0;
                stage(&mut pending, 2, !escaped);
                stage(&mut pending, offset, escaped);
                assert_eq!(decode(committed), None);
                commit(&mut committed, &mut pending);
                assert_eq!(decode(committed), Some((offset, escaped)));
                assert_eq!(pending, 0);
                commit(&mut committed, &mut pending);
                assert_eq!(decode(committed), Some((offset, escaped)));
            }
        }
    }

    #[test]
    fn a_revoke_wins_within_its_commit_and_a_later_commit_can_write_again() {
        let mut committed = 0;
        let mut pending = 0;
        stage(&mut pending, 6, false);
        commit(&mut committed, &mut pending);
        assert_eq!(decode(committed), Some((6, false)));

        stage(&mut pending, 12, false);
        revoke(&mut pending);
        stage(&mut pending, 13, true);
        revoke(&mut pending);
        stage(&mut pending, 14, false);
        assert_eq!(decode(committed), Some((6, false)));
        commit(&mut committed, &mut pending);
        assert_eq!(decode(committed), None);
        assert_eq!(pending, 0);

        stage(&mut pending, 18, true);
        assert_eq!(decode(committed), None);
        commit(&mut committed, &mut pending);
        assert_eq!(decode(committed), Some((18, true)));
        assert_eq!(pending, 0);
    }
}
