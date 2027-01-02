//! Render proc records from the serialized task table. Sample the original
//! argument region while the task's own user root is active. Reading proc
//! later does not require borrowing another task's mappings.
use crate::{
    Kernel, State, Task, memory,
    scheduler::{CpuTimes, Stats},
    system::{UTS_RELEASE, UTS_SYSNAME, UTS_VERSION},
};
use core::fmt::{self, Write};
use keruba_linux::{
    TASK_COMM_LEN,
    layout::PAGE,
    vfs::{
        Result,
        info::{Control, Info},
    },
};

#[cfg(keruba_network)]
mod net;
mod oom;
pub use oom::OomScoreAdj;

#[cfg(feature = "disk")]
#[path = "proc_mounts.rs"]
mod mounts;

#[cfg(feature = "large-root")]
fn boot_uuid(mut bytes: [u8; 16]) -> [u8; 37] {
    const HEX: &[u8] = b"0123456789abcdef";
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let mut out = [b'-'; 37];
    let mut at = 0;
    for (i, b) in bytes.into_iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            at += 1;
        }
        out[at] = HEX[(b >> 4) as usize];
        out[at + 1] = HEX[(b & 15) as usize];
        at += 2;
    }
    out[36] = b'\n';
    out
}

const MAX_ARGV: usize = 4096;
const TICK_NS: u64 = 10_000_000; // AT_CLKTCK = 100

#[derive(Clone, Copy)]
pub struct Command {
    name: [u8; TASK_COMM_LEN],
    start: usize,
    argv: [u8; MAX_ARGV],
    auxv: crate::exec::Auxv,
    len: usize,
}
impl Command {
    pub const EMPTY: Self = Self {
        name: [0; TASK_COMM_LEN],
        start: 0,
        argv: [0; MAX_ARGV],
        auxv: crate::exec::Auxv::EMPTY,
        len: 0,
    };
    pub fn new(path: &[u8], start: usize, argv: &[u8]) -> Self {
        let mut command = Self::EMPTY;
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or_default();
        command.set_name(name);
        command.start = start;
        command.len = argv.len().min(MAX_ARGV);
        command.argv[..command.len].copy_from_slice(&argv[..command.len]);
        command
    }
    pub(crate) fn with_auxv(mut self, auxv: crate::exec::Auxv) -> Self {
        self.auxv = auxv;
        self
    }
    pub(crate) fn set_name(&mut self, name: &[u8]) {
        let n = name.len().min(TASK_COMM_LEN - 1);
        self.name = [0; TASK_COMM_LEN];
        self.name[..n].copy_from_slice(&name[..n]);
    }
    pub(crate) fn comm(&self) -> [u8; TASK_COMM_LEN] {
        self.name
    }
    // Use only the bounds recorded by the loader, even if the program
    // rewrites the argv vector itself. Never extend a scan into the envp
    // strings or retain inaccessible bytes after a failed sample.
    fn sample(&mut self, read: impl FnOnce(usize, &mut [u8]) -> Result<()>) {
        if self.len != 0 && read(self.start, &mut self.argv[..self.len]).is_err() {
            self.argv[..self.len].fill(0);
            self.len = 0;
        }
    }
    fn name(&self) -> &[u8] {
        &self.name[..self.name.iter().position(|&b| b == 0).unwrap()]
    }
}

#[derive(Clone, Copy)]
pub struct Usage {
    start: u64,
    user: u64,
    kernel: u64,
}
impl Usage {
    pub const EMPTY: Self = Self {
        start: 0,
        user: 0,
        kernel: 0,
    };
    pub fn new() -> Self {
        Self {
            start: memory::nanos(),
            ..Self::EMPTY
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.user = self.user.saturating_add(other.user);
        self.kernel = self.kernel.saturating_add(other.kernel);
    }

    pub(crate) fn user_time_ns(self) -> u64 {
        self.user
    }

    pub(crate) fn cpu_time_ns(self) -> u64 {
        self.user.saturating_add(self.kernel)
    }

    /// Linux rusage starts with two 64-bit timevals. Counters for
    /// resources Keruba does not track are reported as zero.
    pub(crate) fn rusage(self) -> [u8; 144] {
        let mut result = [0; 144];
        for (time, field) in [self.user, self.kernel]
            .into_iter()
            .zip(result.as_chunks_mut::<16>().0.iter_mut())
        {
            field[..8].copy_from_slice(&(time / 1_000_000_000).to_le_bytes());
            field[8..].copy_from_slice(&(time % 1_000_000_000 / 1_000).to_le_bytes());
        }
        result
    }
    pub fn charge_user(&mut self, start: u64, end: u64) {
        self.user = self.user.saturating_add(end.saturating_sub(start))
    }
    pub fn charge_kernel(&mut self, start: u64) {
        self.kernel = self
            .kernel
            .saturating_add(memory::nanos().saturating_sub(start))
    }
}

#[cfg(feature = "xavier-root")]
mod maps;

struct Text {
    bytes: [u8; 2048],
    len: usize,
}
impl Text {
    fn new() -> Self {
        Self {
            bytes: [0; 2048],
            len: 0,
        }
    }
    fn push(&mut self, data: &[u8]) -> fmt::Result {
        let end = self.len + data.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(data);
        self.len = end;
        Ok(())
    }
}
impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push(s.as_bytes())
    }
}

