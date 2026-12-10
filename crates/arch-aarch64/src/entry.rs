//! M2 entry: exception vectors and the narrow timer-IRQ probe.
//!
//! This module is the composition root's only entry authority for the probe.
//! `Entry::install` installs the vector table; `Entry::claim_timer` consumes
//! that authority and returns the single `TimerIrq` token. There is no public
//! GIC/timer module, no IRQ registration or callback path, and no general
//! routing: the fixed handler knows exactly one source.
//!
//! Only two vector kinds can return to their continuation: current-EL
//! synchronous (an `svc #0`) and current-EL IRQ (the timer). Every other
//! exception, an unexpected IRQ, or a record/readback failure stops the path
//! through the panic banner and PSCI off. The handler does no console I/O, no
//! allocation, no locking and no unbounded work. Normal context logs only
//! after the handler has returned and published its observation.
//!
//! The normative description, including the pinned machine and external trust,
//! is `docs/m2-entry-contract.md`.

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::cpu;
use crate::{gic, timer};

global_asm!(include_str!("vectors.s"));

unsafe extern "C" {
    static __keruba_vectors: u8;
    static __keruba_vector_el0_sync: u8;
    static __keruba_vector_el0_irq: u8;
    static __keruba_vector_el0_fiq: u8;
    static __keruba_vector_el0_serror: u8;
    static __keruba_vector_spx_sync: u8;
    static __keruba_vector_spx_irq: u8;
    static __keruba_vector_spx_fiq: u8;
    static __keruba_vector_spx_serror: u8;
    static __keruba_vector_lower_a64_sync: u8;
    static __keruba_vector_lower_a64_irq: u8;
    static __keruba_vector_lower_a64_fiq: u8;
    static __keruba_vector_lower_a64_serror: u8;
    static __keruba_vector_lower_a32_sync: u8;
    static __keruba_vector_lower_a32_irq: u8;
    static __keruba_vector_lower_a32_fiq: u8;
    static __keruba_vector_lower_a32_serror: u8;
    static __keruba_entry_probe_svc_site: u8;
    fn __keruba_entry_probe_svc() -> u64;
}

/// `SPSR_EL1`/`DAIF` mask bits for D, A, I and F.
const DAIF_ALL: u64 = 0x3c0;
/// The IRQ mask bit, as it appears in `DAIF` and `SPSR_EL1`.
const DAIF_I: u64 = 1 << 7;
/// Vector kind for a synchronous exception from the current EL using SP_ELx.
///
/// Kinds are the semantic groups `0..=15`: current EL with SP_ELx, current EL
/// with SP_EL0, lower EL AArch64, lower EL AArch32 — four exception types
/// each. The architectural table order is *not* that order: SP_EL0 slots come
/// first (offsets `0x000..=0x180`), SP_ELx second (`0x200..=0x380`), lower EL
/// AArch64 third, lower EL AArch32 last. `check_vector_layout` verifies the
/// assembly places every kind at its required offset.
const KIND_SYNC: u64 = 0;
/// Vector kind for an IRQ from the current EL using SP_ELx.
const KIND_IRQ: u64 = 1;
/// Vector kind for a synchronous exception from a lower EL in AArch64 state.
///
/// This is the `+0x400` slot. Unlike kinds `0` and `1` it never reaches
/// [`keruba_entry_dispatch`]: the assembly slot branches to a capture body that
/// saves a protected frame and calls [`keruba_lower_a64_sync_fatal`] with the
/// captured values, which always stops the path.
const KIND_LOWER_A64_SYNC: u64 = 8;
/// `ESR_EL1.EC` for an SVC executed in AArch64 state.
const EC_SVC64: u64 = 0x15;
/// `ESR_EL1.EC` for a BRK instruction executed in AArch64 state.
const EC_BRK: u64 = 0x3c;

/// Bounded handler records. No allocation, no lock, no callback, no console.
struct Records {
    svc_count: AtomicU32,
    svc_esr: AtomicU64,
    svc_elr: AtomicU64,
    svc_spsr: AtomicU64,
    irq_count: AtomicU32,
    irq_intid: AtomicU32,
    irq_ctl: AtomicU64,
    irq_spsr: AtomicU64,
    irq_eoi: AtomicU32,
}

