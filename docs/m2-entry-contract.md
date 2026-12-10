# Keruba M2 entry contract: synchronous exception and timer IRQ

This document is normative for the **M2 entry probe**, a narrow test of the
C2 execution-gate requirements for exceptions, IRQs and timers. It describes
exactly one build-time feature composition (`entry-probe`), one pinned QEMU
profile, and the three scenarios `scripts/entry_smoke.py` accepts. It is not a
public ABI and it is not a claim about Linux compatibility, userspace,
scheduling, address spaces, isolation, or verification.

M1 remains defined by [boot-contract.md](boot-contract.md). The entry probe
does not change the M1 image, its `gic-version=2` machine, or
`scripts/smoke.py`; the default build must still print `Hello from Keruba`,
and `panic-probe` must still print the M1 panic banner.

## 1. Scope and non-claims

The probe is one privileged AArch64 EL1 context on one CPU. It demonstrates:

* a planned synchronous exception (`svc #0`) returns to its continuation and
  preserves the interrupted general-purpose registers and PSTATE;
* an unexpected privileged synchronous exception (`brk #0`) and an `svc #0`
  from an unauthenticated site both fail-stop the machine instead of returning
  to a continuation;
* a timer IRQ is acknowledged by the GICv3 CPU interface, its actual source
  is checked at the timer, the source is masked, the controller ends the
  interrupt, and the observation is published to normal context;
* the source, PPI and controller state are torn down in order, with readback
  evidence, before PSCI shutdown.

Non-claims: no scheduler, timer policy, preemption, nested or general IRQ
routing, callbacks, blocking/allocator infrastructure, EL0, MMU/paging, SMP,
DMA/IOMMU, general MMIO authority, or formal proof. A successful smoke run
proves only the composed path on the pinned QEMU model. It says nothing about
silicon, other QEMU machines, or a hostile guest.

## 2. Pinned entry profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` (verified with 11.1.4) |
| Machine | `virt-10.0,gic-version=3,virtualization=off,secure=off` |
| CPU / cores | `cortex-a72`, `-smp 1` |
| RAM | `-m 128` (128 MiB) |
| Image | ELF passed with `-kernel`, same static layout as M1 |
| Console | PL011 UART0 at `0x0900_0000`, M1 programming |
| GIC | GICv3: GICD `0x0800_0000`, GICR region `0x080A_0000` |
| Timer | Non-secure EL1 physical timer, PPI 14 -> GIC INTID 30 |
| Controller | GIC system-register CPU interface (no GICv2 MMIO CPU interface) |

`gic-version=3` is chosen for this probe because it is the interface the later
Linux-oracle work will use. M1's machine description stays `gic-version=2`;
M1 never programs a GIC, so that pin is untouched and the M1 smoke test
continues to define M1.

The QEMU `virt-10.0` DTB for this profile lists timer interrupts as PPIs 13,
14, 11 and 10, all level-sensitive. PPI 14 is the non-secure EL1 physical
timer; GIC hardware INTIDs are `PPI number + 16`, so the expected acknowledged
INTID is **30**. The probe enables only that PPI and only Group 1; every other
source remains disabled. The addresses and INTID are fixed profile facts, not
discovered platform authority, and a mismatched controller or redistributor is
rejected before a source is enabled.

## 3. Entry authority and composition

* `arch_aarch64::entry::Entry::install()` is the composition root's one-shot
  entry authority. It installs the vector table (`VBAR_EL1`), verifies its
  2 KiB alignment, verifies that all sixteen exported vector slots sit at
  their architectural offsets (section 4), verifies the `VBAR_EL1` readback,
  and requires the boot contract state: EL1h, one core, affinity 0,
  IRQs/FIQ/SError masked. Calling it twice is a contract violation and stops
  the path.
* `Entry::claim_timer(self)` consumes the entry authority and returns the one
  `TimerIrq` token. That call validates the GICv3 architecture revision and
  redistributor affinity, initializes the GIC and timer in a disabled state,
  and only then enables the fixed PPI. There is no public GIC or timer module,
  no IRQ registration API, no callback slot, and no routing table.
* `TimerIrq::arm_and_wait` is the only operation that unmasks IRQ
  (`DAIF.I`). It arms the physical timer, then waits in normal context against
  a deadline read from `CNTPCT_EL0` (one second at `CNTFRQ_EL0`), polling the
  published observation. It does not use `wfi`: the counter advances whether
  or not an interrupt is delivered, so a lost or masked source times out
  instead of waiting forever, and there is no check-then-sleep window in which
  a delivery could be missed. On timeout it masks IRQ and disables the source
  before returning `IrqWaitTimeout`. `TimerIrq::teardown(self)` masks IRQ first
  and quiesces the source and controller.
