//! Tegra194 GV11B. Bring up the separate GPU domain for a bounded session
//! and return to the firmware's initial clock and power votes afterwards.
use super::bpmp::{self, Channel, GPU_POWER, Io};
use super::storage_map::gpu::{BASE, FUSE_CLOCK, GPC_CLOCK, POWER_CLOCK};

#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/acr.rs"]
mod acr;
#[path = "gv11b/arena.rs"]
pub mod arena;
#[path = "gv11b/channel.rs"]
mod channel;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/clear3d.rs"]
mod clear3d;
#[path = "gv11b/copy.rs"]
mod copy;
#[path = "gv11b/cursor.rs"]
mod cursor;
#[path = "gv11b/fabric.rs"]
mod fabric;
#[path = "gv11b/fifo.rs"]
mod fifo;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/firmware.rs"]
mod firmware;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_boot.rs"]
mod gr_boot;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_buffers.rs"]
mod gr_buffers;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_channel.rs"]
mod gr_channel;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_device.rs"]
mod gr_device;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_draw.rs"]
mod gr_draw;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_exec.rs"]
mod gr_exec;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_image.rs"]
mod gr_image;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_methods.rs"]
mod gr_methods;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_platform.rs"]
mod gr_platform;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_push.rs"]
pub mod gr_push;
#[cfg(any(test, keruba_gv11b_firmware))]
#[path = "gv11b/gr_tables.rs"]
pub mod gr_tables;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_topology.rs"]
mod gr_topology;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/gr_vm.rs"]
mod gr_vm;
#[cfg(keruba_gv11b_gr)]
#[path = "gv11b/graphics.rs"]
pub mod graphics;
#[path = "gv11b/hub.rs"]
pub(super) mod hub;
#[cfg(any(test, keruba_gv11b_firmware))]
#[path = "gv11b/netlist.rs"]
pub mod netlist;
#[path = "gv11b/paint.rs"]
pub mod paint;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/pmu.rs"]
mod pmu;
#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gv11b/render_vm.rs"]
pub mod render_vm;
#[path = "gv11b/reservation.rs"]
mod reservation;
#[path = "gv11b/submit.rs"]
pub mod submit;
#[path = "gv11b/top.rs"]
mod top;
#[path = "gv11b/vm.rs"]
mod vm;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Firmware(bpmp::Error),
    Domain(u32),
    Clock(u16, u64),
    Identity(u32),
    Topology(top::Invalid),
    Fabric(fabric::Fault),
    Hub(hub::Error),
    Channel(fifo::Error),
    Stop(fifo::Error),
    Stale,
    Timeout,
    Restore,
}
impl From<bpmp::Error> for Error {
    fn from(e: bpmp::Error) -> Self {
        Self::Firmware(e)
    }
}

type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub powered: bool,
    // Shared FUSE, GPC and GPU_PWR, in acquisition order.
    pub clocks: [bool; 3],
}

const CLOCKS: [u16; 3] = [FUSE_CLOCK, GPC_CLOCK, POWER_CLOCK];

impl State {
    fn read(hw: &mut impl Io, fw: &mut Channel) -> Result<Self> {
        let powered = match fw.power(hw, GPU_POWER)? {
            0 => false,
            1 => true,
            other => return Err(Error::Domain(other)),
        };
        let mut clocks = [false; 3];
        for (i, id) in CLOCKS.into_iter().enumerate() {
            clocks[i] = fw.clock_enabled(hw, id)?;
        }
        Ok(Self { powered, clocks })
    }
}

