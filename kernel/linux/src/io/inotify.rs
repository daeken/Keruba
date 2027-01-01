//! Linux inotify syscalls and whole-record transfers to userspace.
use super::{EAGAIN, EBADF, EINVAL, Kernel};
use keruba_linux::{
    fd::{EventTarget, POLLIN, Target},
    vfs::{Result, inotify},
};

const ESPIPE: i32 = 29;
const EFAULT: i32 = 14;
const POLLRDNORM: u16 = 0x40;

fn segments(
    iov: &[(usize, usize)],
    mut offset: usize,
    mut count: usize,
) -> impl Iterator<Item = Result<(usize, usize)>> + '_ {
    iov.iter().filter_map(move |&(address, len)| {
        if count == 0 {
            return None;
        }
        if offset >= len {
            offset -= len;
            return None;
        }
        let take = count.min(len - offset);
        let start = address.checked_add(offset).ok_or(EFAULT);
        offset = 0;
        count -= take;
        Some(start.map(|start| (start, take)))
    })
}

impl Kernel<'_> {
    pub(crate) fn inotify_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        if num == 26 {
            let limit = self.process().nofile;
            let fds = &mut self.tables[self.tasks[self.current].fd_table];
            return self
                .files
                .inotify_init(fds, limit, &mut self.fs, a[0] as u32)
                .map(|fd| fd as usize);
        }
        let Target::Event(EventTarget::Inotify(id)) = self.fd_target(a[0] as i32)? else {
            return Err(EINVAL);
        };
        match num {
            27 => {
                let mut path = [0; 4096];
                let len = self.cstr(a[1], &mut path)?;
                let mask = a[2] as u32;
                let path = &path[..len];
                let cwd = self.process().cwd;
                let follow = mask & inotify::DONT_FOLLOW == 0;
                // A proc fd link jumps to the opened inode. In particular,
                // O_PATH | O_NOFOLLOW can pin a symlink itself. Looking up
                // its displayed name would follow it or race a rename.
                let node = if follow && let Some(link) = self.proc_link(cwd, path)? {
                    match link.target {
                        Target::File(node) | Target::Pty { node, .. } => node,
                        _ => return Err(95),
                    }
                } else {
                    self.fs.lookup(cwd, path, follow)?
                };
                self.fs.inotify_add(id, node, mask).map(|wd| wd as usize)
            }
            28 => self.fs.inotify_remove(id, a[1] as i32).map(|()| 0),
            _ => unreachable!(),
        }
    }

    pub(in crate::io) fn inotify_ready(&self, id: usize) -> u16 {
        if self.fs.inotify_ready(id) {
            POLLIN | POLLRDNORM
        } else {
            0
        }
    }

    pub(in crate::io) fn inotify_transfer(
        &mut self,
        id: usize,
        pos: Option<u64>,
        flags: u32,
        num: usize,
        iov: &[(usize, usize)],
    ) -> Result<usize> {
        if pos.is_some() {
            return Err(ESPIPE);
        }
        if !matches!(num, 63 | 65) {
            return Err(EBADF);
        }
        let room = iov.iter().try_fold(0usize, |sum, &(_, len)| {
            sum.checked_add(len)
                .filter(|&n| n <= isize::MAX as usize)
                .ok_or(EINVAL)
        })?;
        if iov.is_empty() {
            return Ok(0);
        }
        let mut done = 0;
        let mut bytes = [0; inotify::MAX_EVENT_SIZE];
        loop {
            let len = match self.fs.inotify_first(id, &mut bytes) {
                Ok(n) if n <= room - done => n,
                Ok(_) if done != 0 => return Ok(done),
                Ok(_) => return Err(EINVAL),
                Err(EAGAIN) if done != 0 => return Ok(done),
                Err(error) => return self.transfer_result(Err(error), flags),
            };
            if let Err(error) = self.copy_inotify_record(iov, done, &bytes[..len]) {
                return if done != 0 { Ok(done) } else { Err(error) };
            }
            self.fs.inotify_consume(id)?;
            done += len;
        }
    }

    fn copy_inotify_record(
        &mut self,
        iov: &[(usize, usize)],
        offset: usize,
        bytes: &[u8],
    ) -> Result<()> {
        for chunk in segments(iov, offset, bytes.len()) {
            let (address, len) = chunk?;
            self.check_write(address, len)?;
        }
        let mut copied = 0;
        for chunk in segments(iov, offset, bytes.len()) {
            let (address, len) = chunk?;
            self.copyout(address, &bytes[copied..copied + len])?;
            copied += len;
        }
        Ok(())
    }
}
