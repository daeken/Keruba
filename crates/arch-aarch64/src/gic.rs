//! GICv3 distributor, redistributor and system-register CPU interface.
//!
//! Fixed controller setup for the EL1 physical timer on QEMU `virt-10.0`.
//! The entry probe uses only the boot CPU. The userspace runtime can enable
//! the same PPI in Group 1 on each participating CPU's redistributor.
//!
//! The fixed QEMU `virt` GICv3 map places the distributor at `0x0800_0000`
//! and the redistributor region at `0x080A_0000`, with one 128 KiB pair per
//! CPU. The boot CPU checks `GICD_PIDR2.ArchRev` before writing the distributor.

use core::arch::asm;
use core::hint::spin_loop;

use crate::cpu;
use crate::entry::EntryError;

/// Non-secure EL1 physical timer as a GIC INTID: DTB PPI 14 + 16.
pub(crate) const TIMER_INTID: u32 = 30;

const GICD_BASE: usize = 0x0800_0000;
const GICR_BASE: usize = 0x080A_0000;
const GICR_STRIDE: usize = 0x2_0000;
const GICR_SGI_OFFSET: usize = 0x1_0000;
const GICR_SGI_BASE: usize = GICR_BASE + GICR_SGI_OFFSET;

const GICD_CTLR: usize = 0x0000;
const GICD_PIDR2: usize = 0xFFE8;
const GICD_CTLR_RWP: u32 = 1 << 31;
const GICD_CTLR_DS: u32 = 1 << 6;
const GICD_CTLR_ARE_NS: u32 = 1 << 4;
const GICD_CTLR_ENABLE_GRP0: u32 = 1 << 0;
const GICD_CTLR_ENABLE_GRP1NS: u32 = 1 << 1;
const GICD_CTLR_ENABLE_GRP1S: u32 = 1 << 2;

const GICR_CTLR: usize = 0x0000;
const GICR_TYPER: usize = 0x0008;
const GICR_WAKER: usize = 0x0014;
const GICR_CTLR_RWP: u32 = 1 << 3;
const GICR_WAKER_PROCESSOR_SLEEP: u32 = 1 << 1;
const GICR_WAKER_CHILDREN_ASLEEP: u32 = 1 << 2;

const GICR_IGROUPR0: usize = 0x0080;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_ICENABLER0: usize = 0x0180;
const GICR_ISPENDR0: usize = 0x0200;
const GICR_ISACTIVER0: usize = 0x0300;
const GICR_IPRIORITYR: usize = 0x0400;
const GICR_ICFGR1: usize = 0x0C04;

/// Bounded waits for controller write completion and redistributor state.
/// These run only in normal context, never in the entry handler.
const POLL_LIMIT: u32 = 1_000_000;

/// Priority assigned to the one enabled PPI. Must be numerically lower than
/// `ICC_PMR_EL1` for the interrupt to be signalled.
const TIMER_PRIORITY: u32 = 0xA0;

/// Result of quiescing the controller in `teardown`, with readback evidence.
///
/// `ppi_pending` and `ppi_active` are the exact per-PPI state read while the
/// redistributor was still awake. `ICC_HPPIR1_EL1` is deliberately not used:
/// after the CPU-interface group, distributor group and redistributor are
/// disabled, a read of it cannot establish whether a source is pending.
pub(crate) struct Teardown {
    pub(crate) ppi_disabled: bool,
    pub(crate) ppi_pending: bool,
    pub(crate) ppi_active: bool,
    pub(crate) group_disabled: bool,
    pub(crate) distributor_group_disabled: bool,
    pub(crate) redistributor_asleep: bool,
}

/// Validate the pinned GICv3 shape and set up Group 1 on the boot CPU.
/// `DAIF.I` remains masked throughout initialization.
pub(crate) fn init_timer_irq() -> Result<(), EntryError> {
    if gicd_arch_revision() != 3 {
        return Err(EntryError::UnsupportedGicVersion);
    }
    check_redistributor_affinity(GICR_BASE)?;

    // Start from a known disabled distributor state, in single-security-state
    // mode with affinity routing. A non-single-security GIC is not this
    // profile and must not be configured from non-secure EL1.
    let ctlr = read32(GICD_BASE + GICD_CTLR);
    write32(
        GICD_BASE + GICD_CTLR,
        (ctlr | GICD_CTLR_DS | GICD_CTLR_ARE_NS)
            & !(GICD_CTLR_ENABLE_GRP0 | GICD_CTLR_ENABLE_GRP1NS | GICD_CTLR_ENABLE_GRP1S),
    );
    wait_gicd_rwp()?;
    let ctlr = read32(GICD_BASE + GICD_CTLR);
    if ctlr & GICD_CTLR_DS == 0 || ctlr & GICD_CTLR_ARE_NS == 0 {
        return Err(EntryError::UnsupportedGicSecurityModel);
    }

    wake_redistributor(GICR_BASE)?;
    init_cpu_interface()?;
    configure_timer_ppi(GICR_BASE)?;
    enable_distributor_group1()?;
    enable_cpu_group1()?;
    barrier();
    Ok(())
}

