use super::*;
use crate::{Registers, State, TASKS, Task, Tick, Tty, Uart, io, mount, net, scheduler, system};
use keruba_linux::{
    fd::Files,
    layout::PAGE,
    vfs::{self, ROOT, Vfs},
};

const USER: usize = 0x1800_0000;

fn kernel(arena: &mut [u8]) -> Kernel<'_> {
    let mut memory = memory::test_bank();
    let mut space = memory.space().unwrap();
    memory
        .map(&mut space, USER, USER + PAGE, memory::Perm::Write, &[])
        .unwrap();
    memory.activate(&space);
    let mut fs = Vfs::new(arena);
    fs.insert_newc(vfs::NewcEntry {
        path: b"init",
        data: b"",
        mode: vfs::S_IFREG | 0o755,
        uid: 0,
        gid: 0,
        major: 0,
        minor: 0,
    })
    .unwrap();
    let (_, exe) = fs.lookup_named(ROOT, b"/init", true).unwrap();
    fs.retain_executable(exe.as_ref().unwrap()).unwrap();
    fs.retain(ROOT).unwrap();
    let mut tasks = [const { Task::empty() }; TASKS];
    tasks[0] = Task {
        state: State::Live,
        pid: 1,
        sid: 1,
        pgid: 1,
        context: Some(memory.bind(space, Registers::default())),
        exe,
        ..Task::empty()
    };
    let mut tables = crate::resources::Pool::new();
    tasks[0].fd_table = tables.put(tables.vacant().unwrap(), crate::Fds::new());
    tables[tasks[0].fd_table].set_record_owner(1);
    Kernel {
        tables,
        memory,
        cpus: 1,
        stats: scheduler::Stats::new(memory::nanos()),
        audit: false,
        net: net::Offline,
        uart: Uart,
        tick: Tick,
        tty: Tty::serial(),
        tx: io::SerialTx::new(),
        fs,
        files: Files::new(),
        mounts: mount::Mounts::default(),
        tasks,
        current: 0,
        next_pid: 2,
        realtime_offset: 0,
        load: system::LoadAverage::new(memory::nanos()),
        hostname: system::INITIAL_HOSTNAME,
    }
}

#[test]
fn native_stat_and_open_use_the_x86_layout_and_flags() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    k.copyout(USER, b"/init\0/\0").unwrap();
    let out = USER + 16;
    assert_eq!(k.dispatch_x86(4, [USER, out, 0, 0, 0, 0]), Ok(0));
    let mut native = [0; 144];
    k.copyin(out, &mut native).unwrap();
    assert_eq!(&native[16..24], &1u64.to_le_bytes());
    assert_eq!(&native[24..28], &(vfs::S_IFREG | 0o755).to_le_bytes());
    assert_eq!(k.dispatch_x86(2, [USER, 0o200000, 0, 0, 0, 0]), Err(20));
    let fd = k.dispatch_x86(2, [USER + 6, 0o200000, 0, 0, 0, 0]).unwrap();
    assert_eq!(k.dispatch_x86(72, [fd, 3, 0, 0, 0, 0]), Ok(0o300000));
    assert_eq!(k.dispatch_x86(33, [fd, fd, 0, 0, 0, 0]), Ok(fd));
    assert_eq!(k.dispatch_x86(33, [63, 63, 0, 0, 0, 0]), Err(9));
}