static RECORDS: Records = Records {
    svc_count: AtomicU32::new(0),
    svc_esr: AtomicU64::new(0),
    svc_elr: AtomicU64::new(0),
    svc_spsr: AtomicU64::new(0),
    irq_count: AtomicU32::new(0),
    irq_intid: AtomicU32::new(0),
    irq_ctl: AtomicU64::new(0),
    irq_spsr: AtomicU64::new(0),
    irq_eoi: AtomicU32::new(0),
};

static INSTALLED: AtomicU32 = AtomicU32::new(0);
static SVC_RESUMED: AtomicU32 = AtomicU32::new(0);
static HANDLER_ACTIVE: AtomicU32 = AtomicU32::new(0);

/// Fixed failures of the probe profile. These are not public contract errors:
/// any `Err` from the entry API stops the composition path via the panic
/// banner, and a partial controller state is never reported as success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryError {
    UnsupportedGicVersion,
    UnsupportedGicSecurityModel,
    RedistributorAffinity,
    RedistributorWakeTimeout,
    SystemRegisterUnavailable,
    CpuInterfaceConfig,
    GicdConfigTimeout,
    PpiConfigTimeout,
    TimerFrequencyUnavailable,
    IrqWaitTimeout,
    TeardownIncomplete,
}

/// One-shot entry authority returned by [`Entry::install`].
///
/// The token is not `Copy`/`Clone` and has no public constructor. Dropping it
/// without claiming the timer leaves vectors installed and every source
/// disabled; the composition root only does that on a path that powers off.
pub struct Entry {
    _private: (),
}

impl Entry {
    /// Install the vector table and validate the narrow entry preconditions.
    ///
    /// Preconditions: EL1h, affinity 0, one core, `DAIF` all masked, and a
    /// 2 KiB-aligned vector block. A violation panics rather than proceeding
    /// with a partial entry state. Calling this twice is a contract violation.
    pub fn install() -> Entry {
        if INSTALLED.load(Ordering::Acquire) != 0 {
            panic!("M2 entry: vector table already installed");
        }
        INSTALLED.store(1, Ordering::Release);
        if cpu::current_el() != cpu::REQUIRED_EL || cpu::sp_sel() != cpu::REQUIRED_SPSEL {
            panic!("M2 entry: entry contract requires EL1h");
        }
        if cpu::mpidr_aff0() != 0 {
            panic!("M2 entry: entry contract requires affinity 0");
        }
        if read_daif() & DAIF_ALL != DAIF_ALL {
            panic!("M2 entry: vectors must be installed with DAIF masked");
        }

        let base = vector_base();
        if base & 0x7ff != 0 {
            panic!("M2 entry: vector table is not 2 KiB aligned");
        }
        check_vector_layout(base);
        write_vbar(base);
        isb();
        if read_vbar() & !0x7ff != base {
            panic!("M2 entry: VBAR_EL1 readback does not match installed vectors");
        }

        Entry { _private: () }
    }

    /// Runtime address of the installed vector block.
    pub fn vector_base(&self) -> u64 {
        vector_base()
    }

    /// Execute the one supported synchronous exception and return its record.
    ///
    /// The assembly probe places sentinels in `x0`-`x28`, executes `svc #0`,
    /// and checks all of them after return. Only a current-EL SP_ELx SVC with
    /// immediate 0 is accepted by the handler; the record is published before
    /// normal context reads it.
    pub fn planned_svc(&self) -> SvcProbe {
        SVC_RESUMED.store(0, Ordering::Relaxed);
        // SAFETY: the vector table is installed and `svc #0` is the documented
        // planned exception of this probe. SVC leaves ELR_EL1 past the
        // instruction, so the handler returns without touching it; a
        // non-returning path stops the machine by contract.
        let preserved = unsafe { __keruba_entry_probe_svc() };
        SVC_RESUMED.store(1, Ordering::Release);

        let count = RECORDS.svc_count.load(Ordering::Acquire);
        let esr = RECORDS.svc_esr.load(Ordering::Relaxed);
        let elr = RECORDS.svc_elr.load(Ordering::Relaxed);
        let spsr = RECORDS.svc_spsr.load(Ordering::Relaxed);
        let expected_elr = expected_svc_elr();

        SvcProbe {
            ec: (esr >> 26) as u32,
            imm: (esr & 0xffff) as u16,
            elr,
            expected_elr,
            count,
            regs_preserved: preserved == 0,
            spsr,
            resumed: SVC_RESUMED.load(Ordering::Acquire) != 0,
        }
    }

