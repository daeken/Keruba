# Kernel tests compiled and run inside x86-64 Keruba

On 1 January 2027 the second-generation kernel from
[`4f701da`](https://github.com/daeken/Keruba/commit/4f701da821f7d87465d166659cbff473e9bace20)
compiled and ran the kernel's Rust tests. **568 passed, zero failed,
15 ignored.** The Linux control had the same outcome. The host extracted
both executable files from each stopped VM and compared every byte.

| Test executable | Passed | Ignored | Identical bytes per file |
| --- | ---: | ---: | ---: |
| Library | 307 | 15 | 8,611,832 |
| Kernel | 261 | 0 | 10,317,040 |

The [Linux](linux.serial.txt) and [Keruba](second.serial.txt) transcripts
show the exact commands. Each boot used a separate copy of that VM's
previous build disk. No source was copied into the guests and QEMU
restricted outbound networking. A single code generation unit and an
8 MiB compiler stack allowed the test link to complete. The first
attempt, which also used the larger test stack during compilation, ran
out of memory launching the linker. The passing runs used 96 MiB only
for the test step.

Both checked the same Git tree and ended with a clean checkout.
Read-only ext4 checks passed after [Linux](linux.e2fsck.txt) and
[Keruba](second.e2fsck.txt). The [record](record.json) includes kernel,
input disk and executable digests. Follow the
[replay instructions](../../../../bootstrap/README.md#compile-the-tests-in-keruba)
to rerun the comparison.
