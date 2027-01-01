// The reference is a list of four disjoint, strided word intervals.
// The stride and the four starting values are independent of the encoder
// flags and the decoder's extraction of the frame index.
verus! {

spec fn origin(p: Perm) -> int {
    match p {
        Perm::None => 0x4400_0000,
        Perm::Read => 0x0060_0000_4400_0fc3,
        Perm::Write => 0x0060_0000_4400_0f43,
        Perm::Execute => 0x0020_0000_4400_0fc3,
    }
}

spec fn leaf_word(frame: usize, p: Perm) -> int {
    origin(p) + frame as int * 4096
}

spec fn member(word: u64, p: Perm) -> bool {
    let delta = word as int - origin(p);
    0 <= delta < 0x0400_0000 && delta % 4096 == 0
}

spec fn identified(word: u64, p: Perm) -> Result<Option<(usize, Perm)>, ()> {
    Ok(Some((((word as int - origin(p)) / 4096) as usize, p)))
}

spec fn classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 { Ok(None) }
    else if member(word, Perm::None) { identified(word, Perm::None) }
    else if member(word, Perm::Read) { identified(word, Perm::Read) }
    else if member(word, Perm::Write) { identified(word, Perm::Write) }
    else if member(word, Perm::Execute) { identified(word, Perm::Execute) }
    else { Err(()) }
}

proof fn primary_frame_bound(word: u64, frame: u64)
    requires frame as int == word as int / 4096 % 16384,
    ensures 0 <= frame < 16384, frame as int * 4096 <= word as int,
{
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    lemma_fundamental_div_mod(word as int, 4096);
    lemma_fundamental_div_mod(word as int / 4096, 16384);
}

proof fn primary_tag_matches_mode(word: u64, frame: u64, tag: u64, p: Perm)
    requires frame as int == word as int / 4096 % 16384,
             tag as int == word as int - frame as int * 4096,
    ensures
        (tag as int == origin(p)) == member(word, p),
        member(word, p) ==> identified(word, p) == Ok(Some((frame as usize, p))),
{
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    primary_frame_bound(word, frame);
    if member(word, p) {
        let delta = word as int - origin(p);
        lemma_fundamental_div_mod(delta, 4096);
        assert(origin(p) / 4096 % 16384 == 0);
        assert(word as int / 4096 == origin(p) / 4096 + delta / 4096);
        assert(frame as int == delta / 4096);
    }
}

proof fn primary_tag_matches(word: u64, frame: u64, tag: u64)
    requires frame as int == word as int / 4096 % 16384,
             tag as int == word as int - frame as int * 4096,
    ensures
        (tag as int == origin(Perm::None)) == member(word, Perm::None),
        (tag as int == origin(Perm::Read)) == member(word, Perm::Read),
        (tag as int == origin(Perm::Write)) == member(word, Perm::Write),
        (tag as int == origin(Perm::Execute)) == member(word, Perm::Execute),
        forall|p: Perm| #[trigger] member(word, p) ==>
            identified(word, p) == Ok(Some((frame as usize, p))),
{
    primary_tag_matches_mode(word, frame, tag, Perm::None);
    primary_tag_matches_mode(word, frame, tag, Perm::Read);
    primary_tag_matches_mode(word, frame, tag, Perm::Write);
    primary_tag_matches_mode(word, frame, tag, Perm::Execute);
    assert forall|p: Perm| #[trigger] member(word, p) implies
        identified(word, p) == Ok(Some((frame as usize, p))) by {
        primary_tag_matches_mode(word, frame, tag, p);
    }
}

} // verus!