    /// Consume the entry authority and claim the fixed timer IRQ source.
    ///
    /// The timer is left disabled, the GIC is configured for exactly INTID 30
    /// in Group 1, and `DAIF.I` is still masked when this returns. The returned
    /// token is the only way to arm the source and unmasks IRQ only during
    /// `TimerIrq::arm_and_wait`.
    pub fn claim_timer(self) -> Result<TimerIrq, EntryError> {
        let timer = timer::Timer::claim()?;
        reset_irq_records();
        gic::init_timer_irq()?;
        Ok(TimerIrq { timer })
    }
}

/// Result of the planned synchronous exception.
#[derive(Debug, Clone, Copy)]
pub struct SvcProbe {
    pub ec: u32,
    pub imm: u16,
    pub elr: u64,
    pub expected_elr: u64,
    pub count: u32,
    pub regs_preserved: bool,
    pub spsr: u64,
    pub resumed: bool,
}

impl SvcProbe {
    pub fn elr_matches(&self) -> bool {
        self.elr == self.expected_elr
    }

    pub fn spsr_ok(&self) -> bool {
        self.spsr & 0xf == 5 && self.spsr & DAIF_ALL == DAIF_ALL
    }

    pub fn ok(&self) -> bool {
        self.count == 1
            && self.ec == EC_SVC64 as u32
            && self.imm == 0
            && self.elr_matches()
            && self.regs_preserved
            && self.spsr_ok()
            && self.resumed
    }
}

/// The one timer-IRQ token. Dropping it without teardown leaves the source
/// enabled; the composition root only does that on a stopping path.
pub struct TimerIrq {
    timer: timer::Timer,
}

/// Result of waiting for and observing the one timer IRQ.
#[derive(Debug, Clone, Copy)]
pub struct IrqReport {
    pub count: u32,
    pub intid: u32,
    pub ctl: u64,
    pub spsr: u64,
    pub eoi_done: bool,
    pub irq_enabled_after: bool,
}

impl IrqReport {
    pub fn source_istatus(&self) -> bool {
        self.ctl & timer::CTL_ISTATUS != 0
    }

    fn spsr_ok(&self) -> bool {
        let mode = self.spsr & 0xf == 5;
        let irq_enabled = self.spsr & DAIF_I == 0;
        let others_masked = self.spsr & (DAIF_ALL & !DAIF_I) == (DAIF_ALL & !DAIF_I);
        mode && irq_enabled && others_masked
    }

    pub fn ok(&self) -> bool {
        self.count == 1
            && self.intid == gic::TIMER_INTID
            && self.source_istatus()
            && self.eoi_done
            && self.spsr_ok()
            && self.irq_enabled_after
    }
}

/// Readback evidence from the ordered teardown.
#[derive(Debug, Clone, Copy)]
pub struct TeardownReport {
    pub timer_masked: bool,
    pub ppi_disabled: bool,
    pub ppi_pending: bool,
    pub ppi_active: bool,
    pub group_disabled: bool,
    pub distributor_group_disabled: bool,
    pub redistributor_asleep: bool,
    pub irq_masked: bool,
    pub count: u32,
}

impl TeardownReport {
    pub fn ok(&self) -> bool {
        self.count == 1
            && self.timer_masked
            && self.ppi_disabled
            && !self.ppi_pending
            && !self.ppi_active
            && self.group_disabled
            && self.distributor_group_disabled
            && self.redistributor_asleep
            && self.irq_masked
    }
}

