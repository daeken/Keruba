use super::*;
use crate::{Registers, State, TASKS, Task, Tick, Tty, Uart, io, mount, net, scheduler, system};
use keruba_linux::{layout::PAGE, vfs::Vfs};

const USER: usize = 0x1800_0000;

fn kernel(arena: &mut [u8]) -> Kernel<'_> {
    let mut memory = memory::test_bank();
    let mut space = memory.space().unwrap();
    memory
        .map(&mut space, USER, USER + PAGE, memory::Perm::Write, &[])
        .unwrap();
    memory.activate(&space);
    let mut tasks = [const { Task::empty() }; TASKS];
    tasks[0] = Task {
        state: State::Live,
        pid: 1,
        context: Some(memory.bind(space, Registers::default())),
        ..Task::empty()
    };
    Kernel {
        memory,
        cpus: 1,
        stats: scheduler::Stats::new(memory::nanos()),
        audit: false,
        net: net::Offline,
        uart: Uart,
        tick: Tick,
        tty: Tty::serial(),
        tx: io::SerialTx::new(),
        fs: Vfs::new(arena),
        files: fd::Files::new(),
        mounts: mount::Mounts::default(),
        tasks,
        current: 0,
        next_pid: 2,
        realtime_offset: 0,
        load: system::LoadAverage::new(memory::nanos()),
        hostname: system::INITIAL_HOSTNAME,
    }
}

fn syscall(kernel: &mut Kernel<'_>, nr: (usize, usize), args: [usize; 6]) -> Result<usize> {
    #[cfg(keruba_x86)]
    return kernel.dispatch_x86(nr.1, args);
    #[cfg(not(keruba_x86))]
    kernel.dispatch(nr.0, args)
}

fn register(
    kernel: &mut Kernel<'_>,
    poller: usize,
    operation: usize,
    source: usize,
    data: u64,
    mask: u32,
) {
    let mut raw = [0; EVENT_SIZE];
    raw[..4].copy_from_slice(&mask.to_le_bytes());
    raw[DATA_OFFSET..].copy_from_slice(&data.to_le_bytes());
    kernel.copyout(USER, &raw).unwrap();
    assert_eq!(
        syscall(kernel, (21, 233), [poller, operation, source, USER, 0, 0]),
        Ok(0)
    );
}

#[test]
fn native_eventfd_handles_retry_counter_limits_and_copy_size() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let fd = syscall(&mut kernel, (19, 290), [0, 0, 0, 0, 0, 0]).unwrap();
    let read = [fd, USER, 8, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (63, 0), read), Err(RETRY));

    let fd2 = syscall(&mut kernel, (23, 32), [fd, 0, 0, 0, 0, 0]).unwrap();
    let mut write = [fd2, USER + PAGE - 8, 8, 0, 0, 0];
    kernel.copyout(write[1], &u64::MAX.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut kernel, (64, 1), write), Err(EINVAL));
    kernel
        .copyout(write[1], &(u64::MAX - 1).to_le_bytes())
        .unwrap();
    write[2] = 9;
    assert_eq!(syscall(&mut kernel, (64, 1), write), Err(EINVAL));
    write[2] = 8;
    assert_eq!(syscall(&mut kernel, (64, 1), write), Ok(8));
    kernel.copyout(write[1], &1u64.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut kernel, (64, 1), write), Err(RETRY));

    assert_eq!(
        syscall(&mut kernel, (63, 0), [fd, USER, 7, 0, 0, 0]),
        Err(EINVAL)
    );
    assert_eq!(
        syscall(&mut kernel, (63, 0), [fd, write[1], 32, 0, 0, 0]),
        Ok(8)
    );
    let mut value = [0; 8];
    kernel.copyin(write[1], &mut value).unwrap();
    assert_eq!(u64::from_le_bytes(value), u64::MAX - 1);

    assert_eq!(
        syscall(
            &mut kernel,
            (25, 72),
            [fd2, 4, fd::O_NONBLOCK as usize, 0, 0, 0]
        ),
        Ok(0)
    );
    assert_eq!(syscall(&mut kernel, (63, 0), read), Err(11));
}

