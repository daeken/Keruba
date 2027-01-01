# Known ABI differences

The ledger covers the default `image` kernel with a freestanding initramfs on
one vCPU. It tests the same guest on pinned Linux 6.12.121 and Keruba on each
native ABI. Run it independently of the release gates and Linux matrix.

All three original differences now have paired matches. The [first
record](../results/known-differences-20261231/) at `1ff99ef` stays
unchanged. Each later stage used the same probe and Linux kernels,
with two boots per system on each architecture.

| ID | Probe | First Keruba outcome | First paired match |
| --- | --- | --- | --- |
| `KD-001` | Two `prlimit64(RLIMIT_DATA)` calls return the same ordered pair. | `EOPNOTSUPP` | [`0740458`](../results/known-differences-20270101/limits/) |
| `KD-002` | Halve the soft stack limit, read it back, restore and recheck the original pair. | `EPERM` | [`0740458`](../results/known-differences-20270101/limits/) |
| `KD-003` | Check a child's write to a shared anonymous page after fork and unmap it. | `EOPNOTSUPP` | [`d6b2b82`](../results/known-differences-20270101/shared/) |

The retained transition reports say `review-needed`. Their original
checker classified improvements as `unexpected-pass`. The replay tests
check those verdicts, the input hashes and the serial bytes before
applying the new expectations. All three case IDs stay in the probe.
A repeat of a previous error now counts as a regression.

The matches cover just these operations. [Finite data quotas and
unbounded initial stacks](../thread-limits/README.md) are unsupported.
Small kernels share up to 2 MiB of anonymous pages. Shared file
mappings still require the large-root profile. The [blocking I/O
suite](../blocking/README.md) checks fork visibility at one and four
CPUs in the small and Server profiles.

## Run

Use a Git checkout with the pinned Rust toolchain and target already
installed, Python 3.11 or newer, Clang, a local linker and QEMU. The runner
builds the current checkout with the standard offline kernel builder. It
expects the [pinned local Linux images](../blocking/README.md) and accepts
`--linux` to locate a copy. Use a new output directory each time.

```sh
python3 -B compat/known-differences/check.py --arch aarch64 \
  --out target/integration/known-differences-arm
python3 -B compat/known-differences/check.py --arch x86_64 --accel tcg \
  --out target/integration/known-differences-x86
```

- Exit `0` means every boot met the current expectations. Use
  `--boots 1` for one comparison per architecture.
- Exit `1` asks for review. A `regression` is a failure on a retired
  case. For an open difference, `unexpected-pass` means every Keruba boot
  matched Linux. A `changed-failure` means an unrecognized error or
  disagreement across boots.
- Exit `2` means a reference or observation error. A broken capture, failed
  powerdown or changed input prevents acceptance.

`manifest.json` records `last_accepted_at` separately from
`tested_on_this_build`. The latter includes the source revision, a content
digest of the kernel build inputs, image and fixture digests, feature list
and comparator identities. The run also records the QEMU version, exact
commands, CPU count, machine, accelerator, and hashes of the original serial
and stderr files. The accepted archive retains each of those logs and each
guest's build record. In the published manifests, `$SOURCE`, `$RUN` and
`$ORACLE` stand for the checkout, output and reference directories.
Each includes the original manifest digest. The recorded guest serial
and QEMU stderr streams are byte-for-byte copies.

To check classification and replay the archived logs, run

```sh
python3 -B -m unittest discover -s compat/known-differences -p 'test_*.py'
```