impl TimerIrq {
    /// Arm the timer, unmask IRQ and wait (bounded) for exactly one observation.
    ///
    /// This is the only operation that clears `DAIF.I`. The handler masks the
    /// timer and completes EOI before publishing; this function only reads the
    /// published record and logs nothing.
    pub fn arm_and_wait(&mut self) -> Result<IrqReport, EntryError> {
        reset_irq_records();
        self.timer.arm();
        irq_unmask();

        // Bounded normal-context spin on the architectural counter. The
        // deadline advances whether or not an interrupt is ever delivered, so
        // a lost, masked or misrouted source cannot make this wait unbounded;
        // and there is no read-then-`wfi` window in which a delivery could be
        // missed. On timeout IRQ is masked and the source disabled before the
        // error stops the path; on success the handler has already masked the
        // timer and normal context keeps IRQ unmasked only long enough to
        // record the interrupted state, until `teardown` masks it.
        let deadline = timer::counter().saturating_add(self.timer.wait_budget());
        loop {
            if RECORDS.irq_count.load(Ordering::Acquire) != 0 {
                break;
            }
            if timer::counter() >= deadline {
                // An IRQ that completed after the load above, but before the
                // mask below, must not be misreported as a timeout. Capture
                // the pre-mask normal-context DAIF state (the only point where
                // it can still be observed if this path masks), then stop
                // further IRQ entry and reload the acquired count.
                let irq_unmasked_before_mask = read_daif() & DAIF_I == 0;
                irq_mask();
                if RECORDS.irq_count.load(Ordering::Acquire) == 0 {
                    timer::disable();
                    return Err(EntryError::IrqWaitTimeout);
                }
                return Ok(self.report(irq_unmasked_before_mask));
            }
            core::hint::spin_loop();
        }

        Ok(self.report(read_daif() & DAIF_I == 0))
    }

    /// Read the published IRQ record. `irq_enabled_after` is the observed
    /// normal-context state, captured before any masking on the timeout path.
    fn report(&self, irq_enabled_after: bool) -> IrqReport {
        IrqReport {
            count: RECORDS.irq_count.load(Ordering::Acquire),
            intid: RECORDS.irq_intid.load(Ordering::Relaxed),
            ctl: RECORDS.irq_ctl.load(Ordering::Relaxed),
            spsr: RECORDS.irq_spsr.load(Ordering::Relaxed),
            eoi_done: RECORDS.irq_eoi.load(Ordering::Relaxed) != 0,
            irq_enabled_after,
        }
    }

    /// Mask IRQ, disable the timer and quiesce the controller in order.
    ///
    /// Readback is required for every step; an incomplete teardown returns an
    /// error and the composition path stops. Vectors remain installed until
    /// PSCI off, so a late fault still stops rather than resuming.
    pub fn teardown(self) -> Result<TeardownReport, EntryError> {
        irq_mask();
        timer::disable();

        // Quiescence of the source must be established before GIC teardown:
        // require the timer disabled (`ENABLE = 0`) as well as masked, because
        // `ISTATUS` is architecturally UNKNOWN once `ENABLE` is clear. The
        // readback is taken here, while it is still meaningful.
        let ctl = timer::control();
        let timer_quiesced = ctl & (timer::CTL_ENABLE | timer::CTL_IMASK) == timer::CTL_IMASK;
        if !timer_quiesced {
            return Err(EntryError::TeardownIncomplete);
        }

        let gic = gic::teardown()?;

        Ok(TeardownReport {
            timer_masked: timer_quiesced,
            ppi_disabled: gic.ppi_disabled,
            group_disabled: gic.group_disabled,
            distributor_group_disabled: gic.distributor_group_disabled,
            redistributor_asleep: gic.redistributor_asleep,
            ppi_pending: gic.ppi_pending,
            ppi_active: gic.ppi_active,
            irq_masked: read_daif() & DAIF_I != 0,
            count: RECORDS.irq_count.load(Ordering::Acquire),
        })
    }
}

/// Trigger an unsupported privileged synchronous exception for the
/// `entry-fault-probe` scenario.
///
/// `brk #0` is accepted by no vector handler. The expected outcome is the
/// panic banner and machine stop; returning here is a contract violation and
/// panics with a distinct message so the smoke scenario cannot pass.
pub fn unexpected_sync_probe() -> ! {
    // SAFETY: BRK is an intentional synchronous exception. The installed
    // vector table must stop the machine; this function has no return path.
    unsafe {
        asm!("brk #0", options(nomem, nostack));
    }
    panic!("M2 entry: unexpected synchronous exception returned to continuation");
}