#[test]
fn native_epoll_layout_oneshot_masks_and_wait_timeout() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let source = syscall(&mut kernel, (19, 290), [0, 0, 0, 0, 0, 0]).unwrap();
    let poller = syscall(
        &mut kernel,
        (20, 291),
        [fd::O_CLOEXEC as usize, 0, 0, 0, 0, 0],
    )
    .unwrap();
    assert_eq!(
        syscall(&mut kernel, (25, 72), [poller, 1, 0, 0, 0, 0]),
        Ok(1)
    );
    let data = 0x0123_4567_89ab_cdef;
    let mask = u32::from(fd::POLLIN) | (1 << 30);
    register(&mut kernel, poller, 1, source, data, mask);
    let out = USER + 128;
    let wait = [poller, out, 1, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
    kernel.task_mut().deadline = None;
    let timeout = USER + 32;
    let mut raw_time = [0; 16];
    raw_time[8] = 5;
    kernel.copyout(timeout, &raw_time).unwrap();
    let sigmask = USER + 64;
    kernel.copyout(sigmask, &(1u64 << 9).to_le_bytes()).unwrap();
    let pwait = [poller, out, 1, timeout, sigmask, 8];
    assert_eq!(syscall(&mut kernel, (441, 441), pwait), Err(RETRY));
    assert_eq!(kernel.task().deadline, Some(memory::nanos() + 5));
    assert_eq!(kernel.task().signals.mask(), 1 << 9);

    kernel.copyout(USER + 96, &1u64.to_le_bytes()).unwrap();
    assert_eq!(
        syscall(&mut kernel, (64, 1), [source, USER + 96, 8, 0, 0, 0]),
        Ok(8)
    );
    kernel.copyout(out, &[0xaa; EVENT_SIZE]).unwrap();
    assert_eq!(syscall(&mut kernel, (441, 441), pwait), Ok(1));
    assert_eq!(kernel.task().signals.mask(), 0);
    assert!(kernel.task().saved_mask.is_none());
    let mut reported = [0; EVENT_SIZE];
    kernel.copyin(out, &mut reported).unwrap();
    assert_eq!(&reported[..4], &u32::from(fd::POLLIN).to_le_bytes());
    assert!(reported[4..DATA_OFFSET].iter().all(|&b| b == 0xaa));
    assert_eq!(&reported[DATA_OFFSET..], &data.to_le_bytes());
    kernel.copyin(timeout, &mut raw_time).unwrap();
    assert_eq!(raw_time[8], 5);

    kernel.task_mut().deadline = None;
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
    register(&mut kernel, poller, 3, source, 7, mask);
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
}

#[test]
fn native_epoll_copy_fault_preserves_unreported_ready_interests() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let poller = syscall(&mut kernel, (20, 291), [0; 6]).unwrap();
    for data in [1, 2] {
        let source = syscall(&mut kernel, (19, 290), [1, 0, 0, 0, 0, 0]).unwrap();
        register(
            &mut kernel,
            poller,
            1,
            source,
            data,
            u32::from(fd::POLLIN) | (1 << 31),
        );
    }
    let out = USER + PAGE - EVENT_SIZE;
    assert_eq!(
        syscall(&mut kernel, (22, 281), [poller, out, 2, 0, 0, 0]),
        Ok(1)
    );
    let mut data = [0; 8];
    kernel.copyin(out + DATA_OFFSET, &mut data).unwrap();
    assert_eq!(u64::from_le_bytes(data), 1);

    assert_eq!(
        syscall(&mut kernel, (22, 281), [poller, out + 1, 1, 0, 0, 0]),
        Err(EFAULT)
    );
    assert_eq!(
        syscall(&mut kernel, (22, 281), [poller, out, 1, 0, 0, 0]),
        Ok(1)
    );
    kernel.copyin(out + DATA_OFFSET, &mut data).unwrap();
    assert_eq!(u64::from_le_bytes(data), 2);
    assert_eq!(
        syscall(&mut kernel, (22, 281), [poller, out, 1, 0, 0, 0]),
        Ok(0)
    );
}

