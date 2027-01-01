//! In-flight SCM_RIGHTS references use the same open description as dup and fork.
use super::{Descriptor, EBADF, ENFILE, Fds, FileLimit, Files, Result, Target, Vfs};

/// A live reference held by a queued UNIX message. The provider releases it
/// through Files when the message leaves the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassedFd(u16);

impl Files {
    pub fn hold_passed(&mut self, fds: &Fds, fd: i32) -> Result<(PassedFd, Target)> {
        let index = Self::index(fds, fd)?;
        let ofd = self.ofds[index].as_mut().ok_or(EBADF)?;
        ofd.refs = ofd.refs.checked_add(1).ok_or(ENFILE)?;
        Ok((PassedFd(index as u16), ofd.target))
    }

    /// Copy the reference into a guest fd. The queue still owns its reference
    /// until it consumes the message, including on a peek or failed install.
    pub fn install_passed(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        held: PassedFd,
        cloexec: bool,
    ) -> Result<i32> {
        let fd = Self::free_fd(fds, limit, 0)?;
        let index = usize::from(held.0);
        let ofd = self.ofds[index].as_mut().ok_or(EBADF)?;
        ofd.refs = ofd.refs.checked_add(1).ok_or(ENFILE)?;
        fds.entries[fd] = Some(Descriptor {
            ofd: index,
            cloexec,
        });
        Ok(fd as i32)
    }

    pub fn release_passed(
        &mut self,
        held: PassedFd,
        fs: &mut Vfs<'_>,
        socket_closed: impl FnMut(usize),
    ) -> Result<()> {
        self.release_description(usize::from(held.0), fs, socket_closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::{FD_CLOEXEC, O_NONBLOCK};

    #[test]
    fn passed_fd_survives_sender_close_and_shares_the_open_description() {
        let mut data = [0; 4096];
        let mut fs = Vfs::new(&mut data);
        let mut files = Files::new();
        let (mut source, mut receiver) = (Fds::new(), Fds::new());
        let fd = files
            .install(&mut source, FileLimit::INITIAL, Target::Socket(3), 2, false)
            .unwrap();
        let (held, target) = files.hold_passed(&source, fd).unwrap();
        assert_eq!(target, Target::Socket(3));
        let mut closed = Vec::new();
        files
            .close(&mut source, fd, &mut fs, |id| closed.push(id))
            .unwrap();
        assert!(closed.is_empty());
        let first = files
            .install_passed(&mut receiver, FileLimit::INITIAL, held, true)
            .unwrap();
        let second = files
            .install_passed(&mut receiver, FileLimit::INITIAL, held, false)
            .unwrap();
        files
            .release_passed(held, &mut fs, |id| closed.push(id))
            .unwrap();
        assert!(closed.is_empty());
        assert_eq!(files.getfd(&receiver, first), Ok(FD_CLOEXEC));
        assert_eq!(files.getfd(&receiver, second), Ok(0));
        files.set_offset(&receiver, first, 23).unwrap();
        files.setfl(&receiver, first, O_NONBLOCK).unwrap();
        assert_eq!(files.offset(&receiver, second), Ok(23));
        assert_eq!(files.getfl(&receiver, second), Ok(2 | O_NONBLOCK));
        files
            .close_all(&mut receiver, &mut fs, |id| closed.push(id))
            .unwrap();
        assert_eq!(closed, [3]);
    }

    #[test]
    fn full_receiver_cannot_install_a_right_and_queue_release_still_closes_it() {
        let mut data = [0; 4096];
        let mut fs = Vfs::new(&mut data);
        let mut files = Files::new();
        let (mut source, mut receiver) = (Fds::new(), Fds::new());
        let mut limit = FileLimit::INITIAL;
        limit.set(1, 1).unwrap();
        files
            .install(&mut receiver, limit, Target::Console, 2, false)
            .unwrap();
        let socket = files
            .install(&mut source, FileLimit::INITIAL, Target::Socket(5), 2, false)
            .unwrap();
        let (held, _) = files.hold_passed(&source, socket).unwrap();
        let mut closed = Vec::new();
        files
            .close(&mut source, socket, &mut fs, |id| closed.push(id))
            .unwrap();
        assert_eq!(
            files.install_passed(&mut receiver, limit, held, false),
            Err(super::super::EMFILE)
        );
        assert!(closed.is_empty());
        files
            .release_passed(held, &mut fs, |id| closed.push(id))
            .unwrap();
        assert_eq!(closed, [5]);
    }
}