/// Set up the local timer IRQ after the boot CPU has enabled Group 1 on the
/// distributor. `runtime::claim_secondary` validates the CPU index and affinity.
pub(crate) fn init_secondary_timer_irq(cpu: usize) -> Result<(), EntryError> {
    let gicr_base = GICR_BASE + cpu * GICR_STRIDE;
    check_redistributor_affinity(gicr_base)?;
    wake_redistributor(gicr_base)?;
    init_cpu_interface()?;
    configure_timer_ppi(gicr_base)?;
    enable_cpu_group1()?;
    barrier();
    Ok(())
}

/// Acknowledge the highest-priority Group 1 interrupt. The fixed IRQ vector
/// and the userspace runtime validate the returned INTID before
/// treating the interrupt as handled.
pub(crate) fn acknowledge() -> u32 {
    let intid: u64;
    // SAFETY: `ICC_IAR1_EL1` is the Group 1 acknowledge register of the
    // system-register CPU interface, readable at EL1 in this profile. Reading
    // it acknowledges a pending interrupt; the fixed handler either ends that
    // exact INTID or stops without claiming it.
    unsafe {
        asm!("mrs {}, S3_0_C12_C12_0", out(reg) intid,
             options(nomem, nostack, preserves_flags));
    }
    intid as u32
}

/// Complete controller handling for an acknowledged INTID (EOImode = 0:
/// priority drop and deactivate in one write).
pub(crate) fn end(intid: u32) {
    // SAFETY: writing `ICC_EOIR1_EL1` with the INTID just read from `IAR1`
    // completes that interrupt at the CPU interface.
    unsafe {
        asm!("msr S3_0_C12_C12_1, {}", in(reg) u64::from(intid),
             options(nomem, nostack, preserves_flags));
    }
    barrier();
}

/// Disable the one PPI and Group 1, then put the redistributor to sleep.
/// Every step is read back; an incomplete teardown is an error, never a
/// success report.
pub(crate) fn teardown() -> Result<Teardown, EntryError> {
    let timer_bit = 1u32 << TIMER_INTID;

    write32(GICR_SGI_BASE + GICR_ICENABLER0, timer_bit);
    wait_gicr_rwp(GICR_BASE)?;
    let ppi_disabled = read32(GICR_SGI_BASE + GICR_ISENABLER0) & timer_bit == 0;
    if !ppi_disabled {
        return Err(EntryError::TeardownIncomplete);
    }

    // Exact per-PPI state, read while the redistributor is awake and the
    // source is disabled. This is the only read in the teardown that speaks
    // about pending/active state; a read of HPPIR after group or redistributor
    // shutdown would not.
    let ppi_pending = read32(GICR_SGI_BASE + GICR_ISPENDR0) & timer_bit != 0;
    let ppi_active = read32(GICR_SGI_BASE + GICR_ISACTIVER0) & timer_bit != 0;
    if ppi_pending || ppi_active {
        return Err(EntryError::TeardownIncomplete);
    }

    write_icc_igrpen1(0);
    isb();
    let group_disabled = read_icc_igrpen1() & 1 == 0;
    if !group_disabled {
        return Err(EntryError::TeardownIncomplete);
    }

    let ctlr = read32(GICD_BASE + GICD_CTLR) & !GICD_CTLR_ENABLE_GRP1NS;
    write32(GICD_BASE + GICD_CTLR, ctlr);
    wait_gicd_rwp()?;
    let distributor_group_disabled = read32(GICD_BASE + GICD_CTLR) & GICD_CTLR_ENABLE_GRP1NS == 0;
    if !distributor_group_disabled {
        return Err(EntryError::TeardownIncomplete);
    }

    let waker = read32(GICR_BASE + GICR_WAKER);
    write32(GICR_BASE + GICR_WAKER, waker | GICR_WAKER_PROCESSOR_SLEEP);
    barrier();
    let mut asleep = false;
    for _ in 0..POLL_LIMIT {
        if read32(GICR_BASE + GICR_WAKER) & GICR_WAKER_CHILDREN_ASLEEP != 0 {
            asleep = true;
            break;
        }
        spin_loop();
    }
    if !asleep {
        return Err(EntryError::RedistributorWakeTimeout);
    }

    Ok(Teardown {
        ppi_disabled,
        ppi_pending,
        ppi_active,
        group_disabled,
        distributor_group_disabled,
        redistributor_asleep: asleep,
    })
}

