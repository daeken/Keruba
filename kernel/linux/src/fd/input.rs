//! A uinput device lives until UI_DEV_DESTROY or the last reference to
//! its control OFD. An evdev queue belongs to one open description, even
//! across dup, fork and descriptor passing. Inode identities include a
//! generation, so a reused event number cannot reconnect an old reader.
#[cfg(test)]
mod tests;

use super::{Fds, Files, Node, Result, Target, Vfs};
use crate::input::{Hub, MAX_DEVICES, UCREATE, UDESTROY};

pub struct Devices {
    pub hub: Hub,
    control: Option<Node>,
    events: [Option<Node>; MAX_DEVICES],
}

impl Devices {
    pub(super) const fn new() -> Self {
        Self {
            hub: Hub::new(),
            control: None,
            events: [None; MAX_DEVICES],
        }
    }

    pub fn install(&mut self, fs: &mut Vfs<'_>) -> Result<()> {
        self.control = Some(fs.register_uinput()?);
        Ok(())
    }

    pub fn matches(&self, target: Target) -> bool {
        matches!(target, Target::File(node) if self.control == Some(node) || self.events.contains(&Some(node)))
    }

    pub(super) fn open(&mut self, ofd: usize, target: Target) -> Result<()> {
        if let Target::File(node) = target {
            if self.control == Some(node) {
                return self.hub.open_control(ofd);
            }
            if let Some(index) = self.events.iter().position(|&id| id == Some(node)) {
                return self.hub.open_event(ofd, index);
            }
        }
        Ok(())
    }

    fn unpublish(&mut self, fs: &mut Vfs<'_>, ofd: usize) -> Result<()> {
        if self.hub.is_control(ofd)
            && let Some(index) = self.hub.index(ofd)
        {
            let meta = self.hub.metadata(index).ok_or(5)?;
            fs.unpublish_input(index, meta, self.events[index].ok_or(5)?)?;
            self.events[index] = None;
        }
        Ok(())
    }

    pub(super) fn release(&mut self, ofd: usize, fs: &mut Vfs<'_>) -> Result<()> {
        self.unpublish(fs, ofd)?;
        self.hub.close(ofd);
        Ok(())
    }

    pub fn ioctl(
        &mut self,
        fs: &mut Vfs<'_>,
        ofd: usize,
        request: u32,
        arg: usize,
        data: &mut [u8],
    ) -> Result<usize> {
        if request == UDESTROY {
            self.unpublish(fs, ofd)?;
        }
        let result = self.hub.ioctl(ofd, request, arg, data)?;
        if request == UCREATE {
            let index = self.hub.index(ofd).ok_or(5)?;
            let meta = self.hub.metadata(index).ok_or(5)?;
            match fs.publish_input(index, meta) {
                Ok(node) => self.events[index] = Some(node),
                Err(e) => {
                    self.hub.undo_create(ofd);
                    return Err(e);
                }
            }
        }
        Ok(result)
    }

    pub(super) fn assert_drained(&self) {
        assert!(self.hub.idle() && self.events.iter().all(Option::is_none));
    }
}

impl Files {
    pub fn input_ofd(&self, fds: &Fds, fd: i32) -> Result<Option<usize>> {
        let ofd = Self::index(fds, fd)?;
        Ok(self.input.hub.contains(ofd).then_some(ofd))
    }

    fn input_poll(&self, ofd: usize) -> Option<u16> {
        self.input
            .hub
            .contains(ofd)
            .then(|| self.input.hub.poll(ofd) as u16)
    }

    pub fn input_poll_fd(&self, fds: &Fds, fd: i32) -> Result<Option<u16>> {
        Ok(self.input_poll(Self::index(fds, fd)?))
    }

    pub fn input_poll_watch(&self, slot: usize) -> Option<u16> {
        self.input_poll(self.events.watch_ofd(slot))
    }
}