* The handler is a fixed, private dispatch over the sixteen architectural
  vectors. It never calls into composition code, never invokes a callback and
  never resumes deferred core work. IRQ context is not the interrupted
  principal's authority; it has only the fixed timer record described here.

No ambient functions enable an IRQ, write a GIC register, program the timer, or
choose a handler. The vector table remains installed after teardown so that a
late fault still stops the machine; no source is enabled after teardown.

## 4. Vector table and preserved state

The table is a 16-entry AArch64 vector block in `.text.vectors`, aligned to
2 KiB at runtime-checked address `__keruba_vectors`. The architectural table
order is current EL with SP_EL0 (`0x000`-`0x180`), current EL with SP_ELx
(`0x200`-`0x380`), lower EL AArch64 (`0x400`-`0x580`), lower EL AArch32
(`0x600`-`0x780`); within each group synchronous, IRQ, FIQ, SError. The
`kind` the dispatcher receives is the semantic group index, which is *not*
the table order: kinds `0`-`3` are the current-EL SP_ELx group, `4`-`7` the
current-EL SP_EL0 group, `8`-`11` lower EL AArch64, `12`-`15` lower EL
AArch32. Before writing `VBAR_EL1`, `Entry::install` compares all sixteen
exported entry labels with their architectural offsets, so a misplaced or
reordered slot stops the path instead of receiving a dispatch. Only two kinds
are supported:

* current-EL SP_ELx synchronous (`kind 0`, offset `0x200`), and
* current-EL SP_ELx IRQ (`kind 1`, offset `0x280`).

Every other kind, including lower-EL entries and FIQ/SError, is an unexpected
privileged event and stops the path.

Each vector entry reserves a 256-byte frame on the current `SP_EL1` and saves
`x0`-`x30`; a shared stub saves the remainder before calling the Rust
dispatcher and restores every register before `eret`. `SP_EL1` is the 64 KiB
M1 boot stack (there is no separate IRQ stack and no nesting). The target is
`aarch64-unknown-none-softfloat`, so LLVM emits no FP/SIMD instructions and no
FP/SIMD state exists to save. Hardware saves `ELR_EL1`, `SPSR_EL1`, `ESR_EL1`
and `FAR_EL1` on exception entry; handlers read them without modifying the
saved `SPSR_EL1`. The dispatcher never changes `SP_EL1`, `SPSel` or the
interrupted `PSTATE`.

The dispatcher uses one `AtomicU32` "active" flag to reject nested entry, and
the event records use one flag per event. Both are explicit `load`,
conditional fail-stop, and plain `store` sequences — **not** atomic
read-modify-write operations such as `swap` or `fetch_add`. An RMW can lower
on AArch64 to an exclusive-monitor retry loop, which would make handler work
unbounded; the load/store form cannot. This is sound because the profile is
one PE, exception entry has already masked `DAIF`, and a synchronous fault
taken inside the handler is exactly what the active-flag check fail-stops: no
second context can enter the handler between the check and the store, and no
nested exception can resume. Event data is stored plainly and the event flag
is published with a single release store (the handler rejects a second event
instead of counting it), so the record has one publication edge and normal
context reads it with acquire. The handler does not loop, allocate, block,
take a lock, format output or touch the console; its work is a fixed number of
system-register/MMIO operations plus a few atomic loads and stores. The built
image is checked for exclusive-monitor instructions in the dispatcher and
handlers (section 9), because a runtime smoke alone would not catch a
reintroduced RMW.

### Planned SVC details

`__keruba_entry_probe_svc` is an assembly function that places distinct
sentinels in `x0`-`x28`, executes `svc #0`, compares every sentinel, and
returns a preserved/not-preserved status. The handler accepts only
`ESR_EL1.EC == 0x15` (SVC from AArch64) with `ISS[15:0] == 0`, and then
authenticates the trap **before returning to the continuation**: `ELR_EL1`
must equal the exported `__keruba_entry_probe_svc_site` symbol plus one 4-byte
instruction (the return address of the documented `svc`), and `SPSR_EL1` must
say EL1h with `DAIF` masked (the state the probe site runs in). Only then does
it record `ESR_EL1`, `ELR_EL1` and `SPSR_EL1` and publish the record with
release ordering. It returns without modifying `ELR_EL1`: an SVC already
reports the following instruction as its preferred return address, unlike an
abort, which would re-execute the faulting instruction. A `svc #0` from any
other site or in any other state is not the planned probe and fail-stops the
core with a fixed line instead of being treated as a resumable trap. Normal
context independently checks that exactly one record exists, the recorded
`ELR_EL1` and `SPSR_EL1`, the sentinel status, and that execution continued
after the call.

