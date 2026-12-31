//! Bounded UNIX-98-style pseudoterminals over the shared TTY line discipline.
//! IDs are valid only while an owning master or slave OFD remains open.
use crate::fd::{POLLERR, POLLHUP, POLLIN, POLLOUT};
use crate::tty::Tty;
use crate::vfs::{NewcEntry, Node, ROOT, Vfs};

pub type Result<T> = core::result::Result<T, i32>;
const ENOENT: i32 = 2;
const EIO: i32 = 5;
const EBADF: i32 = 9;
const EAGAIN: i32 = 11;
const ENOSPC: i32 = 28;
const EOVERFLOW: i32 = 75;
pub const PTY_COUNT: usize = 4;
// One line kill, including two-column control characters, must be able
// to commit once the master drains prior output.
pub const OUTPUT_CAPACITY: usize = 6 * crate::tty::CAP;
const PATHS: [&[u8]; PTY_COUNT] = [b"dev/pts/0", b"dev/pts/1", b"dev/pts/2", b"dev/pts/3"];

struct Output {
    bytes: [u8; OUTPUT_CAPACITY],
    head: usize,
    len: usize,
}
impl Output {
    const fn new() -> Self {
        Self {
            bytes: [0; OUTPUT_CAPACITY],
            head: 0,
            len: 0,
        }
    }
    fn free(&self) -> usize {
        OUTPUT_CAPACITY - self.len
    }
    fn push(&mut self, b: u8) {
        assert!(self.len < OUTPUT_CAPACITY);
        let i = (self.head + self.len) % OUTPUT_CAPACITY;
        self.bytes[i] = b;
        self.len += 1;
    }
    fn read(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.len);
        for b in &mut out[..n] {
            *b = self.bytes[self.head];
            self.head = (self.head + 1) % OUTPUT_CAPACITY;
        }
        self.len -= n;
        n
    }
}
struct Slot {
    node: Node,
    master: bool,
    slaves: u32,
    ever_opened: bool,
    locked: bool,
    tty: Tty,
    output: Output,
}
pub struct Ptys {
    slave_mode: u32,
    slots: [Option<Slot>; PTY_COUNT],
}
impl Ptys {
    pub(crate) fn assert_drained(&self) {
        assert!(self.slots.iter().all(Option::is_none));
    }

