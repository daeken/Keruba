# Parallel Python compression on Ubuntu Server

Can two threads in one CPython process actually run together on Keruba?
The [guest program](guest.py) uses the installed interpreter and its zlib
extension. Two workers each compress 1.5 MiB of reproducible data in a
single call. They check their native thread IDs, affinity and thread-local
state and rendezvous at a barrier. After joining both workers, the parent
decompresses both results and checks every byte against the original.

Each comparison uses three fresh copies of the same Ubuntu Server root.
Linux and a standard Keruba build check the workload and service shutdown.
The third boot uses a Keruba build with paired-entry measurements. All
three must agree on both compressed sizes. The [checker](check.py) also
checks the cloud boot markers, new warnings, clean shutdown and each
filesystem. On SMP, Keruba must park every worker and return all contexts.

With one CPU both threads use CPU 0 and the measured build must report
zero paired entries. With four CPUs the workers use CPUs 0 and 3. The
checker requires one sample for this process and these two TIDs on those
CPUs. The two kernel user-mode intervals and the two monotonic intervals
around the compression calls must have a positive intersection. The
[standalone pthread test](../thread-phase/README.md) uses the same
[interval calculation](../thread-pair/trace.py).

This measures the guest's scheduling of two threads during the calls.
It does not measure speedup. The guest clock also advances when a thread
is waiting. The kernel saves only the largest overlap for each pair, so
a sample outside the compression windows can make the check inconclusive.
The checker treats missing evidence as a failure.

[Replay the initial comparisons](../results/thread-compression-20270101/README.md)
to see why both four-CPU runs failed even though Python returned the
right bytes. The same archive includes the first two successful pilots.

## Run the comparison

Start from a completed [Ubuntu Server cloud comparison](../ubuntu/cloud.md)
on the same architecture. Use a clean checkout for the two builds. For
x86-64 add `--x86_64` to both build commands and use the matching KVM run.
Keep the kernel images and the [build record](../threads/README.md#recording-build-provenance)
with the output. Allow room for three writable disk copies per CPU count.

```sh
mkdir -p target/compression
record=target/compression/standard.json
standard=$(bash scripts/linux_build.sh --network --server-root --provenance "$record")
measured=$(bash scripts/linux_build.sh --network --server-root --paired)
for n in 1 4; do
    python3 -B compat/thread-compression/check.py "target/compression/run-$n" \
        --cloud-run "$CLOUD" --kernel "$standard" --kernel-provenance "$record" \
        --measured "$measured" --cpus "$n" --mask-fwupd-timer
done
```

Set `CLOUD` to the completed cloud run directory. The offline fixtures here
use `--mask-fwupd-timer` for all three boots. It stops the firmware refresh
timer from starting during the comparison. Repeat with `--review` and the
same inputs to check the saved consoles and disks without booting again.
Run the transcript tests with
`python3 -B -m unittest discover -s compat/thread-compression`.