Any other synchronous exception (a different SVC immediate, `svc #0` at the
wrong site or state, `brk`, an abort, an undefined instruction, a trapped
system register, etc.) calls the stop path. The stop path formats a fixed
diagnostic and panics; the panic banner prints `¡AY KERUBA! kernel panic: ...`
and PSCI powers off. It never returns to ELR and never resumes a half-completed
transaction. The `entry-fault-probe` build uses `brk #0` (EC `0x3c`, imm 0)
and the `entry-wrong-site-probe` build uses `svc #0` from a second,
unauthenticated symbol to exercise both rejection paths; no memory corruption,
privilege escalation or vulnerability is reproduced.

## 5. Timer IRQ handling

The timer is armed with `CNTP_TVAL_EL0 = CNTFRQ_EL0 / 50` (about 20 ms on the
pinned model) and `CNTP_CTL_EL0 = ENABLE` (IMASK clear). Only then does normal
context clear `DAIF.I` and spin against a `CNTPCT_EL0` deadline (section 3),
checking the published observation on each pass. The handler:

1. reads `ICC_IAR1_EL1`; an INTID other than 30, or a spurious INTID
   (>= 1020), stops the path without claiming a handled interrupt;
2. reads `CNTP_CTL_EL0` and requires `ENABLE = 1`, `IMASK = 0`, and
   `ISTATUS = 1` together. `ISTATUS` is architecturally UNKNOWN while
   `ENABLE` is clear; the status bit alone does not identify a live source;
3. masks the timer (`CNTP_CTL_EL0 = IMASK`) before ending the interrupt;
4. writes `ICC_EOIR1_EL1 = 30` (EOImode = 0: priority drop and deactivate),
   then `dsb sy; isb`;
5. publishes `LAST_IRQ_INTID`, `LAST_IRQ_CTL`, `LAST_IRQ_SPSR` and the count
   with release ordering, and returns.

Normal context reads the record with acquire ordering and requires exactly one
observation of INTID 30 from the checked source, with interrupted `SPSR_EL1`
showing EL1h and IRQ enabled. It logs only after the handler returns. At the
counter deadline, mask IRQ and perform one final acquire load. If an IRQ was
published before the mask, return its record with the pre-mask DAIF sample;
otherwise disable the timer and report timeout.

Teardown is ordered: mask `DAIF.I`; disable the timer and require `ENABLE = 0`
and `IMASK = 1` on readback before GIC teardown; clear the PPI enable and
wait for redistributor write completion; while the redistributor is still
awake, read the exact per-PPI state (`GICR_ISPENDR0` and `GICR_ISACTIVER0` bit
30) and require both clear; disable Group 1 at the CPU interface; clear the
distributor Group 1 enable and wait for write completion; put the
redistributor back to sleep and wait for `ChildrenAsleep`. The PPI-disabled,
group-disabled and distributor readbacks, the timer control readback and the
masked `DAIF.I` readback complete the evidence. `ICC_HPPIR1_EL1` is deliberately
not used after the group/redistributor shutdown: once those interfaces are
disabled, a read of it cannot establish whether a source is pending. The claim
is therefore exactly the one the evidence supports: no pending or active state
was observed for INTID 30 while the source was disabled and the redistributor
was awake, and signalling is off and read back afterwards. Any failed readback
or timeout stops the path via the panic banner; a partial teardown is never
reported as success.

## 6. Memory ordering and publication

* `VBAR_EL1` write, `DAIF` changes, `ICC_SRE_EL1`, `ICC_PMR_EL1`,
  `ICC_CTLR_EL1`, `ICC_IGRPEN1_EL1`, `ICC_EOIR1_EL1`, timer control and timer
  compare writes are followed by `isb` where architectural context
  synchronization is required. The DAIF transitions also act as compiler
  barriers around record publication and observation (no `nomem`). GIC
  distributor/redistributor accesses are device-nGnRnE with the MMU off and use `dsb sy`/`isb` plus bounded `RWP`
  polling before dependent enables.
