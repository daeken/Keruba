# Linux Test Project 20260930

[All 82 commands across runs](history.csv) · [Comparison data](history.json) ·
[First published snapshot](https://github.com/daeken/Keruba/tree/e8ee438d62a60d3fbdcb4cc6077aa02e458413a2/compat/results/ltp-20260930)

## First run on 31 December 2026 UTC

[Per-command results](first/cases.csv) · [Inputs and counts](first/manifest.json) ·
[Build and run instructions](../../ltp/README.md)

We saved every attempt from the first run of the 82-command profile
on Keruba [`2ada175`](https://github.com/daeken/Keruba/commit/2ada1755109b3518b32b5379e89ae51ae07c7b64),
before making any changes in response to LTP. Each cell counts commands.
The comparison uses Linux 6.12.121 on the same architecture.

| Guest | Passed | Failed assertions | Broken during setup | Configuration skips |
| --- | ---: | ---: | ---: | ---: |
| AArch64 Linux | 81 | 0 | 0 | 1 |
| AArch64 Keruba | 6 | 0 | 75 | 1 |
| x86-64 Linux | 82 | 0 | 0 | 0 |
| x86-64 Keruba | 7 | 0 | 75 | 0 |

All 75 broken commands on each architecture stopped in the LTP library
at `tst_memutils.c:94`. It tried to open `/proc/meminfo` and received
`ENOENT`. These tests tell us about missing procfs support. They give
no verdict on the syscall each test was supposed to exercise.

`fdatasync01`, `fstatat01`, `mkdirat01`, `renameat201`, `symlinkat01`
and `sched_yield01` passed on both kernels on both architectures.
`futimesat01` passed on x86-64. On AArch64, the upstream test reported
`TCONF` because it had no `__NR_futimesat` number. Both Arm kernels
returned the same skip. We exclude it from the Arm comparison.

## After adding /proc/meminfo

[Per-command results](meminfo/cases.csv) · [Inputs and counts](meminfo/manifest.json)

At [`708e4f1`](https://github.com/daeken/Keruba/commit/708e4f1947e5e99dbd4d31d0d12910ca741fa198),
we changed the kernel to report the private user frame pool through
`/proc/meminfo` and `sysinfo()`. We ran the identical guest images and
reused the original Linux consoles. On each architecture, 68 of the
75 previously blocked commands passed and all earlier passes held.

| Keruba | Passed | Failed assertions | Broken | Partial | Skipped |
| --- | ---: | ---: | ---: | ---: | ---: |
| AArch64 | 74 | 4 | 2 | 1 | 1 |
| x86-64 | 75 | 4 | 2 | 1 | 0 |

The same seven commands exposed four remaining issues on each architecture.

- `preadv01`, `preadv201`, `pwritev01` and `pwritev201` reported
  failed assertions when positioned vector I/O returned `ENOSYS`.
- `pipe2_01` stopped when `O_DIRECT` packet mode returned `EINVAL`.
- `getppid02` needed a shared anonymous mapping across a fork. Setup
  stopped with `EOPNOTSUPP`.
- `clock_getres01` passed 20 checks and skipped 24. It exited zero, but
  lacked the process and thread CPU clocks, both coarse clocks and the
  two alarm clocks. We count this command as partial.

## After the syscall changes

[Per-command results](after/cases.csv) · [Inputs and counts](after/manifest.json)

At [`df7defa`](https://github.com/daeken/Keruba/commit/df7defaecfc162055a308685ca2cdd4a4a2b19a8)
Keruba passed every command that Linux passed in this profile.

| Architecture | Linux | Keruba | Matching individual `TPASS` lines per kernel |
| --- | --- | --- | ---: |
| AArch64 | 81 passed, 1 skipped | 81 passed, 1 skipped | 290 |
| x86-64 | 82 passed | 82 passed | 295 |

The command outcomes, exit codes and summary counters match. The last
column counts individual pass messages, including the seven older
programs without five-counter summaries. It counts the same tests at
a finer level. It does not add commands to the profile.

We left the tests, input disks and Linux references unchanged. Four
kernel changes account for the seven cases still open after the
memory report.

- [Positioned vector I/O](https://github.com/daeken/Keruba/commit/ce98d23)
  now handles scatter/gather, partial reads at EOF and the v2 offset
  of −1 that uses the current file position.
- [Packet-mode pipes](https://github.com/daeken/Keruba/commit/17503ec)
  preserve message boundaries and discard the unread tail of a packet
  after a short read. The LTP command checks flags. Separate Rust
  tests cover data transfer and mode changes.
- [Clock queries](https://github.com/daeken/Keruba/commit/785c447)
  cover the caller's CPU time, coarse time and alarm time bases.
  The clock resolution test passed all 44 checks on each architecture.
- [Shared anonymous memory](https://github.com/daeken/Keruba/commit/df7defa)
  lets a child write a PID into a page that its parent can read after
  the child exits. These mappings are available in both large-root
  profiles. They use a separate pool from private process memory.

## Independent repeat

[Per-command results](repeat/cases.csv) · [Inputs and counts](repeat/manifest.json)

We rebuilt the guest fixtures on both architectures. All test programs
and both input disks were byte-identical to their originals. With one
VM running at a time per capture, we booted new guests for every
Linux and Keruba command. The repeat matched the preceding run on
all 82 commands per architecture, including the Arm configuration skip.
Each individual pass and skip came from the same source line or legacy
subtest number, in the same order.

The four measurements cover 984 VM boots. The first and last
each have 328 fresh attempts. The two intermediate measurements each
add 164 new Keruba attempts and reuse the first Linux observations.
The [history checker](../../ltp/history.py) compares each command
individually. It verifies the original manifest digest and requires
a later start time for every repeat attempt on the same kernel image.

```sh
python3 -B compat/ltp/history.py
```

## Rebuilding the first kernels

[New attempts](rebuilt/cases.csv) · [Rebuilt inputs](rebuilt/manifest.json) ·
[Reproduction instructions](../../ltp/README.md#reproduce-the-pre-fix-run)

We exported each recorded Keruba revision with `git archive`, then
built both architectures with `--network --server-root`. All six
binaries matched their recorded SHA-256 digests.

| Revision | AArch64 Image | x86-64 PVH ELF |
| --- | --- | --- |
| [First](first/manifest.json) | `62104113bbb2…` | `cda9dd806d9a…` |
| [Memory reporting](meminfo/manifest.json) | `65a8d392a6d4…` | `bd27a5d92226…` |
| [Syscall changes](after/manifest.json) | `0f324dac20f0…` | `0fa474d159e3…` |

After the fixes, we booted the two rebuilt **original** kernels with
the independently rebuilt disks. The [new table](rebuilt/cases.csv)
is byte-for-byte identical to [the first one](first/cases.csv),
including the 75 setup errors on each architecture. The first capture
is still the one published in [`e8ee438`](https://github.com/daeken/Keruba/commit/e8ee438d62a60d3fbdcb4cc6077aa02e458413a2).

This check adds 164 Keruba boots and uses the Linux captures from the
independent repeat. The four measurements and this reproduction
together preserve 1,148 distinct boots. To compare the original and
rebuilt kernels offline, run the following from the repository root.

```sh
python3 -B compat/ltp/history.py --baseline compat/results/ltp-20260930/rebuilt
```

## Threaded kernel regression

[Per-command results](threads/cases.csv) · [Inputs and counts](threads/manifest.json)

The Server kernels from
[`09fd064`](https://github.com/daeken/Keruba/commit/09fd0646430d6cd5c80319e08faba055bdd44765)
ran the original profile again after the process and thread split.
All 328 consoles are fresh, including both Linux 6.12.121 controls.
Each command had its own one-CPU VM. Both kernels passed 81 commands
on AArch64 and skipped `futimesat01`. Both passed all 82 on x86-64.
The [thread suites](../../threads/README.md) exercise the additional
behavior separately. The original comparison table is unchanged.

```sh
run=compat/results/ltp-20260930/threads
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Thread membership regression

[Per-command results](membership/cases.csv) · [Inputs and counts](membership/manifest.json)

The Server kernels from
[`43a679c`](https://github.com/daeken/Keruba/commit/43a679c9db6ae870fc474aa3a1721d82cb7ab752)
track which slots belong to each process through thread exit, exec and
slot reuse. The original 82-command profile ran in 328 new VMs with the
same controls, settings and guest files as the first run. All 81
comparable Arm commands and all 82 x86-64 commands still matched the
original Linux results. Both Arm kernels skipped `futimesat01`.

```sh
run=compat/results/ltp-20260930/membership
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Heap mapping regression

[Per-command results](heap/cases.csv) · [Inputs and counts](heap/manifest.json)

At [`cba3a93`](https://github.com/daeken/Keruba/commit/cba3a93f975fdd7baa93929e38b53fe5f0c29d40)
a program can replace pages inside its allocated heap with a private
anonymous mapping. This lets musl install a thread stack guard.
We repeated the original one-CPU profile in 328 new VMs, including
both Linux controls. The two kernels passed the same 81 commands
on Arm and all 82 on x86-64. Both skipped `futimesat01` on Arm.
[Resource measurements](../README.md#thread-resource-use) cover
the musl workload separately.

```sh
run=compat/results/ltp-20260930/heap
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Paired Server revision

[Per-command results](paired/cases.csv) · [Inputs and counts](paired/manifest.json)

At [`4860947`](https://github.com/daeken/Keruba/commit/4860947babcf47c978ee11b8b6990b7c6932802d)
we repeated all 82 commands on Linux and Keruba for both architectures
in 328 fresh VMs. Both kernels passed 81 and skipped `futimesat01`
on Arm. Both passed all 82 on x86-64. The entire table matches the
[earlier repeat](repeat/cases.csv) byte for byte.

The Keruba kernel hashes match the ordinary Server controls in the
[Python compression tests](../thread-compression-20270101/README.md#full-comparisons).
The LTP profile uses **one CPU**. It checks for changes in syscall
behavior. The compression tests measure actual overlap on four CPUs.

```sh
run=compat/results/ltp-20260930/paired
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Typed futex regression

[Per-command results](typed/cases.csv) · [Inputs and counts](typed/manifest.json)

At [`bee1222`](https://github.com/daeken/Keruba/commit/bee1222bdc0f81fa169a4288b6f8584f135b2d58)
we ran a fresh set of 328 boots, one per command, kernel and architecture.
Linux and Keruba both passed 81 commands on Arm and skipped `futimesat01`.
Both passed 82 on x86-64. The table matches the
[paired Server run](paired/cases.csv) byte for byte.

This one-CPU run checks that the existing 82 commands still work after the
futex changes. The [six dedicated cases](../../thread-futex2/README.md)
exercise the new calls and signal handling separately.

```sh
run=compat/results/ltp-20260930/typed
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Interrupted calls regression

[Per-command results](interrupt/cases.csv) · [Inputs and counts](interrupt/manifest.json)

At [`b216ca6`](https://github.com/daeken/Keruba/commit/b216ca653d723b669ceb95b967569652843e1aa5)
we repeated the one-CPU profile in 328 new boots after the change to
[register restoration](../../../verification/futex-wake/README.md#restoring-registers-on-interruption).
Linux and Keruba passed 81 commands on Arm and skipped `futimesat01`.
Both passed all 82 on x86-64. The table matches the previous
[typed futex run](typed/cases.csv) byte for byte. The original
[first run](first/cases.csv) remains unchanged.

The Keruba kernel hashes match the [Arm](../thread-gate-b216ca6/aarch64.json)
and [x86-64](../thread-gate-b216ca6/x86_64.json) thread comparisons.
These 82 commands check for regressions. The
[signal tests](../../thread-interrupt/README.md#timed-waits-with-an-ordinary-signal-handler)
exercise the three interrupted waits separately.

```sh
run=compat/results/ltp-20260930/interrupt
python3 -B compat/ltp/record.py "$run" --review
python3 -B compat/ltp/history.py --check "$run"
```

## Replay the original boots

From the repository root, use Python 3.11 or later. The first command
rechecks all 328 attempts offline. The second prints the original Arm
Keruba console for one command.

```sh
first=compat/results/ltp-20260930/first
python3 -B compat/ltp/record.py "$first" --review
python3 -B compat/ltp/record.py "$first" --show aarch64 keruba close02
```

The four `.json.xz` files in [first/](first/) contain each launch,
start time, duration, disk hashes, guest output, QEMU diagnostics and
exit status. Only the three host paths in the launch command are
replaced with portable names. The manifest includes the test IDs,
prerequisites, arguments, upstream revision, fixture hashes, machine
settings and kernel digests. Use the [runner](../../ltp/run.py) and
fixture recipe at the revision that saved the record when replaying
historical results.

Both architectures reproduced the test binaries and input disk byte
for byte in a second build. Each command ran once per kernel and
architecture in a separate one-CPU, 512 MiB Ubuntu Base 26.04.1 VM. AArch64 used QEMU 11.1.4 TCG
and x86-64 used QEMU 9.2.1 KVM. The timeout was 120 seconds per boot.
This is a starting measurement for a selected set of ordinary syscall
tests. It cannot estimate coverage of LTP as a whole. Keep `first/`
unchanged and place later measurements in separate directories.
