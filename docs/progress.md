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

## Integration evidence

`check-20261230-06` passed 27 checks with `--network`. See the [finite comparison](../compat/results/arm64-2026-12-30.json).
One CPIO, digest prefix `bf9c49191d2fae52`, ran twice per kernel. Twenty
batch results and the raw serial session matched. Linux accepted `getcpu`.
Keruba preserved the output sentinel and returned ENOSYS. The probe exited
77. A separate system-cpio shell script also passed four boots. Both device
profiles passed 24 Keruba probes, including malformed input and file I/O.
The SSH comparison passed four boots with rejection, command status 37,
139,264-byte echo, PTY status 23 and poweroff. A separate pair exercised
overlapping logins. All 12 earlier boot and verification commands passed,
including the 25 direct-parent tests and x86-64 smoke.

The earlier `-02` and `-04` runs passed 25 successive SSH sessions and 500
immediate Ctrl-C trials per kernel. Strict Linux runs `-03` and `-05`
each saw two duplicate READY markers in 500 trials. Those failures are
retained. Keruba previously also duplicated output. Queuing the PL011
transmit path fixed the reproducer in the observed runs. The frozen
interactive check uses an explicit 100 ms pause. Independent regressions
cover the former 1,287-byte input loss and sparse-file accounting errors.

## Next work

A scratch boot with the unmodified BusyBox init applet works on both
kernels. Linux exposes its rewritten argv through proc. Keruba currently
retains the exec-time value. The director will fix that discrepancy and
switch the direct shell to BusyBox PID 1. The test owner will compare the
four new boots. The network owner will check cleanup after host hangup.
Rerun both profiles and refresh the evidence after those changes.
