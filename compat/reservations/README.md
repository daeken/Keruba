# Private anonymous reservations

The freestanding probe compares eight mapping cases on pinned Linux 6.12.121
and Keruba. It runs the same cases on AArch64 and x86-64 with the default
initramfs and the read-only Server root. Only selected pages become
resident, so the cases exercise reservation semantics independently of
large resident allocations or a particular address-space table size.

| Case | Observation |
| --- | --- |
| `reserve_96_mib` | A 96 MiB `PROT_NONE` reservation occupies both ends. Both ends can be reserved again after unmap. |
| `adjacent_33` | All 33 separate, adjacent 4 KiB reservations occupy their exact requested addresses before being released. |
| `spaced_33` | All 33 untouched 4 KiB reservations at 2 MiB intervals coexist before being released. |
| `noreplace_conflict_release` | `MAP_FIXED_NOREPLACE` returns `EEXIST` on an occupied page. Unmapping one interior page makes only that page available. |
| `activate_subrange_zeroes` | Three pages crossing a 2 MiB boundary accept `mprotect` to read/write and start zeroed. The neighboring reservations remain occupied. |
| `hide_restore_preserves` | Hiding the same pages with `PROT_NONE` preserves the reservation and its data for a subsequent read/write activation. |
| `partial_unmap_replace` | A fixed replacement spans a hole, a backed page and an untouched reservation. Its new pages are zeroed, and the pages outside the replacement keep their data. |
| `fork_snapshot_independence` | The child sees the inherited reservations and data, then changes its own copies. The parent checks the child's wait status and observes its original bytes and reservation boundaries. |

The [recorded comparison](../results/reservations-20261231.json) at
`e724129` matched all eight observations in each of the four profiles,
twice per kernel on one CPU. The record keeps the input and log hashes.

## Build and run

Use the toolchain and pinned reference inputs described by the
[paired runner](../blocking/README.md). From the checkout, build into a new
output directory and supply a current, prebuilt Keruba kernel.

```sh
fixture=target/integration/reservations-arm
python3 -B compat/reservations/check.py build \
  --arch aarch64 --profile initramfs --out "$fixture"
python3 -B compat/reservations/check.py run \
  --arch aarch64 --profile initramfs --payload "$fixture/initramfs.cpio" \
  --keruba target/linux/image/Image --out target/integration/reservations-arm-run
```

For Server, use `--profile server`, the generated `root.img` and the
network-enabled `--server-root` build. For x86-64, use `--arch x86_64` and
supply the Keruba PVH ELF. The runner accepts `--linux`, `--qemu`, `--cpus`
and `--timeout`, plus `--accel` on x86-64. The default runs two fresh boots
per kernel. `--boots 1` runs one fresh boot per kernel for a quick local check.

Each boot retains raw serial output, QEMU stderr, exit status, command and
parsed results. The manifest records the input and log hashes. Accepting a
run requires all eight records in order and a clean terminal powerdown on
both kernels. The CLI returns zero for a pass, one for a Keruba mismatch
against an accepted Linux reference, and two for a reference or observation
error.

```sh
python3 -B -m unittest discover -s compat/reservations -p 'test_*.py'
python3 -B -m unittest discover -s compat/blocking -p 'test_*.py'
```
