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
    };
}
