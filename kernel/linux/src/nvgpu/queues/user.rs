//! Mediated Volta usermode submission. Each controller has one ordinary
//! coherent page. C361 NOTIFY_CHANNEL_PENDING stores wake its own queues.
//! Only validated copies of their descriptors enter the hardware GPFIFO.
use super::{Buffer, Driver, Job, PUSHES, Push, Ranges, Rc, Result, Ring, channel, hardware_owner};
use crate::nvgpu::events::Observed;
use channel::{GPFIFO_ENTRY_BYTES, USERD_GP_GET, USERD_GP_PUT, UserQueue};

// C361, NOTIFY_CHANNEL_PENDING. No other offset has side effects.
pub const NOTIFY: u64 = 0x90;

pub trait UserIo {
    fn read_record(&mut self, id: usize, off: u64, out: &mut [u8]) -> Result<()>;
    fn put_word(&mut self, id: usize, off: u64, value: u32) -> Result<()>;
    fn execute(&mut self, job: Job<'_>) -> Result<Observed>;
    fn failed(&mut self, ch: usize, errno: i32);
}

fn word(io: &mut impl UserIo, id: usize, off: u64) -> Result<u32> {
    let mut data = [0; 4];
    io.read_record(id, off, &mut data)?;
    Ok(u32::from_le_bytes(data))
}

pub(super) struct Producer {
    spec: UserQueue,
    userd: Buffer,
    gpfifo: Buffer,
    token: u32,
    get: u32,
    pub(super) pending: bool,
    failed: bool,
}

impl Driver {
    /// The controller and each channel share the lease. Reopening a new
    /// controller in the same file table slot gets a different blank page.
    pub fn control_page(
        &mut self,
        ofd: usize,
        allocate: impl FnOnce(u64) -> Result<Rc<usize>>,
    ) -> Result<Rc<usize>> {
        if ofd >= crate::fd::MAX_OFD {
            return Err(9);
        }
        if let Some((_, page)) = self.controls.iter().find(|(key, _)| *key == ofd) {
            return Ok(page.clone());
        }
        self.controls.try_reserve(1).map_err(|_| 12)?;
        let page = allocate(4096)?;
        self.controls.push((ofd, page.clone()));
        Ok(page)
    }

    pub fn open_on(&mut self, ch: usize, runlist: Option<u32>, page: Rc<usize>) -> Result<()> {
        self.open_channel(ch, runlist)?;
        self.channel(ch)?.control = Some(page);
        Ok(())
    }

    pub fn setup_user(
        &mut self,
        ch: usize,
        spec: UserQueue,
        userd: Buffer,
        gpfifo: Buffer,
        io: &mut impl UserIo,
    ) -> Result<u32> {
        if self.channel(ch)?.control.is_none() {
            return Err(22);
        }
        if !userd.linear() || !gpfifo.linear() || !userd.layout.coherent || !gpfifo.layout.coherent
        {
            return Err(22);
        }
        spec.validate(
            userd.layout.size,
            gpfifo.layout.size,
            *userd.pages == *gpfifo.pages,
        )?;
        if gpfifo.layout.size < 4096 {
            return Err(22);
        }
        let token = self.next_token;
        let next = token.checked_add(1).ok_or(28)?;
        self.setup(ch, spec.queue)?;
        let c = self.channel(ch)?;
        if let Err(err) = io.put_word(*userd.pages, spec.userd.offset + USERD_GP_GET as u64, 0) {
            c.queue = None;
            return Err(err);
        }
        c.queue.as_mut().ok_or(22)?.user = Some(Producer {
            spec,
            userd,
            gpfifo,
            token,
            get: 0,
            pending: false,
            failed: false,
        });
        self.next_token = next;
        Ok(token)
    }

    pub fn has_user_queues(&self) -> bool {
        self.channels
            .iter()
            .any(|c| c.queue.as_ref().is_some_and(|q| q.user.is_some()))
    }

