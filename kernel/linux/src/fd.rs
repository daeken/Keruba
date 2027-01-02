//! Bounded descriptor tables, shared open descriptions, and pipe FIFOs.
use super::vfs::{DirectoryEntry, Node, Vfs};
use event::{ClockSample, Control, Delivery, Events, Key, MAX_WATCHES, Readiness, TimerSpec};

#[macro_use]
mod copy;
pub mod event;
#[cfg(feature = "xavier-kms")]
mod input;
#[cfg(feature = "server-root")]
mod kmsg;
#[cfg(any(test, keruba_gv11b_gr))]
pub mod prime;
mod record_lock;
#[macro_use]
mod record_owner;
pub use record_lock::{FileRange, RecordKind, RecordLock, RecordScope};
#[cfg(feature = "large-root")]
pub mod mount_context;
#[cfg(feature = "disk")]
mod mount_poll;
#[cfg(feature = "disk")]
pub use mount_poll::{ProcEpochs, ProcSource};
#[cfg(keruba_network)]
mod scm;
#[cfg(keruba_network)]
pub use scm::PassedFd;
#[cfg(feature = "disk")]
mod inotify;
pub use event::EventTarget;

pub type Result<T> = core::result::Result<T, i32>;
pub const O_ACCMODE: u32 = 3;
pub const O_NONBLOCK: u32 = 0x800;
pub const O_APPEND: u32 = 0x400;
pub const O_DIRECT: u32 = 0o200000;
pub const O_NOATIME: u32 = 0x40000;
pub const O_CLOEXEC: u32 = 0x80000;
const O_PATH: u32 = 0o10000000;
pub const FD_CLOEXEC: u32 = 1;
pub const LOCK_NB: u32 = 4;
pub const POLLIN: u16 = 1;
pub const POLLPRI: u16 = 2;
pub const POLLOUT: u16 = 4;
pub const POLLERR: u16 = 8;
pub const POLLHUP: u16 = 16;
const EBADF: i32 = 9;
const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;
const ENFILE: i32 = 23;
const EMFILE: i32 = 24;
const EPERM: i32 = 1;
const EPIPE: i32 = 32;
// PID 1 holds service sockets, watchers and a directory hierarchy open
// together when loading all units from a distribution root. Xavier's
// R32 GPU clients open a descriptor per nvmap allocation and can hold
// over 130 simultaneously. Reuse the server pair of table sizes so
// descriptor copies stay within the two verified geometries.
macro_rules! fd_limit {
    ($name:ident, $normal:literal, $server:literal) => {
        pub const $name: usize = if cfg!(any(feature = "server-root", feature = "xavier-gpu")) {
            $server
        } else {
            $normal
        };
    };
}
macro_rules! fd_data {
    ($($item:item)*) => { $($item)* };
}
copy_schema!(fd_limit, fd_data);
const _: () = assert!(MAX_FDS <= u16::MAX as usize && MAX_FDS.is_multiple_of(64));
const MAX_PIPES: usize = if cfg!(feature = "server-root") {
    64
} else {
    16
};
const PIPE_BUF: usize = 4096;
pub const PIPE_CAPACITY: usize = PIPE_BUF;
const PACKET_START: u8 = 1;
const PACKET_END: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    File(Node),
    Console,
    PipeRead(usize),
    PipeWrite(usize),
    Socket(usize),
    Pty { node: Node, id: usize, master: bool },
    Event(EventTarget),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum WholeLock {
    Shared,
    Exclusive,
}

#[derive(Clone, Copy)]
struct Ofd {
    lock: Option<WholeLock>,
    target: Target,
    opened_link: Option<DirectoryEntry>,
    flags: u32,
    offset: u64,
    refs: u32,
    #[cfg(feature = "disk")]
    proc_watch: Option<mount_poll::ProcWatch>,
}
macro_rules! copy_step {
    (fn $name:ident ($($args:tt)*) -> ($out:ident: $ret:ty)
        [$($contract:tt)*] $body:block) => {
        fn $name($($args)*) -> $ret $body
    };
}
macro_rules! copy_scan {
    (while ($cond:expr) [$($invariants:tt)*] $body:block) => {
        while $cond $body
    };
}
macro_rules! copy_facts {
    ($($facts:tt)*) => {};
}
copy_table_source!(copy_step, copy_scan, copy_facts);

/// A private copy whose caller still has fallible work before publication.
/// No descriptor can be changed or closed through this value. Cancellation
/// must finish while the source table still owns the same descriptions.
#[must_use = "publish the table or return the acquired references"]
pub struct PendingFiles(Fds);

impl PendingFiles {
    pub fn into_table(self) -> Fds {
        self.0
    }
}

#[derive(Clone, Copy)]
struct Pipe {
    used: bool,
    reader: bool,
    writer: bool,
    head: usize,
    len: usize,
    stream_tail: usize,
    data: [u8; PIPE_CAPACITY],
    // Two bits per byte let the payload ring hold both small packets and
    // unmarked stream bytes without allocating a page for each packet.
    packet_tags: [u8; PIPE_CAPACITY / 4],
}
impl Pipe {
    const EMPTY: Self = Self {
        used: false,
        reader: false,
        writer: false,
        head: 0,
        len: 0,
        stream_tail: 0,
        data: [0; PIPE_CAPACITY],
        packet_tags: [0; PIPE_CAPACITY / 4],
    };

    fn tag(&mut self, index: usize, marker: u8) {
        self.packet_tags[index / 4] |= marker << ((index % 4) * 2);
    }

    fn take_tag(&mut self, index: usize) -> u8 {
        let tags = &mut self.packet_tags[index / 4];
        let shift = (index % 4) * 2;
        let marker = (*tags >> shift) & (PACKET_START | PACKET_END);
        *tags &= !((PACKET_START | PACKET_END) << shift);
        marker
    }

    fn read(&mut self, out: &mut [u8]) -> usize {
        let mut copied = 0;
        let mut in_packet = false;
        while self.len != 0 && (copied < out.len() || in_packet) {
            let marker = self.take_tag(self.head);
            if copied < out.len() {
                out[copied] = self.data[self.head];
                copied += 1;
            }
            self.head = (self.head + 1) % PIPE_CAPACITY;
            self.len -= 1;
            if marker & PACKET_END != 0 {
                break;
            }
            // If the destination fills mid-packet, discard through its end.
            in_packet |= marker & PACKET_START != 0;
        }
        if self.len == 0 {
            self.stream_tail = 0;
        }
        copied
    }

    fn append(&mut self, data: &[u8]) -> usize {
        let start = (self.head + self.len) % PIPE_CAPACITY;
        let first = data.len().min(PIPE_CAPACITY - start);
        self.data[start..start + first].copy_from_slice(&data[..first]);
        self.data[..data.len() - first].copy_from_slice(&data[first..]);
        self.len += data.len();
        start
    }

    fn write(&mut self, data: &[u8], packetized: bool) -> Result<usize> {
        let free = PIPE_CAPACITY - self.len;
        if free == 0 || (data.len() <= PIPE_BUF && data.len() > free) {
            return Err(EAGAIN);
        }
        // Linux first tries the tail of the last stream page, even when
        // F_SETFL has just enabled packet mode for this write. Keep the end
        // offset of that page even if a read consumed part of its prefix.
        let chars = data.len() % PIPE_BUF;
        let merge =
            if self.stream_tail != 0 && chars <= free && self.stream_tail + chars <= PIPE_BUF {
                chars
            } else {
                0
            };

        if !packetized {
            let n = free.min(data.len());
            self.append(&data[..n]);
            self.stream_tail = if n == merge {
                self.stream_tail + n
            } else {
                (n - merge - 1) % PIPE_BUF + 1
            };
            return Ok(n);
        }

        if merge != 0 {
            self.append(&data[..merge]);
            self.stream_tail += merge;
        }
        let packet = (data.len() - merge).min(PIPE_BUF);
        if packet == 0 {
            return Ok(merge);
        }
        if packet > free - merge {
            return if merge != 0 { Ok(merge) } else { Err(EAGAIN) };
        }
        let start = self.append(&data[merge..merge + packet]);
        self.tag(start, PACKET_START);
        self.tag((start + packet - 1) % PIPE_CAPACITY, PACKET_END);
        self.stream_tail = 0;
        Ok(merge + packet)
    }
}

/// A process's RLIMIT_NOFILE, supplied when allocating a descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileLimit([u16; 2]);

impl FileLimit {
    pub const INITIAL: Self = Self([MAX_FDS as u16; 2]);

    pub fn soft(self) -> usize {
        usize::from(self.0[0])
    }

    pub fn pair(self) -> (u64, u64) {
        let [soft, hard] = self.0;
        (u64::from(soft), u64::from(hard))
    }

    pub fn set(&mut self, soft: u64, hard: u64) -> Result<()> {
        if soft > hard {
            return Err(EINVAL);
        }
        if hard > MAX_FDS as u64 {
            return Err(EPERM);
        }
        self.0 = [soft as u16, hard as u16];
        Ok(())
    }
}

/// The three user-visible arguments to a fixed-position duplication.
pub struct DupTo {
    pub old: i32,
    pub new: i32,
    pub cloexec: bool,
}

macro_rules! bind_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

