//! Linux descriptor and serial operations. Copy data across the user boundary
//! before handing it to a provider. A sleeping call is rechecked from scratch.
//! No user mapping or VFS borrow survives a scheduling point.

use crate::{Kernel, RETRY, State, sysfs::O_PATH};
use keruba_linux::{
    fd::{self, O_APPEND, O_CLOEXEC, O_NONBLOCK, POLLERR, POLLHUP, POLLIN, POLLOUT, Target},
    signal::{SIG_SETMASK, SignalInfo},
    vfs::{self, Result},
};

mod events;
#[cfg(feature = "disk")]
mod inotify;
#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod poll_tests;
mod record_lock;
mod select;
#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod transfer_tests;

pub(crate) const STAGE: usize = 16384;
const MAX_IOV: usize = 64;
const POLLNVAL: u16 = 32;
const EBADF: i32 = 9;
const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ESPIPE: i32 = 29;

const RWF_HIPRI: u32 = 1;
const RWF_DSYNC: u32 = 2;
const RWF_SYNC: u32 = 4;
const RWF_APPEND: u32 = 16;
const RWF_NOAPPEND: u32 = 32;

/// Apply preadv2/pwritev2 options to one transfer only. HIPRI is a hint.
/// The synchronous disk path flushes both data and metadata. NOWAIT and
/// atomic writes require guarantees our backends do not provide.
fn rw_flags(mut flags: u32, options: u32) -> Result<u32> {
    if options & !(RWF_HIPRI | RWF_DSYNC | RWF_SYNC | RWF_APPEND | RWF_NOAPPEND) != 0 {
        return Err(95); // EOPNOTSUPP
    }
    if options & RWF_APPEND != 0 {
        if options & RWF_NOAPPEND != 0 {
            return Err(EINVAL);
        }
        flags |= O_APPEND;
    } else if options & RWF_NOAPPEND != 0 {
        flags &= !O_APPEND;
    }
    if options & (RWF_SYNC | RWF_DSYNC) != 0 {
        flags |= crate::sysfs::O_DSYNC;
    }
    Ok(flags)
}

/// One staged console write, including worst-case NL -> CRNL expansion.
/// A successful write commits to this queue. Service it at the next trap,
/// so the host cannot interrupt a writer in the middle of its own serial
/// transfer. Echo is generated separately when the line discipline runs.
pub(crate) struct SerialTx {
    bytes: [u8; STAGE * 2],
    len: usize,
}
impl SerialTx {
    pub(crate) const fn new() -> Self {
        Self {
            bytes: [0; STAGE * 2],
            len: 0,
        }
    }
    fn push(&mut self, b: u8) {
        self.bytes[self.len] = b;
        self.len += 1
    }
}