    /// CPU0 calls this while all user aliases are stopped. A page may see
    /// multiple notifications before a trap. A valid token on that page
    /// wakes its queues together. GP_PUT, not the token, bounds each batch.
    pub fn service_users(&mut self, io: &mut impl UserIo) {
        for i in 0..self.channels.len() {
            let c = &self.channels[i];
            let Some(page) = c.control.as_deref().copied() else {
                continue;
            };
            let Some(user) = c.queue.as_ref().and_then(|q| q.user.as_ref()) else {
                continue;
            };
            if user.failed {
                continue;
            }
            match word(io, page, NOTIFY).and_then(|value| {
                if value == 0 || value != user.token {
                    return Ok(false);
                }
                io.put_word(page, NOTIFY, 0)?;
                Ok(true)
            }) {
                Ok(false) => continue,
                Ok(true) => {
                    for other in &mut self.channels {
                        if other.control.as_deref() == Some(&page)
                            && let Some(ring) = other.queue.as_mut()
                            && ring.power != super::power::State::Idle
                            && let Some(q) = ring.user.as_mut()
                        {
                            q.pending = true;
                        }
                    }
                }
                Err(err) => {
                    let c = &mut self.channels[i];
                    if let Some(q) = c.queue.as_mut().and_then(|q| q.user.as_mut()) {
                        q.failed = true;
                    }
                    io.failed(c.ofd, err);
                }
            }
        }
        for index in 0..self.channels.len() {
            let c = &mut self.channels[index];
            let (Some(ring), Some(space)) = (c.queue.as_mut(), c.space) else {
                continue;
            };
            if ring.power == super::power::State::Idle
                || !ring.user.as_ref().is_some_and(|u| u.pending && !u.failed)
            {
                continue;
            }
            let result = self
                .spaces
                .iter()
                .find(|(ofd, _)| *ofd == space)
                .ok_or(9)
                .and_then(|(_, vm)| {
                    ring.drain(
                        io,
                        hardware_owner(space),
                        vm.ranges(),
                        c.watchdog,
                        self.groups
                            .iter()
                            .find(|g| Some(g.ofd) == c.group)
                            .ok_or(22)?,
                    )
                });
            let ch = c.ofd;
            match result {
                Ok(events) => self.post_events(ch, events),
                Err(err) => {
                    if let Some(user) = &mut ring.user {
                        user.failed = true;
                    }
                    io.failed(ch, err);
                }
            }
        }
    }
}

impl Ring {
    fn drain(
        &mut self,
        io: &mut impl UserIo,
        owner: usize,
        ranges: &Ranges,
        watchdog: super::Watchdog,
        group: &super::Group,
    ) -> Result<Observed> {
        let user = self.user.as_mut().ok_or(22)?;
        let userd = *user.userd.pages;
        let offset = user.spec.userd.offset;
        let put = word(io, userd, offset + USERD_GP_PUT as u64)?;
        if put >= self.entries {
            return Err(22);
        }
        if put == user.get {
            user.pending = false;
            return Ok(Observed::default());
        }
        // Trust the kernel consumer cursor only. Never overwrite hardware
        // completion on a failed descriptor, VM lookup or execution.
        self.pushes.clear();
        let mut get = user.get;
        while get != put && self.pushes.len() < PUSHES as usize {
            let mut record = [0; GPFIFO_ENTRY_BYTES];
            io.read_record(
                *user.gpfifo.pages,
                user.spec.gpfifo_entry_offset(get)?,
                &mut record,
            )?;
            let p = channel::decode_push(&record)?;
            ranges.walk(p.va, p.bytes.into(), |span| {
                if span.kind == 0 { Ok(()) } else { Err(22) }
            })?;
            self.pushes.push(Push {
                va: p.va,
                bytes: p.bytes,
                no_prefetch: p.wait,
            });
            get = (get + 1) & (self.entries - 1);
        }
        let events = io.execute(Job {
            owner,
            lane: self.lane,
            runlist: group.runlist,
            schedule: group.schedule,
            graphics_group: group.graphics_group(),
            watchdog,
            ranges,
            pushes: &self.pushes,
        })?;
        user.get = get;
        user.pending = get != put;
        io.put_word(userd, offset + USERD_GP_GET as u64, get)?;
        Ok(events)
    }
}

#[cfg(test)]
mod tests;