impl Fds {
    record_owner_source!(bind_step);

    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_FDS],
            record_owner: None,
        }
    }

    /// Bind a fresh table exactly once, after all fallible preparation.
    /// An unattached copy cannot drop the source's locks during rollback.
    pub fn bind_record_owner(&mut self, key: (usize, u64)) {
        assert!(self.try_bind_record_owner(key));
    }

    pub fn record_owner_is(&self, key: (usize, u64)) -> bool {
        self.record_owner == Some(key)
    }

    #[cfg(feature = "diagnostics")]
    pub fn diagnostic_usage(&self) -> (usize, usize) {
        (self.entries.iter().filter(|d| d.is_some()).count(), MAX_FDS)
    }
}
impl Default for Fds {
    fn default() -> Self {
        Self::new()
    }
}
pub struct Files {
    #[cfg(any(test, keruba_gv11b_gr))]
    pub prime: prime::Prime,
    #[cfg(any(test, keruba_gv11b_gr))]
    pub nvgpu: Option<crate::nvgpu::Driver>,
    #[cfg(keruba_gv11b_gr)]
    pub render: Option<crate::nouveau::Render>,
    #[cfg(feature = "xavier-kms")]
    pub drm: Option<crate::drm::Device>,
    #[cfg(feature = "xavier-kms")]
    pub input: input::Devices,
    pub ptys: crate::pty::Ptys,
    ofds: [Option<Ofd>; MAX_OFD],
    pipes: [Pipe; MAX_PIPES],
    events: Events,
    #[cfg(feature = "server-root")]
    kmsg: kmsg::Ring,
    records: record_lock::RecordLocks,
    #[cfg(feature = "large-root")]
    mount_contexts: [Option<mount_context::Context>; mount_context::CONTEXTS],
}
impl Files {
    /// Check final close after the last table and any queued UNIX rights.
    pub fn assert_drained(&self) {
        assert!(
            self.ofds.iter().all(Option::is_none),
            "open description after task drain"
        );
        assert!(self.pipes.iter().all(|pipe| !pipe.used));
        #[cfg(keruba_gv11b_gr)]
        if let Some(node) = &self.render {
            assert!(node.idle());
        }
        #[cfg(feature = "xavier-kms")]
        if let Some(card) = &self.drm {
            assert!(card.idle());
        }
        #[cfg(any(test, keruba_gv11b_gr))]
        if let Some(driver) = &self.nvgpu {
            assert!(driver.idle());
        }
        #[cfg(feature = "xavier-kms")]
        self.input.assert_drained();
        self.ptys.assert_drained();
        self.events.assert_drained();
        self.records.assert_drained();
        #[cfg(feature = "large-root")]
        assert!(self.mount_contexts.iter().all(Option::is_none));
    }

    #[cfg(feature = "diagnostics")]
    pub fn diagnostic_usage(&self) -> [(usize, usize); 2] {
        [
            (self.ofds.iter().filter(|fd| fd.is_some()).count(), MAX_OFD),
            (self.pipes.iter().filter(|p| p.used).count(), MAX_PIPES),
        ]
    }

    pub const fn new() -> Self {
        Self {
            #[cfg(keruba_gv11b_gr)]
            render: None,
            #[cfg(any(test, keruba_gv11b_gr))]
            prime: prime::Prime::new(),
            #[cfg(any(test, keruba_gv11b_gr))]
            nvgpu: None,
            #[cfg(feature = "xavier-kms")]
            drm: None,
            #[cfg(feature = "xavier-kms")]
            input: input::Devices::new(),
            ofds: [None; MAX_OFD],
            ptys: crate::pty::Ptys::new(),
            pipes: [Pipe::EMPTY; MAX_PIPES],
            events: Events::new(),
            #[cfg(feature = "server-root")]
            kmsg: kmsg::Ring::EMPTY,
            records: record_lock::RecordLocks::new(),
            #[cfg(feature = "large-root")]
            mount_contexts: [const { None }; mount_context::CONTEXTS],
        }
    }
    fn index(fds: &Fds, fd: i32) -> Result<usize> {
        let i = usize::try_from(fd).map_err(|_| EBADF)?;
        fds.entries
            .get(i)
            .and_then(|x| *x)
            .map(|d| d.ofd)
            .ok_or(EBADF)
    }
    /// KCMP_FILE returns a stable ordering of live open descriptions.
    pub fn kcmp_file(left: &Fds, fd1: i32, right: &Fds, fd2: i32) -> Result<usize> {
        use core::cmp::Ordering;
        let first = Self::index(left, fd1)?;
        let second = Self::index(right, fd2)?;
        Ok(match first.cmp(&second) {
            Ordering::Equal => 0,
            Ordering::Less => 1,
            Ordering::Greater => 2,
        })
    }
    fn descriptor(fds: &Fds, fd: i32) -> Result<Descriptor> {
        let i = usize::try_from(fd).map_err(|_| EBADF)?;
        fds.entries.get(i).and_then(|x| *x).ok_or(EBADF)
    }
    fn entry(&self, fds: &Fds, fd: i32) -> Result<&Ofd> {
        self.ofds
            .get(Self::index(fds, fd)?)
            .and_then(Option::as_ref)
            .ok_or(EBADF)
    }
    fn entry_mut(&mut self, fds: &Fds, fd: i32) -> Result<&mut Ofd> {
        self.ofds
            .get_mut(Self::index(fds, fd)?)
            .and_then(Option::as_mut)
            .ok_or(EBADF)
    }
    fn free_fd(fds: &Fds, limit: FileLimit, min: usize) -> Result<usize> {
        (min..limit.soft())
            .find(|&i| fds.entries[i].is_none())
            .ok_or(EMFILE)
    }
    fn free_ofd(&self) -> Result<usize> {
        self.ofds.iter().position(Option::is_none).ok_or(ENFILE)
    }

    /// Check capacity before opening a file that may create or truncate it.
    /// The caller holds the operation gate through the subsequent install.
    pub fn check_install(&self, fds: &Fds, limit: FileLimit) -> Result<()> {
        Self::free_fd(fds, limit, 0)?;
        self.free_ofd()?;
        Ok(())
    }

    /// Consumes one already-retained File node only on success. Pipe endpoints
    /// can only be created together by `pipe2`. Socket IDs must be installed
    /// once per socket; all further references must use dup/fork.
    pub fn install(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        target: Target,
        flags: u32,
        cloexec: bool,
    ) -> Result<i32> {
        if matches!(target, Target::Event(_)) {
            return Err(EINVAL);
        }
        self.install_named(fds, limit, target, flags, cloexec, None)
    }

    /// Each independent open pins its own parent. Duplicated descriptors
    /// share that pin until the last close, just like the file reference.
    pub fn install_file(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fs: &mut Vfs<'_>,
        link: DirectoryEntry,
        flags: u32,
        cloexec: bool,
    ) -> Result<i32> {
        fs.retain(link.parent)?;
        let result = self.install_named(
            fds,
            limit,
            Target::File(link.node),
            flags,
            cloexec,
            Some(link),
        );
        if result.is_err() {
            fs.release(link.parent)?;
        }
        result
    }

    fn install_named(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        target: Target,
        flags: u32,
        cloexec: bool,
        opened_link: Option<DirectoryEntry>,
    ) -> Result<i32> {
        if matches!(target, Target::PipeRead(_) | Target::PipeWrite(_)) {
            return Err(EINVAL);
        }
        if let Target::Socket(id) = target
            && self
                .ofds
                .iter()
                .flatten()
                .any(|ofd| ofd.target == Target::Socket(id))
        {
            return Err(EINVAL);
        }
        let fd = Self::free_fd(fds, limit, 0)?;
        let ofd = self.free_ofd()?;
        #[cfg(keruba_gv11b_gr)]
        if flags & O_PATH == 0
            && let Some(render) = self.render.as_mut().filter(|r| r.matches(target))
        {
            render.open(ofd, flags & O_ACCMODE)?;
        }
        #[cfg(feature = "xavier-kms")]
        if flags & O_PATH == 0
            && let Some(card) = self.drm.as_mut().filter(|d| d.matches(target))
        {
            card.open(ofd, flags & O_ACCMODE)?;
        }
        #[cfg(feature = "xavier-kms")]
        if flags & O_PATH == 0 {
            self.input.open(ofd, target)?;
        }
        self.ofds[ofd] = Some(Ofd {
            target,
            opened_link,
            flags: flags & !O_CLOEXEC,
            offset: 0,
            refs: 1,
            lock: None,
            #[cfg(feature = "disk")]
            proc_watch: None,
        });
        fds.entries[fd] = Some(Descriptor { ofd, cloexec });
        Ok(fd as i32)
    }
    #[cfg(feature = "xavier-kms")]
    pub fn drm_ofd(&self, fds: &Fds, fd: i32) -> Result<usize> {
        let ofd = Self::index(fds, fd)?;
        self.drm
            .as_ref()
            .filter(|card| card.contains(ofd))
            .map(|_| ofd)
            .ok_or(EBADF)
    }

    #[cfg(feature = "xavier-kms")]
    fn drm_poll(&self, ofd: usize) -> Option<u16> {
        let card = self.drm.as_ref().filter(|card| card.contains(ofd))?;
        if !card.display_file(ofd) {
            return Some(0);
        }
        Some(match card.poll_event() {
            Ok(Some(_)) => POLLIN,
            Ok(None) => 0,
            Err(_) => POLLERR,
        })
    }