fn gicd_arch_revision() -> u32 {
    (read32(GICD_BASE + GICD_PIDR2) >> 4) & 0xf
}

fn check_redistributor_affinity(gicr_base: usize) -> Result<(), EntryError> {
    let affinity = read64(gicr_base + GICR_TYPER) >> 32;
    if affinity != current_affinity() {
        return Err(EntryError::RedistributorAffinity);
    }
    Ok(())
}

/// Pack MPIDR_EL1 Aff3..Aff0 into a 32-bit value matching GICR_TYPER[63:32].
pub(crate) fn current_affinity() -> u64 {
    let mpidr = cpu::mpidr();
    let aff0 = mpidr & 0xff;
    let aff1 = (mpidr >> 8) & 0xff;
    let aff2 = (mpidr >> 16) & 0xff;
    let aff3 = (mpidr >> 32) & 0xff;
    (aff3 << 24) | (aff2 << 16) | (aff1 << 8) | aff0
}

fn wake_redistributor(gicr_base: usize) -> Result<(), EntryError> {
    let waker = read32(gicr_base + GICR_WAKER);
    write32(gicr_base + GICR_WAKER, waker & !GICR_WAKER_PROCESSOR_SLEEP);
    barrier();
    for _ in 0..POLL_LIMIT {
        if read32(gicr_base + GICR_WAKER) & GICR_WAKER_CHILDREN_ASLEEP == 0 {
            return Ok(());
        }
        spin_loop();
    }
    Err(EntryError::RedistributorWakeTimeout)
}

fn init_cpu_interface() -> Result<(), EntryError> {
    let sre = read_icc_sre();
    write_icc_sre(sre | 1);
    isb();
    if read_icc_sre() & 1 == 0 {
        return Err(EntryError::SystemRegisterUnavailable);
    }

    // EOImode = 0: EOIR1 both drops priority and deactivates.
    write_icc_ctlr(0);
    isb();
    if read_icc_ctlr() & (1 << 1) != 0 {
        return Err(EntryError::CpuInterfaceConfig);
    }

    let pmr = 0xffu64;
    write_icc_pmr(pmr);
    isb();
    if read_icc_pmr() <= u64::from(TIMER_PRIORITY) {
        return Err(EntryError::CpuInterfaceConfig);
    }
    Ok(())
}

fn configure_timer_ppi(gicr_base: usize) -> Result<(), EntryError> {
    let sgi_base = gicr_base + GICR_SGI_OFFSET;
    let timer_bit = 1u32 << TIMER_INTID;

    // Group 1 (non-secure Group 1 in the single-security-state profile).
    let group = read32(sgi_base + GICR_IGROUPR0);
    write32(sgi_base + GICR_IGROUPR0, group | timer_bit);

    // Level-sensitive: clear both configuration bits for this PPI.
    let config_shift = (TIMER_INTID - 16) * 2;
    let config = read32(sgi_base + GICR_ICFGR1);
    write32(sgi_base + GICR_ICFGR1, config & !(0b11 << config_shift));

    // Byte-wide priority field for this INTID, written as a 32-bit RMW.
    let priority_offset = GICR_IPRIORITYR + (TIMER_INTID as usize & !3);
    let priority_shift = (TIMER_INTID & 3) * 8;
    let priority = read32(sgi_base + priority_offset);
    write32(
        sgi_base + priority_offset,
        (priority & !(0xff << priority_shift)) | (TIMER_PRIORITY << priority_shift),
    );

    write32(sgi_base + GICR_ISENABLER0, timer_bit);
    wait_gicr_rwp(gicr_base)?;
    if read32(sgi_base + GICR_ISENABLER0) & timer_bit == 0 {
        return Err(EntryError::PpiConfigTimeout);
    }
    Ok(())
}