// The supplemental bank has a separate interval for each of the same
// permissions. Its reference bounds do not use the codec's address mask.
verus! {

spec fn extra_origin(p: Perm) -> int {
    origin(p) + 0x0600_0000
}

spec fn profile_address_spec(frame: usize) -> Option<u64> {
    if frame < 16384 {
        Some((0x4400_0000 + frame as int * 4096) as u64)
    } else if frame < 32768 {
        Some((0x4a00_0000 + (frame as int - 16384) * 4096) as u64)
    } else {
        None
    }
}

spec fn profile_word(frame: usize, p: Perm) -> int {
    if frame < 16384 {
        leaf_word(frame, p)
    } else {
        extra_origin(p) + (frame as int - 16384) * 4096
    }
}

spec fn extra_member(word: u64, p: Perm) -> bool {
    let delta = word as int - extra_origin(p);
    0 <= delta < 0x0400_0000 && delta % 4096 == 0
}

spec fn extra_identified(word: u64, p: Perm) -> Result<Option<(usize, Perm)>, ()> {
    Ok(Some(((16384 + (word as int - extra_origin(p)) / 4096) as usize, p)))
}

spec fn profile_classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    match classify(word) {
        Err(()) => {
            if extra_member(word, Perm::None) { extra_identified(word, Perm::None) }
            else if extra_member(word, Perm::Read) { extra_identified(word, Perm::Read) }
            else if extra_member(word, Perm::Write) { extra_identified(word, Perm::Write) }
            else if extra_member(word, Perm::Execute) { extra_identified(word, Perm::Execute) }
            else { Err(()) }
        },
        primary => primary,
    }
}

spec fn lift_secondary(result: Result<Option<(usize, Perm)>, ()>) -> Result<Option<(usize, Perm)>, ()> {
    match result {
        Ok(Some((i, p))) => Ok(Some(((16384 + i as int) as usize, p))),
        _ => Err(()),
    }
}

proof fn descriptor_address(word: u64, pa: u64, flags: u64)
    requires pa < 0x8000_0000, pa % 4096 == 0, word == (pa + flags) as u64,
             flags == 0 || flags == 0x0060_0000_0000_0fc3
                || flags == 0x0060_0000_0000_0f43 || flags == 0x0020_0000_0000_0fc3,
    ensures word & 0x0000_ffff_ffff_f000u64 == pa,
{
    assert(word & 0x0000_ffff_ffff_f000u64 == pa) by (bit_vector)
        requires
            pa < 0x8000_0000u64, pa % 4096u64 == 0,
            word == (pa + flags) as u64,
            flags == 0 || flags == 0x0060_0000_0000_0fc3
                || flags == 0x0060_0000_0000_0f43 || flags == 0x0020_0000_0000_0fc3;
}

proof fn member_address(word: u64, p: Perm, extra: bool)
    requires if extra { extra_member(word, p) } else { member(word, p) },
    ensures
        (word & 0x0000_ffff_ffff_f000u64) as int
            == 0x4400_0000 + word as int - origin(p),
        if extra {
            0x4a00_0000 <= (word & 0x0000_ffff_ffff_f000u64) < 0x4e00_0000
        } else {
            0x4400_0000 <= (word & 0x0000_ffff_ffff_f000u64) < 0x4800_0000
        },
{
    let pa = (0x4400_0000 + word as int - origin(p)) as u64;
    let flags = (origin(p) - 0x4400_0000) as u64;
    descriptor_address(word, pa, flags);
}

proof fn primary_readback(word: u64, pa: u64)
    requires pa == word & 0x0000_ffff_ffff_f000u64,
             pa < 0x4a00_0000 || pa >= 0x4e00_0000,
    ensures profile_classify(word) == classify(word),
{
    if extra_member(word, Perm::None) { member_address(word, Perm::None, true); }
    if extra_member(word, Perm::Read) { member_address(word, Perm::Read, true); }
    if extra_member(word, Perm::Write) { member_address(word, Perm::Write, true); }
    if extra_member(word, Perm::Execute) { member_address(word, Perm::Execute, true); }
}

proof fn extra_subtraction(word: u64, pa: u64)
    requires pa == word & 0x0000_ffff_ffff_f000u64, 0x4a00_0000 <= pa,
    ensures 0x0600_0000 <= word,
{
    assert(word & 0x0000_ffff_ffff_f000u64 <= word) by (bit_vector);
}

