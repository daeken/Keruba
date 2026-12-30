# Keruba development log

30 December 2026 · Started on main at `b5a64d3`. The original handoff and
status review are local to the developer checkout. Generated artifacts,
external sources and raw logs live under `~/keruba-oracle/`.

## Working checkpoints

- `f66edc8` fixes the shared scratch window. All 12 cross-frame regressions
  failed on the baseline. The 43 host tests and the complete frame gate
  passed. Before pinning `976abc677613628b…` I reviewed four LOADs, leaf
  stores, barriers and call order, then reran the mutations, A/B loads,
  scrub, withdrawal fault, terminal slot and fourteen vector scenarios.
  The old activation build remains static only.
- `fa41882` freezes the Linux 6.12.121 oracle, BusyBox 1.37.0 with musl,
  collection protocol and finite corpus. Two offline builds of each of
  BusyBox and Dropbear produced identical executable bytes.
- `91f1bc5` boots a real external initramfs at EL0. The 400-byte M3
  fixture writes 11 bytes including NUL and exits 42. A separate audit
  checks A/B replacement, stale access denial and all-zero reuse under
  fresh identities after the 130 fixture pages retire. The serial launch
  command is `python3 -B scripts/linux_shell.py`.
- `95e4860` adds the opt-in network profile. Run
  `python3 -B scripts/linux_ssh.py` for a local Dropbear shell.
  Supplementary groups, executable descriptors and proc links resolved
  observed login and PTY failures. DMA relies on the trusted QEMU profile.
- `a83d471` integrates the pinned Verus suites. The executable software
  contracts cover the shared window, retirement, frame accounting, space
  authority, boot geometry, page walks and VirtIO cursor. See
  [verification](verification.md) for the exact limits. Physical effects,
  exclusive ownership, composition, Linux services and drivers remain open.
- `85a37c0` replaces the direct serial shell's C bootstrap with BusyBox
  as PID 1. The login test exposed stale argv in proc and missing IXOFF
  bytes at the canonical buffer limit. Both now match Linux in the tests.
- `9a5dba8` checks SSH terminal restoration and guest cleanup on hangup.
- `88b7954` refuses unavailable memory banks. The live exec rollback test
  checks 32 late ENOMEM results, successful replacement and 298 retired
  pages for this build.

## Integration evidence

`~/keruba-oracle/check-20261230-07` passed all 31 checks with
`--network --stress`. The [observations](../compat/results/arm64-2026-12-30.json)
record the exact kernel inputs, binaries, toolchain and manifests.
The corpus archive `bf9c49191d2fae52…` ran twice per kernel. Twenty batch
results and raw serial matched. Linux accepted `getcpu`. Keruba preserved
the output sentinel and returned ENOSYS. The probe exited 77. The direct
login archive `4b1ece747ec36631…` and the system-cpio shebang script each
passed four independent boots. Both profiles passed 25 guest probes.
The SSH comparison passed four boots with key rejection, command status 37,
139,264-byte echo, PTY status 23 and poweroff. Overlapping logins passed on
both kernels, as did 25 consecutive SSH logins on one Keruba boot. All 12 earlier
boot and verification commands passed, including pinned Verus, 25 direct
parent tests, 37 legacy reference tests, x86-64 smoke and static activation.

All 500 immediate Ctrl-C trials passed on each guest. Older Linux control
runs `-03` and `-05` each saw two duplicate markers in 500 trials. Those
failures are retained. Keruba previously duplicated output too. Queuing
PL011 transmission fixed the reproducer in the observed runs. The frozen
interactive test uses a recorded 100 ms pause. Other regressions cover
a 1,287-byte input burst, long canonical lines and sparse-file accounting.

## Boundaries and next work

This is a one-CPU QEMU profile for trusted root programs. The network
variant relies on coherent DMA and restricted host forwarding. No claim
covers arbitrary Linux programs, untrusted devices or hardware isolation.
For further proof work, the memory owner can connect the checked page
iterator to the actual lookup and lease selection. The ABI owner can
extend the oracle for another applet or syscall after defining its inputs
and outcomes. Keep unmeasured behavior unknown in the matrix.
