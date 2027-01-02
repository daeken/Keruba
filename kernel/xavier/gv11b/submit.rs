//! Serialized, virtual-addressed CE2 submissions. There is no user-supplied
//! command stream. The entire backing allocation stays pinned until reset.
use super::{BASE, Error, Event, Io, Result, arena::Addresses, cursor::Cursor, fifo, hub};

/// CPU-side volatile access to the pinned USERD and semaphore.
pub trait Memory {
    /// The GP_GET, GP_PUT and one-word fence in that order.
    fn progress(&self) -> [u32; 3];
    fn publish(&mut self, put: u32);
}

pub struct Job<'a> {
    pub inventory: bool,
    pub dma: Addresses,
    pub token: u32,
    pub memory: &'a mut dyn Memory,
}

fn inspect(hw: &mut impl Io, report: &mut impl FnMut(Event)) {
    for offset in [0x1100, 0x1710, 0x1714, 0x100c80, 0x100a20, 0x100e60] {
        report(Event::Register(offset, hw.read(BASE + offset)));
    }
    if hw.read(BASE + 0x100e60) & (1 << 31) != 0 {
        for offset in [0x100e4c, 0x100e50, 0x100e54, 0x100e58, 0x100e5c] {
            report(Event::Register(offset, hw.read(BASE + offset)));
        }
    }
}

// R32 enables periodic GP_GET writeback for the RAMFC flag at +0xf4.
const TIMER: usize = BASE + 0x225c;

/// Ties one initialized GPFIFO to its BAR2 binding until stop.
pub(super) struct Stream {
    hub: hub::Hub,
    queue: fifo::Queue,
    timer: u32,
    seed: u32,
    cursor: Cursor,
    failed: bool,
}

impl Stream {
    pub(super) fn open(
        hw: &mut impl Io,
        pbdma: u8,
        a: Addresses,
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<Self> {
        if seed == 0 {
            return Err(Error::Stale);
        }
        let queue = fifo::Queue {
            pbdma,
            ramin: a.channel_ramin,
            runlist: a.runlist,
        };
        let hub = hub::Hub::claim(hw).map_err(Error::Hub)?;
        report(Event::Arena(a, seed));
        if let Err(e) = hub.attach(hw, a) {
            inspect(hw, report);
            // An unfinished bind retains its backing through domain reset.
            if e != hub::Error::Bind {
                hub.detach(hw).map_err(Error::Hub)?;
            }
            return Err(Error::Hub(e));
        }
        report(Event::Bar(hw.read(BASE + 0x1714)));
        let timer = hw.read(TIMER);
        hw.write(TIMER, 100);
        hw.barrier();
        report(Event::Queue("empty", queue.snapshot(hw)));
        if let Err(e) = queue.bind(hw) {
            report(Event::Queue("refused", queue.snapshot(hw)));
            inspect(hw, report);
            if !matches!(e, fifo::Error::InvalidQueue | fifo::Error::Busy) {
                queue.stop(hw).map_err(Error::Stop)?;
            }
            Self::detach(hw, timer, hub, report)?;
            return Err(Error::Channel(e));
        }
        report(Event::Queue("bound", queue.snapshot(hw)));
        Ok(Self {
            hub,
            queue,
            timer,
            seed,
            cursor: Cursor::start(),
            failed: false,
        })
    }

    /// Exchange the sole active CE2 runlist, preserving the console's
    /// cursor and keeping BAR2, the timer and the power votes pinned.
    /// Record the new owner before its first register write. A failed
    /// handoff poisons normal uploads and close only stops the owner
    /// whose backing may still be live.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn exchange(
        &mut self,
        hw: &mut impl Io,
        next: fifo::Queue,
    ) -> core::result::Result<fifo::Queue, super::gr_exec::Error> {
        use super::gr_exec::Error as Exec;
        let prev = self.queue;
        if self.failed
            || prev.pbdma != 2
            || next.pbdma != 2
            || [prev.ramin, prev.runlist]
                .iter()
                .any(|a| [next.ramin, next.runlist].contains(a))
        {
            return Err(Exec::State);
        }
        self.failed = true;
        prev.check_copy(hw).map_err(Exec::Queue)?;
        prev.stop(hw).map_err(Exec::Queue)?;
        hub::synchronize_graphics(hw).map_err(Exec::Sync)?;
        self.queue = next;
        next.bind(hw).map_err(Exec::Queue)?;
        next.check_copy(hw).map_err(Exec::Queue)?;
        self.failed = false;
        Ok(prev)
    }

    pub(super) fn issue(
        &mut self,
        hw: &mut impl Io,
        memory: &mut dyn Memory,
        report: &mut impl FnMut(Event),
    ) -> Result<u32> {
        if self.failed {
            return Err(Error::Stale);
        }
        // Only a completed fence allows reuse of the upload allocation.
        self.failed = true;
        hub::clean(hw).map_err(Error::Hub)?;
        let start = memory.progress();
        report(Event::Progress(start));
        if start != self.cursor.words() {
            return Err(Error::Stale);
        }
        let next = self.cursor.next(self.seed);
        hw.barrier();
        memory.publish(next.index);
        self.queue.ring(hw);
        hw.barrier();
        for _ in 0..25_000 {
            let now = memory.progress();
            if self.cursor.complete(next, now).ok_or(Error::Stale)? {
                hw.barrier();
                hub::clean(hw).map_err(Error::Hub)?;
                self.cursor = next;
                self.failed = false;
                report(Event::Progress(now));
                return Ok(next.fence);
            }
            hw.delay_us(10);
        }
        report(Event::Progress(memory.progress()));
        Err(Error::Timeout)
    }

    fn detach(
        hw: &mut impl Io,
        timer: u32,
        hub: hub::Hub,
        report: &mut impl FnMut(Event),
    ) -> Result<()> {
        hw.write(TIMER, timer);
        let drained = hub.drain(hw);
        let detached = hub.detach(hw);
        report(Event::Bar(hw.read(BASE + 0x1714)));
        drained.map_err(Error::Hub)?;
        detached.map_err(Error::Hub)
    }

    pub(super) fn close(self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<()> {
        if self.failed {
            inspect(hw, report);
        }
        report(Event::Queue("executed", self.queue.snapshot(hw)));
        let stopped = self.queue.stop(hw);
        report(Event::Queue("stop", self.queue.snapshot(hw)));
        // Never detach a potentially live queue, even on a timeout.
        stopped.map_err(Error::Stop)?;
        Self::detach(hw, self.timer, self.hub, report)
    }
}

#[cfg(test)]
mod tests {
    use super::super::cursor::ENTRIES;
    use super::*;

    #[test]
    fn completion_requires_fresh_get_put_and_release_across_wrap() {
        let mut c = Cursor::start();
        for i in 0..(ENTRIES * 4 + 2) {
            assert_eq!(c.index, i % ENTRIES);
            let n = c.next(1);
            assert_ne!(n.fence, 0);
            assert_ne!(n.fence, c.fence);
            assert_eq!(c.complete(n, n.words()), Some(true));
            for partial in [
                [c.index, n.index, c.fence],
                [n.index, n.index, c.fence],
                [c.index, n.index, n.fence],
            ] {
                assert_eq!(c.complete(n, partial), Some(false));
            }
            for invalid in [
                c.words(),
                [n.index, n.index, 0xdeadbeef],
                [ENTRIES, n.index, n.fence],
            ] {
                assert_eq!(c.complete(n, invalid), None);
            }
            c = n;
        }
    }
}