    #[cfg(feature = "xavier-kms")]
    pub fn drm_poll_fd(&self, fds: &Fds, fd: i32) -> Result<Option<u16>> {
        Ok(self.drm_poll(Self::index(fds, fd)?))
    }

    #[cfg(feature = "xavier-kms")]
    pub fn drm_poll_watch(&self, slot: usize) -> Option<u16> {
        self.drm_poll(self.events.watch_ofd(slot))
    }

    #[cfg(keruba_gv11b_gr)]
    pub fn render_client(&self, fds: &Fds, fd: i32) -> Result<Option<usize>> {
        let desc = self.entry(fds, fd)?;
        if self.render.as_ref().is_some_and(|r| r.matches(desc.target)) {
            if desc.flags & O_PATH != 0 {
                return Err(EBADF);
            }
            return Self::index(fds, fd).map(Some);
        }
        Ok(None)
    }
    pub fn target(&self, fds: &Fds, fd: i32) -> Result<Target> {
        Ok(self.entry(fds, fd)?.target)
    }
    pub fn opened_link(&self, fds: &Fds, fd: i32) -> Result<Option<DirectoryEntry>> {
        Ok(self.entry(fds, fd)?.opened_link)
    }
    /// A rename follows the entry across all opens, dup and fork. Unlink
    /// leaves the cached basename intact, even if its old slot is reused.
    pub fn renamed(&mut self, fs: &mut Vfs<'_>, new: DirectoryEntry) {
        for ofd in self.ofds.iter_mut().flatten() {
            if let Some(old) = &mut ofd.opened_link {
                fs.follow_rename(old, &new);
            }
        }
    }
    pub fn offset(&self, fds: &Fds, fd: i32) -> Result<u64> {
        Ok(self.entry(fds, fd)?.offset)
    }
    pub fn set_offset(&mut self, fds: &Fds, fd: i32, offset: u64) -> Result<()> {
        self.entry_mut(fds, fd)?.offset = offset;
        Ok(())
    }
    pub fn getfl(&self, fds: &Fds, fd: i32) -> Result<u32> {
        Ok(self.entry(fds, fd)?.flags)
    }

    /// Every task and duplicate shares this description table. A writer
    /// remains live until the last reference to its description is closed.
    #[cfg(feature = "disk")]
    pub fn has_ext4_writers(&self, fs: &Vfs<'_>) -> bool {
        self.ofds.iter().flatten().any(|ofd| {
            matches!(ofd.flags & O_ACCMODE, 1 | 2)
                && matches!(ofd.target, Target::File(node) if fs.on_ext4(node))
        })
    }

    pub fn setfl(&mut self, fds: &Fds, fd: i32, flags: u32) -> Result<()> {
        let ofd = self.entry_mut(fds, fd)?;
        let mut mutable = O_APPEND | O_NONBLOCK | O_NOATIME;
        if matches!(ofd.target, Target::PipeRead(_) | Target::PipeWrite(_)) {
            mutable |= O_DIRECT;
        }
        ofd.flags = (ofd.flags & !mutable) | (flags & mutable);
        Ok(())
    }
    /// A BSD advisory lock belongs to one open description. Duplicating
    /// a descriptor or forking keeps the same owner, and final close drops
    /// the lock with the description. Independent opens compare the full
    /// VFS node identity, including across hard links or a rename.
    pub fn flock(&mut self, fds: &Fds, fd: i32, operation: u32) -> Result<()> {
        let owner = Self::descriptor(fds, fd)?.ofd;
        let requested = match operation & !LOCK_NB {
            1 => Some(WholeLock::Shared),
            2 => Some(WholeLock::Exclusive),
            8 => None,
            _ => return Err(EINVAL),
        };
        let ofd = self.ofds[owner].as_mut().ok_or(EBADF)?;
        let Target::File(node) = ofd.target else {
            return Err(95);
        };
        if ofd.lock == requested {
            return Ok(());
        }
        // A conversion drops the old lock even if the requested lock
        // cannot be acquired. A blocking caller retries after scheduling.
        ofd.lock = None;
        let Some(want) = requested else { return Ok(()) };
        if self.ofds.iter().flatten().any(|other| {
            other.target == Target::File(node)
                && other.lock.is_some_and(|held| {
                    want == WholeLock::Exclusive || held == WholeLock::Exclusive
                })
        }) {
            return Err(EAGAIN);
        }
        self.ofds[owner].as_mut().ok_or(EBADF)?.lock = Some(want);
        Ok(())
    }

    pub fn getfd(&self, fds: &Fds, fd: i32) -> Result<u32> {
        Ok(if Self::descriptor(fds, fd)?.cloexec {
            FD_CLOEXEC
        } else {
            0
        })
    }
    pub fn setfd(&mut self, fds: &mut Fds, fd: i32, flags: u32) -> Result<()> {
        let i = usize::try_from(fd).map_err(|_| EBADF)?;
        let d = fds
            .entries
            .get_mut(i)
            .and_then(Option::as_mut)
            .ok_or(EBADF)?;
        d.cloexec = flags & FD_CLOEXEC != 0;
        Ok(())
    }
    pub fn dup(&mut self, fds: &mut Fds, limit: FileLimit, fd: i32) -> Result<i32> {
        let old = Self::descriptor(fds, fd)?;
        self.duplicate(fds, limit, old, 0, false)
    }

    pub fn dup_min(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fd: i32,
        min: i32,
        cloexec: bool,
    ) -> Result<i32> {
        let old = Self::descriptor(fds, fd)?;
        let min = usize::try_from(min).map_err(|_| EINVAL)?;
        if min >= limit.soft() {
            return Err(EINVAL);
        }
        self.duplicate(fds, limit, old, min, cloexec)
    }

    fn duplicate(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        old: Descriptor,
        min: usize,
        cloexec: bool,
    ) -> Result<i32> {
        let dest = Self::free_fd(fds, limit, min)?;
        let ofd = self.ofds[old.ofd].as_mut().ok_or(EBADF)?;
        ofd.refs = ofd.refs.checked_add(1).ok_or(ENFILE)?;
        fds.entries[dest] = Some(Descriptor {
            ofd: old.ofd,
            cloexec,
        });
        Ok(dest as i32)
    }
    /// `dup3` semantics: old==new is EINVAL. Last socket close is reported
    /// through `socket_closed`; the caller owns that socket table.
    pub fn dup_to(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        DupTo { old, new, cloexec }: DupTo,
        fs: &mut Vfs<'_>,
        mut socket_closed: impl FnMut(usize),
    ) -> Result<i32> {
        if old == new {
            return Err(EINVAL);
        }
        let source = Self::descriptor(fds, old)?;
        let dest = usize::try_from(new).map_err(|_| EBADF)?;
        if dest >= limit.soft() {
            return Err(EBADF);
        }
        self.ofds[source.ofd]
            .as_ref()
            .ok_or(EBADF)?
            .refs
            .checked_add(1)
            .ok_or(ENFILE)?;
        if fds.entries[dest].is_some() {
            self.close(fds, new, fs, &mut socket_closed)?;
        }
        self.ofds[source.ofd].as_mut().ok_or(EBADF)?.refs += 1;
        fds.entries[dest] = Some(Descriptor {
            ofd: source.ofd,
            cloexec,
        });
        Ok(new)
    }
    pub fn fork(&mut self, fds: &Fds) -> Result<Fds> {
        copy_table(fds, &mut self.ofds)
    }

    pub fn prepare_fork(&mut self, fds: &Fds) -> Result<PendingFiles> {
        self.fork(fds).map(PendingFiles)
    }

    pub fn cancel_fork(&mut self, pending: PendingFiles) {
        assert!(cancel_table(&pending.0, &mut self.ofds));
    }

    pub fn close(
        &mut self,
        fds: &mut Fds,
        fd: i32,
        fs: &mut Vfs<'_>,
        socket_closed: impl FnMut(usize),
    ) -> Result<()> {
        let i = usize::try_from(fd).map_err(|_| EBADF)?;
        let d = fds.entries.get_mut(i).and_then(Option::take).ok_or(EBADF)?;
        if let Some(owner) = fds.record_owner
            && let Some(ofd) = self.ofds[d.ofd].as_ref()
            && ofd.flags & O_PATH == 0
            && let Target::File(node) = ofd.target
        {
            self.records.close_file(node, owner);
        }
        self.release_description(d.ofd, fs, socket_closed)
    }

