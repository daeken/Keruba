# Arm tests built inside Keruba

The kernel from the [second Arm rebuild](../cycle/second.serial.txt)
compiled and ran the Rust tests from the same checkout. Linux and
Keruba each passed **560 tests with zero failures**. The default
run skipped 15 ext4 tests that require separate disk images.

| Test executable | Passed | Ignored | Identical bytes per file |
| --- | ---: | ---: | ---: |
| Library | 302 | 15 | 9,014,592 |
| Kernel | 258 | 0 | 10,814,056 |

The release builds and offline proof boot ran on Apple silicon with
hardware virtualization. For this additional test we transferred
copies of the resulting Linux and Keruba build disks and the second
kernel to a Linux host. We checked their SHA-256 hashes and used
QEMU's Arm software emulation for both test boots. Every compiler,
linker and test executable inside these VMs was an AArch64 program.

Both the [Linux](linux.serial.txt) and [Keruba](second.serial.txt)
guests checked the Git objects and used Cargo offline with the
bootstrap feature. We extracted the two test executables from each
stopped disk and compared the full files. The [record](record.json)
links these disks and the running kernels to the
[release builds](../cycle/record.json). Both
[Linux](linux.e2fsck.txt) and [Keruba](second.e2fsck.txt) disks
passed read-only checks.

[Repeat the comparison](../../../../bootstrap/README.md#compile-the-tests-in-keruba).
For software emulation, use `--accel tcg --timeout 4800`.