pub(crate) fn slice_at(data: &[u8], offset: u64, out: &mut [u8]) -> usize {
    let data = data.get(offset as usize..).unwrap_or_default();
    let n = out.len().min(data.len());
    out[..n].copy_from_slice(&data[..n]);
    n
}

fn write_uts_control(text: &mut Text, control: Control) -> fmt::Result {
    let value = match control {
        Control::OsType => UTS_SYSNAME,
        Control::OsRelease => UTS_RELEASE,
        Control::Version => UTS_VERSION,
        _ => unreachable!("expected a UTS sysctl"),
    };
    writeln!(text, "{value}")
}

fn meminfo(text: &mut Text, (total, free): (u64, u64)) -> fmt::Result {
    // There is no swap or reclaimable cache in the user frame pool.
    // Like sysinfo, report only the memory available for user allocations.
    for (name, bytes) in [
        ("MemTotal:", total),
        ("MemFree:", free),
        ("MemAvailable:", free),
        ("Buffers:", 0),
        ("Cached:", 0),
        ("SwapCached:", 0),
        ("SwapTotal:", 0),
        ("SwapFree:", 0),
    ] {
        writeln!(text, "{name:<16}{:>8} kB", bytes / 1024)?;
    }
    Ok(())
}

fn cpuinfo(text: &mut Text, cpus: usize) -> fmt::Result {
    for cpu in 0..cpus {
        writeln!(text, "processor\t: {cpu}\n")?;
    }
    Ok(())
}

fn cpu_stat(text: &mut Text, stats: &Stats, cpus: usize, now: u64) -> fmt::Result {
    // Sum nanoseconds before rounding to the ABI tick. Leave classes
    // without separate accounting (nice, iowait, IRQs, guests) at zero.
    fn fields(text: &mut Text, time: CpuTimes) -> fmt::Result {
        writeln!(
            text,
            " {} 0 {} {} 0 0 0 0 0 0",
            time.user / TICK_NS,
            time.system / TICK_NS,
            time.idle / TICK_NS
        )
    }
    text.push(b"cpu ")?;
    fields(text, stats.total(cpus, now))?;
    for cpu in 0..cpus {
        write!(text, "cpu{cpu}")?;
        fields(text, stats.times(cpu, now))?;
    }
    Ok(())
}

fn affinity_list(text: &mut Text, affinity: usize) -> fmt::Result {
    let mut cpus = (0..usize::BITS)
        .filter(|&cpu| affinity & (1 << cpu) != 0)
        .peekable();
    while let Some(first) = cpus.next() {
        let mut last = first;
        while cpus.next_if_eq(&(last + 1)).is_some() {
            last += 1;
        }
        write!(text, "{first}")?;
        if first != last {
            write!(text, "-{last}")?;
        }
        if cpus.peek().is_some() {
            text.push(b",")?;
        }
    }
    text.push(b"\n")
}