    fn release_description(
        &mut self,
        index: usize,
        fs: &mut Vfs<'_>,
        mut socket_closed: impl FnMut(usize),
    ) -> Result<()> {
        let ofd = self.ofds[index].as_mut().ok_or(EBADF)?;
        ofd.refs -= 1;
        if ofd.refs != 0 {
            return Ok(());
        }
        let target = ofd.target;
        if matches!(target, Target::File(_)) {
            self.records.close_description(index);
        }
        #[cfg(feature = "disk")]
        if let Target::File(node) = target
            && ofd.flags & O_PATH == 0
        {
            fs.inotify_file_closed(
                node,
                matches!(ofd.flags & O_ACCMODE, 1 | 2),
                ofd.opened_link.as_ref(),
            );
        }
        if let Some(link) = &ofd.opened_link {
            fs.release(link.parent)?;
        }
        #[cfg(keruba_gv11b_gr)]
        if let Some(render) = self.render.as_mut().filter(|r| r.matches(target)) {
            render.release(index);
        }
        #[cfg(feature = "xavier-kms")]
        if let Some(card) = self.drm.as_mut().filter(|card| card.matches(target)) {
            card.release(index, fs)?;
            #[cfg(any(test, keruba_gv11b_gr))]
            self.prime.collect_card(card);
        }
        #[cfg(any(test, keruba_gv11b_gr))]
        self.prime.release(index);
        #[cfg(feature = "xavier-kms")]
        self.input.release(index, fs)?;
        #[cfg(any(test, keruba_gv11b_gr))]
        if let Some(driver) = self.nvgpu.as_mut() {
            let parents = driver.release(index);
            for parent in parents.into_iter().flatten() {
                // GPU parent links form a DAG: channel -> TSG -> AS, or
                // channel -> AS. None of these descriptions is a socket.
                self.release_description(parent, fs, (|_| unreachable!()) as fn(usize))?;
            }
        }
        self.ofds[index] = None;
        self.events.release(
            index,
            match target {
                Target::Event(event) => Some(event),
                _ => None,
            },
        );
        match target {
            Target::File(node) => fs.release(node)?,
            #[cfg(feature = "disk")]
            Target::Event(EventTarget::Inotify(id)) => fs.inotify_close(id)?,
            #[cfg(feature = "large-root")]
            Target::Event(EventTarget::MountContext(id)) => self.close_mount_context(id, fs)?,
            Target::Socket(id) => socket_closed(id),
            Target::Pty { node, id, master } => {
                self.ptys.close(id, master, fs)?;
                fs.release(node)?;
            }
            Target::PipeRead(id) | Target::PipeWrite(id) => {
                let pipe = &mut self.pipes[id];
                let (peer, wake) = if matches!(target, Target::PipeRead(_)) {
                    pipe.reader = false;
                    (Target::PipeWrite(id), POLLERR)
                } else {
                    pipe.writer = false;
                    (Target::PipeRead(id), POLLHUP)
                };
                if !pipe.reader && !pipe.writer {
                    *pipe = Pipe::EMPTY;
                }
                self.notify(peer, wake);
            }
            Target::Console | Target::Event(_) => {}
        }
        Ok(())
    }
    pub fn close_all(
        &mut self,
        fds: &mut Fds,
        fs: &mut Vfs<'_>,
        mut socket_closed: impl FnMut(usize),
    ) -> Result<()> {
        for i in 0..MAX_FDS {
            if fds.entries[i].is_some() {
                self.close(fds, i as i32, fs, &mut socket_closed)?;
            }
        }
        Ok(())
    }
    pub fn close_exec(
        &mut self,
        fds: &mut Fds,
        fs: &mut Vfs<'_>,
        mut socket_closed: impl FnMut(usize),
    ) -> Result<()> {
        for i in 0..MAX_FDS {
            if fds.entries[i].is_some_and(|d| d.cloexec) {
                self.close(fds, i as i32, fs, &mut socket_closed)?;
            }
        }
        Ok(())
    }
    pub fn pipe2(&mut self, fds: &mut Fds, limit: FileLimit, flags: u32) -> Result<(i32, i32)> {
        if flags & !(O_NONBLOCK | O_CLOEXEC | O_DIRECT) != 0 {
            return Err(EINVAL);
        }
        let r = Self::free_fd(fds, limit, 0)?;
        let w = Self::free_fd(fds, limit, r + 1)?;
        let mut slots = self
            .ofds
            .iter()
            .enumerate()
            .filter_map(|(i, x)| x.is_none().then_some(i));
        let ro = slots.next().ok_or(ENFILE)?;
        let wo = slots.next().ok_or(ENFILE)?;
        let id = self.pipes.iter().position(|p| !p.used).ok_or(ENFILE)?;
        self.pipes[id] = Pipe {
            used: true,
            reader: true,
            writer: true,
            ..Pipe::EMPTY
        };
        self.ofds[ro] = Some(Ofd {
            target: Target::PipeRead(id),
            opened_link: None,
            flags: flags & O_NONBLOCK,
            offset: 0,
            refs: 1,
            lock: None,
            #[cfg(feature = "disk")]
            proc_watch: None,
        });
        self.ofds[wo] = Some(Ofd {
            target: Target::PipeWrite(id),
            opened_link: None,
            flags: (flags & (O_NONBLOCK | O_DIRECT)) | 1,
            offset: 0,
            refs: 1,
            lock: None,
            #[cfg(feature = "disk")]
            proc_watch: None,
        });
        fds.entries[r] = Some(Descriptor {
            ofd: ro,
            cloexec: flags & O_CLOEXEC != 0,
        });
        fds.entries[w] = Some(Descriptor {
            ofd: wo,
            cloexec: flags & O_CLOEXEC != 0,
        });
        Ok((r as i32, w as i32))
    }
    pub fn pipe_read(&mut self, fds: &Fds, fd: i32, out: &mut [u8]) -> Result<usize> {
        let Target::PipeRead(id) = self.target(fds, fd)? else {
            return Err(EBADF);
        };
        if out.is_empty() {
            return Ok(0);
        }
        let p = &mut self.pipes[id];
        if p.len == 0 {
            return if p.writer { Err(EAGAIN) } else { Ok(0) };
        }
        let was_full = p.len == PIPE_CAPACITY;
        let n = p.read(out);
        if was_full {
            self.notify(Target::PipeWrite(id), POLLOUT);
        }
        Ok(n)
    }
    pub fn pipe_write(&mut self, fds: &Fds, fd: i32, data: &[u8]) -> Result<usize> {
        let ofd = self.entry(fds, fd)?;
        let Target::PipeWrite(id) = ofd.target else {
            return Err(EBADF);
        };
        let packetized = ofd.flags & O_DIRECT != 0;
        if data.is_empty() {
            return Ok(0);
        }
        let p = &mut self.pipes[id];
        if !p.reader {
            return Err(EPIPE);
        }
        let n = p.write(data, packetized)?;
        self.notify(Target::PipeRead(id), POLLIN);
        Ok(n)
    }
    /// Readiness for sources stored in the descriptor table.
    pub fn poll(&self, fds: &Fds, fd: i32) -> Result<u16> {
        self.poll_target(self.target(fds, fd)?)
    }

    pub fn poll_target(&self, target: Target) -> Result<u16> {
        self.poll_target_for(target, None)
    }

    pub fn poll_target_for(&self, target: Target, pid: Option<i32>) -> Result<u16> {
        match target {
            Target::PipeRead(id) => {
                let p = &self.pipes[id];
                Ok((if p.len > 0 { POLLIN } else { 0 }) | (if !p.writer { POLLHUP } else { 0 }))
            }
            Target::PipeWrite(id) => {
                let p = &self.pipes[id];
                Ok((if p.len < PIPE_CAPACITY { POLLOUT } else { 0 })
                    | (if !p.reader { POLLERR } else { 0 }))
            }
            Target::Event(event) => Ok(self.events.ready(event, pid)),
            _ => Err(EINVAL),
        }
    }

