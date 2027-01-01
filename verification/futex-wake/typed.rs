// The syscall register layout, with 32-bit futex words on both LP64 ABIs.
// Descriptor events represent one 24-byte read each. The adapter supplies
// the little-endian fields or the error of the attempted copy.
verus! {

// The operation number occupies the low bits. Scope and clock are
// disjoint from those bits and from one another.
proof fn typed_fields(code: u32, scope: u32, clock: u32)
    requires code < 128, scope == 0 || scope == 128, clock == 0 || clock == 256,
    ensures
        code | scope == code + scope,
        code | scope | clock == code + scope + clock,
{
    assert(code < 128u32 && (scope == 0u32 || scope == 128u32)
        ==> (code | scope) == code + scope) by (bit_vector);
    assert(code < 128u32 && (scope == 0u32 || scope == 128u32)
        && (clock == 0u32 || clock == 256u32)
        ==> (code | scope | clock) == code + scope + clock) by (bit_vector);
}

spec fn typed_scope(flags: u32) -> Result<u32, i32> {
    if flags == 2 { Ok(0) } else if flags == 130 { Ok(128) } else { Err(22) }
}

spec fn single_spec(num: usize, a: [usize; 6]) -> Result<[usize; 6], i32> {
    let flags = a[3] as u32;
    let private = if flags == 130 { 128usize } else { 0usize };
    let clock = a[5] as u32;
    let realtime = if a[4] != 0 && clock == 0 { 256usize } else { 0usize };
    if (flags != 2 && flags != 130) || a[1] >= 0x1_0000_0000 {
        Err(22)
    } else if num == 454 {
        Ok([a[0], (10 + private) as usize, a[2], 0, 0, a[1]])
    } else if a[2] >= 0x1_0000_0000 || (a[4] != 0 && clock > 1) {
        Err(22)
    } else {
        Ok([a[0], (9 + private + realtime) as usize, a[1], a[4], 0, a[2]])
    }
}

spec fn descriptor_spec(read: Result<Descriptor, i32>) -> Result<(usize, u32, u32), i32> {
    match read {
        Err(e) => Err(e),
        Ok(word) => {
            if word.value >= 0x1_0000_0000 || word.reserved != 0 ||
               (word.flags != 2 && word.flags != 130) {
                Err(22)
            } else {
                Ok((word.address, word.value as u32, if word.flags == 130 { 128 } else { 0 }))
            }
        },
    }
}

spec fn typed_spec(data: UserInput, log: Seq<Fetch>, num: usize, a: [usize; 6])
    -> (Result<[usize; 6], i32>, Seq<Fetch>) {
    let p = a[0];
    let q = (p + 24) as usize;
    let one = log.push(Fetch::Descriptor(p));
    let both = one.push(Fetch::Descriptor(q));
    let first = descriptor_spec((data.descriptors)(p));
    let second = descriptor_spec((data.descriptors)(q));
    if num == 454 || num == 455 {
        (single_spec(num, a), log)
    } else if num != 456 {
        (Err(38), log)
    } else if a[1] as u32 != 0 {
        (Err(22), log)
    } else if first.is_err() {
        (Err(first.unwrap_err()), one)
    } else if p + 24 > usize::MAX {
        (Err(14), one)
    } else if second.is_err() {
        (Err(second.unwrap_err()), both)
    } else if first.unwrap().2 != second.unwrap().2 {
        (Err(22), both)
    } else {
        let (src, expected, scope) = first.unwrap();
        let dst = second.unwrap().0;
        (Ok([src, (4 + scope) as usize, a[2], a[3], dst, expected as usize]), both)
    }
}

spec fn typed_turn<O: Inputs>(before: &Kernel<O>, after: &Kernel<O>, num: usize,
                              a: [usize; 6], limit: usize, out: Result<usize, i32>) -> bool {
    let i = before.current;
    let data = before.input.input();
    let (decoded, log) = typed_spec(data, before.input.reads(), num, a);
    let untouched = after.tasks == before.tasks && after.futex_seq == before.futex_seq
        && after.samples == before.samples;
    &&& after.current == i
    &&& after.input.input() == data
    &&& after.clock == before.clock
    &&& if before.tasks[i as int].pending.futex.is_some() {
        turn(before, after, a, limit, out)
    } else if decoded.is_err() {
        untouched && after.input.reads() == log && out == Err(decoded.unwrap_err())
    } else {
        let (request, reads) = prepare_spec(data, log, decoded.unwrap(), limit);
        &&& after.input.reads() == reads
        &&& if num == 454 && a[2] as u32 == 0 {
            untouched && out == (match request { Err(e) => Err(e), Ok(_) => Ok(0) })
        } else {
            &&& after.samples@ == before.samples@.push(reads)
            &&& applied(before.tasks@, after.tasks@, before.futex_seq, after.futex_seq,
                        i, request, before.clock, out)
        }
    }
}

}
