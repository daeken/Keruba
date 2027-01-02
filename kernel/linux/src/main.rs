//! Boot Linux userspace from newc or ext4. All traps return to one
//! serialized dispatcher. A blocked syscall retains scalars, never a reference
//! into a user address space or a borrowed descriptor.
#![cfg_attr(not(test), no_std, no_main)]
#![cfg_attr(test, allow(dead_code, unused_imports))]
#![deny(unsafe_code)]

#[cfg(keruba_xavier_raw)]
mod block;
mod blocking;
#[cfg(feature = "large-root")]
mod cgroup;
#[cfg(feature = "diagnostics")]
mod diagnostics;
#[cfg(feature = "disk")]
mod disk;
#[cfg(feature = "xavier-kms")]
mod drm_runtime;
mod exec;
mod exec_stack;
mod futex;
mod io;
mod memfd;
mod memory;
mod mount;
#[cfg(keruba_network)]
mod net;
#[cfg(keruba_gv11b_gr)]
mod nvgpu_runtime;
#[cfg(keruba_gv11b_gr)]
mod prime_runtime;
mod priority;
mod process;
#[cfg(feature = "xavier-storage")]
#[path = "xavier/transport.rs"]
mod transport;
use process::{GroupId, Process, Processes};
mod procfs;
mod recipient;
#[cfg(keruba_gv11b_gr)]
mod render_runtime;
mod resources;
mod scheduler;
#[cfg(keruba_network)]
mod socket;
mod sysfs;
mod syssignal;
mod system;
#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod test_support;
#[cfg(keruba_network)]
mod unix;
#[cfg(feature = "xavier-capture")]
mod video;
#[cfg(any(keruba_network, feature = "disk"))]
mod virtio;
mod vm;
#[cfg(keruba_x86)]
mod x86_abi;
#[cfg(feature = "xavier-root")]
#[path = "xavier/root.rs"]
mod xavier_root;

#[cfg(not(keruba_network))]
mod net {
    pub struct Offline;
    pub type Network<'a> = Offline;
    impl Offline {
        pub fn close(&mut self, id: usize) {
            unreachable!("no socket provider for {id}")
        }
        pub fn seed(&mut self) -> Result<Option<[u8; 16]>, i32> {
            Ok(None)
        }
    }
}

#[cfg(not(any(test, keruba_x86, keruba_xavier)))]
use arch_aarch64::{console::Uart, runtime::Tick};
use keruba_linux::{
    fd::{Fds, Files, Target},
    newc,
    signal::Signals,
    tty::Tty,
    vfs::{self, Node, ROOT, Result, Vfs},
};
#[cfg(test)]
use memory::Registers;
use memory::{Memory, ThreadContext};
#[cfg(any(test, keruba_x86, keruba_xavier))]
use memory::{Tick, Uart};

const TASKS: usize = vfs::info::TASKS;
// Internal dispatcher outcomes, distinct from all positive errno values.
const RETRY: i32 = -1;
const RESUME: i32 = -2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Free,
    Live,
    Stopped,
    LeaderExited(u32),
    Zombie(u32),
    Vfork,
}
#[derive(Clone, Copy)]
struct Call {
    num: usize,
    args: [usize; 6],
}

struct Task {
    state: State,
    tid: i32,
    group: GroupId,
    context: Option<ThreadContext>,
    mm: resources::Key<vm::Vm>,
    affinity: usize,
    priority: priority::Priority,
    last_cpu: usize,
    has_run: bool,
    remote_pages: memory::PageStats,
    pending: blocking::Pending,
    vfork_parent: Option<(usize, i32)>,
    fd_table: resources::Key<Fds>,
    command: procfs::Command,
    usage: procfs::Usage,
    groups: system::Groups,
    caps: system::caps::Caps,
    signals: Signals,
    parent_death_signal: u8,
    clear_tid: usize,
    robust_head: usize,
}
impl Task {
    const fn empty() -> Self {
        Self {
            state: State::Free,
            tid: 0,
            group: GroupId::NONE,
            context: None,
            affinity: 1,
            priority: priority::Priority::NORMAL,
            last_cpu: 0,
            has_run: false,
            remote_pages: memory::PageStats::EMPTY,
            pending: blocking::Pending::EMPTY,
            vfork_parent: None,
            mm: resources::Key::NONE,
            fd_table: resources::Key::NONE,
            command: procfs::Command::EMPTY,
            usage: procfs::Usage::EMPTY,
            groups: system::Groups::EMPTY,
            caps: system::caps::Caps::INIT,
            signals: Signals::new(),
            parent_death_signal: 0,
            clear_tid: 0,
            robust_head: 0,
        }
    }
    fn ctx(&self) -> &ThreadContext {
        self.context.as_ref().expect("live context")
    }
    fn ctx_mut(&mut self) -> &mut ThreadContext {
        self.context.as_mut().expect("live context")
    }
}