    #[cfg(keruba_gv11b_gr)]
    pub fn has_gpu_control(&self, fds: &Fds) -> bool {
        use crate::nvgpu::{Service, discovery::Endpoint};
        let Some(driver) = &self.nvgpu else {
            return false;
        };
        fds.entries.iter().flatten().any(|d| {
            self.ofds[d.ofd].as_ref().is_some_and(|entry| {
                driver.endpoint(entry.target) == Some(Service::Control(Endpoint::Gpu))
            })
        })
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_control_ofd(&self, fds: &Fds, fd: i32) -> Result<usize> {
        use crate::nvgpu::{Service, discovery::Endpoint};
        if self.nvgpu_service(fds, fd)? != Some(Service::Control(Endpoint::Gpu)) {
            return Err(19);
        }
        Self::index(fds, fd)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_poll_ofd(&self, fds: &Fds, fd: i32) -> Result<usize> {
        use crate::nvgpu::Anonymous;
        if self.target(fds, fd)? != Target::Event(EventTarget::NvGpu(Anonymous::HostPoll)) {
            return Err(EINVAL);
        }
        Self::index(fds, fd)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn host_poll_watch(&self, slot: usize) -> u16 {
        self.nvgpu.as_ref().map_or(POLLERR, |gpu| {
            gpu.notifications.ready(self.events.watch_ofd(slot))
        })
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_channel(&self, fds: &Fds, fd: i32) -> Result<usize> {
        use crate::nvgpu::Anonymous;
        if self.target(fds, fd)? != Target::Event(EventTarget::NvGpu(Anonymous::Channel)) {
            return Err(EINVAL);
        }
        Self::index(fds, fd)
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(crate) fn pin_gpu_parent(
        &mut self,
        index: usize,
        parent: crate::nvgpu::Anonymous,
    ) -> Result<()> {
        use crate::nvgpu::Anonymous;
        let file = self
            .ofds
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(EBADF)?;
        if !matches!(parent, Anonymous::AddressSpace | Anonymous::Tsg)
            || file.target != Target::Event(EventTarget::NvGpu(parent))
        {
            return Err(EINVAL);
        }
        file.refs = file.refs.checked_add(1).ok_or(ENFILE)?;
        Ok(())
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub(crate) fn unpin_held_gpu_parent(
        &mut self,
        index: usize,
        parent: crate::nvgpu::Anonymous,
    ) -> Result<()> {
        use crate::nvgpu::Anonymous;
        let file = self
            .ofds
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(EBADF)?;
        // A live TSG ioctl descriptor or a channel's existing AS pin keeps
        // the description alive. Final release always goes through the VFS.
        if file.refs < 2
            || !matches!(parent, Anonymous::AddressSpace | Anonymous::Tsg)
            || file.target != Target::Event(EventTarget::NvGpu(parent))
        {
            return Err(EINVAL);
        }
        file.refs -= 1;
        Ok(())
    }

    /// The anonymous GPU handle follows the open description through dup,
    /// fork and descriptor passing. Its key is reusable only after final close.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_anonymous(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        kind: crate::nvgpu::Anonymous,
    ) -> Result<(i32, usize)> {
        let fd = self.install_named(
            fds,
            limit,
            Target::Event(EventTarget::NvGpu(kind)),
            2,
            !matches!(
                kind,
                crate::nvgpu::Anonymous::HostPoll | crate::nvgpu::Anonymous::TsgEvent
            ),
            None,
        )?;
        Ok((fd, Self::index(fds, fd)?))
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_tsg_event(
        &mut self,
        driver: &mut crate::nvgpu::Driver,
        fds: &mut Fds,
        limit: FileLimit,
        group: usize,
        id: u32,
    ) -> Result<(i32, usize)> {
        use crate::nvgpu::Anonymous;
        if !self
            .ofds
            .get(group)
            .and_then(Option::as_ref)
            .is_some_and(|d| d.target == Target::Event(EventTarget::NvGpu(Anonymous::Tsg)))
            || id >= 6
        {
            return Err(EINVAL);
        }
        driver.events.reserve(group, id)?;
        let (fd, ofd) = self.nvgpu_anonymous(fds, limit, Anonymous::TsgEvent)?;
        driver.events.subscribe(ofd, group, id);
        Ok((fd, ofd))
    }

    /// Undo an anonymous GPU open when its fd could not be written back.
    /// The dispatcher is holding `driver` outside this file table.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_rollback_open(
        &mut self,
        driver: &mut crate::nvgpu::Driver,
        fds: &mut Fds,
        (fd, ofd): (i32, usize),
        fs: &mut Vfs<'_>,
    ) -> Result<()> {
        debug_assert!(self.nvgpu.is_none());
        let parents = driver.release(ofd);
        debug_assert_eq!(parents, [None; 2]);
        self.close(fds, fd, fs, |_| unreachable!())
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_tsg_event_watch(&self, slot: usize) -> u16 {
        let ofd = self.events.watch_ofd(slot);
        self.nvgpu.as_ref().map_or(0, |gpu| gpu.events.ready(ofd))
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_take_tsg_event(&mut self, fds: &Fds, fd: i32) -> Result<u16> {
        let ofd = Self::index(fds, fd)?;
        Ok(self.consume_tsg_event(ofd))
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    fn consume_tsg_event(&mut self, ofd: usize) -> u16 {
        let ready = self.nvgpu.as_mut().map_or(0, |gpu| gpu.events.take(ofd));
        if ready != 0 {
            // Clear cached readiness for every watch of this OFD, including
            // aliases in other pollers. An immediate new post is a new edge.
            self.events.notify(ofd, 0, 0);
        }
        ready
    }

    #[cfg(any(test, keruba_gv11b_gr))]
    pub fn nvgpu_service(&self, fds: &Fds, fd: i32) -> Result<Option<crate::nvgpu::Service>> {
        let Some(driver) = &self.nvgpu else {
            return Ok(None);
        };
        let desc = self.entry(fds, fd)?;
        let endpoint = match desc.target {
            Target::Event(EventTarget::NvGpu(kind)) => Some(kind.service(Self::index(fds, fd)?)),
            target => driver.endpoint(target),
        };
        if endpoint.is_some() && desc.flags & O_PATH != 0 {
            return Err(EBADF);
        }
        Ok(endpoint)
    }

    /// Export a completed fence. Polling never consumes the signal and the
    /// resulting open description may be shared via dup or SCM_RIGHTS.
    #[cfg(any(keruba_gv11b_gr, test))]
    pub fn completed_sync_file(&mut self, fds: &mut Fds, limit: FileLimit) -> Result<i32> {
        self.install_named(
            fds,
            limit,
            Target::Event(EventTarget::SyncFile),
            0,
            true,
            None,
        )
    }

    pub fn eventfd2(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        initial: u32,
        flags: u32,
    ) -> Result<i32> {
        const EFD_SEMAPHORE: u32 = 1;
        if flags & !(O_CLOEXEC | O_NONBLOCK | EFD_SEMAPHORE) != 0 {
            return Err(EINVAL);
        }
        self.check_install(fds, limit)?;
        let event = self.events.counter(initial, flags & EFD_SEMAPHORE != 0)?;
        self.install_named(
            fds,
            limit,
            Target::Event(event),
            2 | (flags & O_NONBLOCK),
            flags & O_CLOEXEC != 0,
            None,
        )
    }

    pub fn epoll_create1(&mut self, fds: &mut Fds, limit: FileLimit, flags: u32) -> Result<i32> {
        if flags & !O_CLOEXEC != 0 {
            return Err(EINVAL);
        }
        self.check_install(fds, limit)?;
        let event = self.events.poller()?;
        self.install_named(
            fds,
            limit,
            Target::Event(event),
            2,
            flags & O_CLOEXEC != 0,
            None,
        )
    }

    pub fn signalfd4(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fd: i32,
        mask: u64,
        flags: u32,
        pid: i32,
    ) -> Result<i32> {
        if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
            return Err(EINVAL);
        }
        let mask = crate::signal::signalfd_mask(mask);
        if fd != -1 {
            let ofd = Self::index(fds, fd)?;
            let Target::Event(EventTarget::Signal(id)) = self.target(fds, fd)? else {
                return Err(EINVAL);
            };
            self.events.set_signal_mask(id, ofd, pid, mask)?;
            return Ok(fd);
        }
        self.check_install(fds, limit)?;
        let event = self.events.signalfd(mask)?;
        self.install_named(
            fds,
            limit,
            Target::Event(event),
            2 | (flags & O_NONBLOCK),
            flags & O_CLOEXEC != 0,
            None,
        )
    }

    pub fn signalfd_mask(&self, id: usize) -> Result<u64> {
        self.events.signal_mask(id)
    }

    pub fn pidfd_open(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        pid: i32,
        flags: u32,
    ) -> Result<i32> {
        self.check_install(fds, limit)?;
        let event = self.events.pidfd(pid)?;
        self.install_named(fds, limit, Target::Event(event), 2 | flags, true, None)
    }

    pub fn pidfd_pid(&self, id: usize) -> Result<i32> {
        self.events.pidfd_pid(id)
    }

    pub fn timerfd_create(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        clock: i32,
        flags: u32,
    ) -> Result<i32> {
        if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
            return Err(EINVAL);
        }
        self.check_install(fds, limit)?;
        let event = self.events.timerfd(clock)?;
        self.install_named(
            fds,
            limit,
            Target::Event(event),
            2 | (flags & O_NONBLOCK),
            flags & O_CLOEXEC != 0,
            None,
        )
    }

    pub fn timerfd_settime(
        &mut self,
        id: usize,
        flags: u32,
        spec: TimerSpec,
        clock: ClockSample,
    ) -> Result<TimerSpec> {
        let result = self.events.set_timer(id, flags, spec, clock);
        if flags & !3 == 0 {
            self.notify(Target::Event(EventTarget::Timer(id)), POLLIN);
        }
        result
    }

    pub fn timerfd_gettime(&mut self, id: usize, clock: ClockSample) -> Result<TimerSpec> {
        self.events.get_timer(id, clock)
    }

    pub fn advance_timers(&mut self, clock: ClockSample) {
        let mut wake = self.events.advance_timers(clock);
        while wake != 0 {
            let id = wake.trailing_zeros() as usize;
            self.notify(Target::Event(EventTarget::Timer(id)), POLLIN);
            wake &= wake - 1;
        }
    }

    pub fn timerfd_read(&mut self, id: usize, clock: ClockSample) -> Result<u64> {
        let result = self.events.read_timer(id, clock);
        self.notify(Target::Event(EventTarget::Timer(id)), 0);
        result
    }

    pub fn event_read(&mut self, event: EventTarget) -> Result<u64> {
        let EventTarget::Counter(id) = event else {
            return Err(EINVAL);
        };
        let value = self.events.read(id)?;
        self.notify(Target::Event(event), POLLOUT);
        Ok(value)
    }

    pub fn event_write(&mut self, event: EventTarget, value: u64) -> Result<()> {
        let EventTarget::Counter(id) = event else {
            return Err(EINVAL);
        };
        self.events.write(id, value)?;
        self.notify(Target::Event(event), POLLIN);
        Ok(())
    }

    fn notify(&mut self, target: Target, wake: u16) {
        if self.events.has_watches()
            && let Some(id) = self
                .ofds
                .iter()
                .position(|ofd| ofd.is_some_and(|o| o.target == target))
            && let Ok(ready) = self.poll_target(target)
        {
            self.events.notify(id, ready, wake);
        }
    }

    pub fn has_event_watches(&self) -> bool {
        self.events.has_watches()
    }

    pub fn event_watch_targets(&self) -> impl Iterator<Item = (usize, Target, Option<i32>)> + '_ {
        self.events
            .external_watches()
            .map(|(slot, id, pid)| (slot, self.ofds[id].expect("live epoll watch").target, pid))
    }

    pub fn observe_events(&mut self, observations: &[Option<Readiness>; MAX_WATCHES]) {
        self.events.observe(observations);
    }

    pub fn epoll_id(&self, fds: &Fds, fd: i32) -> Result<usize> {
        match self.target(fds, fd)? {
            Target::Event(EventTarget::Poller(id)) => Ok(id),
            _ => Err(EINVAL),
        }
    }

    pub fn epoll_ctl(
        &mut self,
        fds: &Fds,
        epfd: i32,
        fd: i32,
        op: Control,
        ready: Readiness,
        signal_pid: Option<i32>,
    ) -> Result<()> {
        let owner = self.epoll_id(fds, epfd)?;
        let ofd = Self::index(fds, fd)?;
        let target = self.target(fds, fd)?;
        let nested = match target {
            Target::Event(EventTarget::Poller(id)) => Some(id),
            _ => None,
        };
        #[cfg(any(test, keruba_gv11b_gr))]
        let tsg_event =
            target == Target::Event(EventTarget::NvGpu(crate::nvgpu::Anonymous::TsgEvent));
        #[cfg(not(any(test, keruba_gv11b_gr)))]
        let tsg_event = false;
        #[cfg(any(test, keruba_gv11b_gr))]
        let ready = if tsg_event {
            self.nvgpu
                .as_ref()
                .map_or(0, |gpu| gpu.events.ready(ofd))
                .into()
        } else {
            ready
        };
        self.events.control(
            owner,
            Key {
                ofd,
                fd,
                single_delivery: tsg_event,
            },
            nested,
            signal_pid,
            op,
            ready,
        )
    }

    pub fn epoll_ready(&self, poller: usize, pid: Option<i32>, out: &mut [Delivery]) -> usize {
        self.events.deliveries(poller, pid, out)
    }

    pub fn epoll_delivered(&mut self, poller: usize, events: &[Delivery]) {
        #[cfg(any(test, keruba_gv11b_gr))]
        for event in events {
            use crate::nvgpu::Anonymous;
            let ofd = self.events.delivered_ofd(event);
            match self.ofds[ofd].as_ref().map(|d| d.target) {
                Some(Target::Event(EventTarget::NvGpu(Anonymous::HostPoll))) => {
                    if let Some(gpu) = &mut self.nvgpu {
                        gpu.notifications.take(ofd);
                    }
                }
                Some(Target::Event(EventTarget::NvGpu(Anonymous::TsgEvent))) => {
                    self.consume_tsg_event(ofd);
                }
                _ => {}
            }
        }
        self.events.delivered(poller, events);
    }
}
impl Default for Files {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod copy_tests;

#[cfg(test)]
mod tests {
    use super::super::vfs::{OpenOptions, ROOT};
    use super::*;

    #[test]
    fn nofile_limits_allocations_without_invalidating_existing_descriptors() {
        let mut arena = [0; 4096];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut table = Fds::new();
        let mut limit = FileLimit::INITIAL;
        let fd = files
            .install(&mut table, limit, Target::Console, 2, false)
            .unwrap();
        let high = files.dup_min(&mut table, limit, fd, 7, false).unwrap();
        assert_eq!(limit.pair(), (MAX_FDS as u64, MAX_FDS as u64));
        assert_eq!(limit.set(4, 3), Err(EINVAL));
        assert_eq!(limit.set(1, MAX_FDS as u64 + 1), Err(EPERM));
        limit.set(2, 3).unwrap();
        assert_eq!(files.target(&table, high), Ok(Target::Console));
        assert_eq!(
            files.dup_min(&mut table, limit, high, 2, false),
            Err(EINVAL)
        );
        assert_eq!(
            files.dup_to(
                &mut table,
                limit,
                DupTo {
                    old: fd,
                    new: high,
                    cloexec: false
                },
                &mut fs,
                |_| {}
            ),
            Err(EBADF),
        );
        assert_eq!(files.pipe2(&mut table, limit, 0), Err(EMFILE));
        assert_eq!(files.dup(&mut table, limit, high), Ok(1));
        assert_eq!(files.check_install(&table, limit), Err(EMFILE));

        let mut copy = files.fork(&table).unwrap();
        assert_eq!(files.target(&copy, high), Ok(Target::Console));
        files.close_all(&mut copy, &mut fs, |_| {}).unwrap();

        let mut other = limit;
        other.set(0, 3).unwrap();
        assert_eq!(files.dup(&mut table, other, high), Err(EMFILE));
        assert_eq!(
            files.dup_min(&mut table, other, high, 0, false),
            Err(EINVAL)
        );
        assert_eq!(files.pipe2(&mut table, other, 0), Err(EMFILE));
        other.set(3, 3).unwrap();
        assert_eq!(files.check_install(&table, other), Ok(()));
        assert_eq!(files.check_install(&table, limit), Err(EMFILE));
        assert_eq!(files.dup(&mut table, other, high), Ok(2));
        assert_eq!(files.check_install(&table, other), Err(EMFILE));
        files.close(&mut table, high, &mut fs, |_| {}).unwrap();
    }

    #[test]
    fn opened_link_tracks_its_own_renames_and_survives_replacement() {
        let mut memory = [0; 4096];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut parent = Fds::new();
        let options = OpenOptions {
            create: true,
            mode: 0o755,
            ..OpenOptions::default()
        };
        let (node, source) = fs.open_named(ROOT, b"source", options).unwrap();
        let source = files
            .install_file(
                &mut parent,
                FileLimit::INITIAL,
                &mut fs,
                source.unwrap(),
                0,
                false,
            )
            .unwrap();
        fs.link(node, ROOT, b"second").unwrap();
        fs.symlink(b"second", ROOT, b"via").unwrap();
        let path = OpenOptions {
            path_only: true,
            ..OpenOptions::default()
        };
        let (same, second) = fs.open_named(ROOT, b"via", path).unwrap();
        assert_eq!(same, node);
        let second = files
            .install_file(
                &mut parent,
                FileLimit::INITIAL,
                &mut fs,
                second.unwrap(),
                0,
                false,
            )
            .unwrap();
        let dup = files
            .dup_min(&mut parent, FileLimit::INITIAL, second, 0, false)
            .unwrap();
        let mut child = files.fork(&parent).unwrap();

        // A same-inode destination leaves both hard links unchanged.
        assert_eq!(fs.rename(ROOT, b"source", ROOT, b"second"), Ok(None));
        let read = |files: &Files, fds: &Fds, fd| {
            files
                .opened_link(fds, fd)
                .unwrap()
                .unwrap()
                .bytes()
                .to_vec()
        };
        assert_eq!(read(&files, &child, second), b"second");
        let update = fs
            .rename(ROOT, b"second", ROOT, b"a-long-executable")
            .unwrap()
            .unwrap();
        files.renamed(&mut fs, update);
        assert_eq!(read(&files, &parent, source), b"source");
        assert_eq!(read(&files, &parent, dup), b"a-long-executable");
        assert_eq!(read(&files, &child, second), b"a-long-executable");

        // The replaced descriptor must not follow the new occupant.
        let (_, name) = fs.open_named(ROOT, b"other", options).unwrap();
        let fd = files
            .install_file(
                &mut parent,
                FileLimit::INITIAL,
                &mut fs,
                name.unwrap(),
                0,
                false,
            )
            .unwrap();
        for (old, new) in [
            ("other", "a-long-executable"),
            ("a-long-executable", "next"),
        ] {
            let update = fs
                .rename(ROOT, old.as_bytes(), ROOT, new.as_bytes())
                .unwrap()
                .unwrap();
            files.renamed(&mut fs, update);
        }
        assert_eq!(read(&files, &parent, fd), b"next");
        assert_eq!(read(&files, &child, second), b"a-long-executable");
        let replaced = files.opened_link(&child, second).unwrap().unwrap();
        let mut buf = [0; 128];
        let len = fs.path_of_entry(&replaced, &mut buf).unwrap();
        assert_eq!(&buf[..len], b"/a-long-executable (deleted)");
        assert_eq!(fs.path_of_entry(&replaced, &mut buf[..len - 1]), Err(34));
        files
            .close_all(&mut child, &mut fs, |_| unreachable!())
            .unwrap();
        files
            .close_all(&mut parent, &mut fs, |_| unreachable!())
            .unwrap();
    }

    #[test]
    fn reopened_link_pins_removed_ancestors_until_the_last_description_closes() {
        let mut memory = [0; 4096];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let source = fs.mkdir(ROOT, b"source", 0o755, 0).unwrap();
        let top = fs.mkdir(ROOT, b"top", 0o755, 0).unwrap();
        let mid = fs.mkdir(top, b"mid", 0o755, 0).unwrap();
        let leaf = fs.mkdir(mid, b"leaf", 0o755, 0).unwrap();
        let create = OpenOptions {
            create: true,
            ..OpenOptions::default()
        };
        let (node, link) = fs.open_named(source, b"data", create).unwrap();
        let fd = files
            .install_file(
                &mut fds,
                FileLimit::INITIAL,
                &mut fs,
                link.unwrap(),
                0,
                false,
            )
            .unwrap();
        let dup = files
            .dup_min(&mut fds, FileLimit::INITIAL, fd, 0, false)
            .unwrap();
        files.set_offset(&fds, fd, 7).unwrap();
        let moved = fs.rename(source, b"data", leaf, b"new").unwrap().unwrap();
        files.renamed(&mut fs, moved);
        fs.unlink(ROOT, b"source", true).unwrap();
        assert_eq!(fs.stat(source), Err(2));
        let link = files.opened_link(&fds, dup).unwrap().unwrap();
        fs.unlink(leaf, b"new", false).unwrap();
        fs.unlink(mid, b"leaf", true).unwrap();
        fs.unlink(top, b"mid", true).unwrap();
        fs.rename(ROOT, b"top", ROOT, b"renamed").unwrap();
        let mut buf = [0; 128];
        assert_eq!(fs.getcwd(leaf, &mut buf), Err(2));
        assert_eq!(fs.lookup(top, b"mid", true), Err(2));
        assert_eq!(fs.stat(top).unwrap().size, 40);
        assert!(fs.next_dirent(top, 2).unwrap().is_none());
        let len = fs.path_of_entry(&link, &mut buf).unwrap();
        assert_eq!(&buf[..len], b"/renamed/mid/leaf/new (deleted)");
        fs.unlink(ROOT, b"renamed", true).unwrap();
        let replacement = fs.mkdir(ROOT, b"renamed", 0o755, 0).unwrap();
        // A new open has its own offset and flags. It keeps just one pin
        // even if a descriptor is duplicated or inherited.
        assert_eq!(fs.reopen(&link, create), Ok(node));
        let again = files
            .install_file(&mut fds, FileLimit::INITIAL, &mut fs, link, O_APPEND, true)
            .unwrap();
        assert_eq!(files.offset(&fds, dup), Ok(7));
        assert_eq!(files.offset(&fds, again), Ok(0));
        assert_eq!(files.getfl(&fds, again), Ok(O_APPEND));
        assert_eq!(files.getfd(&fds, again), Ok(FD_CLOEXEC));
        for old in [fd, dup] {
            files
                .close(&mut fds, old, &mut fs, |_| unreachable!())
                .unwrap();
        }
        let mut child = files.fork(&fds).unwrap();
        files
            .close_all(&mut fds, &mut fs, |_| unreachable!())
            .unwrap();
        let link = files.opened_link(&child, again).unwrap().unwrap();
        let len = fs.path_of_entry(&link, &mut buf).unwrap();
        assert_eq!(&buf[..len], b"/renamed/mid/leaf/new (deleted)");
        files
            .close_all(&mut child, &mut fs, |_| unreachable!())
            .unwrap();
        for old in [node, leaf, mid, top] {
            assert_eq!(fs.stat(old), Err(2));
        }
        assert_eq!(fs.lookup(ROOT, b"renamed", true), Ok(replacement));
        fs.assert_drained();
    }

    #[test]
    fn pipe_lifetime_fork_dup_and_eof() {
        let mut memory = [0; 4096];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut parent = Fds::new();
        let (r, w) = files.pipe2(&mut parent, FileLimit::INITIAL, 0).unwrap();
        let mut child = files.fork(&parent).unwrap();
        let w2 = files
            .dup_min(&mut child, FileLimit::INITIAL, w, 3, false)
            .unwrap();
        files.close(&mut parent, w, &mut fs, |_| {}).unwrap();
        files.close(&mut child, w, &mut fs, |_| {}).unwrap();
        let mut out = [0; 8];
        assert_eq!(files.pipe_read(&parent, r, &mut out), Err(EAGAIN));
        assert_eq!(files.pipe_write(&child, w2, b"abc"), Ok(3));
        assert_eq!(files.pipe_read(&parent, r, &mut out), Ok(3));
        assert_eq!(&out[..3], b"abc");
        files.close(&mut child, w2, &mut fs, |_| {}).unwrap();
        assert_eq!(files.poll(&parent, r), Ok(POLLHUP));
        assert_eq!(files.pipe_read(&parent, r, &mut out), Ok(0));
        files.close_all(&mut child, &mut fs, |_| {}).unwrap();
        files.close_all(&mut parent, &mut fs, |_| {}).unwrap();
    }
    #[test]
    fn fifo_wrap_atomic_write_and_peer_close() {
        let mut memory = [0; 256];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let (r, w) = files
            .pipe2(&mut fds, FileLimit::INITIAL, O_NONBLOCK)
            .unwrap();
        let data = [0x42; PIPE_CAPACITY];
        assert_eq!(files.pipe_write(&fds, w, &data), Ok(PIPE_CAPACITY));
        assert_eq!(files.pipe_write(&fds, w, b"x"), Err(EAGAIN));
        let mut out = [0; 256];
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(256));
        assert_eq!(out, [0x42; 256]);
        assert_eq!(files.pipe_write(&fds, w, &[0x31; 257]), Err(EAGAIN));
        assert_eq!(files.pipe_write(&fds, w, &[0x31; 256]), Ok(256));
        let mut all = [0; PIPE_CAPACITY];
        assert_eq!(files.pipe_read(&fds, r, &mut all), Ok(PIPE_CAPACITY));
        assert!(all[..3840].iter().all(|&x| x == 0x42));
        assert!(all[3840..].iter().all(|&x| x == 0x31));
        files.close(&mut fds, r, &mut fs, |_| {}).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b"x"), Err(EPIPE));
        assert_eq!(files.pipe_write(&fds, w, b""), Ok(0));
        assert_ne!(files.poll(&fds, w).unwrap() & POLLERR, 0);
    }

    #[test]
    fn pipe_packet_flags_are_per_open_description() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        assert_eq!(
            files.pipe2(&mut fds, FileLimit::INITIAL, O_APPEND),
            Err(EINVAL)
        );
        let (r, w) = files
            .pipe2(
                &mut fds,
                FileLimit::INITIAL,
                O_CLOEXEC | O_NONBLOCK | O_DIRECT,
            )
            .unwrap();
        assert_eq!((r, w), (0, 1));
        assert_eq!(files.getfd(&fds, r), Ok(FD_CLOEXEC));
        assert_eq!(files.getfd(&fds, w), Ok(FD_CLOEXEC));
        assert_eq!(files.getfl(&fds, r), Ok(O_NONBLOCK));
        assert_eq!(files.getfl(&fds, w), Ok(1 | O_NONBLOCK | O_DIRECT));

        let duplicate = files.dup(&mut fds, FileLimit::INITIAL, w).unwrap();
        files.setfl(&fds, duplicate, O_NONBLOCK).unwrap();
        files.setfl(&fds, r, O_DIRECT).unwrap();
        assert_eq!(files.getfl(&fds, w), Ok(1 | O_NONBLOCK));
        assert_eq!(files.getfl(&fds, r), Ok(O_DIRECT));
        assert_eq!(files.getfd(&fds, w), Ok(FD_CLOEXEC));
        assert_eq!(files.getfd(&fds, duplicate), Ok(0));

        // Packet mode on the reader does not affect stream writes.
        assert_eq!(files.pipe_write(&fds, duplicate, b"ab"), Ok(2));
        assert_eq!(files.pipe_write(&fds, w, b"cd"), Ok(2));
        let mut out = [0; 4];
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(4));
        assert_eq!(&out, b"abcd");

        files.setfl(&fds, duplicate, O_DIRECT).unwrap();
        assert_eq!(files.getfl(&fds, w), Ok(1 | O_DIRECT));
    }

    #[test]
    fn pipe_packet_reads_stop_at_boundaries_and_discard_short_reads() {
        let mut fs = Vfs::new(&mut []);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let (r, w) = files.pipe2(&mut fds, FileLimit::INITIAL, O_DIRECT).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b"first"), Ok(5));
        assert_eq!(files.pipe_write(&fds, w, b""), Ok(0));
        assert_eq!(files.pipe_write(&fds, w, b"second"), Ok(6));
        assert_eq!(files.pipe_write(&fds, w, b"!"), Ok(1));