#[derive(Debug)]
pub enum Event {
    Initial(State),
    Power(u32),
    Clock(u16, u64),
    Boot(u32),
    Top(u32, [u32; 4]),
    Record(usize, u32),
    Pbdma([u32; 3]),
    Engine(top::Engine),
    Route(top::Route),
    Register(usize, u32),
    Dma(u8),
    Reservation(Option<reservation::Bounds>),
    #[cfg(keruba_gv11b_gr)]
    Graphics(&'static str, [u32; 4]),
    #[cfg(keruba_gv11b_gr)]
    GraphicsResult(core::result::Result<(), graphics::Error>),
    Arena(arena::Addresses, u32),
    Bar(u32),
    Queue(&'static str, fifo::Snapshot),
    Progress([u32; 3]),
    Released(State),
}

#[derive(Default)]
struct Votes {
    power: bool,
    clocks: [bool; 3],
}

impl Votes {
    fn acquire(
        &mut self,
        hw: &mut impl Io,
        fw: &mut Channel,
        initial: State,
        report: &mut impl FnMut(Event),
    ) -> Result<()> {
        // The R32 platform acquires the shared fuse clock first. BPMP
        // controls the rail and reset. Never access the fuse bank here.
        for (i, id) in CLOCKS.into_iter().enumerate() {
            if id == GPC_CLOCK {
                if !initial.powered {
                    fw.gpu_power(hw, true)?;
                    self.power = true;
                    hw.delay_us(100);
                }
                let pg = fw.power(hw, GPU_POWER)?;
                report(Event::Power(pg));
                if pg != 1 {
                    return Err(Error::Domain(pg));
                }
            }
            if !initial.clocks[i] {
                // Avoid briefly enabling a zero-rate GPC clock after CBoot.
                if id == GPC_CLOCK {
                    fw.gpu_minimum(hw, id)?;
                }
                fw.gpu_clock(hw, id, true)?;
                self.clocks[i] = true;
            }
            if !fw.clock_enabled(hw, id)? {
                return Err(Error::Clock(id, 0));
            }
            let mut hz = fw.rate(hw, id)?;
            if hz == 0 && id != FUSE_CLOCK && self.clocks[i] {
                fw.gpu_minimum(hw, id)?;
                hz = fw.rate(hw, id)?;
            }
            report(Event::Clock(id, hz));
            let valid = match id {
                FUSE_CLOCK => hz == 38_400_000,
                GPC_CLOCK => (114_750_000..=1_377_000_000).contains(&hz),
                POWER_CLOCK => hz == 204_000_000,
                _ => false,
            };
            if !valid {
                return Err(Error::Clock(id, hz));
            }
        }
        hw.delay_us(100);
        hw.barrier();
        Ok(())
    }

    // Call after the last GPU operation. If BPMP no longer accepts
    // requests, stop at the first error instead of gating a dependency.
    fn release(self, hw: &mut impl Io, fw: &mut Channel) -> Result<State> {
        hw.barrier();
        for i in (0..CLOCKS.len()).rev() {
            if i == 0 && self.power {
                fw.gpu_power(hw, false)?;
            }
            if self.clocks[i] {
                fw.gpu_clock(hw, CLOCKS[i], false)?;
            }
        }
        State::read(hw, fw)
    }
}

/// The caller owns the arena, upload memory and GPU exclusively up to
/// close. Errors during submission still require close and power-off.
#[must_use = "close the GPU session before releasing any DMA storage"]
pub struct Session {
    votes: Votes,
    initial: State,
    active: fabric::Active,
    boot: u32,
}

fn release(
    hw: &mut impl Io,
    fw: &mut Channel,
    initial: State,
    votes: Votes,
    report: &mut impl FnMut(Event),
) -> Result<()> {
    let after = votes.release(hw, fw)?;
    report(Event::Released(after));
    if initial != after {
        return Err(Error::Restore);
    }
    Ok(())
}

impl Session {
    pub fn open(
        hw: &mut impl Io,
        fw: &mut Channel,
        inventory: bool,
        dma: arena::Addresses,
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<Self> {
        let initial = State::read(hw, fw)?;
        report(Event::Initial(initial));
        let mut votes = Votes::default();
        let result = votes.acquire(hw, fw, initial, report).and_then(|()| {
            let boot = hw.read(BASE);
            hw.barrier();
            report(Event::Boot(boot));
            if (boot >> 20) & 0x1ff != 0x15b {
                return Err(Error::Identity(boot));
            }
            let route = top::read(hw, report).map_err(Error::Topology)?;
            report(Event::Route(route));
            if initial.powered || initial.clocks[1] || initial.clocks[2] {
                return Err(Error::Fabric(fabric::Fault::InUse));
            }
            let active = fabric::open(hw, route, inventory, dma, seed, report)?;
            Ok((boot, active))
        });
        match result {
            Ok((boot, active)) => Ok(Self {
                votes,
                initial,
                active,
                boot,
            }),
            Err(e) => {
                release(hw, fw, initial, votes, report)?;
                Err(e)
            }
        }
    }

    /// Call once for a single-packet arena. Only Arena::blit prepares
    /// every ring slot for repeated use. Wait for success between uploads.
    pub fn issue(
        &mut self,
        hw: &mut impl Io,
        memory: &mut dyn submit::Memory,
        report: &mut impl FnMut(Event),
    ) -> Result<u32> {
        self.active.stream.issue(hw, memory, report)
    }

    pub fn close(
        self,
        hw: &mut impl Io,
        fw: &mut Channel,
        report: &mut impl FnMut(Event),
    ) -> Result<u32> {
        let result = self.active.close(hw, report);
        release(hw, fw, self.initial, self.votes, report)?;
        result?;
        Ok(self.boot)
    }
}

pub fn execute(
    hw: &mut impl Io,
    fw: &mut Channel,
    job: &mut submit::Job<'_>,
    mut report: impl FnMut(Event),
) -> Result<u32> {
    let mut s = Session::open(hw, fw, job.inventory, job.dma, job.token, &mut report)?;
    let issued = s.issue(hw, job.memory, &mut report);
    #[cfg(keruba_gv11b_gr)]
    if job.inventory && issued.is_ok() {
        let result = graphics::run(hw, job.token, &mut report);
        let restore_failed = result == Err(graphics::Error::Restore);
        report(Event::GraphicsResult(result));
        if restore_failed {
            s.close(hw, fw, &mut report)?;
            return Err(Error::Restore);
        }
    }
    let boot = s.close(hw, fw, &mut report)?;
    issued.map(|_| boot)
}
