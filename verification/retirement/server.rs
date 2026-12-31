mod server {
    use super::{
        BASE, EXTRA_FRAMES, Effect, FRAME_COUNT, PAGE_BYTES, Perm, Record, SpaceKey,
        address as bank_address, allowed, classify, current, decode as bank_decode,
        descriptor_address, encode as bank_encode, extra_member, member, member_address, origin,
        profile_address, profile_address_spec, profile_classify, profile_decode, profile_encode,
        profile_unique, profile_word, same_effect, same_perm, same_space,
    };
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    use vstd::prelude::*;

    verus! {

    // The reference uses a single contiguous 128 MiB interval, independent
    // of the implementation's division into two low-bank translations.
    spec fn server_address_spec(frame: usize) -> Option<u64> {
        if frame < 32768 { profile_address_spec(frame) }
        else if frame < 65536 {
            Some((0x55c0_0000 + (frame as int - 32768) * 4096) as u64)
        } else { None }
    }

    spec fn server_origin(p: Perm) -> int {
        origin(p) + 0x11c0_0000
    }

    spec fn server_word(frame: usize, p: Perm) -> int {
        if frame < 32768 { profile_word(frame, p) }
        else { server_origin(p) + (frame as int - 32768) * 4096 }
    }

    spec fn server_member(word: u64, p: Perm) -> bool {
        let delta = word as int - server_origin(p);
        0 <= delta < 0x0800_0000 && delta % 4096 == 0
    }

    spec fn server_frame(word: u64, p: Perm) -> usize {
        (32768 + (word as int - server_origin(p)) / 4096) as usize
    }

    spec fn server_classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
        match profile_classify(word) {
            Err(()) => {
                if server_member(word, Perm::None) { Ok(Some((server_frame(word, Perm::None), Perm::None))) }
                else if server_member(word, Perm::Read) { Ok(Some((server_frame(word, Perm::Read), Perm::Read))) }
                else if server_member(word, Perm::Write) { Ok(Some((server_frame(word, Perm::Write), Perm::Write))) }
                else if server_member(word, Perm::Execute) { Ok(Some((server_frame(word, Perm::Execute), Perm::Execute))) }
                else { Err(()) }
            },
            primary => primary,
        }
    }

    spec fn server_slot(frame: usize) -> int {
        if frame < 49152 { frame as int - 32768 } else { frame as int - 49152 }
    }

    spec fn server_shift(frame: usize) -> int {
        if frame < 49152 { 0x11c0_0000 } else { 0x15c0_0000 }
    }

    spec fn server_translate(frame: usize) -> Option<(usize, u64)> {
        if frame < 65536 { Some((server_slot(frame) as usize, server_shift(frame) as u64)) }
        else { None }
    }

    proof fn server_member_address(word: u64, p: Perm)
        requires server_member(word, p),
        ensures
            (word & 0x0000_ffff_ffff_f000u64) as int == 0x4400_0000 + word as int - origin(p),
            0x55c0_0000 <= (word & 0x0000_ffff_ffff_f000u64) < 0x5dc0_0000,
    {
        let pa = (0x4400_0000 + word as int - origin(p)) as u64;
        descriptor_address(word, pa, (origin(p) - 0x4400_0000) as u64);
    }

    proof fn prior_bank_readback(word: u64, pa: u64)
        requires pa == word & 0x0000_ffff_ffff_f000u64,
                 pa < 0x55c0_0000 || pa >= 0x5dc0_0000,
        ensures server_classify(word) == profile_classify(word),
    {
        if server_member(word, Perm::None) { server_member_address(word, Perm::None); }
        if server_member(word, Perm::Read) { server_member_address(word, Perm::Read); }
        if server_member(word, Perm::Write) { server_member_address(word, Perm::Write); }
        if server_member(word, Perm::Execute) { server_member_address(word, Perm::Execute); }
    }

    proof fn server_subtraction(word: u64, pa: u64, frame: usize, shift: u64)
        requires pa == word & 0x0000_ffff_ffff_f000u64,
                 0x55c0_0000 <= pa < 0x5dc0_0000,
                 shift as int == server_shift(frame),
        ensures shift <= word,
    {
        assert(word & 0x0000_ffff_ffff_f000u64 <= word) by (bit_vector);
    }

    proof fn no_prior_member(word: u64, pa: u64)
        requires pa == word & 0x0000_ffff_ffff_f000u64,
                 0x55c0_0000 <= pa < 0x5dc0_0000,
        ensures profile_classify(word) == Err(()),
    {
        server_subtraction(word, pa, 32768, 0x11c0_0000);
        if member(word, Perm::None) { member_address(word, Perm::None, false); }
        if member(word, Perm::Read) { member_address(word, Perm::Read, false); }
        if member(word, Perm::Write) { member_address(word, Perm::Write, false); }
        if member(word, Perm::Execute) { member_address(word, Perm::Execute, false); }
        if extra_member(word, Perm::None) { member_address(word, Perm::None, true); }
        if extra_member(word, Perm::Read) { member_address(word, Perm::Read, true); }
        if extra_member(word, Perm::Write) { member_address(word, Perm::Write, true); }
        if extra_member(word, Perm::Execute) { member_address(word, Perm::Execute, true); }
    }

    proof fn server_band_member(word: u64, pa: u64, shift: u64, shifted: u64, p: Perm)
        requires pa == word & 0x0000_ffff_ffff_f000u64,
                 0x55c0_0000 <= pa < 0x5dc0_0000,
                 shift as int == if pa < 0x59c0_0000 { 0x11c0_0000int } else { 0x15c0_0000int },
                 shifted as int == word as int - shift as int,
        ensures server_member(word, p) == member(shifted, p),
    {
        if server_member(word, p) {
            server_member_address(word, p);
        }
    }

    proof fn server_translated_readback(word: u64, pa: u64, frame: usize, slot: usize,
                                        shift: u64, shifted: u64)
        requires pa == word & 0x0000_ffff_ffff_f000u64,
                 0x55c0_0000 <= pa < 0x5dc0_0000,
                 frame as int == 32768 + (pa as int - 0x55c0_0000) / 4096,
                 slot as int == server_slot(frame),
                 shift as int == server_shift(frame),
                 shifted as int == word as int - shift as int,
        ensures
            match classify(shifted) {
                Ok(Some((index, perm))) => index == slot
                    && server_classify(word) == Ok(Some((frame, perm)))
                    && server_address_spec(frame) == Some(pa),
                _ => server_classify(word) == Err(()),
            },
    {
        no_prior_member(word, pa);
        server_band_member(word, pa, shift, shifted, Perm::None);
        server_band_member(word, pa, shift, shifted, Perm::Read);
        server_band_member(word, pa, shift, shifted, Perm::Write);
        server_band_member(word, pa, shift, shifted, Perm::Execute);
        if let Ok(Some((index, perm))) = classify(shifted) {
            assert(member(shifted, perm));
            assert(server_member(word, perm));
            server_member_address(word, perm);
            let delta = word as int - server_origin(perm);
            lemma_fundamental_div_mod(delta, 4096);
            assert(index as int == (shifted as int - origin(perm)) / 4096);
        }
    }

    } // verus!

    server_leaf_source!(checked_data, checked_step, profile_facts);

    verus! {

    fn server_round_trip(i: usize, p: Perm) -> (ok: bool)
        ensures ok,
    {
        let Some(word) = encode(i, p) else { return i >= 65536 };
        let Ok(Some((j, q))) = decode(word) else { return false };
        i == j && same_perm(p, q)
    }

    fn server_canonical(word: u64) -> (ok: bool)
        ensures ok,
    {
        match decode(word) {
            Ok(None) => word == 0,
            Ok(Some((i, p))) => {
                let Some(check) = encode(i, p) else { return false };
                word != 0 && check == word
            },
            Err(()) => word != 0,
        }
    }

    proof fn server_unique(i: usize, p: Perm, j: usize, q: Perm)
        requires i < 65536, j < 65536, server_word(i, p) == server_word(j, q),
        ensures i == j, p == q,
    {
        if i < 32768 && j < 32768 {
            profile_unique(i, p, j, q);
        }
    }

    } // verus!

    readback_with_record!(server_readback_and_record, encode, decode, 65536);
}