#[test]
fn native_flock_retries_and_releases_open_description_locks() {
    const LOCK_EX: usize = 2;
    const LOCK_NB: usize = 4;
    const LOCK_UN: usize = 8;
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    k.copyout(USER, b"/init\0").unwrap();
    let first = k.dispatch_x86(2, [USER, 0, 0, 0, 0, 0]).unwrap();
    let second = k.dispatch_x86(2, [USER, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(k.dispatch_x86(73, [first, LOCK_EX, 0, 0, 0, 0]), Ok(0));
    assert_eq!(
        k.dispatch_x86(73, [second, LOCK_EX | LOCK_NB, 0, 0, 0, 0]),
        Err(11)
    );
    assert_eq!(
        k.dispatch_x86(73, [second, LOCK_EX, 0, 0, 0, 0]),
        Err(crate::RETRY)
    );
    assert_eq!(k.dispatch_x86(73, [first, LOCK_UN, 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.dispatch_x86(73, [second, LOCK_EX, 0, 0, 0, 0]), Ok(0));
}

#[test]
fn native_sethostname_updates_the_nodename_in_uname() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let name = b"native-host";
    k.copyout(USER, name).unwrap();
    assert_eq!(k.dispatch_x86(170, [USER, name.len(), 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.dispatch_x86(63, [USER, 0, 0, 0, 0, 0]), Ok(0));
    let mut nodename = [0; 65];
    k.copyin(USER + 65, &mut nodename).unwrap();
    assert_eq!(&nodename[..name.len()], name);
    assert_eq!(nodename[name.len()..], [0; 54]);
}

#[test]
fn native_clone_places_child_tid_and_tls_in_the_x86_operands() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let fs = USER + 256;
    let gs = USER + 512;
    let tls = USER + 768;
    let ctid = USER + 24;
    let clone_settls_child_settid = 17 | 0x80000 | 0x1000000;
    assert_eq!(
        k.dispatch_x86(158, [ARCH_SET_FS as usize, fs, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(
        k.dispatch_x86(158, [ARCH_SET_GS as usize, gs, 0, 0, 0, 0]),
        Ok(0)
    );
    let set_fs = ARCH_SET_FS as usize;
    assert_eq!(
        k.dispatch_x86(158, [set_fs, memory::USER_LIMIT, 0, 0, 0, 0]),
        Err(1)
    );
    assert_eq!(
        k.dispatch_x86(158, [ARCH_GET_FS as usize, USER, 0, 0, 0, 0]),
        Ok(0)
    );
    let mut old = [0; 8];
    k.copyin(USER, &mut old).unwrap();
    assert_eq!(usize::from_le_bytes(old), fs);

    assert_eq!(
        k.dispatch_x86(56, [clone_settls_child_settid, 0, 0, ctid, tls, 0]),
        Ok(2)
    );
    let child = k.tasks[1].ctx();
    let mut tid = [0; 4];
    k.memory.read(&child.space, ctid, &mut tid).unwrap();
    assert_eq!(i32::from_le_bytes(tid), 2);
    assert_eq!(child.regs.tls, tls);
    assert_eq!(child.regs.x[15], gs);
    assert_eq!(child.regs.x[0], 0);
    assert_eq!(k.task().ctx().regs.tls, fs);
}

#[test]
fn native_poll_and_select_preserve_the_original_relative_deadline() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    assert_eq!(
        k.dispatch_x86(7, [0, 0, u32::MAX as usize, 0, 0, 0]),
        Err(crate::RETRY)
    );
    assert_eq!(k.task().deadline, None);
    assert_eq!(k.dispatch_x86(7, [0, 0, 10, 0, 0, 0]), Err(crate::RETRY));
    assert_eq!(k.task().deadline, Some(memory::nanos() + 10_000_000));
    k.task_mut().deadline = None;

    let args = [0, 0, 0, 0, USER, 0];
    k.copyout(USER + 8, &5_000u64.to_le_bytes()).unwrap();
    assert_eq!(k.dispatch_x86(23, args), Err(crate::RETRY));
    assert_eq!(k.task().deadline, Some(memory::nanos() + 5_000_000));
    k.copyout(USER + 8, &2_000u64.to_le_bytes()).unwrap();
    assert_eq!(k.dispatch_x86(23, args), Err(crate::RETRY));
    assert_eq!(k.task().deadline, Some(memory::nanos() + 5_000_000));
    k.sleep_remainder_x86(23, args).unwrap();
    let mut remaining = [0; 8];
    k.copyin(USER + 8, &mut remaining).unwrap();
    assert_eq!(u64::from_le_bytes(remaining), 5_000);
    k.task_mut().deadline = Some(memory::nanos());
    assert_eq!(k.dispatch_x86(23, args), Ok(0));
    k.copyin(USER + 8, &mut remaining).unwrap();
    assert_eq!(u64::from_le_bytes(remaining), 0);
}
