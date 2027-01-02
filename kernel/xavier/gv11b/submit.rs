//! A single virtual-addressed CE2 submission. There is no user-supplied
//! command stream. The entire backing allocation stays pinned until reset.
use super::{BASE, Error, Event, Io, Result, arena::Addresses, fifo, hub};

/// CPU-side volatile access to the pinned USERD and semaphore.
pub trait Memory {
    /// The GP_GET, GP_PUT and one-word fence in that order.
    fn progress(&self) -> [u32; 3];
    fn publish_one(&mut self);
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

fn dispatch(
    hw: &mut impl Io,
    queue: &fifo::Queue,
    job: &mut Job<'_>,
    report: &mut impl FnMut(Event),
) -> Result<()> {
    report(Event::Queue("empty", queue.snapshot(hw)));
    if let Err(e) = queue.bind(hw) {
        report(Event::Queue("refused", queue.snapshot(hw)));
        if !matches!(e, fifo::Error::InvalidQueue | fifo::Error::Busy) {
            queue.stop(hw).map_err(Error::Stop)?;
        }
        return Err(Error::Channel(e));
    }
    report(Event::Queue("bound", queue.snapshot(hw)));
    let result = (|| {
        hub::clean(hw).map_err(Error::Hub)?;
        let start = job.memory.progress();
        report(Event::Progress(start));
        if start != [0; 3] || job.token == 0 {
            return Err(Error::Stale);
        }
        hw.barrier();
        job.memory.publish_one();
        queue.ring(hw);
        hw.barrier();
        // Limit waiting even if a front end cannot fetch the command.
        for _ in 0..25_000 {
            let now = job.memory.progress();
            if now == [1, 1, job.token] {
                hw.barrier();
                return hub::clean(hw).map_err(Error::Hub);
            }
            if now[2] != 0 && now[2] != job.token {
                return Err(Error::Stale);
            }
            hw.delay_us(10);
        }
        Err(Error::Timeout)
    })();
    report(Event::Progress(job.memory.progress()));
    report(Event::Queue("executed", queue.snapshot(hw)));
    let stopped = queue.stop(hw);
    report(Event::Queue("stop", queue.snapshot(hw)));
    stopped.map_err(Error::Stop)?;
    result
}

pub fn run(
    hw: &mut impl Io,
    pbdma: u8,
    job: &mut Job<'_>,
    report: &mut impl FnMut(Event),
) -> Result<()> {
    let a = job.dma;
    let queue = fifo::Queue {
        pbdma,
        ramin: a.channel_ramin,
        runlist: a.runlist,
    };
    let hub = hub::Hub::claim(hw).map_err(Error::Hub)?;
    report(Event::Arena(a, job.token));
    if let Err(e) = hub.attach(hw, a) {
        inspect(hw, report);
        // No queue was created. Leave busy hardware and all DMA storage
        // to the owned domain reset if BAR2 did not finish binding.
        if e != hub::Error::Bind {
            hub.detach(hw).map_err(Error::Hub)?;
        }
        return Err(Error::Hub(e));
    }
    report(Event::Bar(hw.read(BASE + 0x1714)));
    // R32 enables periodic GP_GET writeback for the RAMFC flag at +0xf4.
    const TIMER: usize = BASE + 0x225c;
    let timer = hw.read(TIMER);
    hw.write(TIMER, 100);
    hw.barrier();
    let result = dispatch(hw, &queue, job, report);
    if result.is_err() {
        inspect(hw, report);
    }
    if matches!(result, Err(Error::Stop(_))) {
        // Never unmap a potentially live queue. Keep the static backing
        // reserved through engine reset and power-off.
        return result;
    }
    hw.write(TIMER, timer);
    let drained = hub.drain(hw);
    let detached = hub.detach(hw);
    report(Event::Bar(hw.read(BASE + 0x1714)));
    result?;
    drained.map_err(Error::Hub)?;
    detached.map_err(Error::Hub)
}
