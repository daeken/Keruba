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

} // verus!

user_leaf_source!(checked_data, checked_step);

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

// Check the equivalence of two software decisions on the same input.
// The caller still has to select the right leaf and ledger record.
fn readback_and_record(
    word: u64, record: Record, space: SpaceKey, dep: Effect, write: bool,
) -> (ok: bool)
    requires dep.frame < 16384,
    ensures ok,
{
    let Some(expected) = encode(dep.frame, dep.perm) else { return false };
    let checked = word == expected && allowed(record, space, dep, write);
    let Some(effect) = current(record) else { return !checked };
    let Ok(Some((frame, perm))) = decode(word) else { return !checked };
    let observed = same_effect(effect, dep)
        && same_space(space, effect.space)
        && frame == effect.frame && same_perm(perm, effect.perm)
        && if write { matches!(perm, Perm::Write) } else { !matches!(perm, Perm::None) };
    checked == observed
}

} // verus!