* Handler records use explicit atomic loads and stores, never
  read-modify-write operations, so no exclusive-monitor retry loop can appear
  in the handler. Event data is stored plainly and the event flag is published
  with one `Ordering::Release` store after the corresponding hardware effect;
  normal context loads with `Ordering::Acquire`. Atomicity orders the
  Rust-visible record; it does not replace the GIC/timer barriers above.
* The GIC PPI is configured and enabled while `DAIF.I` is still set; `DAIF.I`
  is cleared only after the distributor and CPU-interface group enables and an
  `isb`. Teardown masks `DAIF.I` before any source/controller disable.
* `Uart::sync` (`dsb sy; isb`) is executed before PSCI shutdown, giving the
  same limited ordering promise as M1 (ordering, not FIFO drain).

## 7. Unexpected faults and handler progress

Only the documented SVC (authenticated by exact site and interrupted state)
and the fixed timer IRQ may return to normal context. Every other synchronous
exception, off-site SVC, unexpected IRQ, nested exception, bad
controller/readback, or timeout fail-stops the managed core through the panic
banner and PSCI off. This is a core/machine stop, not just a stop of the
faulting continuation: there is one core and one managed context in this
profile, so no other context can resume a partial gate or transaction behind
the fault. The panic path does not return, vectors stay installed, and every
source is already masked or disabled. The C2 rule for a later multi-context
profile is stricter: an unexpected privileged fault that could expose a
partial transaction must fail-stop the managed core unless all affected
reservations and exact retirement obligations can be quarantined before any
context resumes it. The handler has no unbounded loop: configuration polls
(controller `RWP`, redistributor wake) and the IRQ wait run in normal context
and are counter- or iteration-bounded; the handler itself has constant work
and no atomic RMW retry loop.

This is intentionally not a fault handler or a recovery mechanism. There is no
`Unsupported` no-op path for an unexpected privilege event, no user-memory
access, and no attempt to continue after an ambiguous controller state.

## 8. Test contract

`scripts/entry_smoke.py` (Python standard library only) is the acceptance
test for this profile, separate from M1's `scripts/smoke.py`:

    python3 scripts/entry_smoke.py           # build + boot all scenarios
    python3 scripts/entry_smoke.py --run     # interactive entry image

It pins the entry machine above, verifies the same static ELF properties as
M1 (entry `0x4008_0000`, first `PT_LOAD` at `0x4008_0000`, no interpreter or
dynamic segment, all loads inside RAM), boots with serial to a file, and waits
for exact lines in order. Each scenario builds into its own Cargo target
directory (`target/entry-smoke/build/<scenario>`), so an entry build never
overwrites the M1 image at `target/<triple>/release/kernel` or another entry
image, and `--no-build` resolves the image from the selected scenario's own
directory. Before boot the image must contain its build marker and must not
contain M1's `M1 panic-path probe` marker or another scenario's marker.
Success scenarios:

| Scenario | Build | Required exact lines |
| --- | --- | --- |
| `entry` | `-p kernel --features entry-probe` | `M2 entry: vectors installed`, `M2 entry: svc returned, ec=0x15 imm=0 elr_matches=yes regs_preserved=yes spsr_ok=yes resumed=yes`, `M2 entry: timer irq acknowledged, intid=30 source_istatus=yes eoi=yes`, `M2 entry: timer teardown complete, timer_masked=yes ppi_disabled=yes ppi_pending=no ppi_active=no group_disabled=yes distributor_group_disabled=yes redistributor_asleep=yes irq_masked=yes`, `M2 entry: probe complete` |
| `entry-fault` | `-p kernel --features entry-fault-probe` | the five `entry` lines, then `¡AY KERUBA! kernel panic: M2 entry: unexpected synchronous exception ec=0x3c imm=0x0` |
| `entry-wrong-site` | `-p kernel --features entry-wrong-site-probe` | the five `entry` lines, then `¡AY KERUBA! kernel panic: M2 entry: svc from an unauthenticated site or state` |

