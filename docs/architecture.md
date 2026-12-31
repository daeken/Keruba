# Keruba architecture

Keruba is a from-scratch MIT-licensed Rust kernel. The long-term ambition is a drop-in replacement for the entire Linux userspace ABI; selected workloads are the initial scope. Linux compatibility is a personality above the core, not a core object model. Verus is intended to verify executable Rust transitions and their composition. This is a design, not a claim of present verification, isolation, or Linux compatibility. The normative milestone contracts are in [contracts.md](contracts.md).

## Privileged composition and isolation

Kernel components share privileged memory and call each other as ordinary Rust functions. There is no mandatory IPC, privilege switch, or address-space switch between them. Capability checks apply at ordinary call boundaries: code gets only explicitly passed authority, scoped to the operation and caller. Treat dependency injection and visibility as part of this boundary; do not export a global allocator, privileged register writer, direct-map accessor, root lookup, or unchecked dispatch path to callers of the core. Normal calls do not make a callee's authority ambient to the caller.

Keep these identities separate even in a one-CPU image:

| Identity | Meaning | Implies neither |
| --- | --- | --- |
| Protection domain | An authority principal: its identity and the grants installed for it. | A translation root or a thread. Other components cannot act as this domain just by knowing its ID. |
| Address space | A named set of translations and permissions. Hardware tags/roots are implementation resources, not authorization credentials. | The holder of authority to edit it, or the identity of any context executing through it. |
| Execution context | A continuation and its scheduling/entry state, including applicable domain binding and active address space. | The right to edit its address space, switch to a different principal, or act for arbitrary callers. IRQ context is not the interrupted principal. |

These distinctions do not sandbox privileged native code. The threat model covers untrusted request data, arbitrary handle values, stale identities and adversarial sequences of calls through the supported interfaces. It does **not** cover arbitrary privileged execution, raw access to kernel memory by a compromised in-kernel component, or malicious firmware, CPU, or QEMU. Code in that privileged image able to bypass the interfaces is part of the trusted computing base (TCB); adding a native driver or personality adds privileged code to review. No hostile privileged plugins. M1 and M2 do not run user mode. M3 exercises a narrow EL0 boundary with a trusted, known fixture; that is not approval to run hostile binaries. Running untrusted userspace requires a separate isolation and fault-containment gate. Timing/speculative side channels, physical attacks, and progress against unresponsive hardware/holders are not guaranteed. Ordinary aliasing, memory ordering, and asynchronous hardware access **are** in scope where enabled.

The TCB includes the accepted loader/platform facts, entry and linker assumptions, the compiler/toolchain and verification soundness, and every unchecked implementation or proof assumption on a path. Architecture glue, context binding, RAM partition setup, any raw aliases, and the code producing hardware retirement evidence must be reviewed explicitly. At each milestone report what is checked by Verus, what is tested, and what remains trusted; a model or QEMU run is not evidence that assembly or hardware behavior was proved.

## Dependency graph

Arrows below point from providers to their consumers. These are contract dependencies, not instructions to create nine crates. `Types` is a small, architecture-neutral vocabulary for distinct identities, revisions, rights, effects, and receipts. A receipt has a trusted issuer, not a public constructor.

```text
Types                      -> all interfaces (no policy or authority)
C1                         -> C2, C3 (bootstrap), C4, C5, C7
C2                         -> C3
C3                         -> frame/map admission (C4, C5 at composition)
C4                         -> C5
C2, C3, C4, C5, C7         -> C6
C2, C3, C4, C5, C6         -> C8 (via core/arch interfaces)
Composition output sink  -> C8 (bootstrapped over a fixed C7 device)
```

| Contract | What the consumer gets | Boundary for parallel work |
| --- | --- | --- |
| C1 Platform ingress | Declared boot assumptions; later a validated, consumed handoff of candidate RAM and exclusions. | Platform/boot owner. Does not decide who gets a frame or mapping. |
| C2 Execution gate | Authentic call/trap context, reentrancy rules, and exclusion at commit/admission boundaries. | Core execution and architecture entry sides. No capability grants. |
| C3 Authority | Provenance, rights, liveness, and authorized effect admission; never an unrestricted pointer. | Core capability side; M2a can work without real frames or QEMU. |
| C4 Frame ownership | Exclusive ownership of each admitted physical frame, with current incarnation and accounted borrows. | Frame side; can be built against C1 and an abstract C3 grant. |
| C5 CPU translation | Accounted mapping changes and architecture-backed evidence of completed withdrawal. | VM and arch sides can work against C4 lease/retirement interfaces; no arch code selects principals or rights. |
| C6 Retirement | Reuse only after the complete drain, withdrawal, and scrub obligations are discharged. | Composition side; reason over sealed receipts and exact outstanding uses, independently test delayed acknowledgements. C4 offers a finalization primitive callable only by this composition path. |
| C7 MMIO/DMA | Classified device resources, and eventually device-specific stop/drain evidence. | Only exclusions and fixed platform actions in M1–M3; no general device authority before these contracts exist. |
| C8 Linux fixture personality | A checked EL0 launch and bounded Linux ABI dispatch for one static init fixture. | Loader/personality side. Depend on core memory/context APIs and an explicitly provided output sink; no Linux types in the core. |

A single core transaction from M2a onward owns admission and effect publication. It calls down into the providers and updates the related bookkeeping in one exclusion interval; providers never call up into authority code or a personality. For example, map admission checks both grants and records the two dependencies before hardware can access the frame. Later invalidation is acknowledged back to the owner of the retirement record, not delivered through a component callback. A revocation is not implemented by making the capability table reach into page tables or device drivers. C6 drives withdrawal using recorded dependencies, then consumes its evidence; C4 does not depend back on C6's implementation.