struct Kernel<'a> {
    memory: Memory,
    #[cfg(keruba_gv11b_gr)]
    graphics: memory::Hardware,
    cpus: usize,
    stats: scheduler::Stats,
    audit: bool,
    net: net::Network<'a>,
    #[cfg(feature = "xavier-capture")]
    video: Option<video::Device>,
    #[cfg(keruba_xavier_raw)]
    blocks: block::Blocks<'a>,
    #[cfg(feature = "disk")]
    disk: disk::Disk<'a>,
    uart: Uart,
    tick: Tick,
    tty: Tty,
    tx: io::SerialTx,
    fs: Vfs<'a>,
    files: Files,
    tables: resources::Pool<Fds>,
    spaces: resources::Pool<vm::Vm>,
    mounts: mount::Mounts,
    tasks: [Task; TASKS],
    processes: Processes,
    current: usize,
    next_pid: i32,
    futex_seq: u64,
    realtime_offset: u64,
    load: system::LoadAverage,
    hostname: [u8; 64],
    #[cfg(feature = "disk")]
    hostname_epoch: u64,
}
#[cfg(not(test))]
fn start(boot: memory::Boot) -> ! {
    #[cfg(feature = "diagnostics")]
    diagnostics::start(boot.cpus);
    #[cfg(all(keruba_runtime, not(keruba_dynamic_disk)))]
    let mut fs = Vfs::new_heap(memory::pool_bytes);
    #[cfg(keruba_dynamic_disk)]
    let mut fs = Vfs::new_disk_heap(memory::pool_bytes);
    #[cfg(not(keruba_runtime))]
    let mut fs = Vfs::new(
        boot.files,
        #[cfg(keruba_separate_tables)]
        boot.vfs_tables,
    );
    // Give RAM devices the same UTC basis as later syscalls. They are
    // installed before the scheduler's first filesystem clock update.
    #[cfg(feature = "xavier-storage")]
    fs.set_now(system::split_time(
        memory::nanos().saturating_add(boot.realtime_offset),
    ));
    #[cfg(feature = "disk")]
    let mut block = boot.block;
    #[cfg(keruba_shared)]
    let mut block = disk::cache::Cached::new(&mut block, boot.read_cache);
    #[cfg(feature = "disk")]
    let mut disk = disk::Disk {
        #[cfg(not(feature = "xavier-root"))]
        media: &mut block,
        #[cfg(feature = "xavier-root")]
        media: block.media(),
        staging: boot.staging,
    };
    enum RootError {
        Archive(newc::Error),
        #[cfg(feature = "disk")]
        Disk(i32),
    }

    let load_archive = |fs: &mut Vfs<'_>| {
        newc::unpack(boot.archive, |e| {
            fs.insert_newc(vfs::NewcEntry {
                path: e.path,
                data: e.data,
                mode: e.mode,
                uid: e.uid,
                gid: e.gid,
                major: e.major,
                minor: e.minor,
            })
            .is_ok()
        })
        .map(|()| "/init")
        .map_err(RootError::Archive)
    };
    #[cfg(not(feature = "disk"))]
    let root = load_archive(&mut fs);
    #[cfg(feature = "disk")]
    let root = if let Some(readonly) = boot.disk_root {
        disk.mount(&mut fs, ROOT, readonly)
            .and_then(|()| fs.install_root_devices())
            .map(|()| "/sbin/init")
            .map_err(RootError::Disk)
    } else {
        load_archive(&mut fs)
    };
    let init_path = match root {
        Ok(path) => path,
        Err(error) => {
            match error {
                RootError::Archive(e) => boot
                    .uart
                    .write_args(format_args!("Keruba boot refused newc {e:?}\n")),
                #[cfg(feature = "disk")]
                RootError::Disk(e) => boot
                    .uart
                    .write_args(format_args!("Keruba boot refused ext4 errno {e}\n")),
            }
            // Bootstrap may already have posted network receive buffers.
            #[cfg(keruba_network)]
            {
                let mut devices = boot.devices;
                devices.stop();
            }
            #[cfg(feature = "disk")]
            if let Err(err) = disk.shutdown(&mut fs, &boot.uart) {
                boot.uart
                    .write_args(format_args!("Keruba disk shutdown errno {err}\n"));
            }
            boot.memory.assert_drained();
            memory::poweroff()
        }
    };
    let mut mem = boot.memory;
    if boot.audit {
        let (a, b, next) = mem.exercise();
        boot.uart.write_args(format_args!(
            "Keruba MMU A={} B={} reissued={} stale=denied zero=4096\n",
            a, b, next
        ));
    }
    #[cfg(keruba_network)]
    let mut storage = net::Storage::empty(boot.unix_buffers);
    #[cfg(keruba_network)]
    let mut net = net::Network::new(boot.devices, &mut storage);
    #[cfg(feature = "xavier-ethernet")]
    if net.physical() {
        match net.start_dhcp() {
            Ok(()) => boot.uart.write_line("Keruba eth0 DHCPv4 started"),
            Err(e) => boot
                .uart
                .write_args(format_args!("Keruba eth0 DHCPv4 errno {e}\n")),
        }
    }
    #[cfg(not(keruba_network))]
    let mut net = net::Offline;
    let mut args = exec::Arguments::new();
    args.push(init_path.as_bytes()).unwrap();
    args.finish_args();
    args.push(b"HOME=/").unwrap();
    args.push(b"TERM=linux").unwrap();
    let img = match net.seed().and_then(|seed| {
        exec::load(
            &mut mem,
            &mut fs,
            #[cfg(feature = "disk")]
            &mut disk,
            ROOT,
            init_path.as_bytes(),
            &args,
            seed,
        )
    }) {
        Ok(img) => img,
        Err(e) => {
            #[cfg(keruba_network)]
            net.stop();
            #[cfg(feature = "disk")]
            if let Err(err) = disk.shutdown(&mut fs, &boot.uart) {
                boot.uart
                    .write_args(format_args!("Keruba disk shutdown errno {err}\n"));
            }
            mem.assert_drained();
            boot.uart
                .write_args(format_args!("Keruba boot refused {init_path} errno {e}\n"));
            memory::poweroff()
        }
    };
    let mut files = Files::new();
    #[cfg(feature = "server-root")]
    files.boot_log(memory::nanos());
    let mut spaces = resources::Pool::new();
    let (context, space) = mem.bind(img.space, img.regs).split();
    let mut processes = Processes::new();
    let mut init = Task {
        state: State::Live,
        tid: 1,
        group: processes.insert(
            0,
            Process {
                exe: Some(img.file),
                ..Process::new(1, 0)
            },
        ),
        context: Some(context),
        mm: spaces.put(spaces.vacant().unwrap(), vm::Vm::new(space, img.brk)),
        affinity: (1 << boot.cpus) - 1,
        command: img.command,
        usage: procfs::Usage::new(),
        ..Task::empty()
    };
    fs.retain(ROOT).unwrap();
    fs.retain_executable(&img.file).unwrap();
    let mut tables = resources::Pool::new();
    init.fd_table = tables.put_files(tables.vacant().unwrap(), Fds::new());
    for fd in 0..3 {
        assert_eq!(
            files.install(
                &mut tables[init.fd_table],
                processes[init.group].nofile,
                Target::Console,
                2,
                false
            ),
            Ok(fd)
        )
    }
    boot.uart.write_args(format_args!(
        "Keruba {} {init_path} entry={:#x} sp={:#x}\n",
        if cfg!(keruba_x86) { "CPL3" } else { "EL0" },
        img.regs.pc,
        img.regs.sp
    ));
    // Only arm capture once the root and init have both loaded. Dropping
    // the device on an installation error stops the worker and C5 DMA.
    #[cfg(feature = "xavier-capture")]
    let video = boot.hdmi.and_then(|mut device| {
        fs.set_now(system::split_time(
            memory::nanos().saturating_add(boot.realtime_offset),
        ));
        match device.install(&mut fs) {
            Ok(()) => {
                boot.uart
                    .write_line("Keruba HDMI saved /dev/hdmi-boot.y4m live /dev/video0");
                Some(device)
            }
            Err(e) => {
                boot.uart
                    .write_args(format_args!("Keruba HDMI install errno {e}\n"));
                None
            }
        }
    });
    #[cfg(all(feature = "xavier-kms", not(test)))]
    let live_hdmi = {
        #[cfg(feature = "xavier-capture")]
        {
            video.is_some()
        }
        #[cfg(not(feature = "xavier-capture"))]
        {
            false
        }
    };
    #[cfg(keruba_gv11b_gr)]
    let graphics = memory::Hardware::new();
    #[cfg(all(feature = "xavier-kms", not(test)))]
    match files.input.install(&mut fs) {
        Ok(()) => boot.uart.write_line("Keruba input /dev/uinput evdev"),
        Err(e) => boot
            .uart
            .write_args(format_args!("Keruba input install errno {e}\n")),
    }
    #[cfg(all(feature = "xavier-kms", not(test)))]
    match memory::install_drm(
        &mut fs,
        live_hdmi,
        #[cfg(keruba_gv11b_gr)]
        graphics.clone(),
    ) {
        Ok(Some(device)) => {
            files.drm = Some(device);
            boot.uart
                .write_line("Keruba DRM /dev/dri/card0 HDMI-A-1 1920x1080 XR24 GV11B CE2");
        }
        Ok(None) => {}
        Err(e) => boot
            .uart
            .write_args(format_args!("Keruba DRM install errno {e}\n")),
    }
    #[cfg(keruba_gv11b_gr)]
    if let Some(rev) = memory::render_revision() {
        match fs.install_render() {
            Ok(node) => {
                files.render = Some(keruba_linux::nouveau::Render::new(node, rev));
                boot.uart
                    .write_line("Keruba DRM /dev/dri/renderD128 nouveau GV11B");
                match fs.install_nvgpu() {
                    Ok(nodes) => {
                        files.nvgpu = Some(keruba_linux::nvgpu::Driver::new(nodes));
                        boot.uart.write_line("Keruba GV11B Tegra control devices");
                    }
                    Err(e) => boot.uart.write_args(format_args!(
                        "Keruba Tegra control install errno {e}
"
                    )),
                }
            }
            Err(e) => boot
                .uart
                .write_args(format_args!("Keruba render install errno {e}\n")),
        }
    }
    mem.start_workers(boot.cpus);
    #[cfg(all(keruba_xavier, not(test)))]
    boot.uart.report_online(boot.cpus);
    if boot.cpus > 1 {
        boot.uart
            .write_args(format_args!("Keruba SMP online={}\n", boot.cpus));
    }
    #[cfg(keruba_xavier_raw)]
    #[allow(unused_mut)]
    let mut blocks = block::Blocks::empty();
    #[cfg(all(keruba_xavier_raw, not(test)))]
    let mut ports = boot.storage;
    #[cfg(all(keruba_xavier_raw, not(test)))]
    if let Some(media) = ports.as_mut() {
        media.open(&boot.uart, None);
        if let Err(e) = blocks.attach(media, &mut fs, |name, sectors, count| {
            boot.uart.write_args(format_args!(
                "Keruba {name} sectors={sectors} partitions={count} read_only=true\n"
            ));
        }) {
            let _ = blocks.stop();
            boot.uart
                .write_args(format_args!("Keruba disk setup failed errno {e}\n"));
            memory::poweroff();
        }
    }
    let mut kernel = Kernel {
        #[cfg(keruba_xavier_raw)]
        blocks,
        cpus: boot.cpus,
        stats: scheduler::Stats::new(memory::nanos()),
        memory: mem,
        #[cfg(keruba_gv11b_gr)]
        graphics,
        audit: boot.audit,
        #[cfg(feature = "disk")]
        disk,
        net,
        #[cfg(feature = "xavier-capture")]
        video,
        uart: boot.uart,
        tick: boot.tick,
        tty: Tty::serial(),
        tx: io::SerialTx::new(),
        fs,
        files,
        tables,
        spaces,
        mounts: mount::Mounts::new(boot.cmdline),
        processes,
        tasks: [const { Task::empty() }; TASKS],
        current: 0,
        next_pid: 2,
        futex_seq: 0,
        #[cfg(feature = "xavier-storage")]
        realtime_offset: boot.realtime_offset,
        #[cfg(not(feature = "xavier-storage"))]
        realtime_offset: (memory::realtime_seconds() * 1_000_000_000)
            .saturating_sub(memory::nanos()),
        load: system::LoadAverage::new(memory::nanos()),
        hostname: system::INITIAL_HOSTNAME,
        #[cfg(feature = "disk")]
        hostname_epoch: 0,
    };
    #[cfg(feature = "large-root")]
    {
        // Independent from AT_RANDOM. The boot ID remains stable when
        // proc is unmounted and mounted again.
        kernel.mounts.boot_id = kernel.net.seed().expect("boot ID entropy");
    }
    kernel.tasks[0] = init;
    #[cfg(feature = "diagnostics")]
    diagnostics::before_init(&kernel);
    kernel.run()
}

