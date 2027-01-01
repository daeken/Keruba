//! Translate the three Linux single-word futex calls to the common
//! queue operations. The VM adapter supplies each copied descriptor.
macro_rules! typed_source {
    ($vis:vis $items:ident, $step:ident, $facts:ident) => {
        $items! {
            $vis const SIZE_U32: u32 = 2;
            $vis struct Descriptor {
                $vis value: u64,
                $vis address: usize,
                $vis flags: u32,
                $vis reserved: u32,
            }
        }

        $step! {
            pub(super) fn scope(flags: u32) -> (out: Result<u32, i32>)
            [ensures out == typed_scope(flags),]
            {
                $facts! { typed_fields(SIZE_U32, PRIVATE, 0); }
                if flags == SIZE_U32 {
                    Ok(0)
                } else if flags == (SIZE_U32 | PRIVATE) {
                    Ok(PRIVATE)
                } else {
                    Err(22)
                }
            }
        }

        $step! {
            pub(super) fn single(num: usize, a: [usize; 6]) -> (out: Result<[usize; 6], i32>)
            [
                requires num == 454 || num == 455,
                ensures out == single_spec(num, a),
            ]
            {
                let private = scope(a[3] as u32)?;
                // The expected value for wait and the mask for wake
                // are unsigned long, but must fit the selected word.
                if a[1] > u32::MAX as usize {
                    return Err(22);
                }
                if num == 454 {
                    $facts! { typed_fields(WAKE_BITSET, private, 0); }
                    let op = (WAKE_BITSET | private) as usize;
                    return Ok([a[0], op, a[2], 0, 0, a[1]]);
                }
                if a[2] > u32::MAX as usize {
                    return Err(22);
                }
                let timeout = a[4];
                let clock_flag = if timeout == 0 {
                    0
                } else {
                    match a[5] as u32 {
                        0 => REALTIME,
                        1 => 0,
                        _ => return Err(22),
                    }
                };
                $facts! { typed_fields(WAIT_BITSET, private, clock_flag); }
                let op = (WAIT_BITSET | private | clock_flag) as usize;
                Ok([a[0], op, a[1], timeout, 0, a[2]])
            }
        }

        $step! {
            fn checked_descriptor<O: Inputs>(ops: &mut O, p: usize)
                -> (out: Result<(usize, u32, u32), i32>)
            [
                ensures
                    final(ops).input() == old(ops).input(),
                    final(ops).reads() == old(ops).reads().push(Fetch::Descriptor(p)),
                    out == descriptor_spec((old(ops).input().descriptors)(p)),
            ]
            {
                let word = ops.descriptor(p)?;
                if word.value > u32::MAX as u64 || word.reserved != 0 {
                    return Err(22);
                }
                let private = scope(word.flags)?;
                Ok((word.address, word.value as u32, private))
            }
        }

        $step! {
            pub(super) fn typed_request<O: Inputs>(ops: &mut O, num: usize, a: [usize; 6])
                -> (out: Result<[usize; 6], i32>)
            [
                ensures
                    final(ops).input() == old(ops).input(),
                    (out, final(ops).reads())
                        == typed_spec(old(ops).input(), old(ops).reads(), num, a),
            ]
            {
                if num == 454 || num == 455 {
                    return single(num, a);
                }
                if num != 456 {
                    return Err(38);
                }
                if a[1] as u32 != 0 {
                    return Err(22);
                }
                let (from, expected, private) = checked_descriptor(ops, a[0])?;
                let next = match a[0].checked_add(24) {
                    None => return Err(14),
                    Some(next) => next,
                };
                let (to, _, other) = checked_descriptor(ops, next)?;
                if private != other {
                    return Err(22);
                }
                // Both descriptors must fit. Only the source is compared.
                $facts! { typed_fields(CMP_REQUEUE, private, 0); }
                let op = (CMP_REQUEUE | private) as usize;
                Ok([from, op, a[2], a[3], to, expected as usize])
            }
        }
    };
}