#[test]
fn signalfd_delivers_blocked_records_and_replaces_masks_across_dup() {
    use keruba_linux::signal::{SIG_BLOCK, SignalInfo};

    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let wanted = (1u64 << (17 - 1)) | (1 << (10 - 1));
    let mask = USER + 32;
    kernel.copyout(mask, &wanted.to_le_bytes()).unwrap();
    assert_eq!(
        syscall(
            &mut kernel,
            (135, 14),
            [SIG_BLOCK as usize, mask, 0, 8, 0, 0]
        ),
        Ok(0)
    );
    let flags = (fd::O_NONBLOCK | fd::O_CLOEXEC) as usize;
    assert_eq!(
        syscall(&mut kernel, (74, 289), [usize::MAX, mask, 7, flags, 0, 0]),
        Err(EINVAL)
    );
    let signal = syscall(&mut kernel, (74, 289), [usize::MAX, mask, 8, flags, 0, 0]).unwrap();
    let alias = syscall(&mut kernel, (23, 32), [signal, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(
        syscall(&mut kernel, (25, 72), [signal, 1, 0, 0, 0, 0]),
        Ok(1)
    );
    let out = USER + 1024;
    assert_eq!(
        syscall(&mut kernel, (63, 0), [alias, out, 127, 0, 0, 0]),
        Err(EINVAL)
    );
    assert_eq!(
        syscall(&mut kernel, (63, 0), [alias, out, 128, 0, 0, 0]),
        Err(11)
    );

    let poller = syscall(&mut kernel, (20, 291), [0; 6]).unwrap();
    register(
        &mut kernel,
        poller,
        1,
        signal,
        13,
        u32::from(fd::POLLIN) | (1 << 31),
    );
    kernel
        .task_mut()
        .signals
        .queue(SignalInfo::child(1, 42, 7, 23))
        .unwrap();
    let wait = [poller, out, 1, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));

    // A second matching signal wakes the edge-triggered interest while the first is still queued.
    kernel
        .task_mut()
        .signals
        .queue(SignalInfo::user(10, 0, 24, 12))
        .unwrap();
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    let last_record = USER + PAGE - SIGNALFD_RECORD;
    assert_eq!(
        syscall(&mut kernel, (63, 0), [alias, last_record, 256, 0, 0, 0]),
        Ok(128)
    );
    let mut record = [0; SIGNALFD_RECORD];
    kernel.copyin(last_record, &mut record).unwrap();
    assert_eq!(&record[..4], &10u32.to_le_bytes());
    assert_eq!(&record[12..20], &[24, 0, 0, 0, 12, 0, 0, 0]);
    assert_eq!(
        syscall(&mut kernel, (63, 0), [signal, out, 256, 0, 0, 0]),
        Ok(128)
    );
    kernel.copyin(out, &mut record).unwrap();
    assert_eq!(&record[..4], &17u32.to_le_bytes());
    assert_eq!(&record[8..20], &[1, 0, 0, 0, 42, 0, 0, 0, 7, 0, 0, 0]);
    assert_eq!(&record[40..44], &23i32.to_le_bytes());
    assert_eq!(kernel.task().signals.pending(), 0);

    let only_child = 1u64 << (17 - 1);
    kernel.copyout(mask, &only_child.to_le_bytes()).unwrap();
    assert_eq!(
        syscall(&mut kernel, (74, 289), [alias, mask, 8, 0, 0, 0]),
        Ok(alias)
    );
    kernel
        .task_mut()
        .signals
        .queue(SignalInfo::user(10, 0, 1, 0))
        .unwrap();
    assert_eq!(
        syscall(&mut kernel, (63, 0), [signal, out, 128, 0, 0, 0]),
        Err(11)
    );
    assert_eq!(kernel.task().signals.pending(), 1 << (10 - 1));
}

#[test]
fn signal_readiness_uses_registration_task_across_fork_and_pid_switch() {
    use keruba_linux::signal::{SIG_BLOCK, SignalInfo};

    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let wanted = 1u64 << (17 - 1);
    let mask = USER + 32;
    kernel.copyout(mask, &wanted.to_le_bytes()).unwrap();
    kernel
        .task_mut()
        .signals
        .set_mask(SIG_BLOCK, wanted)
        .unwrap();
    let signal = syscall(&mut kernel, (74, 289), [usize::MAX, mask, 8, 0, 0, 0]).unwrap();
    assert_eq!(
        syscall(&mut kernel, (63, 0), [signal, USER + 512, 128, 0, 0, 0]),
        Err(RETRY)
    );
    let poller = syscall(&mut kernel, (20, 291), [0; 6]).unwrap();
    register(&mut kernel, poller, 1, signal, 13, u32::from(fd::POLLIN));
    kernel.tasks[1].fds = kernel.files.fork(&kernel.tasks[0].fds).unwrap();
    kernel.tasks[1].state = State::Live;
    kernel.tasks[1].pid = 2;
    kernel.tasks[1].signals = kernel.tasks[0].signals.fork();
    kernel.tasks[1]
        .signals
        .queue(SignalInfo::child(1, 40, 0, 0))
        .unwrap();
    kernel.refresh_events();
    let wait = [poller, USER + 256, 1, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));

    kernel.tasks[0]
        .signals
        .queue(SignalInfo::child(1, 2, 0, 0))
        .unwrap();
    kernel.current = 1;
    kernel.refresh_events();
    assert_eq!(kernel.ready(signal as i32), Ok(fd::POLLIN));
    assert_eq!(kernel.ready(poller as i32), Ok(0));
    kernel.current = 0;
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
}

