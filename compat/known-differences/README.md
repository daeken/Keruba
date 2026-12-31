# Known ABI differences

The ledger covers the default `image` kernel with a freestanding initramfs on
one vCPU. It tests the same guest on pinned Linux 6.12.121 and Keruba on each
native ABI. Run it independently of the release gates and Linux matrix.

| ID | Observation | Linux | Expected Keruba | Owner | Retirement condition |
| --- | --- | --- | --- | --- | --- |
| `KD-001` | Query `RLIMIT_DATA` with `prlimit64`. | `0`, with an ordered soft/hard pair copied out on both calls. | `-95` (`EOPNOTSUPP`) | [Resource limits](../../kernel/linux/src/system/limits.rs) | Both default kernels return a valid pair through `prlimit64`. |
| `KD-002` | Halve the `RLIMIT_STACK` soft limit, read it back, then restore and verify the original pair. | `0`, after both updates and readbacks. | `-1` (`EPERM`) from the first update | [Resource limits](../../kernel/linux/src/system/limits.rs) | Both default kernels pass the update and readback sequence. |
| `KD-003` | Map one writable shared anonymous page, exchange a byte through `fork`, and unmap. | `0`, after a clean child exit and the parent observing the new byte. | `-95` (`EOPNOTSUPP`) from `mmap` | [Shared mappings](../../kernel/linux/src/vm.rs) | Both default kernels pass the fork and visibility checks. |

The [accepted baseline](../results/known-differences-20261231/) used
`1ff99ef` and QEMU 11.1.4 TCG. Each of its eight boots shut down cleanly. The
[blocking I/O suite](../blocking/README.md) also covers the shared mapping on
Server, where Linux and Keruba both support it.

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

- Exit `0` means every Linux boot matched the reference result and every
  Keruba boot reproduced each known difference. Use `--boots 1` for a quick
  local run with one boot per kernel.
- Exit `1` asks for review. `unexpected-pass` means every Keruba boot matched
  Linux on that case. `changed-failure` means a different result or results
  that disagreed across boots. The manifest lists every observed value.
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