impl Kernel<'_> {
    pub(crate) fn flush_serial(&mut self) {
        for &b in &self.tx.bytes[..self.tx.len] {
            self.uart.transmit(b)
        }
        self.tx.len = 0;
    }
    pub(crate) fn poll_input(&mut self) {
        if let Some(b) = self.tty.resume_serial() {
            self.uart.transmit(b);
        }
        let mut received = false;
        while self.tty.can_receive() {
            let Some(byte) = self.uart.receive() else {
                break;
            };
            let sig = self.tty.input(byte, |b| self.uart.transmit(b));
            received = true;
            if let Some(sig) = sig
                && self.tty.fg > 0
            {
                let _ = self.tty_signal(self.tty.fg, sig);
            }
        }
        if received && let Some(b) = self.tty.throttle_serial() {
            self.uart.transmit(b);
        }
    }
    fn device(&self, target: Target) -> Result<Option<(u32, u32)>> {
        match target {
            Target::Console => Ok(Some((5, 1))),
            Target::File(n) => {
                let st = self.fs.stat(n)?;
                Ok((st.mode & vfs::S_IFMT == vfs::S_IFCHR).then_some((st.major, st.minor)))
            }
            _ => Ok(None),
        }
    }
    fn tty_for(&self, target: Target) -> Result<&crate::Tty> {
        match target {
            Target::Pty { id, .. } => self.files.ptys.tty(id),
            _ if self.is_tty(target)? => Ok(&self.tty),
            _ => Err(ENOTTY),
        }
    }
    fn tty_for_mut(&mut self, target: Target) -> Result<&mut crate::Tty> {
        match target {
            Target::Pty { id, .. } => self.files.ptys.tty_mut(id),
            _ if self.is_tty(target)? => Ok(&mut self.tty),
            _ => Err(ENOTTY),
        }
    }
    fn foreground_read(&mut self, target: Target) -> Result<()> {
        let tty = self.tty_for(target)?;
        if self.process().controls(tty.session) && tty.fg > 0 && self.process().pgid != tty.fg {
            if self.task().signals.mask() & (1 << 20) != 0
                || self.process().dispositions.action(21)?.handler == 1
            {
                return Err(5);
            }
            self.tty_signal(self.process().pgid, 21)?;
            return Err(RETRY);
        }
        Ok(())
    }
    fn is_tty(&self, target: Target) -> Result<bool> {
        Ok(matches!(target, Target::Pty { .. })
            || matches!(
                self.device(target)?,
                Some((5, 0 | 1) | keruba_linux::tty::SERIAL)
            ))
    }
    fn read_backend(
        &mut self,
        fd: i32,
        target: Target,
        out: &mut [u8],
        pos: Option<u64>,
        flags: u32,
    ) -> Result<usize> {
        let noatime = flags & fd::O_NOATIME != 0;
        if let Some(device) = self.device(target)? {
            return match device {
                (1, 3) => Ok(0),
                #[cfg(feature = "server-root")]
                (1, 11) => {
                    self.files
                        .kmsg_read(&self.tables[self.tasks[self.current].fd_table], fd, out)
                }
                #[cfg(keruba_network)]
                (1, 8 | 9) => {
                    self.net.entropy(out)?;
                    Ok(out.len())
                }
                (1, 5 | 7) => {
                    out.fill(0);
                    Ok(out.len())
                }
                (5, 0 | 1) | keruba_linux::tty::SERIAL => {
                    self.foreground_read(target)?;
                    self.tty.read(out).ok_or(EAGAIN)
                }
                _ => Err(6),
            };
        }
        let fds = &self.tables[self.tasks[self.current].fd_table];
        match target {
            Target::File(n) => {
                let off = pos.unwrap_or(self.files.offset(fds, fd)?);
                #[cfg(keruba_file_alias)]
                self.memory.flush_shared(
                    &mut self.fs,
                    n,
                    off as usize..(off as usize).saturating_add(out.len()),
                );
                let size = match self.fs.info(n)? {
                    Some(info) => self.read_proc(info, off, out)?,
                    #[cfg(feature = "large-root")]
                    None if self.fs.cgroup_file(n).is_some() => self.read_cgroup(n, off, out)?,
                    #[cfg(feature = "disk")]
                    None if self.fs.ext4_unloaded(n) => {
                        let size = self.fs.read_ext4_range(n, self.disk.media, off, out)?;
                        #[cfg(keruba_file_alias)]
                        self.memory
                            .overlay_disk_pages(&self.fs, n, off as usize, &mut out[..size]);
                        if size != 0 {
                            self.fs.record_read(n, noatime)?;
                        }
                        size
                    }
                    #[cfg(keruba_xavier_raw)]
                    None if self.blocks.get(n).is_some() => self.blocks.read(n, off, out)?,
                    None => self.fs.read_with_options(n, off, out, noatime)?,
                };
                if pos.is_none() {
                    self.files.set_offset(fds, fd, off + size as u64)?
                }
                Ok(size)
            }
            Target::Pty { id, master, .. } => {
                if !master {
                    self.foreground_read(target)?
                }
                self.files.ptys.read(id, master, out)
            }
            #[cfg(keruba_network)]
            Target::Socket(id) => match self.net.read(id, out, false) {
                Err(EAGAIN) if flags & O_NONBLOCK == 0 && self.net.datagram_read_closed(id) => {
                    Ok(0)
                }
                result => result,
            },
            Target::PipeRead(_) => self.files.pipe_read(fds, fd, out),
            #[cfg(keruba_gv11b_gr)]
            Target::Event(fd::EventTarget::NvGpu(keruba_linux::nvgpu::Anonymous::TsgEvent)) => {
                Err(EINVAL)
            }
            _ => Err(EBADF),
        }
    }
    fn write_backend(
        &mut self,
        fd: i32,
        target: Target,
        data: &[u8],
        pos: Option<u64>,
        flags: u32,
    ) -> Result<usize> {
        if let Some(device) = self.device(target)? {
            return match device {
                (1, 3 | 5) => Ok(data.len()),
                (1, 7) => Err(28),
                #[cfg(feature = "server-root")]
                (1, 11) => self.files.kmsg_write(crate::memory::nanos(), data),
                (5, 0 | 1) | keruba_linux::tty::SERIAL => {
                    if self.tx.len != 0 {
                        return Err(EAGAIN);
                    }
                    self.tty.output(data, |b| self.tx.push(b));
                    Ok(data.len())
                }
                _ => Err(6),
            };
        }
        if let Target::File(n) = target
            && let Some(file) = self.fs.writable_proc_file(n)?
        {
            return match file {
                vfs::info::Writable::OomScoreAdj(task) => self.write_oom_score_adj(task, data),
                vfs::info::Writable::Comm(task) => {
                    if self.tasks[task].group != self.task().group {
                        return Err(EINVAL);
                    }
                    let end = data
                        .iter()
                        .position(|&byte| byte == 0)
                        .unwrap_or(data.len());
                    self.tasks[task].command.set_name(&data[..end]);
                    Ok(data.len())
                }
            };
        }
        #[cfg(feature = "large-root")]
        if let Target::File(n) = target
            && let Some((group, field)) = self.fs.cgroup_file(n)
        {
            let off = pos.unwrap_or(self.files.offset(self.fds(), fd)?);
            self.write_cgroup(group, field, data)?;
            if pos.is_none() {
                self.files.set_offset(
                    &self.tables[self.tasks[self.current].fd_table],
                    fd,
                    off.saturating_add(data.len() as u64),
                )?;
            }
            return Ok(data.len());
        }
        let fds = &self.tables[self.tasks[self.current].fd_table];
        match target {
            Target::File(n) => {
                let off = pos.unwrap_or(self.files.offset(fds, fd)?);
                let append = flags & O_APPEND != 0;
                #[cfg(keruba_file_alias)]
                let previous = if self.fs.has_shared_pages(n) {
                    self.fs.stat(n)?.size as usize
                } else {
                    0
                };
                #[cfg(feature = "disk")]
                let (size, next) = self.disk.write(&mut self.fs, n, off, data, append)?;
                #[cfg(not(feature = "disk"))]
                let (size, next) = self.fs.write(n, off, data, append)?;
                #[cfg(keruba_file_alias)]
                if size != 0 && previous > 0 {
                    self.memory.update_after_write(
                        &self.fs,
                        n,
                        previous,
                        next as usize,
                        &data[..size],
                    );
                }
                #[cfg(feature = "disk")]
                if flags & crate::sysfs::O_DSYNC != 0 && self.fs.on_ext4(n) {
                    #[cfg(keruba_file_alias)]
                    self.memory
                        .sync_disk_pages(&mut self.fs, &mut self.disk, Some(n))?;
                    self.disk.sync(&mut self.fs)?;
                }
                if pos.is_none() {
                    self.files.set_offset(fds, fd, next)?
                }
                Ok(size)
            }
            Target::Pty { id, master, .. } => {
                let fg = self.files.ptys.tty(id)?.fg;
                let mut raised = 0u64;
                let n = self
                    .files
                    .ptys
                    .write(id, master, data, |sig| raised |= 1u64 << sig)?;
                while raised != 0 && fg > 0 {
                    let sig = raised.trailing_zeros() as u8;
                    raised &= raised - 1;
                    let _ = self.tty_signal(fg, sig);
                }
                Ok(n)
            }
            #[cfg(keruba_network)]
            Target::Socket(id) => self.net.write(
                id,
                data,
                self.tasks[self.current].group.pid,
                self.now(),
                flags & O_NONBLOCK != 0,
            ),
            Target::PipeWrite(_) => self.files.pipe_write(fds, fd, data),
            #[cfg(keruba_gv11b_gr)]
            Target::Event(fd::EventTarget::NvGpu(keruba_linux::nvgpu::Anonymous::TsgEvent)) => {
                Err(EINVAL)
            }
            _ => Err(EBADF),
        }
    }
    fn check_positioned_target(&self, target: Target) -> Result<()> {
        #[cfg(feature = "xavier-kms")]
        if self.drm_for(target).is_some() {
            return Err(ESPIPE);
        }
        #[cfg(feature = "xavier-capture")]
        if self.video_for(target).is_some() {
            return Err(ESPIPE);
        }
        if !matches!(target, Target::File(_)) {
            return Err(ESPIPE);
        }
        match self.device(target)? {
            Some((5, 0 | 1) | keruba_linux::tty::SERIAL) => Err(ESPIPE),
            #[cfg(feature = "server-root")]
            Some((1, 11)) => Err(ESPIPE),
            _ => Ok(()),
        }
    }
    fn transfer_flags(&self, fd: i32, writing: bool, positioned: Option<Target>) -> Result<u32> {
        let flags = self.files.getfl(self.fds(), fd)?;
        if flags & O_PATH != 0 {
            return Err(EBADF);
        }
        // Linux checks positioned support before access mode or buffer
        // import, even when the requested transfer length is zero.
        if let Some(target) = positioned {
            #[cfg(feature = "xavier-kms")]
            if self.files.input_ofd(self.fds(), fd)?.is_some() {
                return Err(ESPIPE);
            }
            self.check_positioned_target(target)?;
        }
        if matches!((writing, flags & 3), (true, 0) | (false, 1) | (_, 3)) {
            return Err(EBADF);
        }
        Ok(flags)
    }
    fn transfer_result(&mut self, result: Result<usize>, flags: u32) -> Result<usize> {
        match result {
            Err(EAGAIN) if flags & O_NONBLOCK == 0 => Err(RETRY),
            Err(32) => {
                let _ = self.queue_local(self.current, SignalInfo::new(13, 128));
                Err(32)
            }
            other => other,
        }
    }
    /// The input is a seekable regular file. Stage a bounded prefix before
    /// invoking the output backend, which can resize or move that same file.
    /// A blocked write leaves both offsets unchanged and retains no bytes.
    fn sendfile(&mut self, dst: i32, src: i32, offset: usize, count: usize) -> Result<usize> {
        let mut word = [0; 8];
        if offset != 0 {
            self.copyin(offset, &mut word)?;
            self.check_write(offset, word.len())?;
        }
        let input = self.transfer_flags(src, false, None)?;
        let Target::File(file) = self.fd_target(src)? else {
            return Err(if offset == 0 { EINVAL } else { 29 });
        };
        let start = if offset == 0 {
            self.files.offset(self.fds(), src)?
        } else {
            u64::from_le_bytes(word)
        };
        if start > i64::MAX as u64 || count > isize::MAX as usize {
            return Err(EINVAL);
        }
        let flags = self.transfer_flags(dst, true, None)?;
        if flags & O_APPEND != 0 {
            return Err(EINVAL);
        }
        let output = self.fd_target(dst)?;
        let mut stage = [0; STAGE];
        #[cfg(keruba_file_alias)]
        self.memory.flush_shared(
            &mut self.fs,
            file,
            start as usize..(start as usize).saturating_add(count.min(STAGE)),
        );
        let size = match self.fs.read_at(file, start, &mut stage[..count.min(STAGE)]) {
            Ok(size) => size,
            #[cfg(feature = "disk")]
            Err(_) if self.fs.ext4_unloaded(file) => self.fs.read_ext4_range(
                file,
                self.disk.media,
                start,
                &mut stage[..count.min(STAGE)],
            )?,
            Err(_) => return Err(EINVAL),
        };
        if size == 0 {
            return Ok(0);
        }
        #[cfg(keruba_file_alias)]
        self.memory
            .overlay_disk_pages(&self.fs, file, start as usize, &mut stage[..size]);
        let result = self.write_backend(dst, output, &stage[..size], None, flags);
        let done = self.transfer_result(result, flags)?;
        if done != 0 {
            self.fs.record_read(file, input & fd::O_NOATIME != 0)?;
            let next = start + done as u64;
            if offset == 0 {
                self.files.set_offset(
                    &self.tables[self.tasks[self.current].fd_table],
                    src,
                    next,
                )?;
            } else {
                self.copyout(offset, &next.to_le_bytes())?;
            }
        }
        Ok(done)
    }
    fn transfer(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        // Both native LP64 ABIs pass the entire offset in arg 3. Arg 4
        // is the unused high word and arg 5 holds the v2 flags. A v2
        // offset of -1 uses ordinary readv/writev position semantics,
        // including on pipes and event descriptors.
        let op = crate::blocking::transfer_number(num, a[3]);
        let options = if matches!(num, 286 | 287) {
            a[5] as u32
        } else {
            0
        };
        let pos = if matches!(op, 67..=70) {
            if a[3] > i64::MAX as usize {
                return Err(EINVAL);
            }
            Some(a[3] as u64)
        } else {
            None
        };
        let fd = a[0] as i32;
        let target = self.fd_target(fd)?;
        let writing = matches!(op, 64 | 66 | 68 | 70);
        let flags = rw_flags(
            self.transfer_flags(fd, writing, pos.map(|_| target))?,
            options,
        )?;
        let mut iov = [(0usize, 0usize); MAX_IOV];
        let count = if matches!(op, 65 | 66 | 69 | 70) {
            if a[2] > MAX_IOV {
                return Err(EINVAL);
            }
            let mut raw = [0; 16 * MAX_IOV];
            self.copyin(a[1], &mut raw[..a[2] * 16])?;
            for (i, v) in iov[..a[2]].iter_mut().enumerate() {
                let rec = &raw[i * 16..i * 16 + 16];
                *v = (
                    usize::from_le_bytes(rec[..8].try_into().unwrap()),
                    usize::from_le_bytes(rec[8..].try_into().unwrap()),
                );
            }
            a[2]
        } else {
            iov[0] = (a[1], a[2]);
            1
        };
        #[cfg(keruba_gv11b_gr)]
        if self.files.dma_buf(self.fds(), fd)?.is_some()
            || matches!(target,Target::File(n) if self.files.prime.nvmap_pending(n))
        {
            return Err(EINVAL);
        }
        if let Target::Event(event) = target {
            return self.transfer_event(event, pos, flags, op, &iov[..count]);
        }
        #[cfg(feature = "xavier-kms")]
        if self.drm_for(target).is_some() {
            if writing {
                return Err(EINVAL);
            }
            let ofd = self.files.drm_ofd(self.fds(), fd)?;
            let result = self.drm_read(ofd, &iov[..count]);
            return self.transfer_result(result, flags);
        }
        #[cfg(feature = "xavier-capture")]
        if self.video_for(target).is_some() {
            if writing {
                return Err(EINVAL);
            }
            let result = self.video_read(&iov[..count]);
            return self.transfer_result(result, flags);
        }
        let mut stage = [0u8; STAGE];
        let mut n = 0;
        for &(addr, len) in &iov[..count] {
            if len > isize::MAX as usize {
                return Err(EINVAL);
            }
            let take = len.min(STAGE - n);
            if writing {
                self.copyin(addr, &mut stage[n..n + take])?
            } else {
                self.check_write(addr, take)?
            }
            n += take;
            if n == STAGE {
                break;
            }
        }
        if n == 0 {
            return Ok(0);
        }
        #[cfg(feature = "xavier-kms")]
        let input = self.files.input_ofd(self.fds(), fd)?;
        #[cfg(feature = "xavier-kms")]
        let input_result = input.map(|ofd| {
            let hub = &mut self.files.input.hub;
            if writing {
                let now = crate::memory::nanos();
                hub.write(
                    ofd,
                    &stage[..n],
                    now,
                    now.saturating_add(self.realtime_offset),
                )
            } else {
                hub.peek(ofd, &mut stage[..n])
            }
        });
        #[cfg(not(feature = "xavier-kms"))]
        let input_result = None;
        let result = if let Some(result) = input_result {
            result
        } else if writing {
            self.write_backend(fd, target, &stage[..n], pos, flags)
        } else {
            self.read_backend(fd, target, &mut stage[..n], pos, flags)
        };
        #[cfg(keruba_network)]
        if !writing
            && result == Err(EAGAIN)
            && flags & O_NONBLOCK == 0
            && let Target::Socket(id) = target
        {
            return self.wait_socket_receive(id);
        }
        let done = self.transfer_result(result, flags)?;
        if !writing {
            let mut copied = 0;
            for &(addr, len) in &iov[..count] {
                if copied == done {
                    break;
                }
                let take = len.min(done - copied);
                self.copyout(addr, &stage[copied..copied + take])?;
                copied += take;
            }
            #[cfg(feature = "xavier-kms")]
            if let Some(ofd) = input {
                self.files.input.hub.consume(ofd, done)?;
            }
        }
        Ok(done)
    }
    fn ready(&mut self, fd: i32) -> Result<u16> {
        #[cfg(feature = "xavier-kms")]
        if let Some(ready) = self
            .files
            .input_poll_fd(self.fds(), fd)?
            .or(self.files.drm_poll_fd(self.fds(), fd)?)
        {
            return Ok(ready);
        }
        #[cfg(feature = "disk")]
        let epochs = self.proc_poll_epochs();
        #[cfg(feature = "disk")]
        if let Some(ready) =
            self.files
                .proc_poll(&self.tables[self.tasks[self.current].fd_table], fd, epochs)?
        {
            return Ok(ready);
        }
        let target = self.fd_target(fd)?;
        #[cfg(feature = "server-root")]
        if self.device(target)? == Some((1, 11)) {
            return self.files.kmsg_poll(self.fds(), fd);
        }
        #[cfg(keruba_gv11b_gr)]
        if target
            == Target::Event(fd::EventTarget::NvGpu(
                keruba_linux::nvgpu::Anonymous::HostPoll,
            ))
        {
            let ofd = self.files.nvgpu_poll_ofd(self.fds(), fd)?;
            return Ok(self.files.nvgpu.as_mut().ok_or(19)?.notifications.take(ofd));
        }
        #[cfg(keruba_gv11b_gr)]
        if target
            == Target::Event(fd::EventTarget::NvGpu(
                keruba_linux::nvgpu::Anonymous::TsgEvent,
            ))
        {
            return self
                .files
                .nvgpu_take_tsg_event(&self.tables[self.tasks[self.current].fd_table], fd);
        }
        let ready = self.ready_target(target)?;
        #[cfg(feature = "disk")]
        if ready & POLLIN != 0
            && let Target::Event(fd::EventTarget::Poller(poller)) = target
        {
            self.files
                .proc_poll_poller(poller, self.process().pid, epochs);
        }
        Ok(ready)
    }
    fn ready_target(&self, target: Target) -> Result<u16> {
        #[cfg(feature = "xavier-capture")]
        if let Some(ready) = self.video_ready(target) {
            return Ok(ready);
        }
        if let Target::Pty { id, master, .. } = target {
            return self.files.ptys.ready(id, master);
        }
        if self.is_tty(target)? {
            return Ok(POLLOUT | if self.tty.readable() { POLLIN } else { 0 });
        }
        match target {
            Target::PipeRead(_) | Target::PipeWrite(_) => self.files.poll_target(target),
            Target::Event(event) => self.event_readiness(event, None).map(|ready| ready.mask),
            Target::File(_) => Ok(POLLIN | POLLOUT),
            #[cfg(keruba_network)]
            Target::Socket(id) => Ok(self.net.ready(id)),
            _ => Err(EBADF),
        }
    }
    fn poll_mask(&mut self, ptr: usize, len: usize) -> Result<()> {
        if ptr != 0 && self.task().pending.saved_mask.is_none() {
            if len != 8 {
                return Err(EINVAL);
            }
            let mut buf = [0; 8];
            self.copyin(ptr, &mut buf)?;
            let old = self
                .task_mut()
                .signals
                .set_mask(SIG_SETMASK, u64::from_le_bytes(buf))?;
            self.task_mut().pending.saved_mask = Some(old);
        }
        Ok(())
    }
    fn complete_poll(&mut self, result: Result<usize>) -> Result<usize> {
        if result != Err(RETRY) {
            self.task_mut().restore_wait_mask();
        }
        result
    }
    fn ppoll(&mut self, a: [usize; 6], timeout: crate::system::RelativeTimeout) -> Result<usize> {
        let n = a[1];
        if n > self.process().nofile.soft() {
            return Err(EINVAL);
        }
        let mut raw = [0; fd::MAX_FDS * 8];
        self.copyin(a[0], &mut raw[..n * 8])?;
        self.check_write(a[0], n * 8)?;
        self.poll_mask(a[3], a[4])?;
        let expired = self.sleep_deadline(timeout)?;
        self.refresh_events();
        let mut count = 0;
        for entry in raw[..n * 8].as_chunks_mut::<8>().0 {
            let fd = i32::from_le_bytes(entry[..4].try_into().unwrap());
            let events = u16::from_le_bytes(entry[4..6].try_into().unwrap());
            let revents = if fd < 0 {
                0
            } else {
                self.ready(fd)
                    .map(|mask| mask & (events | POLLERR | POLLHUP))
                    .unwrap_or(POLLNVAL)
            };
            if revents != 0 {
                count += 1
            }
            entry[6..].copy_from_slice(&revents.to_le_bytes())
        }
        if count == 0 && !expired {
            return Err(RETRY);
        }
        self.copyout(a[0], &raw[..n * 8])?;
        Ok(count)
    }
    fn pselect(&mut self, a: [usize; 6], timeout: crate::system::RelativeTimeout) -> Result<usize> {
        let nfds = a[0] as i32;
        if nfds < 0 {
            return Err(EINVAL);
        }
        let nfds = (nfds as usize).min(fd::MAX_FDS);
        // Both supported ABIs use little-endian 64-bit fd_set words.
        // Touch only the words through nfds, even for a large task table.
        let bytes = nfds.div_ceil(64) * 8;
        let mut input = select::EMPTY;
        for (i, &ptr) in a[1..4].iter().enumerate() {
            if ptr == 0 || nfds == 0 {
                continue;
            }
            self.copyin(ptr, &mut input[i][..bytes])?;
            self.check_write(ptr, bytes)?;
        }
        if a[5] != 0 {
            let mut m = [0; 16];
            self.copyin(a[5], &mut m)?;
            self.poll_mask(
                usize::from_le_bytes(m[..8].try_into().unwrap()),
                usize::from_le_bytes(m[8..].try_into().unwrap()),
            )?;
        }
        let expired = self.sleep_deadline(timeout)?;
        self.refresh_events();
        let (count, output) = select::filter(nfds, &input, |fd| self.ready(fd))?;
        if count == 0 && !expired {
            return Err(RETRY);
        }
        for (i, &ptr) in a[1..4].iter().enumerate() {
            if ptr != 0 && nfds > 0 {
                self.copyout(ptr, &output[i][..bytes])?
            }
        }
        Ok(count)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn poll_x86(&mut self, ptr: usize, n: usize, timeout: i32) -> Result<usize> {
        self.ppoll(
            [ptr, n, 0, 0, 0, 0],
            crate::system::RelativeTimeout::Milliseconds(timeout),
        )
    }

    #[cfg(keruba_x86)]
    pub(crate) fn select_x86(&mut self, a: [usize; 6]) -> Result<usize> {
        let result = self.pselect(a, crate::system::RelativeTimeout::Timeval(a[4]));
        if result.is_ok() {
            let _ = self.select_remainder(a[4]);
        }
        result
    }
    #[cfg(feature = "xavier-kms")]
    fn input_ioctl(&mut self, ofd: usize, request: u32, arg: usize) -> Result<usize> {
        // The largest EVIOCGBIT is the 768-bit key bitmap. Scalar ioctls
        // take the argument itself and must never access it as an address.
        let mut data = [0u8; 96];
        let layout = self.files.input.hub.ioctl_layout(ofd, request)?;
        if layout.input != 0 {
            self.copyin(arg, data.get_mut(..layout.input).ok_or(EINVAL)?)?;
        }
        let result = self
            .files
            .input
            .ioctl(&mut self.fs, ofd, request, arg, &mut data)?;
        let count = layout.copyout(result);
        if count != 0 {
            self.copyout(arg, &data[..count])?;
        }
        Ok(result)
    }

    fn ioctl(&mut self, fd: i32, request: u32, arg: usize) -> Result<usize> {
        let target = self.fd_target(fd)?;
        if self.files.getfl(self.fds(), fd)? & O_PATH != 0 {
            return Err(EBADF);
        }
        #[cfg(keruba_xavier_raw)]
        if let Target::File(node) = target
            && let Some(area) = self.blocks.get(node)
        {
            let bytes = area.bytes;
            match request {
                0x125e => self.copyout(arg, &1i32.to_le_bytes())?, // BLKROGET
                0x1260 => self.copyout(arg, &(bytes / 512).to_le_bytes())?, // BLKGETSIZE
                0x1268 => self.copyout(arg, &512i32.to_le_bytes())?, // BLKSSZGET
                0x80081272 => self.copyout(arg, &bytes.to_le_bytes())?, // BLKGETSIZE64
                0x80081270 => {
                    self.copyout(arg, &(1u32 << bytes.trailing_zeros().min(12)).to_le_bytes())?
                } // BLKBSZGET
                _ => return Err(ENOTTY),
            }
            return Ok(0);
        }
        // PIDFD_GET_INFO has an extensible size in the ioctl command.
        if request & 0xc000_ffff == 0xc000_ff0b
            && let Target::Event(fd::EventTarget::Pid(id)) = target
        {
            return self.pidfd_info(id, request, arg);
        }
        if request == 0x5421 {
            // FIONBIO
            let mut raw = [0; 4];
            self.copyin(arg, &mut raw)?;
            let fds = self.fds();
            let old = self.files.getfl(fds, fd)?;
            let add = if i32::from_le_bytes(raw) != 0 {
                O_NONBLOCK
            } else {
                0
            };
            self.files.setfl(
                &self.tables[self.tasks[self.current].fd_table],
                fd,
                (old & !O_NONBLOCK) | add,
            )?;
            return Ok(0);
        }
        #[cfg(feature = "disk")]
        if request == 0x541b
            && let Target::Event(fd::EventTarget::Inotify(id)) = target
        {
            let count = self.fs.inotify_bytes(id)? as i32;
            return self.copyout(arg, &count.to_le_bytes()).map(|_| 0);
        }
        #[cfg(keruba_network)]
        if let Target::Socket(id) = target {
            return self.socket_ioctl(id, request, arg);
        }
        #[cfg(feature = "xavier-kms")]
        if let Some(ofd) = self.files.input_ofd(self.fds(), fd)? {
            return self.input_ioctl(ofd, request, arg);
        }
        #[cfg(keruba_gv11b_gr)]
        if let Some(service) = self.files.nvgpu_service(self.fds(), fd)? {
            return self.nvgpu_ioctl(fd, service, request, arg);
        }
        #[cfg(keruba_gv11b_gr)]
        if self.files.dma_buf(self.fds(), fd)?.is_some() {
            return self.dma_buf_ioctl(request, arg);
        }
        #[cfg(keruba_gv11b_gr)]
        if matches!(request, fd::prime::HANDLE_TO_FD | fd::prime::FD_TO_HANDLE) {
            let render = self.files.render_client(self.fds(), fd)?;
            #[cfg(feature = "xavier-kms")]
            let card = self.drm_for(target).is_some();
            #[cfg(not(feature = "xavier-kms"))]
            let card = false;
            if render.is_some() || card {
                let result = self.prime_ioctl(fd, render, request, arg);
                // Imports document transfer between drivers. Exporting the
                // same buffer for a completed fence can happen several
                // times per frame, so sample successful render exports.
                if result.is_err()
                    || request == fd::prime::FD_TO_HANDLE
                    || render.is_none_or(|ofd| {
                        self.files
                            .render
                            .as_mut()
                            .is_some_and(|r| r.trace_request(ofd, request))
                    })
                {
                    self.uart.write_args(format_args!(
                        "Keruba PRIME render={render:?} ioctl={request:#010x} result={result:?}\n"
                    ));
                }
                return result;
            }
        }
        #[cfg(keruba_gv11b_gr)]
        if let Some(ofd) = self.files.render_client(self.fds(), fd)? {
            return self.render_ioctl(ofd, request, arg);
        }
        #[cfg(feature = "xavier-kms")]
        if self.drm_for(target).is_some() {
            let ofd = self.files.drm_ofd(self.fds(), fd)?;
            return self.drm_ioctl(ofd, request, arg);
        }
        #[cfg(feature = "xavier-capture")]
        if self.video_for(target).is_some() {
            return self.video_ioctl(request, arg);
        }
        if !self.is_tty(target)? {
            return Err(ENOTTY);
        }
        if let Target::Pty {
            id, master: true, ..
        } = target
        {
            match request {
                0x80045430 => return self.copyout(arg, &(id as u32).to_le_bytes()).map(|_| 0),
                0x40045431 => {
                    let mut b = [0; 4];
                    self.copyin(arg, &mut b)?;
                    self.files.ptys.set_locked(id, i32::from_le_bytes(b) != 0)?;
                    return Ok(0);
                }
                0x80045439 => {
                    let locked = self.files.ptys.locked(id)? as i32;
                    return self.copyout(arg, &locked.to_le_bytes()).map(|_| 0);
                }
                0x5441 => return self.open_peer(id, arg as u32),
                _ => {}
            }
        }
        let sid = self.process().sid;
        let tty = self.tty_for(target)?;
        match request {
            0x5401 => self.copyout(arg, &tty.termios())?,
            0x802c542a => self.copyout(arg, &tty.termios2())?, // TCGETS2
            0x402c542b..=0x402c542d => {
                let mut data = [0; 44];
                self.copyin(arg, &mut data)?;
                if request != 0x402c542b && !matches!(target, Target::Pty { .. }) {
                    self.uart.sync()
                }
                self.tty_for_mut(target)?
                    .set_termios2(data, request == 0x402c542d);
            }
            0x5402..=0x5404 => {
                let mut data = [0; 36];
                self.copyin(arg, &mut data)?;
                if request != 0x5402 && !matches!(target, Target::Pty { .. }) {
                    self.uart.sync()
                }
                self.tty_for_mut(target)?
                    .set_termios(data, request == 0x5404);
            }
            0x540e => {
                if self.process().pid != sid
                    || (tty.session != 0 && tty.session != sid)
                    || (tty.session != sid
                        && (self.tty.session == sid || self.files.ptys.controlling(sid).is_some()))
                    || matches!(target, Target::Pty { master: true, .. })
                {
                    return Err(1);
                }
                // Repeating TIOCSCTTY on our terminal must preserve the
                // foreground group and other processes' associations.
                if self.process().controls(tty.session) {
                    return Ok(0);
                }
                let fg = self.process().pgid;
                let tty = self.tty_for_mut(target)?;
                tty.session = sid;
                tty.fg = fg;
                self.processes.set_session_tty(sid, true);
            }
            0x540f | 0x5429 => {
                if !self.process().controls(tty.session)
                    && !matches!(target, Target::Pty { master: true, .. })
                {
                    return Err(ENOTTY);
                }
                let n = if request == 0x540f {
                    tty.fg
                } else {
                    tty.session
                };
                self.copyout(arg, &n.to_le_bytes())?
            }
            0x5410 => {
                if !self.process().controls(tty.session) {
                    return Err(ENOTTY);
                }
                let mut b = [0; 4];
                self.copyin(arg, &mut b)?;
                let pg = i32::from_le_bytes(b);
                if pg <= 0 {
                    return Err(EINVAL);
                }
                if !self.tasks.iter().any(|t| {
                    t.state != State::Free
                        && self.processes[t.group].pgid == pg
                        && self.processes[t.group].sid == sid
                }) {
                    return Err(1);
                }
                self.tty_for_mut(target)?.fg = pg
            }
            0x5413 => {
                let size = tty.winsize;
                self.copyout(arg, &size)?
            }
            0x5414 => {
                let mut b = [0; 8];
                self.copyin(arg, &mut b)?;
                if b != tty.winsize {
                    let fg = tty.fg;
                    self.tty_for_mut(target)?.winsize = b;
                    if fg > 0 {
                        let _ = self.tty_signal(fg, 28);
                    }
                }
            }
            0x541b => {
                let count = match target {
                    Target::Pty { id, master, .. } => self.files.ptys.queued(id, master)?,
                    _ => tty.queued(),
                };
                self.copyout(arg, &(count as i32).to_le_bytes())?
            }
            0x5422 => {
                // TIOCNOTTY on a non-leader releases just its own
                // association. The session and foreground group survive.
                if !self.process().controls(tty.session)
                    || matches!(target, Target::Pty { master: true, .. })
                {
                    return Err(ENOTTY);
                }
                if self.process().pid == sid {
                    let tty = self.tty_for_mut(target)?;
                    let fg = tty.fg;
                    tty.session = 0;
                    tty.fg = 0;
                    self.processes.set_session_tty(sid, false);
                    if fg > 0 {
                        for sig in [1, 18] {
                            // SIGHUP, SIGCONT
                            let _ = self.tty_signal(fg, sig);
                        }
                    }
                } else {
                    self.process_mut().has_ctty = false;
                }
            }
            _ => return Err(ENOTTY),
        }
        Ok(0)
    }
    pub(crate) fn io_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        let fd = a[0] as i32;
        let i = self.current;
        match num {
            23 => Ok(self.files.dup(
                &mut self.tables[self.tasks[i].fd_table],
                self.processes[self.tasks[i].group].nofile,
                fd,
            )? as usize),
            24 => {
                if a[2] & !(O_CLOEXEC as usize) != 0 {
                    return Err(EINVAL);
                }
                Ok(self.files.dup_to(
                    &mut self.tables[self.tasks[i].fd_table],
                    self.processes[self.tasks[i].group].nofile,
                    fd::DupTo {
                        old: fd,
                        new: a[1] as i32,
                        cloexec: a[2] != 0,
                    },
                    &mut self.fs,
                    |id| self.net.close(id),
                )? as usize)
            }
            25 => {
                let fds = &mut self.tables[self.tasks[i].fd_table];
                match a[1] as i32 {
                    0 | 1030 => Ok(self.files.dup_min(
                        fds,
                        self.processes[self.tasks[i].group].nofile,
                        fd,
                        a[2] as i32,
                        a[1] == 1030,
                    )? as usize),
                    1 => Ok(self.files.getfd(fds, fd)? as usize),
                    2 => self.files.setfd(fds, fd, a[2] as u32).map(|_| 0),
                    3 => Ok(self.files.getfl(fds, fd)? as usize),
                    4 => {
                        let flags = a[2] as u32;
                        if flags & fd::O_NOATIME != 0
                            && self.files.getfl(fds, fd)? & fd::O_NOATIME == 0
                            && let Target::File(node) = self.files.target(fds, fd)?
                            && self.fs.stat(node)?.uid != 0
                        {
                            self.tasks[i].caps.require(crate::system::caps::FOWNER)?;
                        }
                        self.files.setfl(fds, fd, flags).map(|_| 0)
                    }
                    command @ (5..=7 | 36..=38) => self.record_fcntl(fd, command, a[2]),
                    1032 if matches!(
                        self.files.target(fds, fd)?,
                        Target::PipeRead(_) | Target::PipeWrite(_)
                    ) =>
                    {
                        Ok(fd::PIPE_CAPACITY)
                    }
                    command @ (vfs::memfd::ADD_SEALS | vfs::memfd::GET_SEALS) => {
                        self.memfd_fcntl(fd, command, a[2] as u32)
                    }
                    _ => Err(EINVAL),
                }
            }
            29 => self.ioctl(fd, a[1] as u32, a[2]),
            32 => {
                let fds = &self.tables[self.tasks[i].fd_table];
                if self.files.getfl(fds, fd)? & O_PATH != 0 {
                    return Err(EBADF);
                }
                let operation = a[1] as u32;
                match self.files.flock(fds, fd, operation) {
                    Err(EAGAIN) if operation & fd::LOCK_NB == 0 => Err(RETRY),
                    result => result.map(|()| 0),
                }
            }
            57 => self
                .files
                .close(
                    &mut self.tables[self.tasks[i].fd_table],
                    fd,
                    &mut self.fs,
                    |id| self.net.close(id),
                )
                .map(|_| 0),
            59 => {
                self.check_write(a[0], 8)?;
                let (r, w) = self.files.pipe2(
                    &mut self.tables[self.tasks[i].fd_table],
                    self.processes[self.tasks[i].group].nofile,
                    a[1] as u32,
                )?;
                self.copyout(a[0], &r.to_le_bytes())?;
                self.copyout(a[0] + 4, &w.to_le_bytes())?;
                Ok(0)
            }
            63..=70 | 286 | 287 => self.transfer(num, a),
            71 => self.sendfile(fd, a[1] as i32, a[2], a[3]),
            72 | 73 => {
                use crate::system::RelativeTimeout::Timespec;
                let timeout = if num == 72 { a[4] } else { a[2] };
                let result = if num == 72 {
                    self.pselect(a, Timespec(timeout))
                } else {
                    self.ppoll(a, Timespec(timeout))
                };
                let result = self.complete_poll(result);
                if result.is_ok() {
                    // Linux preserves the result if optional timeout writeback fails.
                    let _ = self.timeout_remainder(timeout);
                }
                result
            }
            _ => Err(38),
        }
    }
}
