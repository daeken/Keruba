//! R32 TSG event fds. Each subscription has a coalescing pending bit.
//! The dispatcher posts observed events while the owning TSG is known.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_tsg.c
use super::alloc::vec::Vec;
use crate::{
    fd::{POLLIN, POLLPRI},
    vfs::Result,
};

const READY: u16 = POLLIN | POLLPRI;
const BLOCKING_SYNC: u32 = 2;
const GR_SEMAPHORE_WRITE_AWAKEN: u32 = 5;

/// Bits retired by the renderer, after completion and synchronization.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Observed {
    pub semaphore: bool,
    pub nonstall: bool,
}

impl super::Driver {
    // R32 gk20a_gr_handle_semaphore_pending targets the issuing TSG.
    // gk20a_gr_nonstall_isr instead wakes the bound channels together.
    pub fn post_events(&mut self, ch: usize, events: Observed) {
        if events.semaphore
            && let Some(group) = self
                .channels
                .iter()
                .find(|c| c.ofd == ch)
                .and_then(|c| c.group)
        {
            self.events.post(group, GR_SEMAPHORE_WRITE_AWAKEN);
        }
        if events.nonstall {
            self.events
                .broadcast(BLOCKING_SYNC, self.channels.iter().filter_map(|c| c.group));
        }
    }
}

struct Subscription {
    ofd: usize,
    group: Option<usize>,
    id: u32,
    pending: bool,
}

#[derive(Default)]
pub struct Events {
    subscriptions: Vec<Subscription>,
}

impl Events {
    pub(crate) fn reserve(&mut self, group: usize, id: u32) -> Result<()> {
        if self
            .subscriptions
            .iter()
            .any(|s| s.group == Some(group) && s.id == id)
        {
            return Err(22);
        }
        self.subscriptions.try_reserve(1).map_err(|_| 12)
    }

    pub(crate) fn subscribe(&mut self, ofd: usize, group: usize, id: u32) {
        self.subscriptions.push(Subscription {
            ofd,
            group: Some(group),
            id,
            pending: false,
        });
    }

    /// Post for the live logical TSG OFD associated with the observed source.
    pub fn post(&mut self, group: usize, id: u32) {
        if let Some(s) = self
            .subscriptions
            .iter_mut()
            .find(|s| s.group == Some(group) && s.id == id)
        {
            s.pending = true;
        }
    }

    /// Fan out a hardware event to the caller's eligible logical TSG OFDs.
    pub fn broadcast(&mut self, id: u32, groups: impl IntoIterator<Item = usize>) {
        for group in groups {
            self.post(group, id);
        }
    }

    pub(crate) fn ready(&self, ofd: usize) -> u16 {
        if self.subscriptions.iter().any(|s| s.ofd == ofd && s.pending) {
            READY
        } else {
            0
        }
    }

    pub(crate) fn take(&mut self, ofd: usize) -> u16 {
        let posted = self
            .subscriptions
            .iter_mut()
            .find(|s| s.ofd == ofd)
            .is_some_and(|s| core::mem::take(&mut s.pending));
        if posted { READY } else { 0 }
    }

    pub(super) fn release(&mut self, ofd: usize) {
        self.subscriptions.retain_mut(|s| {
            if s.group == Some(ofd) {
                // The fd can outlive its TSG. Keep a posted bit available,
                // and detach before the group OFD number can be reused.
                s.group = None;
            }
            s.ofd != ofd
        });
    }

    pub(super) fn is_empty(&self) -> bool {
        self.subscriptions.is_empty()
    }
}

#[cfg(test)]
mod tests;