impl Kernel<'_> {
    fn task(&self) -> &Task {
        &self.tasks[self.current]
    }
    fn task_mut(&mut self) -> &mut Task {
        &mut self.tasks[self.current]
    }
    fn space(&self) -> &memory::Space {
        self.spaces[self.task().mm].space()
    }
    fn fds(&self) -> &Fds {
        &self.tables[self.task().fd_table]
    }
    fn fd_target(&self, fd: i32) -> Result<Target> {
        self.files.target(self.fds(), fd)
    }
    fn at(&self, fd: i32, path: &[u8]) -> Result<Node> {
        if path.starts_with(b"/") {
            return Ok(ROOT);
        }
        if fd == -100 {
            return Ok(self.process().cwd);
        }
        let Target::File(node) = self.fd_target(fd)? else {
            return Err(20);
        };
        if !path.is_empty() && self.fs.stat(node)?.mode & vfs::S_IFMT != vfs::S_IFDIR {
            return Err(20);
        }
        Ok(node)
    }
    fn copyin(&self, addr: usize, out: &mut [u8]) -> Result<()> {
        self.memory.read(self.space(), addr, out)
    }
    fn copyout(&mut self, addr: usize, data: &[u8]) -> Result<()> {
        self.memory
            .write(self.spaces[self.tasks[self.current].mm].space(), addr, data)
    }
    fn check_write(&self, addr: usize, len: usize) -> Result<()> {
        self.memory.check(self.space(), addr, len, true)
    }
    fn cstr(&self, addr: usize, out: &mut [u8]) -> Result<usize> {
        self.memory.string(self.space(), addr, out)
    }
    #[cfg(not(keruba_x86))]
    fn executable(&self, addr: usize) -> bool {
        self.memory.executable(self.space(), addr)
    }

    fn dispatch(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        let result = match num {
            #[cfg(feature = "disk")]
            5..=16 => self.fs_xattr(num, a),
            #[cfg(feature = "disk")]
            39 => {
                self.task().caps.require(system::caps::SYS_ADMIN)?;
                self.umount(a)
            }
            40 => {
                self.task().caps.require(system::caps::SYS_ADMIN)?;
                self.mount(a)
            }
            43 | 44 => self.fs_statfs(num, a),
            #[cfg(feature = "disk")]
            47 => self.fs_call(num, a),
            17
            | 34..=38
            | 45
            | 46
            | 48..=50
            | 52..=56
            | 61
            | 62
            | 78..=83
            | 88
            | 166
            | 267
            | 276
            | 291
            | 437
            | 439
            | 452 => self.fs_call(num, a),
            19..=22 | 74 | 85..=87 | 424 | 434 | 441 => self.event_call(num, a),
            #[cfg(feature = "large-root")]
            429..=432 | 442 => self.mount_api(num, a),
            #[cfg(feature = "disk")]
            26..=28 => self.inotify_call(num, a),
            23..=25 | 29 | 32 | 57 | 59 | 63..=73 | 286 | 287 => self.io_call(num, a),
            93..=96 | 154..=157 | 172 | 173 | 178 | 220 | 221 | 260 | 281 | 165 | 435 => {
                self.process_call(num, a)
            }
            129..=139 => self.signal_call(num, a),
            #[cfg(keruba_file_alias)]
            216 | 227 => self.vm_call(num, a),
            214 | 215 | 222 | 226 => self.vm_call(num, a),
            279 => self.memfd_create(a[0], a[1] as u32),
            #[cfg(keruba_network)]
            198..=212 | 242 | 278 => self.socket_call(num, a),
            #[cfg(keruba_net_client)]
            269 => self.socket_call(num, a),
            _ => self.system_call(num, a),
        };
        #[cfg(keruba_file_alias)]
        // A failed deferred write keeps the pages pinned for subsequent
        // sync calls. Never undo a completed syscall (including exec).
        let _ = self.memory.reap_shared(&mut self.fs, &mut self.disk);
        #[cfg(keruba_network)]
        self.reap_unix_rights();
        self.refresh_events();
        result
    }
}
