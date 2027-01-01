// FUTEX_WAKE_OP contracts on a fixed pre-call input snapshot. All
// adapter requests, including failed reads and writes, remain observable.
verus! {

spec fn wake_count(value: u32) -> usize {
    if 1 <= value < 0x8000_0000 { value as usize } else { 1usize }
}

spec fn signed_twelve(raw: u32) -> i32 {
    let bits = raw % 4096u32;
    if bits < 2048 { bits as i32 } else { (bits - 4096) as i32 }
}

proof fn signed_bits(raw: u32)
    ensures ((raw << 20) as i32) >> 20 == signed_twelve(raw),
{
    assert(((raw << 20u32) as i32) >> 20u32 ==
        if raw % 4096u32 < 2048u32 { (raw % 4096u32) as i32 }
        else { ((raw % 4096u32) as i32 - 4096i32) as i32 }) by (bit_vector);
}

proof fn operation_fields(encoded: u32, operand: u32)
    ensures
        encoded >> 12 == encoded / 4096,
        (encoded >> 28) & 7 == (encoded / 0x1000_0000) % 8,
        (encoded >> 24) & 15 == (encoded / 0x0100_0000) % 16,
        (encoded & 0x8000_0000 != 0) == (encoded >= 0x8000_0000),
        operand & 31 == operand % 32,
        operand & 31 < 32,
{
    assert(encoded >> 12u32 == encoded / 4096u32) by (bit_vector);
    assert((encoded >> 28u32) & 7u32 == (encoded / 0x1000_0000u32) % 8u32) by (bit_vector);
    assert((encoded >> 24u32) & 15u32 == (encoded / 0x0100_0000u32) % 16u32) by (bit_vector);
    assert((encoded & 0x8000_0000u32 != 0) == (encoded >= 0x8000_0000u32)) by (bit_vector);
    assert(operand & 31u32 == operand % 32u32) by (bit_vector);
}

spec fn update_spec(encoded: u32, old: u32) -> Result<u32, i32> {
    let arg = signed_twelve(encoded / 4096u32) as u32;
    let value = if encoded < 0x8000_0000 { arg } else { 1u32 << (arg % 32u32) };
    let code = (encoded / 0x1000_0000u32) % 8u32;
    if code == 0 { Ok(value) }
    else if code == 1 { Ok(((old as int + value as int) % 0x1_0000_0000) as u32) }
    else if code == 2 { Ok(old | value) }
    else if code == 3 { Ok(old & !value) }
    else if code == 4 { Ok(old ^ value) }
    else { Err(38) }
}

spec fn comparison_spec(encoded: u32, old: u32) -> Result<bool, i32> {
    let value = old as i32;
    let threshold = signed_twelve(encoded);
    let code = (encoded / 0x0100_0000u32) % 16u32;
    if code == 0 { Ok(value == threshold) }
    else if code == 1 { Ok(value != threshold) }
    else if code == 2 { Ok(value < threshold) }
    else if code == 3 { Ok(value <= threshold) }
    else if code == 4 { Ok(value > threshold) }
    else if code == 5 { Ok(value >= threshold) }
    else { Err(38) }
}

spec fn wake_op_spec(data: UserInput, log: Seq<Fetch>, a: [usize; 6], limit: usize,
                     private: bool) -> Preparation {
    let first = a[0];
    let second = a[4];
    let encoded = a[5] as u32;
    let initial = (data.words)(first);
    let original = (data.words)(second);
    let changed = update_spec(encoded, original.unwrap());
    let stored = (data.stores)(second, changed.unwrap());
    let compare = comparison_spec(encoded, original.unwrap());
    let checked = if private { log } else { log.push(Fetch::Word(first)) };
    let fetched = checked.push(Fetch::Word(second));
    let written = fetched.push(Fetch::Store(second, changed.unwrap()));
    if first >= limit {
        (Err(14), log)
    } else if !private && initial.is_err() {
        (Err(initial.unwrap_err()), checked)
    } else if second % 4 != 0 {
        (Err(22), checked)
    } else if second >= limit {
        (Err(14), checked)
    } else if original.is_err() {
        (Err(original.unwrap_err()), fetched)
    } else if changed.is_err() {
        (Err(changed.unwrap_err()), fetched)
    } else if stored.is_err() {
        (Err(stored.unwrap_err()), written)
    } else if compare.is_err() {
        (Err(compare.unwrap_err()), written)
    } else {
        let extra = if compare.unwrap() { wake_count(a[3] as u32) } else { 0usize };
        (Ok(Prepared::WakeOp((data.keys)(first, private), (data.keys)(second, private),
                             wake_count(a[2] as u32), extra)), written)
    }
}

// The first batch has priority and the second acts only on what remains.
// The keys need not be different. Count distinct changed slots overall.
spec fn paired_wakes(start: Seq<Task>, end: Seq<Task>, one: Identity, two: Identity,
                     first: usize, second: usize, out: usize) -> bool {
    let bits = u32::MAX;
    let a = exact_count(start, one, bits, first);
    &&& out == changed(start, end).len()
    &&& out <= TASKS
    &&& exists |mid: Seq<Task>| {
        let b = exact_count(mid, two, bits, second);
        &&& #[trigger] batch(start, mid, one, bits, a)
        &&& batch(mid, end, two, bits, b)
        &&& out == a + b
        &&& changed(start, mid).disjoint(changed(mid, end))
    }
}

proof fn union_len(a: Set<int>, b: Set<int>)
    requires a.disjoint(b),
    ensures a.union(b).len() == a.len() + b.len(),
    decreases a.len(),
{
    if a.len() == 0 {
        assert(a.union(b) =~= b);
    } else {
        let i = a.choose();
        assert(a.contains(i));
        union_len(a.remove(i), b);
        assert(a.remove(i).union(b).insert(i) =~= a.union(b));
    }
}

proof fn table_size(n: int)
    requires n >= 0,
    ensures set_int_range(0, n).len() == n,
    decreases n,
{
    if n == 0 {
        assert(set_int_range(0, n) =~= Set::<int>::empty());
    } else {
        table_size(n - 1);
        assert(set_int_range(0, n - 1).insert(n - 1) =~= set_int_range(0, n));
    }
}

proof fn two_batches(start: Seq<Task>, mid: Seq<Task>, end: Seq<Task>,
                     one: Identity, two: Identity, first: usize, second: usize,
                     a: usize, b: usize)
    requires
        batch(start, mid, one, u32::MAX, a as int), a <= first,
        a < first ==> oldest(mid, TASKS as int, one, u32::MAX, None),
        batch(mid, end, two, u32::MAX, b as int), b <= second,
        b < second ==> oldest(end, TASKS as int, two, u32::MAX, None),
    ensures
        a + b <= TASKS,
        paired_wakes(start, end, one, two, first, second, (a + b) as usize),
{
    batch_count(start, mid, one, u32::MAX, first, a);
    batch_count(mid, end, two, u32::MAX, second, b);
    let left = changed(start, mid);
    let right = changed(mid, end);
    assert forall |i: int| #[trigger] left.contains(i) implies !right.contains(i) by {
        if right.contains(i) {
            assert(mid[i] == completed(start[i]));
            assert(ready(mid, i, two, u32::MAX));
        }
    }
    assert(left.disjoint(right));
    union_len(left, right);
    let all = changed(start, end);
    assert(all =~= left.union(right));
    table_size(TASKS as int);
    subset_count(all, set_int_range(0, TASKS as int));
    assert(batch(start, mid, one, u32::MAX, exact_count(start, one, u32::MAX, first)));
}

}
