# Concurrent pthreads on one root

This separate Ubuntu Base comparison exercises the
[paired scheduler](../../docs/smp.md#paired-user-entry). The same glibc
program runs under Linux and both Keruba schedulers. The program checks
the computation without assuming that its two threads run in parallel.
Only a kernel built with `--paired` supplies timing records. Server
builds also schedule pairs without printing timings.

| Case | Checks |
| --- | --- |
| 01 | Pin the workers to the first two available CPUs, or both to CPU 0 on a single CPU. Run 16,777,216 integer updates per worker and check the two independently calculated results. |
| 02 | Repeat the arithmetic with the inherited affinity mask. |
| 03 | On separate anonymous mappings in the same VM, rendezvous, change the first page to read-only and back, verify both pages and unmap. Repeat sixteen times per worker. |

All cases check the masks and running CPUs, initial and final TLS,
shared counters and peer results. A 30-second guest alarm bounds each
case. The workers emit both TIDs before the computation starts. The
checker joins these TIDs to the kernel's entry-to-trap intervals. It
recomputes overlap, checks the two withdrawal times independently
and reconciles all samples with the shutdown counters. A one-CPU run
must have no paired entries. With more CPUs the two arithmetic cases
each require positive overlap for the actual worker TIDs. The shorter
mapping case can pass even if its entries never overlap.

The trace retains the maximum per unordered TID pair, including setup
and teardown. The checker reports the recorded CPU assignment of the
pinned arithmetic pair separately. Guest interval overlap neither
measures a speedup nor identifies a particular instruction.

The [image filter](../thread-phase/README.md) adds timestamps around
each worker's calculation to check for overlap during the work itself.

## First observations

At `dd8b091` both architectures ran the two worker TIDs together.
[The first archive](../results/thread-pair-20270101/report.json)
contains 24 boots across Linux 6.12.121, the earlier serial Keruba at `e849168`
and the paired image. Every boot passed all three cases. Linux and
Keruba used the same root image per architecture. The table shows peak
guest overlap in nanoseconds for each **specific pair of workers**.
It excludes samples with the initial thread of the test process.

| Architecture | CPUs | Pinned | Inherited | Mapping changes |
| --- | ---: | ---: | ---: | ---: |
| AArch64 TCG | 1 | No pairs | No pairs | No pairs |
| AArch64 TCG | 2 | 2,030,720 | 2,020,704 | 787,040 |
| AArch64 TCG | 3 | 2,037,584 | 2,022,256 | 784,032 |
| AArch64 TCG | 4 | 2,024,880 | 2,040,448 | 800,320 |
| x86-64 KVM | 1 | No pairs | No pairs | No pairs |
| x86-64 KVM | 2 | 2,002,990 | 2,002,789 | 69,265 |
| x86-64 KVM | 3 | 2,001,561 | 2,001,611 | 66,712 |
| x86-64 KVM | 4 | 2,002,985 | 2,002,346 | 76,843 |

Each pinned arithmetic maximum matched CPU 0 and CPU 1. No trace
entries were omitted. Each CPU returned its translations before the
reservation was released according to the software timestamps. These
observations do not independently verify hardware invalidation.

Run `python3 -B compat/thread-pair/archive.py` to replay the saved serial
data, launch arguments, hashes, shutdown and correlation checks. The
Linux banner's build account is redacted. The report records both
serial hashes. Disk and executable digests identify the original inputs.

## Reproduce

Use the [offline glibc toolchains and Ubuntu Base inputs](../threads/README.md).
Prepare a new output directory on the build host.

```sh
out=target/integration/threads/pair-run
python3 -B compat/threads/build.py all --probe pair --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

On the QEMU host set `arch` and `deb` to `aarch64` and `arm64`, or
`x86_64` and `amd64`. Set `KERNEL` to the corresponding image from
`scripts/linux_build.sh --network --server-root --paired` (add
`--x86_64` for x86). Set `LINUX` to the pinned Linux reference image.
Choose the same accelerator and QEMU for each comparison.

```sh
for cpus in 1 2 3 4
do
    root="$out/fixtures/$deb/root.img"
    linux="$out/linux-$deb-$cpus"
    keruba="$out/keruba-$deb-$cpus"
    python3 -B compat/threads/base.py run "$arch" linux "$root" "$linux" \
        --kernel "$LINUX" --cpus "$cpus" --cases 01 02 03
    python3 -B compat/threads/base.py run "$arch" keruba "$root" "$keruba" \
        --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03
    python3 -B compat/thread-pair/check.py "$linux" "$keruba" --require-pairs
done
```

For functional comparisons with a standard image omit `--require-pairs`.
Run the checker tests with `python3 -B -m unittest discover -s compat/thread-pair`.