Every scenario requires its lines in order and forbids the panic banner except
for the one exact final line of the fault scenarios; the distinct
`unexpected synchronous exception returned to continuation`,
`unauthenticated svc returned to continuation` and
`unexpected exception kind=` panics are always failures, so a handler that
wrongly resumed a fault or misrouted a vector cannot pass. A failure to
preserve registers, to match or authenticate the SVC site/state, to observe
INTID 30 from the timer, to complete EOI, or to read back disabled source
state changes a required line (or triggers a panic), so the scenario fails.
The script requires both the expected serial evidence and a clean QEMU exit
within the shutdown grace period, then checks the final serial log. An exit
alone cannot pass. On failure the harness cleans up QEMU, but that cleanup is
not evidence that the guest stopped. Exit codes match M1's hardened runner:
`0` pass, `1` failure, `2` serial timeout, `3` environment/tooling problem,
`4` usage error. `--timeout` and the shutdown grace period `--settle` must be
finite.

## 9. Evidence and external trust

There is no formal proof for this slice. It is **specified and tested**, not
verified. `verification/inventory.json` records it as
`specified_unverified` with the pinned profile and check. The QEMU smoke
exercises the composed image, not arbitrary hardware behavior.

Trusted boundaries (not proved here):

* the pinned QEMU `virt-10.0` machine model, Cortex-A72 TCG CPU, PL011 model,
  GICv3 distributor/redistributor/CPU-interface model, and generic-timer model;
  in particular that QEMU routes PPI 14 to INTID 30, implements `IAR1`/`EOIR1`,
  Group 1 and redistributor wake as modeled, and sets `ISTATUS` for an expired
  EL1 physical timer;
* the AArch64 architecture rules for vector offsets, exception entry/return,
  `DAIF`, `VBAR_EL1`, `ESR_EL1`/`ELR_EL1`/`SPSR_EL1`/`FAR_EL1`, system-register
  access, memory ordering and the generic timer;
* Rust/LLVM code generation for the pinned toolchain and target, `rust-lld`,
  the linker script, and the `global_asm!`/`asm!` text;
* the M1 boot contract (EL1h, one core, MMU/caches off, stack, UART capability)
  and the trusted M1 panic path (emergency UART + PSCI);
* the PSCI `SYSTEM_OFF` conduit on the pinned machine.

During bring-up the QEMU exception trace (`-d int`) was the evidence for the
vector mapping: on the pinned model the `svc #0` enters `PC 0x4008_1200`
(offset `0x200`) and the timer IRQ enters `PC 0x4008_1280` (offset `0x280`),
in the bring-up image. The acceptance check requires the planned SVC to come
from EL1h with `DAIF` masked and the timer IRQ to come from EL1h with IRQs
unmasked. Handler
boundedness is additionally checked by disassembling the built image and
confirming there is no exclusive-monitor instruction (`ldaxr`/`stlxr` family)
anywhere in it, so no compiler-generated retry loop can exist in
`keruba_entry_dispatch` or the handlers; the tested image uses `ldar`/`stlr`
load/store publication only. `scripts/entry_smoke.py` requires the LLVM
disassembler from the pinned Rust `llvm-tools` component for this regression
check. The check rules out exclusive-monitor retry loops, not every possible
source of unbounded execution; a boot smoke alone cannot observe instruction
selection.

Unsupported profiles: GICv2 under this probe, multiple cores, EL0/lower-EL
entry, nested exceptions, general IRQ routing, timer scheduling policy,
preemption, DMA/IOMMU, and any QEMU machine/CPU/memory size other than the pin.

## 10. References

Public documentation only; no Linux source is copied.

* ARM Architecture Reference Manual for A-profile, ARMv8-A: exception model,
  vector table, `DAIF`, `VBAR_EL1`, `ESR_EL1`/`ELR_EL1`/`SPSR_EL1`, `ERET`,
  context synchronization and memory ordering.
* ARM Generic Interrupt Controller Architecture Specification, GICv3/GICv4:
  distributor, redistributor, CPU interface system registers, Group 1, PPI
  configuration, `IAR`/`EOI`, `RWP` and `WAKER` rules.
* ARM Generic Timer: `CNTFRQ_EL0`, `CNTPCT_EL0`, `CNTP_CTL_EL0`,
  `CNTP_TVAL_EL0` and the EL1 physical timer PPI.
* QEMU `virt` machine documentation and the versioned `virt-10.0` machine
  type; the DTB dumped from the pinned invocation for GIC/timer addresses and
  PPI numbers.
* PSCI specification: `SYSTEM_OFF` over the HVC conduit, as in M1.
* The Rust `core::arch::{asm, global_asm}` documentation and the
  `aarch64-unknown-none-softfloat` target documentation.
