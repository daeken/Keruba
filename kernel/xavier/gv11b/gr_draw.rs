//! First Volta graphics submission, on the GR runlist separate from CE2.
//! A single owned channel, linear color buffer, no depth, no compression.
//! Observe a fresh one-word report *and* USERD writeback before retirement.
use super::{BASE, Io, channel, clear3d, copy, fifo, gr_image, hub};
use core::ptr::{addr_of, addr_of_mut};
use gr_image::{Prepared, Storage};

const WIDTH: usize = 64;
const BORDER: u32 = 0x5a18_293a;
const COLOR: u32 = 0x00e4_6389;
const FENCE: usize = 32;
const GUARD: u32 = 0xd31a_809b;
const RECT: clear3d::Rect = clear3d::Rect {
    x: 7,
    y: 13,
    width: 46,
    height: 37,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Packet,
    Queue(fifo::Error),
    Stop(fifo::Error),
    Sync(hub::Error),
    Fault,
    Timeout,
    BadPixels,
    Guard,
}

type Result<T> = core::result::Result<T, Error>;
type Log<'a> = dyn FnMut(&'static str, [u32; 4]) + 'a;

fn commands(s: &mut Storage, p: &Prepared, token: u32) -> Result<()> {
    let m = &mut s.memory;
    let l = &p.layout;
    let addr = |x: u64| u32::try_from(x).map_err(|_| Error::Packet);
    let [_, r, g, b] = COLOR.to_be_bytes();
    let words = clear3d::clear(
        addr(l.surface_va)?,
        (WIDTH * 4) as u32,
        RECT,
        [r, g, b],
        addr(l.fence_va + (FENCE * 4) as u64)?,
        token,
    )
    .ok_or(Error::Packet)?;
    let gp = copy::gpfifo_entry(addr(l.command_va)?, words.len()).ok_or(Error::Packet)?;
    m.gpfifo[..2].copy_from_slice(&gp);
    m.command[..words.len()].copy_from_slice(&words);
    m.fence.fill(GUARD);
    m.fence[FENCE] = !token;
    m.surface.fill(BORDER);
    Ok(())
}

fn check(s: &Storage, token: u32, log: &mut Log<'_>) -> Result<()> {
    let m = &s.memory;
    if !m.surface_guards_intact()
        || m.fence
            .iter()
            .enumerate()
            .any(|(i, &word)| word != if i == FENCE { token } else { GUARD })
    {
        return Err(Error::Guard);
    }
    let mut wrong = 0;
    let mut changed = 0;
    let mut first = None;
    for (i, &actual) in m.surface.iter().enumerate() {
        let (x, y) = (i % WIDTH, i / WIDTH);
        // X8 is unspecified inside the target. Outside, every bit must survive.
        let inside = (7..53).contains(&x) && (13..50).contains(&y);
        let good = if inside {
            actual & 0xffffff == COLOR
        } else {
            actual == BORDER
        };
        changed += u32::from(actual != BORDER);
        if !good {
            wrong += 1;
            first.get_or_insert([
                x as u32,
                y as u32,
                actual,
                if inside { COLOR } else { BORDER },
            ]);
        }
    }
    if let Some(values) = first {
        log("C397 first mismatch x/y/actual/expected", values);
    }
    log(
        "C397 pixels/changed/wrong/center",
        [
            m.surface.len() as u32,
            changed,
            wrong,
            m.surface[32 * WIDTH + 32],
        ],
    );
    if wrong == 0 {
        Ok(())
    } else {
        Err(Error::BadPixels)
    }
}

fn describe(hw: &mut impl Io, q: &fifo::gr::Queue, log: &mut Log<'_>) {
    let state = q.snapshot(hw);
    log(
        "queue instance/channel/base/status",
        [
            state.instance,
            state.channel,
            state.runlist_base,
            state.runlist_status,
        ],
    );
    log(
        "queue engine/FIFO intr/GR intr/MMU",
        [
            state.engine_status,
            state.fifo_intr,
            state.gr_intr,
            state.mmu_fault,
        ],
    );
    for (engine, name) in state
        .pbdma
        .iter()
        .zip(["PBDMA0 status/GP fetch/intr", "PBDMA1 status/GP fetch/intr"])
    {
        log(
            name,
            [
                engine.status,
                engine.gp_fetch,
                engine.intr[0],
                engine.intr[1],
            ],
        );
    }
    if state.gr_intr != 0 {
        log(
            "exception and trapped method/data",
            [0x400108, 0x400704, 0x400708, 0x40070c].map(|r| hw.read(BASE + r)),
        );
    }
}

