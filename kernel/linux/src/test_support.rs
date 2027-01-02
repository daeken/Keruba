//! A live single-task kernel and a writable user page for syscall tests.
use crate::{
    Kernel, Registers, State, TASKS, Task, Tick, Tty, Uart, io, memory, mount, net, scheduler,
    system,
};
use keruba_linux::{
    fd,
    layout::PAGE,
    vfs::{self, ROOT, Result, Vfs},
};

pub(super) const USER: usize = 0x1800_0000;

#[cfg(not(keruba_network))]
pub(super) fn kernel(arena: &mut [u8]) -> Kernel<'_> {
    kernel_with_network(arena, net::Offline)
}

pub(super) fn kernel_with_network<'a>(arena: &'a mut [u8], net: net::Network<'a>) -> Kernel<'a> {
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
    let mut spaces = crate::resources::Pool::new();
    let (context, space) = memory.bind(space, Registers::default()).split();
    let mut processes = crate::Processes::new();
    tasks[0] = Task {
        state: State::Live,
        tid: 1,
        group: processes.insert(
            0,
            crate::Process {
                exe,
                ..crate::Process::new(1, 0)
            },
        ),
        context: Some(context),
        mm: spaces.put(spaces.vacant().unwrap(), crate::vm::Vm::new(space, 0)),
        ..Task::empty()
    };
    let mut tables = crate::resources::Pool::new();
    tasks[0].fd_table = tables.put_files(tables.vacant().unwrap(), crate::Fds::new());
    Kernel {
        #[cfg(keruba_xavier_raw)]
        blocks: crate::block::Blocks::empty(),
        tables,
        spaces,
        memory,
        cpus: 1,
        stats: scheduler::Stats::new(memory::nanos()),
        audit: false,
        net,
        uart: Uart,
        tick: Tick { stops: 0 },
        tty: Tty::serial(),
        tx: io::SerialTx::new(),
        fs,
        files: fd::Files::new(),
        mounts: mount::Mounts::default(),
        tasks,
        processes,
        current: 0,
        next_pid: 2,
        futex_seq: 0,
        realtime_offset: 0,
        load: system::LoadAverage::new(memory::nanos()),
        hostname: system::INITIAL_HOSTNAME,
    }
}

pub(super) fn install_next_image(k: &mut Kernel<'_>) {
    // The hosted test loads the image without running the fixture's code.
    let mut image = *include_bytes!("../../m3-fixture-probe/fixture/fixture");
    let machine: u16 = if cfg!(keruba_x86) { 62 } else { 183 };
    image[18..20].copy_from_slice(&machine.to_le_bytes());
    k.fs.insert_newc(vfs::NewcEntry {
        path: b"next",
        data: &image,
        mode: vfs::S_IFREG | 0o755,
        uid: 0,
        gid: 0,
        major: 0,
        minor: 0,
    })
    .unwrap();
}

pub(super) fn syscall(
    kernel: &mut Kernel<'_>,
    nr: (usize, usize),
    args: [usize; 6],
) -> Result<usize> {
    #[cfg(keruba_x86)]
    return kernel.dispatch_x86(nr.1, args);
    #[cfg(not(keruba_x86))]
    kernel.dispatch(nr.0, args)
}