proof fn translated_readback(word: u64, pa: u64, shifted: u64)
    requires pa == word & 0x0000_ffff_ffff_f000u64,
             0x4a00_0000 <= pa < 0x4e00_0000,
             shifted as int == word as int - 0x0600_0000,
    ensures profile_classify(word) == lift_secondary(classify(shifted)),
{
    if member(word, Perm::None) { member_address(word, Perm::None, false); }
    if member(word, Perm::Read) { member_address(word, Perm::Read, false); }
    if member(word, Perm::Write) { member_address(word, Perm::Write, false); }
    if member(word, Perm::Execute) { member_address(word, Perm::Execute, false); }
    assert(classify(word) == Err(()));
}

proof fn exact_extra_address(word: u64, pa: u64, frame: usize, perm: Perm)
    requires pa == word & 0x0000_ffff_ffff_f000u64,
             16384 <= frame < 32768,
             profile_classify(word) == Ok(Some((frame, perm))),
    ensures profile_address_spec(frame) == Some(pa),
{
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    if classify(word).is_ok() {
        assert(classify(word) == Ok(Some((frame, perm))));
        assert(frame < 16384);
    }
    assert(extra_member(word, perm));
    let delta = word as int - extra_origin(perm);
    assert(frame as int == 16384 + delta / 4096);
    lemma_fundamental_div_mod(delta, 4096);
    member_address(word, perm, true);
}

} // verus!

macro_rules! profile_facts {
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

profile_user_leaf_source!(checked_data, checked_step, profile_facts);

user_leaf_source!(checked_data, checked_step, profile_facts);

verus! {

fn round_trip(i: usize, p: Perm) -> (ok: bool)
    ensures ok,
{
    let Some(w) = encode(i, p) else { return i >= 16384 };
    let Ok(Some((j, q))) = decode(w) else { return false };
    i == j && same_perm(p, q)
}

// Every nonempty accepted word has a unique canonical encoding. This
// quantifies over all 64-bit readbacks, including unused bit patterns.
fn canonical(word: u64) -> (ok: bool)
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

proof fn unique(i: usize, p: Perm, j: usize, q: Perm)
    requires i < 16384, j < 16384, leaf_word(i, p) == leaf_word(j, q),
    ensures i == j, p == q,
{
}

fn profile_round_trip(i: usize, p: Perm) -> (ok: bool)
    ensures ok,
{
    let Some(word) = profile_encode(i, p) else { return i >= 32768 };
    let Ok(Some((j, q))) = profile_decode(word) else { return false };
    i == j && same_perm(p, q)
}

fn profile_canonical(word: u64) -> (ok: bool)
    ensures ok,
{
    match profile_decode(word) {
        Ok(None) => word == 0,
        Ok(Some((i, p))) => {
            let Some(check) = profile_encode(i, p) else { return false };
            word != 0 && check == word
        },
        Err(()) => word != 0,
    }
}

proof fn profile_unique(i: usize, p: Perm, j: usize, q: Perm)
    requires i < 32768, j < 32768, profile_word(i, p) == profile_word(j, q),
    ensures i == j, p == q,
{
}

} // verus!

// Compare software decisions for the same supplied leaf and ledger record.
macro_rules! readback_with_record {
    ($name:ident, $encoder:ident, $decoder:ident, $frames:literal) => {
        verus! {
            fn $name(
                word: u64, record: Record, space: SpaceKey, dep: Effect, write: bool,
            ) -> (ok: bool)
                requires dep.frame < $frames,
                ensures ok,
            {
                let Some(expected) = $encoder(dep.frame, dep.perm) else { return false };
                let checked = word == expected && allowed(record, space, dep, write);
                let Some(effect) = current(record) else { return !checked };
                let decoded = $decoder(word);
                // Separate the descriptor equation from the decisions
                // about the active record and requested access below.
                assert((word == expected) ==
                    (decoded == Ok(Some((dep.frame, dep.perm))))) by {};
                let Ok(Some((frame, perm))) = decoded else { return !checked };
                let observed = same_effect(effect, dep)
                    && same_space(space, effect.space)
                    && frame == effect.frame && same_perm(perm, effect.perm)
                    && if write { matches!(perm, Perm::Write) } else { !matches!(perm, Perm::None) };
                checked == observed
            }
        }
    }
}

readback_with_record!(readback_and_record, encode, decode, 16384);
readback_with_record!(profile_readback_and_record, profile_encode, profile_decode, 32768);
