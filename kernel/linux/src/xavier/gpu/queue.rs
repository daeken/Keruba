//! One powered GPU session for CE2 and optional GR rendering. The submitted
//! packets are immutable. Publish only GP_PUT after staging each image.
use super::super::{counter_hz, poweroff, runtime::driver_log};
#[cfg(feature = "xavier-kms")]
use super::Volatile;
use super::{Bus, DMA, bpmp, fence_seed, gv11b, storage_window};
#[cfg(feature = "xavier-kms")]
use keruba_linux::xavier::loopback::BASE;

pub(crate) struct Blitter {
    #[cfg(keruba_gv11b_gr)]
    _lease: super::Lease,
    fw: bpmp::Channel,
    session: gv11b::Session,
    seed: u32,
    #[cfg(feature = "xavier-kms")]
    can_blit: bool,
    last: u32,
    count: u64,
}

fn record(event: gv11b::Event, released: &mut bool) {
    use gv11b::Event;
    match event {
        Event::Released(state) => {
            *released = !state.powered;
            driver_log(format_args!("Keruba GPU released {state:?}\n"));
        }
        Event::Register(offset, value) if value != 0 && matches!(offset, 0x100e4c..=0x100e60) => {
            driver_log(format_args!(
                "Keruba GPU reg[{offset:#08x}]={value:#010x}\n"
            ));
        }
        Event::Queue("refused", state) => {
            driver_log(format_args!("Keruba GPU refused {state:x?}\n"));
        }
        _ => (),
    }
}

fn ensure_off(released: bool) {
    if !released {
        // Do not release the upload or let a restore race live DMA.
        driver_log(format_args!(
            "Keruba GPU uncertain power state, resetting\n"
        ));
        poweroff()
    }
}

fn bus() -> Bus {
    // SAFETY: only the verified head's CPU 0 driver may construct this
    // channel. BPMP calls are serialized by the dispatcher.
    unsafe {
        Bus::new(counter_hz(), |pa| {
            storage_window::alias(pa).expect("GPU register")
        })
    }
}

impl Blitter {
    /// # Safety
    /// The caller owns the GPU and any provided scanout, pins every frame
    /// with stable coherent mappings until stop, and serializes all calls.
    pub(crate) unsafe fn start(pages: Option<&[u64]>) -> Option<Self> {
        #[cfg(keruba_gv11b_gr)]
        let lease = super::Lease::acquire()?;
        let mut hw = bus();
        let mut fw = bpmp::Channel::open(&mut hw).ok()?;
        let ptr = &raw mut DMA;
        let seed = fence_seed();
        // SAFETY: no prior session exists. After preparing all descriptors
        // we retain no reference into the static coherent arena.
        let arena = unsafe { &mut *ptr };
        let dma = arena.prepare(u32::try_from(ptr.addr()).ok()?, seed)?;
        let words = match pages {
            #[cfg(feature = "xavier-kms")]
            Some(upload) => arena.blit(dma, BASE as u32, upload)?,
            #[cfg(not(feature = "xavier-kms"))]
            Some(_) => return None,
            None => 0,
        };
        let mut released = false;
        let session = match gv11b::Session::open(&mut hw, &mut fw, false, dma, seed, &mut |event| {
            record(event, &mut released)
        }) {
            Ok(session) => session,
            Err(e) => {
                driver_log(format_args!("Keruba GPU open error {e:?}\n"));
                ensure_off(released);
                return None;
            }
        };
        driver_log(format_args!(
            "Keruba GPU CE2 stream open words={words} seed={seed:#010x}\n"
        ));
        Some(Self {
            #[cfg(keruba_gv11b_gr)]
            _lease: lease,
            fw,
            session,
            seed,
            #[cfg(feature = "xavier-kms")]
            can_blit: pages.is_some(),
            last: 0,
            count: 0,
        })
    }