    pub const fn new() -> Self {
        Self {
            slave_mode: 0o620,
            slots: [const { None }; PTY_COUNT],
        }
    }
    /// The devpts mount sets the mode for subsequently allocated slaves.
    pub fn set_slave_mode(&mut self, mode: u32) {
        self.slave_mode = mode & 0o777;
    }
    fn slot(&self, id: usize) -> Result<&Slot> {
        self.slots.get(id).and_then(Option::as_ref).ok_or(EBADF)
    }
    fn slot_mut(&mut self, id: usize) -> Result<&mut Slot> {
        self.slots.get_mut(id).and_then(Option::as_mut).ok_or(EBADF)
    }
    /// Create a locked master and its `/dev/pts/N` node. Existing user nodes
    /// are never adopted or replaced. This manager holds one VFS reference.
    pub fn master(&mut self, fs: &mut Vfs<'_>) -> Result<usize> {
        for id in 0..PTY_COUNT {
            if self.slots[id].is_some() {
                continue;
            }
            match fs.lookup(ROOT, PATHS[id], false) {
                Ok(_) => continue,
                Err(ENOENT) => {}
                Err(e) => return Err(e),
            }
            let entry = NewcEntry {
                path: PATHS[id],
                data: &[],
                mode: 0o020000 | self.slave_mode,
                uid: 0,
                gid: 5,
                major: 136,
                minor: id as u32,
            };
            #[cfg(feature = "large-root")]
            fs.insert_pty(entry)?;
            #[cfg(not(feature = "large-root"))]
            fs.insert_newc(entry)?;
            let node = fs.lookup(ROOT, PATHS[id], false)?;
            if let Err(e) = fs.retain(node) {
                let _ = fs.unlink(ROOT, PATHS[id], false);
                return Err(e);
            }
            self.slots[id] = Some(Slot {
                node,
                master: true,
                slaves: 0,
                ever_opened: false,
                locked: true,
                tty: Tty::new(),
                output: Output::new(),
            });
            return Ok(id);
        }
        Err(ENOSPC)
    }
    pub fn set_locked(&mut self, id: usize, locked: bool) -> Result<()> {
        let s = self.slot_mut(id)?;
        if !s.master {
            return Err(EIO);
        }
        s.locked = locked;
        Ok(())
    }
    pub fn locked(&self, id: usize) -> Result<bool> {
        let s = self.slot(id)?;
        if !s.master {
            return Err(EIO);
        }
        Ok(s.locked)
    }
    pub fn slave_node(&self, id: usize) -> Result<Node> {
        let s = self.slot(id)?;
        if !s.master {
            return Err(EIO);
        }
        Ok(s.node)
    }
    /// Called once per newly opened slave OFD (not for dup/fork references).
    pub fn slave(&mut self, id: usize, node: Node) -> Result<()> {
        let s = self.slot_mut(id)?;
        if !s.master || s.locked {
            return Err(EIO);
        }
        if s.node != node {
            return Err(ENOENT);
        }
        s.slaves = s.slaves.checked_add(1).ok_or(EOVERFLOW)?;
        s.ever_opened = true;
        Ok(())
    }
    pub fn controlling(&self, sid: i32) -> Option<usize> {
        if sid <= 0 {
            return None;
        }
        self.slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.tty.session == sid))
    }
    pub fn tty(&self, id: usize) -> Result<&Tty> {
        Ok(&self.slot(id)?.tty)
    }
    pub fn tty_mut(&mut self, id: usize) -> Result<&mut Tty> {
        Ok(&mut self.slot_mut(id)?.tty)
    }
    /// Called when an endpoint OFD reaches its last descriptor reference.
    /// The caller separately releases its VFS reference for a slave open.
    pub fn close(&mut self, id: usize, master: bool, fs: &mut Vfs<'_>) -> Result<()> {
        let s = self.slot_mut(id)?;
        if master {
            if !s.master {
                return Err(EBADF);
            }
            s.master = false;
            // A user may have renamed, unlinked, or replaced the path. Never
            // unlink an unrelated node, even on a malformed/replaced parent.
            if fs.lookup(ROOT, PATHS[id], false) == Ok(s.node) {
                let _ = fs.unlink(ROOT, PATHS[id], false);
            }
        } else {
            if s.slaves == 0 {
                return Err(EBADF);
            }
            s.slaves -= 1;
        }
        if !s.master && s.slaves == 0 {
            let node = s.node;
            self.slots[id] = None;
            fs.release(node)?;
        }
        Ok(())
    }
    pub fn read(&mut self, id: usize, master: bool, out: &mut [u8]) -> Result<usize> {
        let s = self.slot_mut(id)?;
        if master && !s.master || !master && s.slaves == 0 {
            return Err(EBADF);
        }
        if out.is_empty() {
            return Ok(0);
        }
        if master {
            if s.output.len != 0 {
                return Ok(s.output.read(out));
            }
            return if s.slaves == 0 && s.ever_opened {
                Err(EIO)
            } else {
                Err(EAGAIN)
            };
        }
        if let Some(n) = s.tty.read(out) {
            return Ok(n);
        }
        if !s.master { Ok(0) } else { Err(EAGAIN) }
    }
    /// A byte is consumed only when both line input and all generated echo fit.
    /// Signal callback is invoked only for committed input, never the preview.
    pub fn write(
        &mut self,
        id: usize,
        master: bool,
        data: &[u8],
        mut signal: impl FnMut(u8),
    ) -> Result<usize> {
        let s = self.slot_mut(id)?;
        if master && !s.master || !master && s.slaves == 0 {
            return Err(EBADF);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if master && s.slaves == 0 || !master && !s.master {
            return Err(EIO);
        }
        let mut done = 0;
        for &byte in data {
            if master {
                if !s.tty.can_input(byte) {
                    break;
                }
                // Most bytes have ample room even for a full line erase.
                // Preview the exact edit only near the output limit.
                if s.output.free() < s.tty.max_echo() {
                    let mut preview = s.tty.clone();
                    let mut produced = 0usize;
                    preview.input(byte, |_| produced += 1);
                    if produced > s.output.free() {
                        break;
                    }
                }
                let signal_number = s.tty.input(byte, |b| s.output.push(b));
                if let Some(n) = signal_number {
                    signal(n)
                }
            } else {
                let mut produced = 0usize;
                s.tty
                    .output(core::slice::from_ref(&byte), |_| produced += 1);
                if produced > s.output.free() {
                    break;
                }
                s.tty
                    .output(core::slice::from_ref(&byte), |b| s.output.push(b));
            }
            done += 1;
        }
        if done == 0 { Err(EAGAIN) } else { Ok(done) }
    }
    /// FIONREAD byte count; canonical input excludes an unfinished line.
    pub fn queued(&self, id: usize, master: bool) -> Result<usize> {
        let s = self.slot(id)?;
        if master && !s.master || !master && s.slaves == 0 {
            return Err(EBADF);
        }
        Ok(if master { s.output.len } else { s.tty.queued() })
    }
    pub fn ready(&self, id: usize, master: bool) -> Result<u16> {
        let s = self.slot(id)?;
        if master && !s.master || !master && s.slaves == 0 {
            return Err(EBADF);
        }
        if master {
            Ok((if s.output.len > 0 { POLLIN } else { 0 })
                | (if s.slaves > 0 && s.tty.can_input(b'\n') && s.output.free() > 0 {
                    POLLOUT
                } else {
                    0
                })
                | (if s.slaves == 0 && s.ever_opened {
                    POLLHUP
                } else {
                    0
                }))
        } else {
            Ok((if s.tty.readable() || !s.master {
                POLLIN
            } else {
                0
            }) | (if s.master && s.output.free() > 0 {
                POLLOUT
            } else {
                0
            }) | (if !s.master { POLLHUP | POLLERR } else { 0 }))
        }
    }
}
impl Default for Ptys {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{OpenOptions, S_IFCHR};
    fn opened(fs: &mut Vfs<'_>, p: &mut Ptys) -> (usize, Node) {
        let id = p.master(fs).unwrap();
        let node = p.slave_node(id).unwrap();
        assert_eq!(p.slave(id, node), Err(EIO));
        p.set_locked(id, false).unwrap();
        let open = fs
            .open(
                ROOT,
                PATHS[id],
                OpenOptions {
                    read: true,
                    write: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        assert_eq!(open, node);
        p.slave(id, open).unwrap();
        (id, node)
    }
    #[test]
    fn lock_nodes_echo_canonical_and_output() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, node) = opened(&mut fs, &mut p);
        let st = fs.stat(node).unwrap();
        assert_eq!(
            (st.mode & 0o170000, st.major, st.minor, st.gid),
            (S_IFCHR, 136, 0, 5)
        );
        assert_eq!(p.write(id, true, b"ab\x7fc\r", |_| {}), Ok(5));
        let mut echo = [0u8; 32];
        let n = p.read(id, true, &mut echo).unwrap();
        assert_eq!(&echo[..n], b"ab\x08 \x08c\r\n");
        let mut line = [0u8; 16];
        assert_eq!(p.read(id, false, &mut line), Ok(3));
        assert_eq!(&line[..3], b"ac\n");
        assert_eq!(p.write(id, false, b"hello\n", |_| {}), Ok(6));
        let n = p.read(id, true, &mut echo).unwrap();
        assert_eq!(&echo[..n], b"hello\r\n");
        assert_eq!(p.read(id, true, &mut echo), Err(EAGAIN));
    }
    #[test]
    fn overlong_record_is_truncated_without_blocking_delimiter() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, _) = opened(&mut fs, &mut p);
        let mut input = [b'q'; 5001];
        input[5000] = b'\n';
        assert_eq!(p.write(id, true, &input, |_| {}), Ok(5001));
        let mut out = [0; 5001];
        assert_eq!(p.read(id, false, &mut out), Ok(4096));
        assert_eq!(&out[..4095], &input[..4095]);
        assert_eq!(out[4095], b'\n');
        assert_eq!(p.read(id, false, &mut out), Err(EAGAIN));
    }
    #[test]
    fn line_kill_waits_for_space_and_then_echoes_the_entire_erase() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, _) = opened(&mut fs, &mut p);
        let controls = [1; crate::tty::CAP - 1];
        assert_eq!(p.write(id, true, &controls, |_| {}), Ok(controls.len()));
        assert_eq!(p.write(id, true, &[21], |_| {}), Err(EAGAIN));
        let mut echo = [0; OUTPUT_CAPACITY];
        assert_eq!(p.read(id, true, &mut echo), Ok(controls.len() * 2));
        assert_eq!(p.write(id, true, &[21], |_| {}), Ok(1));
        let n = p.read(id, true, &mut echo).unwrap();
        assert_eq!(n, controls.len() * 6);
        assert!(
            echo[..n]
                .as_chunks::<3>()
                .0
                .iter()
                .all(|b| b == b"\x08 \x08")
        );
    }
    #[test]
    fn raw_bytes_and_signal_only_on_committed_echo() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, _) = opened(&mut fs, &mut p);
        let fill = [b'x'; OUTPUT_CAPACITY];
        assert_eq!(p.write(id, false, &fill, |_| {}), Ok(OUTPUT_CAPACITY));
        let mut signals = Vec::new();
        assert_eq!(p.write(id, true, b"\x03", |n| signals.push(n)), Err(EAGAIN));
        assert!(signals.is_empty());
        let mut two = [0; 2];
        assert_eq!(p.read(id, true, &mut two), Ok(2));
        assert_eq!(p.write(id, true, b"\x03", |n| signals.push(n)), Ok(1));
        assert_eq!(signals, [2]);
        let mut drained = [0; OUTPUT_CAPACITY];
        assert_eq!(p.read(id, true, &mut drained), Ok(OUTPUT_CAPACITY));
        assert_eq!(&drained[OUTPUT_CAPACITY - 2..], b"^C");
        let tty = p.tty_mut(id).unwrap();
        let mut cfg = tty.termios();
        cfg[12..16].copy_from_slice(&0u32.to_le_bytes());
        cfg[23] = 2;
        tty.set_termios(cfg, true);
        assert_eq!(p.write(id, true, b"Q\x03", |_| panic!("raw signal")), Ok(2));
        let mut out = [0; 4];
        assert_eq!(p.read(id, false, &mut out), Ok(2));
        assert_eq!(&out[..2], b"Q\x03");
        assert_eq!(p.read(id, true, &mut out), Err(EAGAIN));
    }
    #[test]
    fn final_close_retains_slave_and_prevents_stale_reuse() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, node) = opened(&mut fs, &mut p);
        p.tty_mut(id).unwrap().session = 12;
        assert_eq!(p.controlling(12), Some(id));
        p.close(id, true, &mut fs).unwrap();
        assert_eq!(fs.lookup(ROOT, PATHS[id], false), Err(ENOENT));
        let mut b = [0; 4];
        assert_eq!(p.read(id, false, &mut b), Ok(0));
        assert_eq!(p.write(id, false, b"x", |_| {}), Err(EIO));
        assert_eq!(
            p.ready(id, false).unwrap() & (POLLHUP | POLLERR),
            POLLHUP | POLLERR
        );
        let second = p.master(&mut fs).unwrap();
        assert_ne!(second, id);
        p.close(id, false, &mut fs).unwrap();
        assert!(fs.stat(node).is_ok());
        fs.release(node).unwrap();
        assert!(fs.stat(node).is_err());
        let reused = p.master(&mut fs).unwrap();
        assert_eq!(reused, id);
        let new = p.slave_node(reused).unwrap();
        assert_ne!(new, node);
        p.set_locked(reused, false).unwrap();
        assert_eq!(p.slave(reused, node), Err(ENOENT));
        assert_eq!(p.tty(PTY_COUNT).err(), Some(EBADF));
    }
    #[test]
    fn user_replacement_is_never_unlinked() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let id = p.master(&mut fs).unwrap();
        let old = p.slave_node(id).unwrap();
        fs.unlink(ROOT, PATHS[id], false).unwrap();
        fs.insert_newc(NewcEntry {
            path: PATHS[id],
            data: b"owned",
            mode: 0o100644,
            uid: 0,
            gid: 0,
            major: 0,
            minor: 0,
        })
        .unwrap();
        let replacement = fs.lookup(ROOT, PATHS[id], false).unwrap();
        assert_ne!(old, replacement);
        p.close(id, true, &mut fs).unwrap();
        assert_eq!(fs.lookup(ROOT, PATHS[id], false), Ok(replacement));
        assert!(fs.stat(old).is_err());
        let next = p.master(&mut fs).unwrap();
        assert_eq!(next, 1);
    }
    #[test]
    fn queue_wrap_full_slots_and_poll() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let mut ids = [0; PTY_COUNT];
        for id in &mut ids {
            *id = p.master(&mut fs).unwrap();
        }
        assert_eq!(p.master(&mut fs), Err(ENOSPC));
        let id = ids[0];
        p.set_locked(id, false).unwrap();
        let node = p.slave_node(id).unwrap();
        p.slave(id, node).unwrap();
        assert_ne!(p.ready(id, false).unwrap() & POLLOUT, 0);
        let fill = [b'A'; OUTPUT_CAPACITY];
        assert_eq!(p.write(id, false, &fill, |_| {}), Ok(OUTPUT_CAPACITY));
        assert_eq!(p.ready(id, false).unwrap() & POLLOUT, 0);
        let mut first = [0; 7];
        assert_eq!(p.read(id, true, &mut first), Ok(7));
        assert_eq!(p.write(id, false, b"1234567", |_| {}), Ok(7));
        let mut rest = [0; OUTPUT_CAPACITY];
        assert_eq!(p.read(id, true, &mut rest), Ok(OUTPUT_CAPACITY));
        assert!(rest[..OUTPUT_CAPACITY - 7].iter().all(|&b| b == b'A'));
        assert_eq!(&rest[OUTPUT_CAPACITY - 7..], b"1234567");
        p.close(id, false, &mut fs).unwrap();
        assert_ne!(p.ready(id, true).unwrap() & POLLHUP, 0);
        assert_eq!(p.read(id, true, &mut first), Err(EIO));
        p.slave(id, node).unwrap();
        assert_eq!(p.ready(id, true).unwrap() & POLLHUP, 0);
    }
    #[test]
    fn fionread_counts_echo_and_completed_canonical_bytes() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, _) = opened(&mut fs, &mut p);
        p.write(id, true, b"abc\nxy", |_| {}).unwrap();
        assert_eq!(p.queued(id, false), Ok(4));
        assert_eq!(p.queued(id, true), Ok(7));
        let mut line = [0; 8];
        assert_eq!(p.read(id, false, &mut line), Ok(4));
        assert_eq!(p.queued(id, false), Ok(0));
        p.write(id, true, b"\n", |_| {}).unwrap();
        assert_eq!(p.queued(id, false), Ok(3));
    }
    #[test]
    fn separate_slave_ofds_and_partial_output_are_accounted() {
        let mut ram = [0; 8192];
        let mut fs = Vfs::new(&mut ram);
        let mut p = Ptys::new();
        let (id, node) = opened(&mut fs, &mut p);
        let again = fs
            .open(
                ROOT,
                PATHS[id],
                OpenOptions {
                    read: true,
                    write: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        assert_eq!(again, node);
        p.slave(id, again).unwrap();
        let fill = [b'x'; OUTPUT_CAPACITY - 1];
        assert_eq!(p.write(id, false, &fill, |_| {}), Ok(fill.len()));
        assert_eq!(p.write(id, false, b"a\n", |_| {}), Ok(1));
        assert_eq!(p.write(id, false, b"\n", |_| {}), Err(EAGAIN));
        let mut prefix = [0; 2];
        assert_eq!(p.read(id, true, &mut prefix), Ok(2));
        assert_eq!(p.write(id, false, b"\n", |_| {}), Ok(1));
        let mut all = [0; OUTPUT_CAPACITY];
        assert_eq!(p.read(id, true, &mut all), Ok(OUTPUT_CAPACITY));
        assert_eq!(&all[OUTPUT_CAPACITY - 3..], b"a\r\n");
        p.close(id, false, &mut fs).unwrap();
        fs.release(node).unwrap();
        assert_eq!(p.ready(id, true).unwrap() & POLLHUP, 0);
        p.close(id, false, &mut fs).unwrap();
        fs.release(node).unwrap();
        assert_ne!(p.ready(id, true).unwrap() & POLLHUP, 0);
    }
}
