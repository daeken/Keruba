# Keruba

Keruba is a from-scratch Rust **framekernel** designed for compositional
verification with Verus. Components share one privileged address space and
call each other directly, with explicit capabilities and contracts at their
boundaries. The core is independent of the Linux ABI. The long-term goal is
**full Linux userspace ABI compatibility**, so unmodified Linux programs can
run on Keruba. Linux kernel modules and internal kernel APIs are not targets.

## Where we are

- **Boot and CPU entry:** AArch64 boots on QEMU and has smoke tests for serial
  output, privileged exception entry, a GICv3 timer interrupt, and fail-stop
  behavior. An opt-in x86-64 serial boot already exercises a second architecture;
  it is not at parity with AArch64.
- **Authority and memory:** Verus checks bounded host-only capability operations
  (including revocation) and a [physical memory planner](crates/memory-plan/README.md).
  The verified code is not linked into the kernel. The AArch64
  [memory activation image](kernel/m2b-activation/README.md) builds and passes
  static checks; that image has not been run, and managed RAM is not yet in use.
- **Linux userspace:** The pinned Linux reference ran the first static test ELF.
  Keruba’s [host witness](crates/m3-fixture-plan/README.md) checks that same ELF,
  models its initial pages and stack, and exercises a bounded `write` and `exit`.
  Keruba has not run the ELF at EL0, so there is no paired runtime result yet.

## Where we’re going

1. **Finish the AArch64 memory bring-up (M2).** Observe the activation image on
   the pinned QEMU machine, then establish managed frames, mapping withdrawal,
   and safe reuse after scrubbing.
2. **Run real userspace (M3–M5).** Run the unmodified static Linux ELF at EL0
   and compare its output and exit status against Linux. Then boot BusyBox from
   an initramfs and bring up the equivalent userspace path on x86-64.
3. **Build toward a full Linux userspace (M6–M10).** Add VirtIO networking and
   TCP/IP, VirtIO block and ext4, dynamic linking and glibc, then aim for Ubuntu
   with systemd and SSH. After QEMU, the hardware path is EC2 Nitro and then
   selected physical hardware for a 10GbE router.

## Try it: AArch64 QEMU

Install [rustup](https://rustup.rs/), Python 3, and QEMU with
`qemu-system-aarch64` (`brew install qemu` on macOS). From the repo root:

```sh
./scripts/build.sh
./scripts/boot.sh
python3 scripts/smoke.py
```

The boot image prints `Hello from Keruba`. The smoke test also boots a separate
panic-probe image to check `¡AY KERUBA!`. See the [boot contract](docs/boot-contract.md)
for the supported platform and assumptions. This is a single-core serial boot,
not a milestone for memory isolation, Linux compatibility, or verified boot.

Run `python3 scripts/x86_smoke.py` for the parallel x86-64 slice: `qemu-system-x86_64`
boots a PVH-loaded image on `pc-q35-10.0`, prints the same hello line on COM1 and
stops through the `isa-debug-exit` test device, plus a separate panic probe. The
x86-64 target is an opt-in, not part of the default toolchain pin, so add it once:

```sh
rustup target add x86_64-unknown-none
```

See the [x86-64 boot contract](docs/x86-boot-contract.md); no interrupt, MMU-policy,
SMP or userspace behavior is included.

Run `python3 scripts/entry_smoke.py` for the separate M2 entry probe: a planned
EL1 exception returns, a GICv3 timer IRQ is acknowledged and torn down, and two
unexpected privileged traps stop the guest. See the [entry contract](docs/m2-entry-contract.md).
These are QEMU tests, not a proof of the exception or IRQ code.

Run `python3 scripts/m3_el0_smoke.py` for the first EL0 slice: an opt-in image
with fixed 4 KiB EL1 tables runs one pinned user program that reads a read-only
page and traps on `svc #0`, a build whose store to the read-only page is
reported as a permission fault, a build whose `svc #1` the trap handler
refuses, and a build whose `svc #0` sits one word before the compiled site so
the syndrome matches but the return address does not; the last two end at the
panic banner instead of resuming. See the
[EL0 probe contract](docs/m3-el0-probe.md). It is one program and one
address-space layout, not a userspace or Linux ABI.

Run `python3 scripts/m3_fixture_smoke.py` for the M3 fixture probe: an opt-in
image places the frozen 400-byte M3 decision-case fixture at its planned EL0
addresses, enters it once with a zeroed register file, and stops at its own
first `svc #0`. One stop build must be admitted; six discriminator builds must
each be refused with the captured vector the runner derives for them (the `svc`
immediate, an `svc` one word early, two individual registers, and the two
installed entry literals). Five of the six change one field each; the
`wrong-site` build changes both the return address and `x8`, and the contract
names which comparisons rest on the positive run instead. Six further builds
serve that first `svc` as a bounded `write` from a fourteen-word service vector
in the gate page, copy its bytes into a private sink and return to EL0 once, so
the fixture's second `svc` is the stop; four of them refuse an unknown vector
number, a pointer outside the EL0 leaves, an oversized count or a zero count.
See the [fixture probe contract](docs/m3-fixture-probe.md) and the
[syscall service contract](docs/m3-syscall-service.md). The pages are probe
statics fed from an offline generator, not an admission or materialisation
path, and there is no Linux ABI and no proof.

Run `bash crates/frame-pool/check.sh` for the M2b scratch provider slice: a
host-tested two-frame lifecycle core (initial scrub, reserve/publish/report, the
withdrawal sequence, receipt acknowledgement, the private scrub and the single
reallocation) and a separate opt-in image that performs the real page-table
stores for those decisions and runs the A/B discriminator on one managed VA -
B's seed, A's fill, A's revocation and withdrawal, a fresh read-only mapping of
B that must load B's marker, then B unmapped with its lease live, A scrubbed
over all 4096 bytes and reallocated with a fresh identity. It also boots a
terminal-slot panic image and fourteen builds of a vector-gate image that
executes ten slots: four current-EL IRQ/FIQ ones against one armed GICv3
group, and the six lower-EL ones - three AArch64 and three AArch32 - entered by
an `eret` whose `SPSR_EL1` and `ELR_EL1` the row writes itself. See the
[frame-pool contract](docs/m2b-frame-pool.md). The
[window proof](verification/frame-window/README.md) covers admission,
withdrawal and exact receipt matching in software. The image and the
hardware effects still require a refinement proof.

## Design and evidence

- [Architecture and component dependencies](docs/architecture.md)
- [Foundational contracts](docs/contracts.md)
- [Decision records](docs/adr/0001-core-authority-boundaries.md)
- [Verification workflow and trust inventory](docs/verification.md)
- [Linux behavioral reference and compatibility tracking](docs/linux-compatibility.md)

We defer proofs, not provability. The trust inventory distinguishes what Verus
proves from what is tested or only specified. Neither a standalone proof nor a
QEMU smoke test establishes end-to-end kernel verification.

Licensed under [MIT](LICENSE). Use public specifications, public reference
implementations, and appropriately licensed dependencies.