## Slices and acceptance gates

| Slice | Implement and demonstrate | Boundary: do not infer |
| --- | --- | --- |
| **M1 — AArch64 boot** | Boot one CPU on QEMU `virt` with the supported launch recipe; enter Rust on a reserved stack and emit a deterministic serial smoke marker on the fixed, reserved UART. Publish entry/load assumptions and smoke-test invocation with the implementation. Constrain CPU count and interrupt/device policy to the declared boot path. Platform access is bootstrap-only, except audited emergency panic output; the declared platform facts are part of the boot TCB. | No reusable platform service, general allocator, mapping API, interrupts/scheduler, runtime cap table, or authority-integrity claim. |
| **M2a — enabling slice: executable authority core** | Host-runnable, bounded and serialized core; fixed domains and authenticated entry, one-time bootstrap, grant checking, attenuation, delegation and subtree revoke. Check the executable transition proofs for provenance, attenuation, admission fencing and stale identities in Verus. Exercise denial, atomic failure and cancel, revoke vs. admit, stale replay after reuse, and exhausted slots. | No hardware claims from the host model. No preemption, blocking waits, or concurrent execution. |
| **M2b — enabling slice: owned frame lifecycle** | On AArch64 QEMU, compose C1–C7 for one CPU, a boot-carved RAM pool and a reserved scratch VA window. Allocate, grant, map, revoke/unmap, obtain local retirement evidence, scrub and reissue. Prove the bookkeeping gates for reuse over the stated hardware assumptions. Exercise a real VA-to-different-PA translation change on QEMU and show in host tests that delayed or mismatched evidence prevents reuse. | No user mode; no SMP, migration/ASID recycling, runtime MMIO/DMA grants, or production allocator. Local evidence is not evidence for other CPUs or devices. |
| **M2 — milestone also requires exceptions, IRQs and timers** | Initialize the fundamental QEMU hardware for the memory and entry slices, including interrupt-controller and timer setup. Install exception vectors and establish the C2 trap/IRQ entry contract. Demonstrate a handled synchronous exception and an acknowledged timer IRQ on AArch64 QEMU, without interrupt reentry into the managed core. | No general IRQ routing, scheduler, or preemptive core transactions. The timer is not a scheduling policy. |
| **M3 — static Linux init ELF at EL0** | Run one known, unmodified, statically linked AArch64 Linux init ELF at EL0 in its own user address space. Demonstrate the fixture emitting a marker via the Linux ABI and a controlled exit; serial output must come through the checked personality dispatch, not a boot print masquerading as user output. Build against the M2 memory and exception contracts; use C8 for fixture launch, syscall access and teardown. | Not general ELF or Linux ABI conformance, arbitrary binaries, or a hostile-userspace isolation claim. Still one CPU; no generic scheduler or driver framework. |
| **M4 — external AArch64 initramfs** | Boot the same archive on Linux and Keruba. Compare static BusyBox processes and a local Dropbear session. On the [SMP profile](smp.md), execute separate user processes on one to four CPUs and return all outstanding contexts before shutdown. | CPU 0 serializes kernel services. This does not cover threads sharing a user address space, CPU hotplug, arbitrary firmware or full Linux compatibility. |
| **M4 storage profile** | [Boot and update an ext4 volume](linux-storage.md) through VirtIO block. Check data, names and supported journal recovery against Linux on disposable disks. | One raw volume in the AArch64 QEMU profile. Atomic block writes and flush persistence are device assumptions. |

M1 layout: `crates/arch-aarch64/` is the platform library; `kernel/` is the binary composition root that chooses what to link and how to boot it. Neither platform policy nor AArch64 register names belong in shared interfaces. Introduce a shared host-testable core when M2 needs it; do not create empty crates in M1. M2b wires the platform-neutral interface to AArch64. Begin an x86-64 QEMU boot/serial port in parallel with M2, not on the AArch64 critical path. A sibling `crates/arch-x86_64/` is the expected place for the x86-64 backend; use the same core predicates, not Arm-specific translation rules. That backend's first slice loads a PVH ELF64 on QEMU `pc-q35-10.0`, enters Rust in long mode and prints the hello line on COM1; [x86-boot-contract.md](x86-boot-contract.md) states its limits and `scripts/x86_smoke.py` checks it. Linux personality and drivers depend on public contracts; the core never depends on them. Any test-only fake platform must not be selectable as the production source of evidence.

The Linux personality in `kernel/linux` runs on both the [AArch64
profile](smp.md) and the [x86-64 q35 profile](x86-linux.md). They share
the scheduler, ownership protocol, VFS, network service and disk code.
Translation descriptors, trap frames, timers and device discovery are
platform-specific. The fixed x86-64 translation design is exercised in
guest tests and its user leaf codec has a source-linked proof.

A stable public ABI, general page-table allocation, concurrent kernel
services, hardware isolation proofs, IOMMU policy, compiler and
assembly verification and wider Linux ABI support remain open. An
unavailable operation must stay absent or return an explicit error.
Revisit the affected contracts before extending the profile.

## Public references

- [Verus guide](https://verus-lang.github.io/verus/guide/) — proof tooling for Rust; specifications and external assumptions remain part of the review surface.
- [QEMU Arm `virt` machine](https://www.qemu.org/docs/master/system/arm/virt.html) — board model and boot conventions; pin the assumptions used by the launch recipe, not arbitrary `virt` configurations.
- [Arm Architecture Reference Manual for A-profile](https://developer.arm.com/documentation/ddi0487/latest/) and [Intel Software Developer’s Manuals](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html) — architecture-specific sources for translation maintenance and synchronization, not interchangeable recipes.