    /// Do not change firmware's host1x clock policy. Refuse the access
    /// before touching the read-only guest page if its clock is gated.
    #[cfg(keruba_gv11b_gr)]
    pub(super) fn syncpoint(live: Option<&mut Self>, id: u32) -> Result<u32, i32> {
        use bpmp::Io;
        use keruba_linux::xavier::storage_map::gpu;
        let pa = gpu::syncpoint_pa(id).ok_or(22)?;
        let mut hw = bus();
        let _lease;
        let mut idle;
        let fw = if let Some(active) = live {
            &mut active.fw
        } else {
            _lease = super::Lease::acquire().ok_or(16)?;
            idle = bpmp::Channel::open(&mut hw).map_err(|_| 5)?;
            &mut idle
        };
        if !fw.clock_enabled(&mut hw, gpu::HOST_CLOCK).map_err(|_| 5)? {
            return Err(5);
        }
        let value = hw.read(pa);
        hw.barrier();
        Ok(value)
    }

    #[cfg(keruba_gv11b_gr)]
    fn read_gpc(fw: &mut bpmp::Channel, hw: &mut Bus) -> Result<[Option<u64>; 3], i32> {
        use keruba_linux::xavier::storage_map::gpu::GPC_CLOCK;
        let enabled = fw.clock_enabled(hw, GPC_CLOCK).map_err(|_| 5)?;
        let actual = fw.rate(hw, GPC_CLOCK).map_err(|_| 5)?;
        // No userspace target has been accepted. BPMP gives the programmed
        // rate. A gated domain has a known effective rate of zero.
        Ok([None, Some(actual), (!enabled).then_some(0)])
    }

    #[cfg(keruba_gv11b_gr)]
    pub(super) fn clock_state(&mut self) -> Result<[Option<u64>; 3], i32> {
        Self::read_gpc(&mut self.fw, &mut bus())
    }

    #[cfg(keruba_gv11b_gr)]
    pub(super) fn idle_clock_state() -> Result<[Option<u64>; 3], i32> {
        let _lease = super::Lease::acquire().ok_or(16)?;
        let mut hw = bus();
        let mut fw = bpmp::Channel::open(&mut hw).map_err(|_| 5)?;
        Self::read_gpc(&mut fw, &mut hw)
    }

    /// The renderer holds the unique device dispatcher borrow for the
    /// entire queue exchange. No display upload can overlap the call.
    #[cfg(keruba_gv11b_gr)]
    pub(super) fn copy_session(&mut self) -> &mut gv11b::Session {
        &mut self.session
    }

    /// Submit the next prebuilt packet. A failure requires immediate stop.
    #[cfg(feature = "xavier-kms")]
    pub(crate) fn blit(&mut self) -> bool {
        if !self.can_blit {
            return false;
        }
        let mut hw = bus();
        let mut memory = Volatile(&raw mut DMA);
        let mut observed = None;
        let result = self.session.issue(&mut hw, &mut memory, &mut |e| {
            if let gv11b::Event::Progress(words) = e {
                observed = Some(words);
            }
        });
        match result {
            Ok(fence) => {
                self.count = self.count.saturating_add(1);
                self.last = fence;
                if self.count == 1 || self.count.is_multiple_of(128) {
                    driver_log(format_args!(
                        "Keruba GPU CE2 stream completed={} GET/PUT/fence={observed:x?}\n",
                        self.count
                    ));
                }
                true
            }
            Err(e) => {
                driver_log(format_args!(
                    "Keruba GPU issue error {e:?} progress={observed:x?}\n"
                ));
                false
            }
        }
    }

    pub(crate) fn stop(mut self) -> bool {
        let mut hw = bus();
        let mut released = false;
        let result = self
            .session
            .close(&mut hw, &mut self.fw, &mut |e| record(e, &mut released));
        ensure_off(released);
        if let Err(e) = result {
            driver_log(format_args!("Keruba GPU close error {e:?}\n"));
            return false;
        }
        // SAFETY: power-off and engine stop were both confirmed. The last
        // fence varies by slot, the guarded test data still use the seed.
        let arena = unsafe { &*(&raw const DMA) };
        let valid = if self.count == 0 {
            arena.verify_idle(self.seed)
        } else {
            arena.verify_last(self.seed, self.last)
        };
        driver_log(format_args!(
            "Keruba GPU CE2 stream closed={} fence={:#010x} data_and_guards={valid}\n",
            self.count, self.last
        ));
        valid
    }
}
