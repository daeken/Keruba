//! Composition root for the external-initramfs image. All traps return to one
//! serialized dispatcher. A blocked syscall retains scalars, never a reference
//! into a user address space or a borrowed descriptor.
#![cfg_attr(not(test), no_std, no_main)]
#![cfg_attr(test, allow(dead_code, unused_imports))]
#![deny(unsafe_code)]

mod exec;
mod io;
mod memory;
mod mount;
#[cfg(keruba_network)]
mod net;
mod process;
mod procfs;
#[cfg(keruba_network)]
mod socket;
mod sysfs;
mod syssignal;
mod system;
#[cfg(keruba_network)]
mod virtio;
mod vm;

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

#[cfg(not(test))]
use arch_aarch64::{console::Uart, runtime::Tick};
use keruba_linux::{
    fd::{Fds, Files, Target},
    newc,
    signal::{SignalInfo, Signals},
    tty::Tty,
    vfs::{self, Node, ROOT, Result, Vfs},
};
use memory::{Context, Memory, Registers};
#[cfg(test)]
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
    pid: i32,
    ppid: i32,
    sid: i32,
    pgid: i32,
    context: Option<Context>,
    pending: Option<Call>,
    vfork_parent: Option<usize>,
    saved_regs: Option<Registers>,
    fds: Fds,
    cwd: Node,
    exe: Option<vfs::DirectoryEntry>,
    command: procfs::Command,
    usage: procfs::Usage,
    umask: u32,
    groups: system::Groups,
    signals: Signals,
    stop_event: Option<u32>,
    deadline: Option<u64>,
    saved_mask: Option<u64>,
    alarm: Option<u64>,
    alarm_interval: u64,
    clear_tid: usize,
    brk: usize,
    floor: usize,
    execed: bool,
}
impl Task {
    const fn empty() -> Self {
        Self {
            state: State::Free,
            pid: 0,
            ppid: 0,
            sid: 0,
            pgid: 0,
            context: None,
            pending: None,
            vfork_parent: None,
            saved_regs: None,
            fds: Fds::new(),
            cwd: ROOT,
            exe: None,
            command: procfs::Command::EMPTY,
            usage: procfs::Usage::EMPTY,
            umask: 0o022,
            groups: system::Groups::EMPTY,
            signals: Signals::new(),
            stop_event: None,
            deadline: None,
            saved_mask: None,
            alarm: None,
            alarm_interval: 0,
            clear_tid: 0,
            brk: 0,
            floor: 0,
            execed: false,
        }
    }
    fn ctx(&self) -> &Context {
        self.context.as_ref().expect("live context")
    }
    fn ctx_mut(&mut self) -> &mut Context {
        self.context.as_mut().expect("live context")
    }
}

