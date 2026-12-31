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