/// Execute `svc #0` from a site the handler does not authenticate.
///
/// The only accepted SVC is the one at `__keruba_entry_probe_svc_site`; this
/// instruction is a different site, so the handler must stop the path rather
/// than return. Resuming here is a contract violation and panics with a
/// distinct message so the `entry-wrong-site` smoke scenario cannot pass.
pub fn unplanned_svc_probe() -> ! {
    // SAFETY: SVC is an intentional synchronous exception; the installed
    // vector table authenticates the site and must not return to this one.
    unsafe {
        asm!("svc #0", options(nomem, nostack));
    }
    panic!("M2 entry: unauthenticated svc returned to continuation");
}

/// Terminal handler for the captured lower-EL AArch64 synchronous frame.
///
/// Reached only from `__keruba_lower_a64_sync_capture`: the `+0x400` slot
/// branches there, the capture body saves the protected frame and sets `x0`,
/// `x1` and `x2` from `[sp, #0x110]`, `[sp, #0x100]` and `[sp, #0x108]`.
/// Those are the captured `ESR_EL1`, `ELR_EL1` and `SPSR_EL1` values, so this
/// path reports the exception it actually took instead of re-reading system
/// registers that a nested entry could have overwritten.
///
/// This route is terminal for every syndrome, including `svc #0`: it preserves
/// the active-handler check and the fixed kind-8 diagnostic, never clears the
/// active flag, and never returns to ELR, restores the frame or executes an
/// `eret`. The inherited `x18` and (cleared) `x29` are only AAPCS64 register
/// state here: this route consumes neither as platform or shadow-stack state,
/// and the image reserves no such register, so none is trusted or restored.
#[unsafe(no_mangle)]
extern "C" fn keruba_lower_a64_sync_fatal(esr: u64, elr: u64, spsr: u64) -> ! {
    // Same load/check/store sequence as the shared dispatcher: a fault taken
    // while a handler is active becomes a fail-stop, not handled work. The
    // guard neither prevents that second entry nor its frame, and cannot run
    // if the entry itself faults. This path never returns or clears the flag.
    if HANDLER_ACTIVE.load(Ordering::Acquire) != 0 {
        panic!("M2 entry: nested exception in entry handler");
    }
    HANDLER_ACTIVE.store(1, Ordering::Release);

    // Deliberately a second instance of the same text as `fatal_kind`, rather
    // than a shared helper: the reviewed current-EL stop path must keep the
    // exact code it was reviewed with, and this terminal route has its own
    // captured values instead of system-register re-reads. Keep the two
    // literals identical; the contract states that they are the one message.
    panic!(
        "M2 entry: unexpected exception kind={} esr={:#x} elr={:#x} spsr={:#x}",
        KIND_LOWER_A64_SYNC, esr, elr, spsr
    );
}

/// Fixed vector dispatcher reached from the assembly trampoline with the
/// vector kind in `x0`.
///
/// # Safety
///
/// Only the vector trampoline may call this: the current `SP_EL1` must hold
/// the saved register frame, and exception entry has already masked `DAIF`.
#[unsafe(no_mangle)]
extern "C" fn keruba_entry_dispatch(kind: u64) {
    // Load/check/store, not `swap`: an atomic read-modify-write can lower to
    // an exclusive-monitor retry loop, and the handler must have bounded work.
    // Single PE with `DAIF` masked at exception entry makes the check race
    // free, and a nested synchronous exception is exactly the case this flag
    // turns into a fail-stop instead of a second nested frame.
    if HANDLER_ACTIVE.load(Ordering::Acquire) != 0 {
        panic!("M2 entry: nested exception in entry handler");
    }
    HANDLER_ACTIVE.store(1, Ordering::Release);

    match kind {
        KIND_SYNC => handle_sync(),
        KIND_IRQ => handle_irq(),
        other => fatal_kind(other),
    }

    HANDLER_ACTIVE.store(0, Ordering::Release);
}