fn enable_distributor_group1() -> Result<(), EntryError> {
    let ctlr = read32(GICD_BASE + GICD_CTLR) | GICD_CTLR_ENABLE_GRP1NS;
    write32(GICD_BASE + GICD_CTLR, ctlr);
    wait_gicd_rwp()?;
    if read32(GICD_BASE + GICD_CTLR) & GICD_CTLR_ENABLE_GRP1NS == 0 {
        return Err(EntryError::GicdConfigTimeout);
    }
    Ok(())
}

fn enable_cpu_group1() -> Result<(), EntryError> {
    write_icc_igrpen1(1);
    isb();
    if read_icc_igrpen1() & 1 == 0 {
        return Err(EntryError::CpuInterfaceConfig);
    }
    Ok(())
}

fn wait_gicd_rwp() -> Result<(), EntryError> {
    for _ in 0..POLL_LIMIT {
        if read32(GICD_BASE + GICD_CTLR) & GICD_CTLR_RWP == 0 {
            return Ok(());
        }
        spin_loop();
    }
    Err(EntryError::GicdConfigTimeout)
}

fn wait_gicr_rwp(gicr_base: usize) -> Result<(), EntryError> {
    for _ in 0..POLL_LIMIT {
        if read32(gicr_base + GICR_CTLR) & GICR_CTLR_RWP == 0 {
            return Ok(());
        }
        spin_loop();
    }
    Err(EntryError::PpiConfigTimeout)
}

fn read_icc_sre() -> u64 {
    let value: u64;
    // SAFETY: `ICC_SRE_EL1` is readable at EL1 for the system-register CPU
    // interface of this profile.
    unsafe {
        asm!("mrs {}, S3_0_C12_C12_5", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_icc_sre(value: u64) {
    // SAFETY: `ICC_SRE_EL1.SRE` selects the system-register CPU interface; the
    // profile rejects a controller that does not implement it.
    unsafe {
        asm!("msr S3_0_C12_C12_5, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read_icc_ctlr() -> u64 {
    let value: u64;
    // SAFETY: `ICC_CTLR_EL1` is readable at EL1; only EOImode is inspected.
    unsafe {
        asm!("mrs {}, S3_0_C12_C12_4", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_icc_ctlr(value: u64) {
    // SAFETY: `ICC_CTLR_EL1` is writable at EL1; EOImode = 0 is the fixed
    // single-write EOI policy of this probe.
    unsafe {
        asm!("msr S3_0_C12_C12_4, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read_icc_pmr() -> u64 {
    let value: u64;
    // SAFETY: `ICC_PMR_EL1` is readable at EL1 and reports the priority mask.
    unsafe {
        asm!("mrs {}, S3_0_C4_C6_0", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_icc_pmr(value: u64) {
    // SAFETY: `ICC_PMR_EL1` is writable at EL1; the probe sets one fixed mask
    // value and verifies the readback.
    unsafe {
        asm!("msr S3_0_C4_C6_0, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read_icc_igrpen1() -> u64 {
    let value: u64;
    // SAFETY: `ICC_IGRPEN1_EL1` is readable at EL1.
    unsafe {
        asm!("mrs {}, S3_0_C12_C12_7", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_icc_igrpen1(value: u64) {
    // SAFETY: `ICC_IGRPEN1_EL1` is writable at EL1 and controls only Group 1
    // signalling to this core.
    unsafe {
        asm!("msr S3_0_C12_C12_7, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read32(address: usize) -> u32 {
    // SAFETY: every caller passes an address in the fixed QEMU virt GICv3
    // frames named at the top of this module, 4-byte aligned, accessed as
    // Device memory before or after translation. No Rust reference is created.
    unsafe { core::ptr::read_volatile(address as *const u32) }
}

fn write32(address: usize, value: u32) {
    // SAFETY: same frame and alignment argument as `read32`; the writes are
    // the documented GICv3 configuration registers of this one controller.
    unsafe { core::ptr::write_volatile(address as *mut u32, value) }
}

fn read64(address: usize) -> u64 {
    // SAFETY: `GICR_TYPER` is a 64-bit register in the fixed redistributor
    // frame, 8-byte aligned, mapped as Device. No Rust reference is created.
    unsafe { core::ptr::read_volatile(address as *const u64) }
}

fn barrier() {
    // SAFETY: `dsb sy`/`isb` are barriers with no memory operand and cannot
    // fault at EL1. They order GIC/timer MMIO and system-register effects.
    unsafe {
        asm!("dsb sy", options(nostack, preserves_flags));
        asm!("isb", options(nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}
