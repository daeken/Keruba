use super::*;
use crate::{
    memory::Perm,
    test_support::{USER, kernel, syscall},
};
use keruba_linux::{layout::PAGE, signal::SignalStack};

const STACK: (usize, usize) = (132, 131);
const RETURN: (usize, usize) = (139, 15);
const CLONE: (usize, usize) = (220, 56);
const HANDLER: usize = USER + PAGE;
const ALT: SignalStack = SignalStack {
    sp: USER + 2 * PAGE,
    flags: 0,
    size: 3 * PAGE,
};

fn prepare(k: &mut Kernel<'_>) {
    let mm = k.task().mm;
    let s = k.spaces[mm].space.as_mut().unwrap();
    k.memory
        .map(s, HANDLER, HANDLER + PAGE, Perm::Execute, &[])
        .unwrap();
    k.memory
        .map(s, ALT.sp, ALT.sp + ALT.size, Perm::Write, &[])
        .unwrap();
    let regs = &mut k.task_mut().ctx_mut().regs;
    regs.sp = USER + PAGE;
    regs.pc = HANDLER + 8;
    let action = Action {
        handler: HANDLER,
        restorer: HANDLER + 4,
        flags: signal::SA_ONSTACK | signal::SA_SIGINFO | signal::SA_RESTORER,
        ..Action::default()
    };
    k.set_action(10, action).unwrap();
    k.set_action(12, action).unwrap();
}

fn set_stack(k: &mut Kernel<'_>, stack: SignalStack) -> Result<usize, i32> {
    k.copyout(USER, &stack.encode()).unwrap();
    syscall(k, STACK, [USER, 0, 0, 0, 0, 0])
}

fn stack_status(k: &mut Kernel<'_>) -> SignalStack {
    assert_eq!(syscall(k, STACK, [0, USER + 32, 0, 0, 0, 0]), Ok(0));
    let mut bytes = [0; signal::STACK_BYTES];
    k.copyin(USER + 32, &mut bytes).unwrap();
    SignalStack::decode(&bytes)
}

fn deliver(k: &mut Kernel<'_>, signum: u8) -> usize {
    k.queue_local(k.current, SignalInfo::new(signum, 0))
        .unwrap();
    k.deliver();
    assert_eq!(k.task().ctx().regs.pc, HANDLER);
    k.task().ctx().regs.sp
}

#[test]
fn sigaltstack_reports_nests_and_restores_the_arm_stack() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    prepare(&mut k);
    assert_eq!(stack_status(&mut k), SignalStack::DISABLED);
    assert_eq!(
        set_stack(&mut k, SignalStack { size: 5119, ..ALT }),
        Err(12)
    );
    assert_eq!(set_stack(&mut k, SignalStack { size: 5120, ..ALT }), Ok(0));
    assert_eq!(set_stack(&mut k, ALT), Ok(0));
    assert_eq!(stack_status(&mut k), ALT);

    let first = deliver(&mut k, 10);
    assert_eq!(first + signal::FRAME_BYTES, ALT.sp + ALT.size);
    assert_eq!(stack_status(&mut k), SignalStack { flags: 1, ..ALT });
    assert_eq!(set_stack(&mut k, SignalStack::DISABLED), Err(1));
    let context = k.task().ctx().regs.x[2];
    let mut bytes = [0; signal::STACK_BYTES];
    k.copyin(context + 16, &mut bytes).unwrap();
    assert_eq!(SignalStack::decode(&bytes), ALT);

    let second = deliver(&mut k, 12);
    assert_eq!(second + signal::FRAME_BYTES, first);
    assert_eq!(syscall(&mut k, RETURN, [0; 6]), Err(RESUME));
    assert_eq!(k.task().ctx().regs.sp, first);
    assert_eq!(k.task().signals.mask(), 1 << 9);

    // The writable ucontext may change the registration on return to the main stack.
    let replacement = SignalStack {
        size: 2 * PAGE,
        ..ALT
    };
    k.copyout(context + 16, &replacement.encode()).unwrap();
    assert_eq!(syscall(&mut k, RETURN, [0; 6]), Err(RESUME));
    assert_eq!(k.task().ctx().regs.sp, USER + PAGE);
    assert_eq!(k.task().ctx().regs.pc, HANDLER + 8);
    assert_eq!(k.task().signals.mask(), 0);
    assert_eq!(stack_status(&mut k), replacement);
}

#[test]
fn sigaltstack_autodisarm_restores_a_valid_saved_registration() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    prepare(&mut k);
    let auto = SignalStack {
        flags: 1 << 31,
        ..ALT
    };
    assert_eq!(set_stack(&mut k, auto), Ok(0));
    deliver(&mut k, 10);
    assert_eq!(stack_status(&mut k), SignalStack::DISABLED);
    assert_eq!(syscall(&mut k, RETURN, [0; 6]), Err(RESUME));
    assert_eq!(stack_status(&mut k), auto);

    deliver(&mut k, 10);
    let context = k.task().ctx().regs.x[2];
    let invalid = SignalStack { flags: 4, ..ALT };
    k.copyout(context + 16, &invalid.encode()).unwrap();
    assert_eq!(syscall(&mut k, RETURN, [0; 6]), Err(RESUME));
    assert_eq!(k.task().ctx().regs.sp, USER + PAGE);
    assert_eq!(stack_status(&mut k), SignalStack::DISABLED);
}

#[test]
fn sigaltstack_follows_process_fork_and_is_clear_for_a_new_thread() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    assert_eq!(set_stack(&mut k, ALT), Ok(0));
    assert_eq!(syscall(&mut k, CLONE, [17, 0, 0, 0, 0, 0]), Ok(2));
    assert_eq!(k.tasks[1].signals.alternate_stack(), ALT);
    let thread = 0x10f00; // CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD
    assert_eq!(
        syscall(&mut k, CLONE, [thread, USER + PAGE, 0, 0, 0, 0]),
        Ok(3)
    );
    assert_eq!(k.tasks[2].signals.alternate_stack(), SignalStack::DISABLED);
    assert_eq!(stack_status(&mut k), ALT);
}
