use super::*;

impl Operation {
    fn restart(self, action: Action, untimed: bool) -> bool {
        restart::allowed(self.linux_number(), action.flags, untimed)
    }
}

fn native(arm: usize, x86: usize, offset: usize) -> Call {
    Call {
        num: if cfg!(keruba_x86) { x86 } else { arm },
        args: [21, 0x1800_0000, 2, offset, 17, 0],
    }
}

fn action() -> Action {
    Action {
        flags: signal::SA_RESTART,
        ..Action::default()
    }
}

#[test]
fn restart_policy_uses_the_decoded_operation_for_every_transfer_and_wait() {
    for (arm, x86) in [
        (63, 0),
        (64, 1),
        (65, 19),
        (66, 20),
        (67, 17),
        (68, 18),
        (69, 295),
        (70, 296),
        (71, 40),
        (286, 327),
        (287, 328),
        (25, 72),
        (32, 73),
        (95, 247),
        (260, 61),
        (202, 43),
        (203, 42),
        (206, 44),
        (207, 45),
        (211, 46),
        (212, 47),
        (242, 288),
        #[cfg(all(keruba_network, feature = "bootstrap"))]
        (269, 307),
    ] {
        for offset in [0, usize::MAX] {
            let op = native(arm, x86, offset).operation();
            assert!(op.restart(action(), false), "{arm} {x86} {op:?}");
            assert!(!op.restart(Action::default(), false));
        }
    }
    for (arm, x86) in [
        (22, 232),
        (72, 270),
        (73, 271),
        (101, 35),
        (115, 230),
        (133, 130),
        (137, 128),
    ] {
        assert!(!native(arm, x86, 0).operation().restart(action(), true));
    }
    #[cfg(keruba_x86)]
    for num in [7, 23, 34] {
        assert!(!native(0, num, 0).operation().restart(action(), true));
    }
    let legacy = native(98, 202, 0).operation();
    let typed = native(455, 455, 0).operation();
    for untimed in [false, true] {
        assert_eq!(legacy.restart(action(), untimed), untimed);
        assert!(typed.restart(action(), untimed));
        for operation in [legacy, typed] {
            assert!(!operation.restart(Action::default(), untimed));
        }
    }
}

#[test]
fn offset_sentinel_decodes_to_ordinary_vectors_but_leaves_the_native_call_intact() {
    let mut pending = Pending::EMPTY;
    for (arm, x86, offset, number) in [
        (286, 327, usize::MAX, 65),
        (287, 328, usize::MAX, 66),
        (286, 327, 0, 69),
        (287, 328, 0, 70),
    ] {
        let call = native(arm, x86, offset);
        pending.deadline = Some(444);
        pending.park(call);
        assert_eq!(pending.blocked.unwrap().operation, Operation::Linux(number));
        let retry = pending.take().unwrap();
        assert_eq!(retry.args, call.args);
        assert_eq!(retry.num, call.num);
        assert_eq!(pending.deadline, Some(444));
    }
}

#[cfg(not(any(feature = "disk", keruba_network)))]
fn check_native_restart(task: &Task, call: Call) {
    let regs = &task.ctx().regs;
    #[cfg(keruba_x86)]
    {
        assert_eq!(regs.pc, 0x4000 - 2);
        assert_eq!(regs.x[0], call.num);
        assert_eq!(regs.x[1..7], call.args);
    }
    #[cfg(not(keruba_x86))]
    {
        assert_eq!(regs.pc, 0x4000 - 4);
        assert_eq!(regs.x[8], call.num);
        assert_eq!(regs.x[..6], call.args);
    }
}

#[cfg(not(any(feature = "disk", keruba_network)))]
#[test]
fn repeated_interruptions_rewind_only_the_native_instruction_and_arguments() {
    let mut arena = [0; 4096];
    let mut k = crate::test_support::kernel(&mut arena);
    for (arm, x86) in [(65, 19), (66, 20), (286, 327), (287, 328)] {
        let call = native(arm, x86, usize::MAX);
        for restart in [true, true, false] {
            let task = k.task_mut();
            task.ctx_mut().regs.pc = 0x4000;
            task.ctx_mut().regs.x[0] = 0;
            task.pending.park(call);
            k.interrupt_pending(if restart { action() } else { Action::default() })
                .unwrap();
            assert!(k.task().pending.is_none());
            let regs = &k.task().ctx().regs;
            if restart {
                check_native_restart(k.task(), call);
            } else {
                assert_eq!(regs.pc, 0x4000);
                assert_eq!(regs.x[0], (-4isize) as usize);
            }
        }
    }
}