        let mut out = [0; 8];
        assert_eq!(files.pipe_read(&fds, r, &mut []), Ok(0));
        assert_eq!(files.pipe_read(&fds, r, &mut out[..2]), Ok(2));
        assert_eq!(&out[..2], b"fi");
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(6));
        assert_eq!(&out[..6], b"second");
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(1));
        assert_eq!(out[0], b'!');
        assert_eq!(files.pipe_read(&fds, r, &mut out), Err(EAGAIN));
        files.close(&mut fds, w, &mut fs, |_| {}).unwrap();
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(0));
    }

    #[test]
    fn pipe_packet_writes_preserve_atomicity_at_capacity_and_wrap() {
        let mut fs = Vfs::new(&mut []);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let (r, w) = files
            .pipe2(&mut fds, FileLimit::INITIAL, O_DIRECT | O_NONBLOCK)
            .unwrap();
        let big = [b'p'; PIPE_BUF + 2];
        assert_eq!(
            files.pipe_write(&fds, w, &big[..PIPE_BUF - 1]),
            Ok(PIPE_BUF - 1)
        );
        assert_eq!(files.pipe_write(&fds, w, b"ab"), Err(EAGAIN));
        assert_eq!(files.pipe_write(&fds, w, &big), Err(EAGAIN));
        let mut out = [0; 8];
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(8));
        assert_eq!(&out, b"pppppppp");

        // The next packet crosses the physical end of the ring.
        assert_eq!(files.pipe_write(&fds, w, b"wrapped"), Ok(7));
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(7));
        assert_eq!(&out[..7], b"wrapped");

        assert_eq!(files.pipe_write(&fds, w, &big), Ok(PIPE_BUF));
        assert_eq!(files.poll(&fds, w), Ok(0));
        assert_eq!(files.pipe_read(&fds, r, &mut out[..1]), Ok(1));
        assert_eq!(out[0], b'p');
        assert_eq!(files.poll(&fds, w), Ok(POLLOUT));
        assert_eq!(files.pipe_write(&fds, w, &big[PIPE_BUF..]), Ok(2));
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(2));
        assert_eq!(&out[..2], b"pp");

        files.close(&mut fds, r, &mut fs, |_| {}).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b""), Ok(0));
        assert_eq!(files.pipe_write(&fds, w, b"x"), Err(EPIPE));
    }

    #[test]
    fn pipe_packet_mode_changes_preserve_the_kind_of_buffered_data() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let (r, w) = files.pipe2(&mut fds, FileLimit::INITIAL, O_DIRECT).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b"packet"), Ok(6));
        files.setfl(&fds, w, 0).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b"stream"), Ok(6));
        files.setfl(&fds, w, O_DIRECT).unwrap();
        assert_eq!(files.pipe_write(&fds, w, b"-tail"), Ok(5));

        let mut out = [0; PIPE_BUF];
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(6));
        assert_eq!(&out[..6], b"packet");
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(11));
        assert_eq!(&out[..11], b"stream-tail");

        files.setfl(&fds, w, 0).unwrap();
        let stream = [b's'; PIPE_BUF - 2];
        assert_eq!(files.pipe_write(&fds, w, &stream), Ok(stream.len()));
        assert_eq!(
            files.pipe_read(&fds, r, &mut out[..PIPE_BUF - 4]),
            Ok(PIPE_BUF - 4)
        );
        files.setfl(&fds, w, O_DIRECT).unwrap();
        // The stream page has two bytes of room at the tail, even though
        // the read has freed almost the entire pipe payload budget.
        assert_eq!(files.pipe_write(&fds, w, b"packet"), Ok(6));
        assert_eq!(files.pipe_write(&fds, w, b"next"), Ok(4));
        assert_eq!(files.pipe_read(&fds, r, &mut out[..3]), Ok(3));
        assert_eq!(&out[..3], b"ssp");
        assert_eq!(files.pipe_read(&fds, r, &mut out), Ok(4));
        assert_eq!(&out[..4], b"next");
    }

    #[test]
    fn descriptors_share_flags_offset_and_final_file_reference() {
        let mut memory = [0; 4096];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let node = fs
            .open(
                ROOT,
                b"file",
                OpenOptions {
                    create: true,
                    write: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        let fd = files
            .install(&mut fds, FileLimit::INITIAL, Target::File(node), 1, false)
            .unwrap();
        let dup = files
            .dup_min(&mut fds, FileLimit::INITIAL, fd, 0, true)
            .unwrap();
        files.set_offset(&fds, fd, 33).unwrap();
        assert_eq!(files.offset(&fds, dup), Ok(33));
        files.setfl(&fds, dup, O_NONBLOCK | O_APPEND).unwrap();
        assert_eq!(files.getfl(&fds, fd), Ok(1 | O_NONBLOCK | O_APPEND));
        assert_eq!(files.getfd(&fds, fd), Ok(0));
        assert_eq!(files.getfd(&fds, dup), Ok(FD_CLOEXEC));
        fs.unlink(ROOT, b"file", false).unwrap();
        files.close_exec(&mut fds, &mut fs, |_| {}).unwrap();
        assert!(fs.stat(node).is_ok());
        assert_eq!(files.target(&fds, dup), Err(EBADF));
        files.close(&mut fds, fd, &mut fs, |_| {}).unwrap();
        assert!(fs.stat(node).is_err());
    }
    #[test]
    fn flock_uses_the_description_across_fork_dup_conversion_and_close() {
        let mut fs = Vfs::new(&mut []);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let mut open = || {
            fs.retain(ROOT).unwrap();
            files
                .install(&mut fds, FileLimit::INITIAL, Target::File(ROOT), 0, false)
                .unwrap()
        };
        let a = open();
        let b = open();
        let dup = files
            .dup_min(&mut fds, FileLimit::INITIAL, a, 0, true)
            .unwrap();
        assert_eq!(files.flock(&fds, a, 3), Err(EINVAL));
        assert_eq!(files.flock(&fds, 72, 1), Err(EBADF));
        files.flock(&fds, a, 1).unwrap();
        files.flock(&fds, b, 1).unwrap();
        // Failed shared-to-exclusive conversion releases a's shared lock.
        assert_eq!(files.flock(&fds, dup, 2 | LOCK_NB), Err(EAGAIN));
        files.flock(&fds, b, 2).unwrap();
        assert_eq!(files.flock(&fds, a, 1), Err(EAGAIN));
        files.flock(&fds, b, 8).unwrap();
        files.flock(&fds, dup, 2).unwrap();
        let mut child = files.fork(&fds).unwrap();
        files.flock(&child, a, 2).unwrap();
        files.close(&mut fds, dup, &mut fs, |_| {}).unwrap();
        files.close(&mut fds, a, &mut fs, |_| {}).unwrap();
        files.close(&mut child, a, &mut fs, |_| {}).unwrap();
        assert_eq!(files.flock(&fds, b, 2), Err(EAGAIN));
        files.close(&mut child, dup, &mut fs, |_| {}).unwrap();
        files.flock(&fds, b, 2).unwrap();
        files.flock(&child, b, 8).unwrap();
        files.close(&mut child, b, &mut fs, |_| {}).unwrap();
        files.close(&mut fds, b, &mut fs, |_| {}).unwrap();
    }

    #[test]
    fn allocation_failures_are_atomic_and_dup_replace() {
        let mut memory = [0; 256];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let last = (MAX_FDS - 1) as i32;
        for _ in 0..last {
            files
                .install(&mut fds, FileLimit::INITIAL, Target::Console, 2, false)
                .unwrap();
        }
        assert_eq!(
            files.pipe2(&mut fds, FileLimit::INITIAL, O_CLOEXEC),
            Err(EMFILE)
        );
        assert_eq!(files.check_install(&fds, FileLimit::INITIAL), Ok(()));
        assert_eq!(
            files.install(&mut fds, FileLimit::INITIAL, Target::Console, 2, false),
            Ok(last)
        );
        assert_eq!(files.check_install(&fds, FileLimit::INITIAL), Err(EMFILE));
        assert_eq!(
            files.dup_to(
                &mut fds,
                FileLimit::INITIAL,
                DupTo {
                    old: 0,
                    new: 0,
                    cloexec: false
                },
                &mut fs,
                |_| {}
            ),
            Err(EINVAL)
        );
        assert_eq!(
            files.dup_to(
                &mut fds,
                FileLimit::INITIAL,
                DupTo {
                    old: 0,
                    new: last,
                    cloexec: true
                },
                &mut fs,
                |_| {}
            ),
            Ok(last)
        );
        assert_eq!(files.getfd(&fds, last), Ok(FD_CLOEXEC));
    }
    #[test]
    fn check_install_detects_global_description_exhaustion() {
        let mut files = Files::new();
        let mut tables: [Fds; MAX_OFD.div_ceil(MAX_FDS)] = core::array::from_fn(|_| Fds::new());
        for (index, table) in tables.iter_mut().enumerate() {
            let count = (MAX_OFD - index * MAX_FDS).min(MAX_FDS);
            for _ in 0..count {
                files
                    .install(table, FileLimit::INITIAL, Target::Console, 2, false)
                    .unwrap();
            }
        }
        let spare = Fds::new();
        assert_eq!(files.check_install(&spare, FileLimit::INITIAL), Err(ENFILE));
        assert_eq!(files.target(&spare, 0), Err(EBADF));
    }
    #[test]
    fn socket_last_close_reported_once() {
        let mut memory = [0; 256];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let fd = files
            .install(&mut fds, FileLimit::INITIAL, Target::Socket(7), 2, false)
            .unwrap();
        assert_eq!(
            files.install(&mut fds, FileLimit::INITIAL, Target::Socket(7), 2, false),
            Err(EINVAL)
        );
        let dup = files
            .dup_min(&mut fds, FileLimit::INITIAL, fd, 0, false)
            .unwrap();
        let mut closed = Vec::new();
        files
            .close(&mut fds, fd, &mut fs, |id| closed.push(id))
            .unwrap();
        assert!(closed.is_empty());
        files
            .close(&mut fds, dup, &mut fs, |id| closed.push(id))
            .unwrap();
        assert_eq!(closed, [7]);
    }
    #[test]
    fn pipe_pool_exhaustion_does_not_allocate_descriptors() {
        let mut memory = [0; 256];
        let mut fs = Vfs::new(&mut memory);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let mut pairs = [(0, 0); MAX_PIPES];
        for pair in &mut pairs {
            *pair = files.pipe2(&mut fds, FileLimit::INITIAL, 0).unwrap();
        }
        assert_eq!(files.pipe2(&mut fds, FileLimit::INITIAL, 0), Err(ENFILE));
        assert_eq!(
            files.install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false),
            Ok((MAX_PIPES * 2) as i32)
        );
        files.close(&mut fds, pairs[0].0, &mut fs, |_| {}).unwrap();
        files.close(&mut fds, pairs[0].1, &mut fs, |_| {}).unwrap();
        assert_eq!(
            files.pipe2(&mut fds, FileLimit::INITIAL, O_CLOEXEC),
            Ok((0, 1))
        );
    }
}
