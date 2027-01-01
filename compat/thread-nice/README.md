# glibc pthread CPU niceness

Ubuntu Base case `01 nice-threads` checks Linux per-TID `getpriority` and
`setpriority`. A directed change leaves the sibling and leader at their
original values. After the leader raises its own nice value, both
`PRIO_PGRP` selectors report the best priority from the unchanged
sibling. Pthreads created by the leader and by the reniced worker
inherit their creator's current nice value.

The two workers rendezvous before updating separate accumulators.
Each makes 4,194,304 integer updates and remains runnable until both
finish. The case compares their final values and uses no timing,
throughput, or overlap threshold. A 20-second watchdog bounds the
case. The fixture runs each invocation in a fresh process. The probe
uses its own process group and assumes initial niceness at most 12
so the three tested nice values fit in the range.

The [eight baseline boots](../results/thread-nice-20270101/nice.json)
used Linux 6.12.121 and Keruba at `e849168`, at one and four CPUs on
AArch64 TCG and x86-64 KVM. The archive includes the ordered markers,
exit status, shutdown checks and identities of the guest binaries.

## Repeat the comparison

Run from the repository root with the pinned
[Ubuntu Base fixtures](../threads/fixtures.md). Set `arch` to `aarch64`
or `x86_64`, `deb` to `arm64` or `amd64`, and `KERNEL` to the matching
Keruba Server image. Use a new output directory for each architecture.

```sh
out=target/integration/threads/nice-$arch
python3 -B compat/threads/build.py "$deb" --probe nice --out "$out"
python3 -B compat/threads/base.py create "$arch" "$out/base" --binary "$out/pthread-$deb"
for n in 1 4; do
    python3 -B compat/threads/base.py run "$arch" linux "$out/base/root.img" \
        "$out/linux-$n" --cpus "$n" --cases 01
    python3 -B compat/threads/base.py run "$arch" keruba "$out/base/root.img" \
        "$out/keruba-$n" --kernel "$KERNEL" --cpus "$n" --cases 01
    python3 -B compat/thread-nice/check.py "$out/linux-$n/serial.bin" "$out/keruba-$n/serial.bin"
done
```

Replay the archive and the marker tests offline.

```sh
python3 -B compat/threads/record.py review --suite nice
python3 -B -m unittest discover -s compat/thread-nice
```