struct Kernel<'a> {
    memory: Memory,
    audit: bool,
    net: net::Network<'a>,
    uart: Uart,
    tick: Tick,
    tty: Tty,
    tx: io::SerialTx,
    fs: Vfs<'a>,
    files: Files,
    mounts: mount::Mounts,
    tasks: [Task; TASKS],
    current: usize,
    next_pid: i32,
    realtime_offset: u64,
    load: system::LoadAverage,
    idle_ns: u64,
}
#[cfg(not(test))]
fn start(boot: memory::Boot) -> ! {
    let mut fs = Vfs::new(boot.files);
    let result = newc::unpack(boot.archive, |e| {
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
    });
    if let Err(e) = result {
        // The device owner already posted RX buffers during bootstrap.
        // Refusing the archive must stop those queues too.
        #[cfg(keruba_network)]
        {
            let (mut nic, mut rng) = boot.devices;
            nic.stop();
            rng.stop();
        }
        boot.memory.assert_drained();
        boot.uart
            .write_args(format_args!("Keruba boot refused newc {e:?}\n"));
        memory::poweroff()
    }
    let mut mem = boot.memory;
    if boot.audit {
        let (a, b, next) = mem.exercise();
        boot.uart.write_args(format_args!(
            "Keruba MMU A={} B={} reissued={} stale=denied zero=4096\n",
            a, b, next
        ));
    }
    #[cfg(keruba_network)]
    let mut storage = net::Storage::empty();
    #[cfg(keruba_network)]
    let mut net = net::Network::new(boot.devices, &mut storage);
    #[cfg(not(keruba_network))]
    let mut net = net::Offline;
    let mut args = exec::Arguments::new();
    args.push(b"/init").unwrap();
    args.finish_args();
    args.push(b"HOME=/").unwrap();
    args.push(b"TERM=linux").unwrap();
    let img = match exec::load(
        &mut mem,
        &fs,
        ROOT,
        b"/init",
        &args,
        net.seed().expect("process entropy"),
    ) {
        Ok(img) => img,
        Err(e) => {
            #[cfg(keruba_network)]
            net.stop();
            mem.assert_drained();
            boot.uart
                .write_args(format_args!("Keruba boot refused /init errno {e}\n"));
            memory::poweroff()
        }
    };
    let mut files = Files::new();
    let mut init = Task {
        state: State::Live,
        pid: 1,
        pgid: 1,
        sid: 1,
        context: Some(mem.bind(img.space, img.regs)),
        floor: img.brk,
        brk: img.brk,
        exe: Some(img.file),
        command: img.command,
        usage: procfs::Usage::new(),
        ..Task::empty()
    };
    fs.retain(ROOT).unwrap();
    fs.retain_executable(&img.file).unwrap();
    for fd in 0..3 {
        assert_eq!(
            files.install(&mut init.fds, Target::Console, 2, false),
            Ok(fd)
        )
    }
    boot.uart.write_args(format_args!(
        "Keruba EL0 /init entry={:#x} sp={:#x}\n",
        img.regs.pc, img.regs.sp
    ));
    let mut kernel = Kernel {
        memory: mem,
        audit: boot.audit,
        net,
        uart: boot.uart,
        tick: boot.tick,
        tty: Tty::serial(),
        tx: io::SerialTx::new(),
        fs,
        files,
        mounts: mount::Mounts::default(),
        tasks: [const { Task::empty() }; TASKS],
        current: 0,
        next_pid: 2,
        realtime_offset: (memory::realtime_seconds() * 1_000_000_000)
            .saturating_sub(memory::nanos()),
        load: system::LoadAverage::new(memory::nanos()),
        idle_ns: 0,
    };
    kernel.tasks[0] = init;
    kernel.run()
}

