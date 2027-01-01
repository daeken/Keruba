//! FUTEX_WAKE_OP. CPU 0 owns the queues and has withdrawn every user of
//! the destination word before entry. Do the word update once. Compare
//! the old signed value, then wake the first queue and possibly the second.
//! The two keys can coincide, including through distinct shared mappings.

macro_rules! wake_op_source {
    ($step:ident, $facts:ident) => {
        $step! {
            fn signed_argument(raw: u32) -> (out: i32)
            [ensures out == signed_twelve(raw),]
            {
                $facts! { signed_bits(raw); }
                ((raw << 20) as i32) >> 20
            }
        }

        $step! {
            fn updated(encoded: u32, old: u32) -> (out: Result<u32, i32>)
            [ensures out == update_spec(encoded, old),]
            {
                let operand = signed_argument(encoded >> 12) as u32;
                $facts! { operation_fields(encoded, operand); }
                let value = if encoded & 0x8000_0000 != 0 {
                    1u32 << (operand & 31)
                } else {
                    operand
                };
                match (encoded >> 28) & 7 {
                    0 => Ok(value),
                    1 => Ok(old.wrapping_add(value)),
                    2 => Ok(old | value),
                    3 => Ok(old & !value),
                    4 => Ok(old ^ value),
                    _ => Err(38),
                }
            }
        }

        $step! {
            fn compare_old(encoded: u32, old: u32) -> (out: Result<bool, i32>)
            [ensures out == comparison_spec(encoded, old),]
            {
                $facts! { operation_fields(encoded, 0); }
                let left = old as i32;
                let right = signed_argument(encoded);
                match (encoded >> 24) & 15 {
                    0 => Ok(left == right),
                    1 => Ok(left != right),
                    2 => Ok(left < right),
                    3 => Ok(left <= right),
                    4 => Ok(left > right),
                    5 => Ok(left >= right),
                    _ => Err(38),
                }
            }
        }

        $step! {
            fn wake_op_input<O: Inputs>(ops: &mut O, a: [usize; 6], limit: usize,
                                        private: bool) -> (out: Result<Prepared, i32>)
            [
                ensures
                    final(ops).input() == old(ops).input(),
                    (out, final(ops).reads()) == wake_op_spec(old(ops).input(),
                        old(ops).reads(), a, limit, private),
            ]
            {
                let first = a[0];
                let second = a[4];
                let encoded = a[5] as u32;
                if first >= limit {
                    return Err(14);
                }
                if !private {
                    ops.word(first)?;
                }
                $facts! { aligned_word(second); }
                if second & 3 != 0 {
                    return Err(22);
                }
                if second >= limit {
                    return Err(14);
                }

                let old = ops.word(second)?;
                let next = updated(encoded, old)?;
                let one = ops.key(first, private);
                let two = ops.key(second, private);
                ops.store(second, next)?;
                // Unknown comparisons fail after the update, before either wake.
                let limit_two = if compare_old(encoded, old)? { wake_limit(a[3]) } else { 0 };
                Ok(Prepared::WakeOp(one, two, wake_limit(a[2]), limit_two))
            }
        }

        $step! {
            fn wake_op_queues(tasks: &mut [Task; TASKS], one: Identity, two: Identity,
                              first: usize, second: usize, now: Clock) -> (out: usize)
            [
                ensures paired_wakes(sampled(old(tasks)@, now), final(tasks)@,
                                     one, two, first, second, out),
            ]
            {
                expire_all(tasks, now);
                $facts!(snapshot fresh, tasks);
                let a = wake_many(tasks, one, u32::MAX, first);
                $facts!(snapshot middle, tasks);
                let b = wake_many(tasks, two, u32::MAX, second);
                $facts! {
                    two_batches(fresh@, middle@, tasks@, one, two, first, second, a, b);
                }
                a + b
            }
        }
    };
}