fn handle_sync() {
    let esr = read_esr();
    let ec = esr >> 26;
    let iss = esr & 0xffff;

    if ec == EC_SVC64 && iss == 0 {
        // An SVC reports the *following* instruction as its preferred return
        // address, so resuming needs no `ELR_EL1` adjustment: unlike an abort,
        // which would re-execute the faulting instruction, the record already
        // points past the `svc`.
        //
        // Before returning (and therefore before any ERET), authenticate both
        // the exact instruction site and the interrupted state. Without this,
        // any `svc #0` executed anywhere in EL1 would be treated as the planned
        // probe and resumed; with it, an off-site SVC fail-stops the core.
        let elr = read_elr();
        let spsr = read_spsr();
        if elr != expected_svc_elr() || spsr & 0xf != 5 || spsr & DAIF_ALL != DAIF_ALL {
            panic!("M2 entry: svc from an unauthenticated site or state");
        }

        // One publication per event: reject a duplicate instead of counting
        // it. Data stores are plain and the release store of the count is the
        // only publication edge, so the handler contains no RMW retry loop.
        if RECORDS.svc_count.load(Ordering::Relaxed) != 0 {
            panic!("M2 entry: svc record already published");
        }
        RECORDS.svc_esr.store(esr, Ordering::Relaxed);
        RECORDS.svc_elr.store(elr, Ordering::Relaxed);
        RECORDS.svc_spsr.store(spsr, Ordering::Relaxed);
        RECORDS.svc_count.store(1, Ordering::Release);
        return;
    }

    fatal_sync(ec, iss);
}

fn fatal_sync(ec: u64, iss: u64) -> ! {
    if ec == EC_BRK {
        panic!(
            "M2 entry: unexpected synchronous exception ec=0x3c imm={:#x}",
            iss
        );
    }
    panic!(
        "M2 entry: unexpected synchronous exception ec={:#04x} iss={:#x}",
        ec, iss
    );
}

fn handle_irq() {
    let intid = gic::acknowledge();
    if intid != gic::TIMER_INTID {
        panic!("M2 entry: unexpected irq intid={}", intid);
    }

    // `ISTATUS` is UNKNOWN when `ENABLE` is clear, so the source check must
    // require the armed, unmasked, expired state together: ENABLE = 1,
    // IMASK = 0, ISTATUS = 1. Checking `ISTATUS` alone could accept an
    // UNKNOWN value from a disabled timer.
    let ctl = timer::control();
    if ctl & (timer::CTL_ENABLE | timer::CTL_IMASK | timer::CTL_ISTATUS)
        != timer::CTL_ENABLE | timer::CTL_ISTATUS
    {
        panic!("M2 entry: timer irq without armed timer status");
    }

    timer::disable();
    gic::end(intid);

    if RECORDS.irq_count.load(Ordering::Relaxed) != 0 {
        panic!("M2 entry: timer irq record already published");
    }
    RECORDS.irq_intid.store(intid, Ordering::Relaxed);
    RECORDS.irq_ctl.store(ctl, Ordering::Relaxed);
    RECORDS.irq_spsr.store(read_spsr(), Ordering::Relaxed);
    RECORDS.irq_eoi.store(1, Ordering::Relaxed);
    RECORDS.irq_count.store(1, Ordering::Release);
}

fn fatal_kind(kind: u64) -> ! {
    panic!(
        "M2 entry: unexpected exception kind={} esr={:#x} elr={:#x} spsr={:#x}",
        kind,
        read_esr(),
        read_elr(),
        read_spsr()
    );
}