impl Kernel<'_> {
    fn task(&self) -> &Task {
        &self.tasks[self.current]
    }
    fn task_mut(&mut self) -> &mut Task {
        &mut self.tasks[self.current]
    }
    fn fd_target(&self, fd: i32) -> Result<Target> {
        self.files.target(&self.task().fds, fd)
    }
    fn at(&self, fd: i32, path: &[u8]) -> Result<Node> {
        if path.starts_with(b"/") {
            return Ok(ROOT);
        }
        if fd == -100 {
            return Ok(self.task().cwd);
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
        self.memory.read(&self.task().ctx().space, addr, out)
    }
    fn copyout(&mut self, addr: usize, data: &[u8]) -> Result<()> {
        self.memory
            .write(&self.tasks[self.current].ctx().space, addr, data)
    }
    fn check_write(&self, addr: usize, len: usize) -> Result<()> {
        self.memory.check(&self.task().ctx().space, addr, len, true)
    }
    fn cstr(&self, addr: usize, out: &mut [u8]) -> Result<usize> {
        self.memory.string(&self.task().ctx().space, addr, out)
    }
    fn executable(&self, addr: usize) -> bool {
        self.memory.executable(&self.task().ctx().space, addr)
    }

    fn run(&mut self) -> ! {
        let mut cursor = 0;
        // Only pause when every live task since the last completed syscall
        // or trip to EL0 has tried, and failed, to make progress.
        let mut blocked = [false; TASKS];
        loop {
            self.poll_input();
            let now = memory::nanos();
            self.sample_load(now);
            #[cfg(keruba_network)]
            self.net.poll(now);
            let mut next = None;
            for _ in 0..TASKS {
                let slot = cursor;
                cursor = (slot + 1) % TASKS;
                if self.tasks[slot].state == State::Live {
                    next = Some(slot);
                    break;
                }
            }
            if next.is_none_or(|i| blocked[i]) {
                self.flush_serial();
                let start = memory::nanos();
                self.tick.idle();
                self.idle_ns = self
                    .idle_ns
                    .saturating_add(memory::nanos().saturating_sub(start));
                blocked.fill(false);
                continue;
            }
            let i = next.unwrap();
            self.current = i;
            self.expire_alarm(i, now);
            let task = &mut self.tasks[i];
            self.memory.activate(&task.ctx().space);
            self.deliver();
            if self.task().state != State::Live {
                continue;
            }
            let pending = self.task_mut().pending.take();
            let call = if let Some(call) = pending {
                call
            } else {
                blocked.fill(false);
                let start = memory::nanos();
                let irq = self.memory.enter(self.tasks[i].ctx_mut());
                self.tasks[i].usage.charge_user(start);
                self.tasks[i].sample_command(&self.memory);
                self.flush_serial();
                if irq {
                    self.tick.acknowledge();
                    continue;
                }
                let r = &self.task().ctx().regs;
                if r.esr >> 26 != 0x15 {
                    let signal = match r.esr >> 26 {
                        0x20 | 0x24 => 11,
                        0x22 | 0x26 => 7,
                        0x3c => 5,
                        _ => 4,
                    };
                    let address = if signal == 11 { r.far } else { r.pc };
                    #[cfg(feature = "trace")]
                    self.uart.write_args(format_args!(
                        "Keruba fault pid={} esr={:#x} pc={:#x} far={:#x}\n",
                        self.task().pid,
                        r.esr,
                        r.pc,
                        r.far
                    ));
                    let info = SignalInfo::fault(signal, 1, address);
                    let task = self.task_mut();
                    if task.signals.mask() & (1 << (signal - 1)) != 0
                        || task.signals.action(signal).unwrap().handler == 1
                        || task.signals.queue(info).is_err()
                    {
                        self.exit_current(signal as u32);
                    }
                    continue;
                }
                Call {
                    num: r.x[8] as u32 as usize,
                    args: r.x[..6].try_into().unwrap(),
                }
            };
            #[cfg(feature = "trace")]
            if pending.is_none() {
                self.uart.write_args(format_args!(
                    "\n[{}] syscall {} ",
                    self.task().pid,
                    call.num
                ));
            }
            self.fs.set_now(self.now());
            self.fs.set_caller(i);
            let start = memory::nanos();
            let result = self.dispatch(call.num, call.args);
            self.tasks[i].usage.charge_kernel(start);
            if result == Err(RETRY) {
                blocked[i] = true;
            } else {
                blocked.fill(false);
            }
            #[cfg(feature = "trace")]
            if pending.is_none() || result != Err(RETRY) {
                self.uart.write_args(format_args!("{result:?}\n"));
            }
            match result {
                Err(RETRY) => self.task_mut().pending = Some(call),
                Err(RESUME) => {}
                result => {
                    let task = self.task_mut();
                    task.deadline = None;
                    let value = result.unwrap_or_else(|errno| (-(errno as isize)) as usize);
                    if task.state == State::Vfork {
                        task.saved_regs.as_mut().unwrap().x[0] = value;
                    } else {
                        task.ctx_mut().regs.x[0] = value
                    }
                }
            }
        }
    }
    fn dispatch(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        match num {
            40 => self.mount(a),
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
            | 439
            | 452 => self.fs_call(num, a),
            23..=25 | 29 | 57 | 59 | 63..=68 | 71..=73 => self.io_call(num, a),
            93 | 94 | 96 | 154..=157 | 172 | 173 | 178 | 220 | 221 | 260 | 281 => {
                self.process_call(num, a)
            }
            129..=139 => self.signal_call(num, a),
            214 | 215 | 222 | 226 => self.vm_call(num, a),
            #[cfg(keruba_network)]
            198..=212 | 242 | 278 => self.socket_call(num, a),
            _ => self.system_call(num, a),
        }
    }
}
