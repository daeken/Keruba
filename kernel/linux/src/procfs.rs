//! Render proc records from the serialized task table. Sample the original
//! argument region while the task's own user root is active. Reading proc
//! later does not require borrowing another task's mappings.
use crate::{Kernel, State, Task, memory};
use core::fmt::{self, Write};
use keruba_linux::{
    TASK_COMM_LEN,
    layout::PAGE,
    vfs::{Result, info::Info},
};

const MAX_ARGV: usize = 4096;
const TICK_NS: u64 = 10_000_000; // AT_CLKTCK = 100

#[derive(Clone, Copy)]
pub struct Command {
    name: [u8; TASK_COMM_LEN],
    start: usize,
    argv: [u8; MAX_ARGV],
    len: usize,
}
impl Command {
    pub const EMPTY: Self = Self {
        name: [0; TASK_COMM_LEN],
        start: 0,
        argv: [0; MAX_ARGV],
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
    pub fn charge_user(&mut self, start: u64) {
        self.user = self
            .user
            .saturating_add(memory::nanos().saturating_sub(start))
    }
    pub fn charge_kernel(&mut self, start: u64) {
        self.kernel = self
            .kernel
            .saturating_add(memory::nanos().saturating_sub(start))
    }
}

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

fn slice_at(data: &[u8], offset: u64, out: &mut [u8]) -> usize {
    let data = data.get(offset as usize..).unwrap_or_default();
    let n = out.len().min(data.len());
    out[..n].copy_from_slice(&data[..n]);
    n
}

impl Task {
    pub(crate) fn sample_command(&mut self, memory: &memory::Memory) {
        let space = &self.context.as_ref().expect("returning EL0 task").space;
        self.command
            .sample(|addr, out| memory.read(space, addr, out));
    }
    fn state_name(&self) -> &'static str {
        match self.state {
            State::Live if self.pending.is_none() => "R (running)",
            State::Live | State::Vfork => "S (sleeping)",
            State::Stopped => "T (stopped)",
            State::Zombie(_) => "Z (zombie)",
            State::Free => unreachable!("unpublished task"),
        }
    }
    fn rss(&self) -> usize {
        self.context.as_ref().map_or(0, |ctx| ctx.space.resident())
    }
    fn status(&self, text: &mut Text) -> fmt::Result {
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
            self.pid,
            self.pid,
            self.ppid
        )?;
        text.push(b"Uid:\t0\t0\t0\t0\nGid:\t0\t0\t0\t0\nGroups:\t")?;
        for id in self.groups.ids() {
            write!(text, "{id} ")?;
        }
        let kb = self.rss() * (PAGE / 1024);
        writeln!(text, "\nVmSize:\t{kb} kB\nVmRSS:\t{kb} kB\nThreads:\t1")?;
        writeln!(
            text,
            "SigPnd:\t{:016x}\nSigBlk:\t{:016x}",
            self.signals.pending(),
            self.signals.mask()
        )
    }
    fn stat(&self, text: &mut Text, tty: usize, fg: i32) -> fmt::Result {
        // Through field 24. All mappings are eager, so VSZ and RSS agree.
        write!(text, "{} (", self.pid)?;
        text.push(self.command.name())?;
        write!(
            text,
            ") {} {} {} {} {tty} {fg} 0 0 0 0 0 ",
            &self.state_name()[..1],
            self.ppid,
            self.pgid,
            self.sid
        )?;
        writeln!(
            text,
            "{} {} 0 0 20 0 1 0 {} {} {}",
            self.usage.user / TICK_NS,
            self.usage.kernel / TICK_NS,
            self.usage.start / TICK_NS,
            self.rss() * PAGE,
            self.rss()
        )
    }
}

impl Kernel<'_> {
    fn terminal(&self, sid: i32) -> (usize, i32) {
        if sid > 0 && self.tty.session == sid {
            (204 * 256 + 64, self.tty.fg)
        } else if let Some(id) = self.files.ptys.controlling(sid) {
            (136 * 256 + id, self.files.ptys.tty(id).unwrap().fg)
        } else {
            (0, -1)
        }
    }
    pub fn read_proc(&self, info: Info, offset: u64, out: &mut [u8]) -> Result<usize> {
        let mut text = Text::new();
        match info {
            Info::Process(_) | Info::Descriptors(_) => return Err(21),
            Info::Uptime => {
                let now = memory::nanos() / TICK_NS;
                let idle = self.idle_ns / TICK_NS;
                writeln!(
                    text,
                    "{}.{:02} {}.{:02}",
                    now / 100,
                    now % 100,
                    idle / 100,
                    idle % 100
                )
            }
            Info::Stat(i) => {
                let task = &self.tasks[i];
                let (tty, fg) = self.terminal(task.sid);
                task.stat(&mut text, tty, fg)
            }
            Info::Status(i) => self.tasks[i].status(&mut text),
            Info::Cmdline(i) => {
                let task = &self.tasks[i];
                if matches!(task.state, State::Zombie(_)) {
                    return Ok(0);
                }
                let c = &task.command;
                return Ok(slice_at(&c.argv[..c.len], offset, out));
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
        task.pid = 45;
        task.ppid = 21;
        task.sid = 6;
        task.pgid = 36;
        task.command = Command::new(b"/bin/real", 0x3000, b"custom\0");
        task.usage = Usage {
            start: 4 * TICK_NS,
            user: 7 * TICK_NS + 500,
            kernel: 11 * TICK_NS,
        };
        for (state, flag) in [
            (State::Live, "R"),
            (State::Stopped, "T"),
            (State::Zombie(0), "Z"),
        ] {
            task.state = state;
            let mut text = Text::new();
            task.stat(&mut text, 0, -1).unwrap();
            let record = std::str::from_utf8(&text.bytes[..text.len]).unwrap();
            assert_eq!(
                record,
                format!("45 (real) {flag} 21 36 6 0 -1 0 0 0 0 0 7 11 0 0 20 0 1 0 4 0 0\n")
            );
        }
    }
}
