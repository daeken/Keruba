# CPU time in a threaded process

The [native probe](pthread.c) uses Ubuntu Base glibc. On AArch64 TCG and
x86-64 KVM, with one and four CPUs each, Linux 6.12.121 passed all five
cases. Keruba at `665d0d2` passed case 02 on all four configurations.
Cases 01, 03, 04 and 05 needed clock IDs that name a process or thread.
At `f0e96a6`, all five passed on every configuration.

The [first four Keruba boots](../results/thread-cpu-20261231/initial.json)
and [eight Linux and Keruba comparisons](../results/thread-cpu-20261231/cpu.json)
use the same fixture for each architecture. Replay them from the repository root.

```sh
python3 -B -m unittest compat.threads.test_record.CpuClockRecordTests
```

| Case | What the guest checks |
| --- | --- |
| 01 `clock-self` | glibc can look up a process or pthread clock. Its readings agree with the order of samples from the built-in clocks. A missing process returns `ESRCH` through glibc. |
| 02 `clock-preemption` | A worker spins without system calls. Its sibling wakes from three timed sleeps and sees progress each time. Thread usage is positive and process time includes the worker after join. |
| 03 `clock-sibling` | Each thread can sample its sibling. A nonleader's own TID can select the process for a sample, but cannot select it for a resolution query. A saved thread clock becomes invalid after join. |
| 04 `clock-child` | A parent sees a child's process clock through exit and `waitid(WNOWAIT)`. It cannot query a thread in the child. After `waitpid`, the process clock is invalid. |
| 05 `clock-modes` | Both scopes support user, profiling and scheduler time. The resolutions match the two reference kernels. The fourth selector is rejected. |

Each case runs in its own process with a 20-second guest alarm. The
fourth case uses a pipe to keep the child alive. A failed parent may
also leave a child reporting EOF on that pipe. Each case counts once.
No test compares elapsed durations between VMs.

## Run the comparison

Use the cached toolchains and Ubuntu Base inputs described in the
[fixture recipe](../threads/fixtures.md). Select a new output path.

```sh
out=target/thread-cpu
python3 -B compat/threads/build.py all --probe cpu --out "$out"
python3 -B compat/threads/base.py create aarch64 "$out/arm64" --binary "$out/pthread-arm64"
python3 -B compat/threads/base.py create x86_64 "$out/amd64" --binary "$out/pthread-amd64"
```

Use the [paired boot commands](../threads/README.md#run-the-ubuntu-base-comparison)
for both systems with `--cases 01 02 03 04 05`. Run each at one and
four CPUs with the matching disk. The raw kernel interface returns
`EINVAL` for a missing clock. glibc maps that error to `ESRCH` for
`clock_getcpuclockid`.

These are CPU time queries. They do not create CPU timers. The kernel
uses completed accounting intervals. Its nominal clock resolution is
independent of the precision of those measurements.
