# Check read-write ext4

Use the [pinned inputs](README.md) and a new output directory.
The default run builds Keruba from this checkout, tests the host code,
then boots Keruba and Linux with journaled disks.

```sh
python3 -B scripts/linux_disk_check.py --selftest
python3 -B scripts/linux_disk_check.py --cpus 4 --out /tmp/keruba-journal
python3 -B scripts/linux_disk_check.py --all --cpus 1 --out target/integration/disks
```

- `--profile` selects `classic`, `modern` or `journal`. Use `--all` for
  all three. Classic guest fixtures have 256 inodes. The others have 4,096.
- `--cpus` accepts one through four. `--timeout` changes the per-boot
  timeout. Each guest suite has its own default.
- `--kernel PATH` uses an existing disk-enabled Image. The manifest
  records its digest and identifies it as a supplied build.
- Use `--out` outside the checkout or below `target/integration`.
  Keep room for multiple raw images up to 64 MiB each and temporary build outputs.
- `--selftest` checks planning and result handling without running guests.

The runner first runs the disk-enabled library and image unit tests on
the host with the default thread stack. The reviewer checks their totals
against the individual test results. It matches every ignored Rust test
to a named pass in the [host](HOST.md), orphan or checkpoint logs and
reports each execution count. The runner also exercises the fixture
and host tests once. For
each profile it runs [direct root](ROOT.md), [interoperability](INTEROP.md),
[mount lifecycle](MOUNT.md), [remounts](REMOUNT.md), [file I/O](FILEIO.md),
[large sparse files](RANGE.md), [space reservation](FALLOCATE.md),
[unnamed files and atomic exchange](PUBLISH.md) and
[full-disk writes](CAPACITY.md). The modern and
journal profiles also exercise [indexed directories](INDEXED.md),
[inline user attributes](XATTR.md) and [multi-group allocation](GROUPS.md).
The journal profile adds [a complete BusyBox installation](APPLETS.md),
[cache pressure](CACHE.md), [orphan
cleanup](ORPHAN.md), [open sparse files across power loss](HELD.md)
and [recovery](RECOVERY.md) on both one and four groups.
A complete run uses 100 Keruba boots and 94 Linux boots. The manifest marks
inapplicable checks as skipped. These tests need no network or login.

The runner checks the pinned local Rust, QEMU, Linux Image and configuration,
BusyBox and cached Debian container. It records tool and reference hashes
including Clang and Rust's LLVM tools. Run with the standard toolchain
environment. Compiler wrappers and build-flag overrides can change the
result and cause the preflight check to stop.

All disk test guests start their real-time clock at 2025-01-01 UTC and
advance with QEMU virtual time. This follows the fixture creation epoch.
The guest clock and the container running the offline checks can otherwise
differ enough to generate a future-mount warning. The checker still
requires a strict clean report. The interactive launchers keep host time.

## Reading the results

`manifest.json` tracks the commit, worktree state, file digests, reference
inputs, build origin, symbolic commands and per-step results. The runner
checks the inputs before and after each step. An input change or a failed
build stops dependent work. An independent test failure is recorded and
other checks continue. Only an overall `pass` means all selected checks
succeeded.

Review `logs/` and the named run directories for commands, serial output,
resulting disks, hashes and offline checker reports. Keep those artifacts
local because the detailed logs can include paths on the build machine.

## Review a complete run

Run the [reviewer](../review-disk-check.py) from a checkout with the
same kernel and harness sources. Keep the original QEMU executable and
the evidence tree available. The reviewer accepts a clean source build
with all three profiles. It checks the plan and all step digests, including
the complete named output trees, rebuilds guest command lines, checks
serial markers, shutdown and offline checker reports, and compares
read-only hashes, space counts and index transitions. It reads the saved
superblocks independently to check each format, volume size, group width,
inode count and journal recovery flag. The compact result includes byte
counts for short writes and space reuse, changes to group counts, and
the digests of six distinct interrupted images per recovery run. The
reviewer checks the live and reclaimed inode identities after
[interrupted publication](RECOVERY.md).

```sh
python3 -B compat/test_review_disk_check.py
python3 -B compat/review-disk-check.py "$run" > "$run/observations.json"
```

The compact JSON contains counts and hashes. It omits host paths and raw
disk contents. A forced interruption is counted separately from a clean offline check. The original dirty image must require recovery.