impl Task {
    pub(crate) fn sample_command(&mut self, memory: &memory::Memory, space: &memory::Space) {
        self.command
            .sample(|addr, out| memory.read(space, addr, out));
    }
    fn state_name(&self) -> &'static str {
        match self.state {
            State::Live if self.pending.is_none() => "R (running)",
            State::Live | State::Vfork => "S (sleeping)",
            State::Stopped => "T (stopped)",
            State::Zombie(_) | State::LeaderExited(_) => "Z (zombie)",
            State::Free => unreachable!("unpublished task"),
        }
    }
    fn pages(&self, spaces: &crate::resources::Pool<crate::vm::Vm>) -> memory::PageStats {
        spaces
            .get(self.mm)
            .and_then(|vm| vm.space.as_ref())
            .map_or(self.remote_pages, memory::Space::pages)
    }
    fn status(
        &self,
        text: &mut Text,
        process: &crate::Process,
        pages: memory::PageStats,
    ) -> fmt::Result {
        text.push(b"Name:\t")?;
        for b in self.command.name() {
            match b {
                b'\n' => text.push(b"\\n")?,
                b'\\' => text.push(b"\\\\")?,
                _ => text.push(core::slice::from_ref(b))?,
            }
        }
        writeln!(
            text,
            "\nState:\t{}\nTgid:\t{}\nPid:\t{}\nPPid:\t{}",
            self.state_name(),
            process.pid,
            self.tid,
            process.ppid
        )?;
        text.push(b"Uid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nGroups:\t")?;
        for id in self.groups.ids() {
            write!(text, "{id} ")?;
        }
        let c = self.caps;
        write!(
            text,
            "\nCapInh:\t{:016x}\nCapPrm:\t{:016x}\nCapEff:\t{:016x}\nCapBnd:\t{:016x}\nCapAmb:\t{:016x}\nNoNewPrivs:\t{}",
            c.inheritable,
            c.permitted,
            c.effective,
            c.bounding,
            c.ambient,
            u8::from(c.no_new_privs)
        )?;
        let virtual_kb = pages.mapped * (PAGE / 1024);
        let resident_kb = pages.resident * (PAGE / 1024);
        writeln!(
            text,
            "\nVmSize:\t{virtual_kb} kB\nVmRSS:\t{resident_kb} kB\nThreads:\t{}",
            process.members.count().max(1)
        )?;
        writeln!(
            text,
            "SigPnd:\t{:016x}\nShdPnd:\t{:016x}\nSigBlk:\t{:016x}\nCpus_allowed:\t{:08x}",
            self.signals.pending(),
            process.dispositions.shared.pending(),
            self.signals.mask(),
            self.affinity
        )?;
        text.push(b"Cpus_allowed_list:\t")?;
        affinity_list(text, self.affinity)
    }
    fn stat(
        &self,
        text: &mut Text,
        process: &crate::Process,
        tty: usize,
        fg: i32,
        pages: memory::PageStats,
        usage: Usage,
    ) -> fmt::Result {
        // Field 23 is in bytes, field 24 in resident pages.
        write!(text, "{} (", self.tid)?;
        text.push(self.command.name())?;
        write!(
            text,
            ") {} {} {} {} {tty} {fg} 0 0 0 0 0 ",
            &self.state_name()[..1],
            process.ppid,
            process.pgid,
            process.sid
        )?;
        write!(
            text,
            "{} {} {} {} {} {} {} 0 {} {} {}",
            usage.user / TICK_NS,
            usage.kernel / TICK_NS,
            process.children.user / TICK_NS,
            process.children.kernel / TICK_NS,
            i32::from(self.priority.nice()) + 20,
            self.priority.nice(),
            process.members.count().max(1),
            self.usage.start / TICK_NS,
            pages.mapped * PAGE,
            pages.resident
        )?;
        // Keep the Linux field positions for the unreported fields before
        // processor (field 39).
        for _ in 25..39 {
            text.push(b" 0")?;
        }
        writeln!(text, " {}", self.last_cpu)
    }
}

#[cfg(keruba_network)]
fn net_dev(text: &mut Text, stats: Option<crate::net::LinkStats>) -> fmt::Result {
    text.push(b"Inter-|   Receive                                                |  Transmit\n")?;
    text.push(b" face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n")?;
    if let Some(stats) = stats {
        writeln!(
            text,
            "  eth0: {:7} {:7} 0 0 0 0 0 0 {:7} {:7} {} 0 0 0 0 0",
            stats.rx_bytes, stats.rx_packets, stats.tx_bytes, stats.tx_packets, stats.tx_errors
        )?;
    }
    Ok(())
}