#[cfg(not(any(feature = "disk", keruba_network)))]
#[test]
fn signal_consumes_each_real_wait_before_return_or_native_restart() {
    use crate::test_support::{USER, kernel};
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let limit = USER + 16;
    k.copyout(limit, &60u64.to_le_bytes()).unwrap();
    for typed in [false, true] {
        for timeout in [0, limit] {
            for restart in [false, true] {
                let mut call = if typed {
                    native(455, 455, 0)
                } else {
                    native(98, 202, 0)
                };
                call.args = if typed {
                    [USER, 0, 1, 2, timeout, 1]
                } else {
                    // Legacy FUTEX_WAIT_BITSET with an absolute monotonic deadline.
                    [USER, 9, 0, timeout, 0, 1]
                };
                let result = if typed {
                    k.typed_futex(455, call.args)
                } else {
                    k.futex(call.args)
                };
                assert_eq!(result, Err(crate::RETRY));
                assert!(k.task().pending.futex.is_some());
                k.task_mut().pending.park(call);
                k.task_mut().ctx_mut().regs.pc = 0x4000;
                let flags = signal::SA_SIGINFO | if restart { signal::SA_RESTART } else { 0 };
                k.interrupt_pending(Action {
                    flags,
                    ..Action::default()
                })
                .unwrap();
                assert!(k.task().pending.is_none());
                assert!(k.task().pending.futex.is_none());
                let regs = &k.task().ctx().regs;
                if restart && (typed || timeout == 0) {
                    check_native_restart(k.task(), call);
                } else {
                    assert_eq!(regs.pc, 0x4000);
                    assert_eq!(regs.x[0], (-4isize) as usize);
                }
                assert_eq!(k.futex([USER, 1, 1, 0, 0, 0]), Ok(0));
            }
        }
    }
}

#[cfg(not(any(feature = "disk", keruba_network)))]
#[test]
fn signal_restarts_at_zero_but_never_wraps_the_program_counter() {
    let mut arena = [0; 4096];
    let mut k = crate::test_support::kernel(&mut arena);
    let call = native(286, 327, usize::MAX);
    let length = if cfg!(keruba_x86) { 2 } else { 4 };
    let sentinels = core::array::from_fn(|i| usize::MAX - i);
    for pc in 0..=length {
        for restart in [false, true] {
            let task = k.task_mut();
            task.pending.park(call);
            task.pending.deadline = Some(23);
            let regs = &mut task.ctx_mut().regs;
            regs.pc = pc;
            regs.x = sentinels;
            let result = k.interrupt_pending(if restart { action() } else { Action::default() });
            let task = k.task();
            assert!(task.pending.is_none());
            assert_eq!(task.pending.deadline, None);
            let regs = &task.ctx().regs;
            let mut expected = sentinels;
            if !restart {
                assert_eq!(result, Ok(()));
                expected[0] = (-4isize) as usize;
                assert_eq!(regs.pc, pc);
            } else if pc < length {
                assert_eq!(result, Err(14));
                assert_eq!(regs.pc, pc);
            } else {
                assert_eq!(result, Ok(()));
                assert_eq!(regs.pc, 0);
                if cfg!(keruba_x86) {
                    expected[0] = call.num;
                    expected[1..7].copy_from_slice(&call.args);
                } else {
                    expected[8] = call.num;
                    expected[..6].copy_from_slice(&call.args);
                }
            }
            assert_eq!(regs.x, expected);
        }
    }
}

#[test]
fn interrupted_result_preserves_pc_and_every_non_result_slot_on_both_abis() {
    let sentinels = core::array::from_fn(|i| 0x5555_aaa0 + i);
    for x86 in [false, true] {
        for error in [4, 14, i32::MAX, i32::MIN] {
            let mut pc = 1;
            let mut words = sentinels;
            let mut expected = sentinels;
            expected[0] = 0usize.wrapping_sub(error as usize);
            let result =
                restart::restore_interrupted(&mut pc, &mut words, x86, 455, [17; 6], Some(error));
            assert_eq!(result, Ok(()));
            assert_eq!(pc, 1);
            assert_eq!(words, expected);
        }
    }
}

#[test]
fn restart_preserves_every_unrelated_word_on_both_abis() {
    let sentinels = core::array::from_fn(|i| 0x5555_aaa0 + i);
    let args = [3, 97, 0, usize::MAX, 11, 64];
    for (x86, width, num, first) in [(false, 4, 8, 0), (true, 2, 0, 1)] {
        for initial in [0, width - 1, width, usize::MAX] {
            let mut pc = initial;
            let mut words = sentinels;
            let result = restart::restore_interrupted(&mut pc, &mut words, x86, 455, args, None);
            if initial < width {
                assert_eq!(result, Err(14));
                assert_eq!((pc, words), (initial, sentinels));
            } else {
                let mut expected = sentinels;
                expected[num] = 455;
                expected[first..first + 6].copy_from_slice(&args);
                assert_eq!(result, Ok(()));
                assert_eq!((pc, words), (initial - width, expected));
            }
        }
    }
}
