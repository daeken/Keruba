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
- `3ac3f2e` recorded a 31-check run. A clean clone passed all 28
  standard checks including SSH. The serial kernel and direct initrd
  reproduced exactly. The network build varied with the checkout path.
- `358c294` [checks user copies](../verification/space/README.md#user-copies).
  It selects all covered records using the verified iterator.
  Verus checked 69 obligations in the space suite, rejected eight
  mutations and passed the range suite. All 17 memory tests passed.

## Integration evidence

`~/keruba-oracle/check-20261230-11` passed all 28 checks with
`--network`. The [observations](../compat/results/arm64-2026-12-30.json)
record the exact kernel inputs, binaries, toolchain and manifests.
The corpus archive `bf9c49191d2fae52…` ran twice per kernel. Twenty batch
results and raw serial matched. Linux accepted `getcpu`. Keruba preserved
the output sentinel and returned ENOSYS. The probe exited 77. The direct
login archive `4b1ece747ec36631…` and the system-cpio shebang script each
passed four independent boots. Both profiles passed 25 guest probes.
The SSH comparison passed four boots with key rejection, command status 37,
139,264-byte echo, PTY status 23 and poweroff. Overlapping logins passed on
both kernels. All 12 earlier
boot and verification commands passed, including pinned Verus, 25 direct
parent tests, 37 legacy reference tests, x86-64 smoke and static activation.

The [raw comparison](../compat/m4/README.md) remains strict. Linux
reordered the Ctrl-C echo after the 100 ms pause in `-08`. A pasted
input suffix looked like the metadata end marker in `-09`. The commands
now assemble the markers at runtime. The check also verifies the exact
status and shutdown sequence. In `-10` both kernels passed the corpus
and SSH, including 25 logins on Keruba. Of 500 immediate interrupts
Keruba passed all. Linux repeated six markers and missed one echo.
Runs `-03` and `-05` each saw two Linux duplicates. These failed runs
are retained. Both guests passed 500 trials in `-07`. Queuing PL011
transmission fixed the earlier Keruba reproducer in the observed runs.

## Boundaries and next work

This is a one-CPU QEMU profile for trusted root programs. The network
variant relies on coherent DMA and restricted host forwarding. No claim
covers arbitrary Linux programs, untrusted devices or hardware isolation.
The memory owner can now relate the MMU adapter to the stable view in
`PO-M4-COPY-VIEW`. In an interactive SSH session, the worker's proc
name was its descriptor number. Next the ABI owner can check fd exec
and task names against the pinned Linux image.