impl Kernel<'_> {
    fn terminal(&self, process: &crate::Process) -> (usize, i32) {
        if !process.has_ctty {
            return (0, -1);
        }
        let sid = process.sid;
        if sid > 0 && self.tty.session == sid {
            let (major, minor) = keruba_linux::tty::SERIAL;
            ((major * 256 + minor) as usize, self.tty.fg)
        } else if let Some(id) = self.files.ptys.controlling(sid) {
            (136 * 256 + id, self.files.ptys.tty(id).unwrap().fg)
        } else {
            (0, -1)
        }
    }
    pub fn read_proc(&self, info: Info, offset: u64, out: &mut [u8]) -> Result<usize> {
        let mut text = Text::new();
        match info {
            Info::Process(_) | Info::Descriptors(_) | Info::Tasks => return Err(21),
            #[cfg(feature = "xavier-root")]
            Info::Maps(task) => return maps::read(self, task, offset, out),
            #[cfg(keruba_network)]
            Info::NetDirectory => return Err(21),
            #[cfg(keruba_network)]
            Info::NetDev => net_dev(&mut text, self.net.link_stats()),
            #[cfg(keruba_network)]
            Info::NetRoute => net::route(&mut text, self.net.ipv4_config()),
            #[cfg(keruba_network)]
            Info::NetPnp => net::pnp(&mut text, self.net.ipv4_config()),
            #[cfg(feature = "disk")]
            Info::Mounts => return mounts::read(&self.fs, &self.mounts, offset, out, false),
            #[cfg(feature = "large-root")]
            Info::MountInfo => return mounts::read(&self.fs, &self.mounts, offset, out, true),
            #[cfg(feature = "disk")]
            Info::Filesystems => {
                let supported: &[u8] = if cfg!(feature = "large-root") {
                    b"nodev\tproc\nnodev\tdevpts\nnodev\ttmpfs\nnodev\tdevtmpfs\nnodev\tsysfs\nnodev\tcgroup2\n\text4\n"
                } else if cfg!(feature = "xavier-root") {
                    b"nodev\tproc\nnodev\tdevpts\nnodev\ttmpfs\nnodev\tsysfs\n\text4\n"
                } else {
                    b"nodev\tproc\nnodev\tdevpts\nnodev\ttmpfs\n\text4\n"
                };
                return Ok(slice_at(supported, offset, out));
            }
            #[cfg(feature = "large-root")]
            Info::Cgroup(i) => return self.read_proc_cgroup(i, offset, out),
            Info::Control(control) => {
                #[cfg(feature = "large-root")]
                use keruba_linux::fd;
                match control {
                    Control::Directory => return Err(21),
                    #[cfg(feature = "large-root")]
                    Control::BootId => text.push(&boot_uuid(self.mounts.boot_id.ok_or(61)?)),
                    #[cfg(feature = "large-root")]
                    Control::Hostname => {
                        let end = self
                            .hostname
                            .iter()
                            .position(|&b| b == 0)
                            .unwrap_or(self.hostname.len());
                        text.push(&self.hostname[..end])
                            .and_then(|()| text.push(b"\n"))
                    }
                    Control::OsType | Control::OsRelease | Control::Version => {
                        write_uts_control(&mut text, control)
                    }
                    #[cfg(feature = "large-root")]
                    Control::PidMax => writeln!(text, "{}", i32::MAX),
                    #[cfg(feature = "large-root")]
                    Control::CapLastCap => writeln!(text, "{}", crate::system::caps::LAST),
                    #[cfg(feature = "large-root")]
                    Control::OpenFiles => writeln!(text, "{}", fd::MAX_FDS),
                    #[cfg(feature = "large-root")]
                    Control::FileMax => writeln!(text, "{}", fd::MAX_OFD),
                }
            }
            Info::KernelVersion => {
                writeln!(text, "{UTS_SYSNAME} version {UTS_RELEASE} {UTS_VERSION}")
            }
            Info::BootCommandLine => return Ok(slice_at(self.mounts.cmdline.line(), offset, out)),
            Info::CpuInfo => cpuinfo(&mut text, self.cpus),
            Info::MemInfo => meminfo(&mut text, self.memory.user_pool_bytes()),
            Info::CpuStat => cpu_stat(&mut text, &self.stats, self.cpus, memory::nanos()),
            Info::Uptime => {
                let ns = memory::nanos();
                let now = ns / TICK_NS;
                let idle = self.stats.total(self.cpus, ns).idle / TICK_NS;
                writeln!(
                    text,
                    "{}.{:02} {}.{:02}",
                    now / 100,
                    now % 100,
                    idle / 100,
                    idle % 100
                )
            }
            Info::Stat(i) | Info::ThreadStat(i) => {
                let task = &self.tasks[i];
                let process = &self.processes[task.group];
                let (tty, fg) = self.terminal(process);
                let usage = if matches!(info, Info::ThreadStat(_)) { task.usage } else { self.process_usage(task.group) };
                task.stat(&mut text, process, tty, fg, task.pages(&self.spaces), usage)
            }
            Info::Status(i) => self.tasks[i].status(&mut text, &self.processes[self.tasks[i].group], self.tasks[i].pages(&self.spaces)),
            Info::OomScoreAdj(i) => writeln!(text, "{}", self.processes[self.tasks[i].group].oom_score_adj.value()),
            Info::Cmdline(i) | Info::Auxv(i) => {
                let task = &self.tasks[i];
                if matches!(task.state, State::Zombie(_)) {
                    return Ok(0);
                }
                let c = &task.command;
                let bytes = match info {
                    Info::Auxv(_) => c.auxv.bytes(),
                    _ => &c.argv[..c.len],
                };
                return Ok(slice_at(bytes, offset, out));
            }
            Info::Comm(i) => text
                .push(self.tasks[i].command.name())
                .and_then(|()| text.push(b"\n")),
        }
        .map_err(|_| 75)?;
        Ok(slice_at(&text.bytes[..text.len], offset, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(keruba_network)]
    #[test]
    fn proc_net_dev_uses_linux_columns_and_omits_absent_interfaces() {
        let mut text = Text::new();
        net_dev(&mut text, None).unwrap();
        let headers = str::from_utf8(&text.bytes[..text.len]).unwrap();
        assert_eq!(headers.lines().count(), 2);
        assert!(headers.starts_with("Inter-|"));
        assert!(!headers.contains("eth0"));

        let mut text = Text::new();
        net_dev(
            &mut text,
            Some(crate::net::LinkStats {
                rx_bytes: u64::MAX,
                rx_packets: 123,
                tx_bytes: 456,
                tx_packets: 7,
                tx_errors: 1,
            }),
        )
        .unwrap();
        let mut chunk = [0; 13];
        let mut data = std::vec::Vec::new();
        loop {
            let n = slice_at(&text.bytes[..text.len], data.len() as u64, &mut chunk);
            if n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n]);
        }
        let output = str::from_utf8(&data).unwrap();
        let (name, counters) = output.lines().nth(2).unwrap().split_once(':').unwrap();
        assert_eq!(name.trim(), "eth0");
        let counters: std::vec::Vec<u64> = counters
            .split_ascii_whitespace()
            .map(|field| field.parse().unwrap())
            .collect();
        assert_eq!(
            counters,
            [u64::MAX, 123, 0, 0, 0, 0, 0, 0, 456, 7, 1, 0, 0, 0, 0, 0]
        );
        assert!(output.ends_with('\n'));
    }

    #[test]
    fn meminfo_uses_kib_and_can_be_read_in_chunks() {
        let mut text = Text::new();
        meminfo(&mut text, (256 << 20, 3 * PAGE as u64)).unwrap();
        let data = &text.bytes[..text.len];
        let mut buf = [0; 11];
        let mut read = std::vec::Vec::new();
        loop {
            let n = slice_at(data, read.len() as u64, &mut buf);
            if n == 0 {
                break;
            }
            read.extend_from_slice(&buf[..n]);
        }
        let lines = core::str::from_utf8(&read).unwrap();
        assert!(lines.ends_with('\n'));
        let mut rows = lines.lines();
        for (key, value) in [
            ("MemTotal:", "262144"),
            ("MemFree:", "12"),
            ("MemAvailable:", "12"),
            ("Buffers:", "0"),
            ("Cached:", "0"),
            ("SwapCached:", "0"),
            ("SwapTotal:", "0"),
            ("SwapFree:", "0"),
        ] {
            assert!(
                rows.next()
                    .unwrap()
                    .split_ascii_whitespace()
                    .eq([key, value, "kB"])
            );
        }
        assert_eq!(rows.next(), None);
    }

    #[test]
    fn uts_controls_render_uname_values_with_newlines_and_byte_offsets() {
        let mut fs = keruba_linux::vfs::Vfs::new(&mut []);
        let root = fs
            .mkdir(keruba_linux::vfs::ROOT, b"proc", 0o755, 0)
            .unwrap();
        fs.mount_proc(root).unwrap();
        for (path, value) in [
            (b"sys/kernel/ostype".as_slice(), UTS_SYSNAME),
            (b"sys/kernel/osrelease".as_slice(), UTS_RELEASE),
            (b"sys/kernel/version".as_slice(), UTS_VERSION),
        ] {
            let node = fs.lookup(root, path, true).unwrap();
            let Some(Info::Control(control)) = fs.info(node).unwrap() else {
                panic!("expected a UTS sysctl");
            };
            let mut text = Text::new();
            write_uts_control(&mut text, control).unwrap();
            let data = &text.bytes[..text.len];
            assert_eq!(data.strip_suffix(b"\n"), Some(value.as_bytes()));
            let mut tail = [0; 4];
            assert_eq!(slice_at(data, value.len() as u64, &mut tail), 1);
            assert_eq!(tail, [b'\n', 0, 0, 0]);
            assert_eq!(slice_at(data, data.len() as u64, &mut tail), 0);
        }
    }

    #[test]
    #[cfg(feature = "large-root")]
    fn boot_id_preserves_random_bits_and_marks_uuid_variant_and_version() {
        assert_eq!(
            &boot_uuid([0; 16]),
            b"00000000-0000-4000-8000-000000000000\n"
        );
        assert_eq!(
            &boot_uuid([0xff; 16]),
            b"ffffffff-ffff-4fff-bfff-ffffffffffff\n"
        );
    }

    #[test]
    fn renaming_a_task_keeps_argv_and_clears_the_old_suffix() {
        let mut cmd = Command::new(b"/bin/busybox", 4096, b"sh\0-i\0");
        cmd.set_name(b"/long/new/name/with/slashes");
        assert_eq!(cmd.name(), b"/long/new/name/");
        cmd.set_name(b"x");
        assert_eq!(cmd.comm()[0], b'x');
        assert_eq!(cmd.comm()[1..], [0; 15]);
        cmd.set_name(b"");
        assert_eq!(cmd.comm(), [0; 16]);
        assert_eq!(cmd.start, 4096);
        assert_eq!(&cmd.argv[..cmd.len], b"sh\0-i\0");
    }

    #[test]
    fn cmdline_prefix_is_nul_separated_and_never_includes_environment() {
        let cmd = Command::new(
            b"/tmp/my-executable-long",
            0x2000,
            b"prog\0one argument\0\0",
        );
        assert_eq!(cmd.name(), b"my-executable-l");
        let mut out = [0; 14];
        let argv = &cmd.argv[..cmd.len];
        assert_eq!(slice_at(argv, 5, &mut out), 14);
        assert_eq!(&out, b"one argument\0\0");
        assert_eq!(slice_at(argv, u64::MAX, &mut out), 0);
        assert_eq!(slice_at(argv, 0, &mut []), 0);
    }

    #[test]
    fn command_sample_observes_rewrites_without_following_user_pointers() {
        let mut c = Command::new(b"/bin/app", 0x2ffe, b"prog\0x\0");
        c.sample(|addr, out| {
            assert_eq!(addr, 0x2ffe);
            assert_eq!(out.len(), 7);
            out.copy_from_slice(b"other\0\0");
            Ok(())
        });
        assert_eq!(&c.argv[..c.len], b"other\0\0");
        assert_eq!(c.name(), b"app");
        c.sample(|_, _| Err(14));
        assert_eq!(c.len, 0);
        assert!(c.argv.iter().all(|&v| v == 0));

        let mut long = Command::new(b"/bin/b", 0x3000, &[5; MAX_ARGV + 1]);
        long.sample(|_, out| {
            assert_eq!(out.len(), MAX_ARGV);
            Ok(())
        });
    }

    #[test]
    fn stat_uses_100hz_ticks_and_reports_live_stopped_and_zombie() {
        let mut task = Task::empty();
        let mut process = crate::Process::new(45, 21);
        task.tid = process.pid;
        process.sid = 6;
        process.pgid = 36;
        task.command = Command::new(b"/bin/real", 0x3000, b"custom\0");
        task.usage = Usage {
            start: 4 * TICK_NS,
            user: 7 * TICK_NS + 500,
            kernel: 11 * TICK_NS,
        };
        for (state, flag, cpu) in [
            (State::Live, "R", 0),
            (State::Stopped, "T", 3),
            (State::Zombie(0), "Z", 3),
        ] {
            task.state = state;
            task.last_cpu = cpu;
            let mut text = Text::new();
            task.stat(
                &mut text,
                &process,
                0,
                -1,
                memory::PageStats::EMPTY,
                task.usage,
            )
            .unwrap();
            let record = std::str::from_utf8(&text.bytes[..text.len]).unwrap();
            let prefix =
                format!("45 (real) {flag} 21 36 6 0 -1 0 0 0 0 0 7 11 0 0 20 0 1 0 4 0 0 ");
            let processor_fields = record.strip_prefix(&prefix).unwrap();
            let expected = format!("{}{cpu}\n", "0 ".repeat(14));
            assert_eq!(processor_fields, expected);
        }
    }

    #[test]
    fn remote_task_rss_and_user_time_are_reported_without_a_local_context() {
        let mut task = Task::empty();
        task.state = State::Live;
        task.remote_pages = memory::PageStats {
            mapped: 9,
            resident: 5,
        };
        task.usage.charge_user(3 * TICK_NS, 6 * TICK_NS);
        task.usage.charge_user(8 * TICK_NS, 7 * TICK_NS);
        assert_eq!(task.usage.user, 3 * TICK_NS);
        assert_eq!(
            task.pages(&crate::resources::Pool::new()),
            task.remote_pages
        );
        let mut text = Text::new();
        task.status(
            &mut text,
            &crate::Process::new(1, 0),
            task.pages(&crate::resources::Pool::new()),
        )
        .unwrap();
        let record = std::str::from_utf8(&text.bytes[..text.len]).unwrap();
        let virtual_kb = 9 * (PAGE / 1024);
        let resident_kb = 5 * (PAGE / 1024);
        assert!(record.contains(&format!(
            "VmSize:\t{virtual_kb} kB\nVmRSS:\t{resident_kb} kB\n"
        )));
    }

    #[test]
    fn status_reports_contiguous_and_sparse_cpu_affinity() {
        let mut task = Task::empty();
        task.state = State::Live;
        for (affinity, expected) in [
            (0b0001, "Cpus_allowed:\t00000001\nCpus_allowed_list:\t0\n"),
            (0b1111, "Cpus_allowed:\t0000000f\nCpus_allowed_list:\t0-3\n"),
            (
                0b1101,
                "Cpus_allowed:\t0000000d\nCpus_allowed_list:\t0,2-3\n",
            ),
        ] {
            task.affinity = affinity;
            let mut text = Text::new();
            task.status(
                &mut text,
                &crate::Process::new(1, 0),
                task.pages(&crate::resources::Pool::new()),
            )
            .unwrap();
            assert!(text.bytes[..text.len].ends_with(expected.as_bytes()));
        }
    }

    #[test]
    fn cpu_stat_sums_before_rounding_and_emits_only_online_rows() {
        let mut text = Text::new();
        let stats = Stats::new(TICK_NS);
        cpu_stat(&mut text, &stats, 3, 2 * TICK_NS + TICK_NS / 2).unwrap();
        assert_eq!(
            &text.bytes[..text.len],
            b"cpu  0 0 2 3 0 0 0 0 0 0\ncpu0 0 0 2 0 0 0 0 0 0 0\n\
              cpu1 0 0 0 1 0 0 0 0 0 0\ncpu2 0 0 0 1 0 0 0 0 0 0\n"
        );
    }

    #[test]
    fn cpuinfo_lists_processors_and_supports_partial_reads() {
        let mut text = Text::new();
        cpuinfo(&mut text, 1).unwrap();
        assert_eq!(&text.bytes[..text.len], b"processor\t: 0\n\n");

        let mut text = Text::new();
        cpuinfo(&mut text, 4).unwrap();
        let data = &text.bytes[..text.len];
        assert_eq!(
            data,
            b"processor\t: 0\n\nprocessor\t: 1\n\nprocessor\t: 2\n\nprocessor\t: 3\n\n"
        );
        let mut tail = [0; 8];
        assert_eq!(slice_at(data, (data.len() - 3) as u64, &mut tail), 3);
        assert_eq!(&tail[..3], b"3\n\n");
        assert_eq!(slice_at(data, data.len() as u64, &mut tail), 0);
    }
}
