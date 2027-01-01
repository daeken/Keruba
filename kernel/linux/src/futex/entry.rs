//! One CPU 0 futex turn. A saved wait owns the retry even if the incoming
//! registers now describe a different operation. Only a fresh call can
//! follow pointers, and its single time sample follows the last read.
macro_rules! entry_source {
    ($step:ident, $reader:ident) => {
        $step! {
            fn enter(k: &mut Kernel, a: [usize; 6], limit: usize)
                -> (out: core::result::Result<usize, i32>)
            [
                requires old(k).current < TASKS,
                ensures turn(old(k), final(k), a, limit, out),
            ]
            {
                let slot = k.current;
                if k.tasks[slot].pending.futex.is_some() {
                    let now = k.futex_clock();
                    return resume(&mut k.tasks[slot].pending.futex, now);
                }

                let request = prepare($reader!(k), a, limit);
                let now = k.futex_clock();
                apply(&mut k.tasks, &mut k.futex_seq, slot, request, now)
            }
        }

        $step! {
            fn enter_typed(k: &mut Kernel, num: usize, a: [usize; 6], limit: usize)
                -> (out: core::result::Result<usize, i32>)
            [
                requires old(k).current < TASKS,
                ensures typed_turn(old(k), final(k), num, a, limit, out),
            ]
            {
                // A parked wait owns this retry, even if the registers
                // now point at different or unreadable descriptors.
                if k.tasks[k.current].pending.futex.is_some() {
                    return enter(k, a, limit);
                }
                let mapped = typed_request($reader!(k), num, a)?;
                if num == 454 && a[2] as u32 == 0 {
                    // A typed zero limit validates the request but must
                    // not use the legacy wake-at-least-one rule.
                    prepare($reader!(k), mapped, limit)?;
                    return Ok(0);
                }
                enter(k, mapped, limit)
            }
        }
    };
}