/// Verify the assembly vector block places each kind at its architectural
/// offset, so a kind number can never again be paired with the wrong slot.
fn check_vector_layout(base: u64) {
    let slots: [(u64, u64); 16] = [
        (0x000, core::ptr::addr_of!(__keruba_vector_el0_sync) as u64),
        (0x080, core::ptr::addr_of!(__keruba_vector_el0_irq) as u64),
        (0x100, core::ptr::addr_of!(__keruba_vector_el0_fiq) as u64),
        (
            0x180,
            core::ptr::addr_of!(__keruba_vector_el0_serror) as u64,
        ),
        (0x200, core::ptr::addr_of!(__keruba_vector_spx_sync) as u64),
        (0x280, core::ptr::addr_of!(__keruba_vector_spx_irq) as u64),
        (0x300, core::ptr::addr_of!(__keruba_vector_spx_fiq) as u64),
        (
            0x380,
            core::ptr::addr_of!(__keruba_vector_spx_serror) as u64,
        ),
        (
            0x400,
            core::ptr::addr_of!(__keruba_vector_lower_a64_sync) as u64,
        ),
        (
            0x480,
            core::ptr::addr_of!(__keruba_vector_lower_a64_irq) as u64,
        ),
        (
            0x500,
            core::ptr::addr_of!(__keruba_vector_lower_a64_fiq) as u64,
        ),
        (
            0x580,
            core::ptr::addr_of!(__keruba_vector_lower_a64_serror) as u64,
        ),
        (
            0x600,
            core::ptr::addr_of!(__keruba_vector_lower_a32_sync) as u64,
        ),
        (
            0x680,
            core::ptr::addr_of!(__keruba_vector_lower_a32_irq) as u64,
        ),
        (
            0x700,
            core::ptr::addr_of!(__keruba_vector_lower_a32_fiq) as u64,
        ),
        (
            0x780,
            core::ptr::addr_of!(__keruba_vector_lower_a32_serror) as u64,
        ),
    ];
    for (offset, address) in slots {
        let distance = address.wrapping_sub(base);
        if distance != offset {
            panic!(
                "M2 entry: vector slot {:#05x} is at {:#x}, not {:#x} (base={:#x} diff={:#x})",
                offset,
                address,
                base + offset,
                base,
                distance
            );
        }
    }
}

fn reset_irq_records() {
    RECORDS.irq_count.store(0, Ordering::Relaxed);
    RECORDS.irq_intid.store(0, Ordering::Relaxed);
    RECORDS.irq_ctl.store(0, Ordering::Relaxed);
    RECORDS.irq_spsr.store(0, Ordering::Relaxed);
    RECORDS.irq_eoi.store(0, Ordering::Relaxed);
}

fn vector_base() -> u64 {
    // Taking the address of the linker-defined vector block does not
    // dereference it. `Entry::install` verifies its 2 KiB alignment.
    core::ptr::addr_of!(__keruba_vectors) as u64
}

fn expected_svc_elr() -> u64 {
    // Taking the address of the exported `svc` label does not dereference it.
    // ELR_EL1 for an SVC is the instruction after it, so the expected record
    // is the site plus one 4-byte instruction.
    core::ptr::addr_of!(__keruba_entry_probe_svc_site) as u64 + 4
}

fn read_daif() -> u64 {
    let value: u64;
    // SAFETY: `DAIF` is readable at EL1 and has no memory operand.
    unsafe {
        asm!("mrs {}, daif", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_esr() -> u64 {
    let value: u64;
    // SAFETY: `ESR_EL1` is a read-only description of the current exception.
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_elr() -> u64 {
    let value: u64;
    // SAFETY: `ELR_EL1` is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, elr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_spsr() -> u64 {
    let value: u64;
    // SAFETY: `SPSR_EL1` is readable at EL1 and reports the interrupted state.
    unsafe {
        asm!("mrs {}, spsr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_vbar() -> u64 {
    let value: u64;
    // SAFETY: `VBAR_EL1` is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, vbar_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_vbar(value: u64) {
    // SAFETY: the address is the 2 KiB-aligned linker vector block; installing
    // it before any source is enabled is the entry contract.
    unsafe {
        asm!("msr vbar_el1, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn irq_unmask() {
    // SAFETY: clearing DAIF.I is the one transition that permits the fixed
    // timer IRQ to enter; it is only called by `arm_and_wait` after the source
    // and vector table are fully configured.
    unsafe {
        // No `nomem`: a DAIF change is a compiler barrier, so memory accesses
        // must not be moved across the point where IRQ entry becomes possible.
        asm!("msr daifclr, #2", "isb", options(nostack, preserves_flags));
    }
}

fn irq_mask() {
    // SAFETY: setting DAIF.I prevents all IRQ entry; teardown and timeout paths
    // call it before disabling any source.
    unsafe {
        // No `nomem`: masking IRQ is a compiler barrier, so memory accesses
        // must not be moved across the point where IRQ entry stops.
        asm!("msr daifset, #2", "isb", options(nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}
