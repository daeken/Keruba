# Concurrent pthreads on one root

This separate Ubuntu Base comparison exercises the experimental
[paired scheduler](../../docs/smp.md#paired-user-entry). The same glibc
program runs under Linux and both Keruba schedulers. The program checks
the computation without assuming that its two threads run in parallel.
Only a paired kernel supplies the timing records.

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