/// # Safety
/// CPU 0 has exclusive access to this pinned, coherent allocation. The
/// caller has just installed the verified image, cleared CURRENT_CTX and
/// quiesced the engine. Retain all pages until complete power-down even
/// on a failed bind or timeout.
pub unsafe fn draw(
    hw: &mut impl Io,
    s: *mut Storage,
    p: &Prepared,
    seed: u32,
    mut log: impl FnMut(&'static str, [u32; 4]),
) -> Result<()> {
    let token = seed.rotate_left(16) | 1;
    let mut queue = fifo::gr::Queue::new(p.ramin, p.runlist).map_err(Error::Queue)?;
    // SAFETY: No scheduled GR work. All CPU references end before bind.
    unsafe {
        commands(&mut *s, p, token)?;
    }
    hw.barrier();
    hub::graphics_root(hw, p.layout.root_dma as u32).map_err(Error::Sync)?;
    log(
        "C397 command/target/words/token",
        [
            p.layout.command_va as u32,
            p.layout.surface_va as u32,
            clear3d::WORD_COUNT as u32,
            token,
        ],
    );
    let result = (|| {
        describe(hw, &queue, &mut log);
        queue.bind(hw).map_err(Error::Queue)?;
        // SAFETY: Only the three progress words are accessed with the queue
        // active. The CPU owns GP_PUT. The GPU writes GP_GET and the report.
        let (put, get, fence) = unsafe {
            (
                addr_of_mut!((*s).userd[channel::USERD_GP_PUT]),
                addr_of!((*s).userd[channel::USERD_GP_GET]),
                addr_of!((*s).memory.fence[FENCE]),
            )
        };
        let progress = || unsafe {
            [
                get.read_volatile(),
                put.read_volatile(),
                fence.read_volatile(),
            ]
        };
        if progress() != [0, 0, !token] {
            return Err(Error::Guard);
        }
        hw.barrier();
        unsafe { put.write_volatile(1) };
        hw.barrier();
        queue.ring(hw).map_err(Error::Queue)?;
        hw.barrier();
        for _ in 0..50_000 {
            let words = progress();
            if words == [1, 1, token] {
                hw.barrier();
                log(
                    "C397 GET/PUT/report/token",
                    [words[0], words[1], words[2], token],
                );
                let done = queue.snapshot(hw);
                if done.gr_intr != 0
                    || done.fifo_intr != 0
                    || done.pbdma.iter().any(|e| e.intr != [0, 0])
                {
                    return Err(Error::Fault);
                }
                return hub::clean(hw).map_err(Error::Sync);
            }
            if hw.read(BASE + 0x400100) != 0 || hub::clean(hw).is_err() {
                break;
            }
            hw.delay_us(10);
        }
        let [a, b, c] = progress();
        log("C397 incomplete GET/PUT/report/token", [a, b, c, token]);
        Err(Error::Timeout)
    })();
    describe(hw, &queue, &mut log);
    if queue.retains_backing() {
        if let Err(error) = queue.stop(hw) {
            describe(hw, &queue, &mut log);
            return Err(Error::Stop(error));
        }
    }
    result?;
    hub::synchronize_graphics(hw).map_err(Error::Sync)?;
    // SAFETY: Both GR PBDMAs and the engine have retired the runlist. L2
    // synchronization completed before the first CPU read of the pixels.
    unsafe { check(&*s, token, &mut log) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_color_channel_border_and_report_guard_is_checked() {
        let mut bytes = Box::<Storage>::new_uninit();
        // SAFETY: Storage contains only fixed arrays of integers.
        let mut s = unsafe {
            bytes.as_mut_ptr().write_bytes(0, 1);
            bytes.assume_init()
        };
        let top = super::super::gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        let p = s.prepare(0x9000_0000, 0x37d00, &top, 1).unwrap();
        commands(&mut s, &p, 123).unwrap();
        let test = |s: &Storage| check(s, 123, &mut |_, _| {});
        assert_eq!(test(&s), Err(Error::Guard));
        s.memory.fence[FENCE] = 123;
        assert_eq!(test(&s), Err(Error::BadPixels));
        for y in 13..50 {
            s.memory.surface[y * 64 + 7..y * 64 + 53].fill(0xff000000 | COLOR);
        }
        assert_eq!(test(&s), Ok(()));
        for i in [0, 13 * 64 + 7, 49 * 64 + 52, 4095] {
            s.memory.surface[i] ^= 0x100;
            assert_eq!(test(&s), Err(Error::BadPixels));
            s.memory.surface[i] ^= 0x100;
        }
        s.memory.fence[FENCE + 1] = 123;
        assert_eq!(test(&s), Err(Error::Guard));
    }
}