#[test]
fn timerfd_native_interval_and_cancellation_are_readable_through_epoll() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    let flags = fd::O_NONBLOCK as usize;
    let timer = syscall(&mut kernel, (85, 283), [1, flags, 0, 0, 0, 0]).unwrap();
    let poller = syscall(&mut kernel, (20, 291), [0; 6]).unwrap();
    register(&mut kernel, poller, 1, timer, 55, u32::from(fd::POLLIN));
    let spec_at = USER + 32;
    let old_at = USER + 64;
    let interval = 100_000_000;
    kernel
        .copyout(
            spec_at,
            &timer_spec_bytes(TimerSpec {
                interval,
                value: interval,
            }),
        )
        .unwrap();
    assert_eq!(
        syscall(&mut kernel, (86, 286), [timer, 1, spec_at, old_at, 0, 0]),
        Ok(0)
    );
    let mut old = [0xff; 32];
    kernel.copyin(old_at, &mut old).unwrap();
    assert_eq!(old, [0; 32]);
    let wait = [poller, USER + 128, 1, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    assert_eq!(
        syscall(&mut kernel, (87, 287), [timer, old_at, 0, 0, 0, 0]),
        Ok(0)
    );
    kernel.copyin(old_at, &mut old).unwrap();
    assert_eq!(
        old,
        timer_spec_bytes(TimerSpec {
            interval,
            value: interval
        })
    );
    let timer_alias = syscall(&mut kernel, (23, 32), [timer, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(syscall(&mut kernel, (57, 3), [timer, 0, 0, 0, 0, 0]), Ok(0));
    let read = [timer_alias, USER + 256, 8, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (63, 0), read), Ok(8));
    let mut count = [0; 8];
    kernel.copyin(read[1], &mut count).unwrap();
    assert_eq!(u64::from_le_bytes(count), 10);
    assert_eq!(syscall(&mut kernel, (63, 0), read), Err(11));
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));

    let wall = syscall(&mut kernel, (85, 283), [0, flags, 0, 0, 0, 0]).unwrap();
    register(
        &mut kernel,
        poller,
        1,
        wall,
        77,
        u32::from(fd::POLLIN) | (1 << 31),
    );
    kernel
        .copyout(
            spec_at,
            &timer_spec_bytes(TimerSpec {
                interval: 0,
                value: 3 * NS_PER_SEC,
            }),
        )
        .unwrap();
    assert_eq!(
        syscall(&mut kernel, (86, 286), [wall, 3, spec_at, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
    kernel.realtime_offset += 1;
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    assert_eq!(
        syscall(&mut kernel, (63, 0), [wall, read[1], 8, 0, 0, 0]),
        Err(125)
    );
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
}

#[test]
fn pidfd_keeps_process_identity_after_reap_and_task_slot_reuse() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    kernel.tasks[1].pid = 2;
    kernel.tasks[1].ppid = 1;
    kernel.tasks[1].state = State::Live;
    assert_eq!(syscall(&mut kernel, (434, 434), [0; 6]), Err(EINVAL));
    assert_eq!(syscall(&mut kernel, (434, 434), [3, 0, 0, 0, 0, 0]), Err(3));
    assert_eq!(
        syscall(&mut kernel, (434, 434), [2, 1, 0, 0, 0, 0]),
        Err(EINVAL)
    );
    let source = syscall(
        &mut kernel,
        (434, 434),
        [2, fd::O_NONBLOCK as usize, 0, 0, 0, 0],
    )
    .unwrap();
    let alias = syscall(&mut kernel, (23, 32), [source, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(
        syscall(&mut kernel, (25, 72), [source, 1, 0, 0, 0, 0]),
        Ok(1)
    );
    assert_eq!(kernel.pidfd_target(alias as i32), Ok((2, true)));
    let info = USER + 256;
    assert_eq!(
        syscall(&mut kernel, (95, 247), [3, alias, info, 4, 0, 0]),
        Err(11)
    );
    kernel.copyout(info, &[0xff; 128]).unwrap();
    assert_eq!(
        syscall(&mut kernel, (95, 247), [3, alias, info, 5, 0, 0]),
        Ok(0)
    );
    let mut wait_info = [0xff; 128];
    kernel.copyin(info, &mut wait_info).unwrap();
    assert_eq!(wait_info, [0; 128]);

    let poller = syscall(&mut kernel, (20, 291), [0; 6]).unwrap();
    let watch = u32::from(fd::POLLIN | 0x40);
    register(&mut kernel, poller, 1, source, 100, watch | (1 << 31));
    assert_eq!(kernel.pidfd_target(poller as i32), Err(9));
    let out = USER + 128;
    let wait = [poller, out, 1, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
    assert_eq!(
        syscall(&mut kernel, (57, 3), [source, 0, 0, 0, 0, 0]),
        Ok(0)
    );

    let reap_signal = 10;
    assert_eq!(
        syscall(&mut kernel, (424, 424), [alias, 0, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(kernel.tasks[1].signals.pending(), 0);
    assert_eq!(
        syscall(&mut kernel, (424, 424), [alias, 65, 0, 0, 0, 0]),
        Err(EINVAL)
    );
    assert_eq!(
        syscall(&mut kernel, (424, 424), [alias, reap_signal, 0, 0, 0, 0]),
        Ok(0)
    );
    let signal = kernel.tasks[1]
        .signals
        .take_matching(1 << (reap_signal - 1))
        .unwrap();
    assert_eq!(signal.code, 0);
    assert_eq!(&signal.payload[..4], &1i32.to_le_bytes());

    kernel.tasks[1].state = State::Zombie(0);
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    let mut raw = [0; EVENT_SIZE];
    kernel.copyin(out, &mut raw).unwrap();
    assert_eq!(&raw[..4], &watch.to_le_bytes());
    assert_eq!(&raw[DATA_OFFSET..], &100u64.to_le_bytes());

    kernel.tasks[1].state = State::Free;
    kernel.tasks[1].pid = 3;
    kernel.tasks[1].state = State::Live;
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(1));
    kernel.copyin(out, &mut raw).unwrap();
    assert_eq!(&raw[..4], &(watch | u32::from(fd::POLLHUP)).to_le_bytes());
    assert_eq!(kernel.ready(alias as i32), Ok(watch as u16 | fd::POLLHUP));
    assert_eq!(
        syscall(&mut kernel, (424, 424), [alias, reap_signal, 0, 0, 0, 0]),
        Err(3)
    );
    assert_eq!(kernel.tasks[1].signals.pending(), 0);
    assert_eq!(kernel.pidfd_target(alias as i32), Ok((2, true)));
    assert_eq!(syscall(&mut kernel, (57, 3), [alias, 0, 0, 0, 0, 0]), Ok(0));
    let new = syscall(&mut kernel, (434, 434), [3, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(kernel.pidfd_target(new as i32), Ok((3, false)));
    assert_eq!(syscall(&mut kernel, (22, 281), wait), Ok(0));
}

#[test]
fn pidfd_send_signal_validates_user_siginfo_without_privileged_spoofing() {
    let mut memory = [0; PAGE];
    let mut kernel = kernel(&mut memory);
    kernel.tasks[1].pid = 2;
    kernel.tasks[1].state = State::Live;
    let target = syscall(&mut kernel, (434, 434), [2, 0, 0, 0, 0, 0]).unwrap();
    let mut raw = [0; 48];
    raw[..4].copy_from_slice(&10u32.to_le_bytes());
    raw[8..12].copy_from_slice(&1i32.to_le_bytes());
    kernel.copyout(USER, &raw).unwrap();
    let args = [target, 10, USER, 0, 0, 0];
    assert_eq!(syscall(&mut kernel, (424, 424), args), Err(1));
    raw[8..12].copy_from_slice(&(-6i32).to_le_bytes());
    kernel.copyout(USER, &raw).unwrap();
    assert_eq!(syscall(&mut kernel, (424, 424), args), Err(1));
    assert_eq!(kernel.tasks[1].signals.pending(), 0);
    raw[8..12].copy_from_slice(&(-1i32).to_le_bytes());
    raw[24..32].copy_from_slice(&500u64.to_le_bytes());
    kernel.copyout(USER, &raw).unwrap();
    assert_eq!(
        syscall(&mut kernel, (424, 424), [target, 12, USER, 0, 0, 0]),
        Err(EINVAL)
    );
    assert_eq!(syscall(&mut kernel, (424, 424), args), Ok(0));
    let signal = kernel.tasks[1].signals.take_matching(1 << 9).unwrap();
    assert_eq!(signal.code, -1);
    assert_eq!(&signal.payload[8..16], &500u64.to_le_bytes());
}
