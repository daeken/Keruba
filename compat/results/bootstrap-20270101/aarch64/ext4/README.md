# The 15 image-dependent tests on Arm

The [default test run](../native/README.md) skipped 15 tests that need
specific ext4 images. With the fixtures attached, all 15 passed in
[Linux](linux.serial.txt) and in [the rebuilt Keruba kernel](second.serial.txt).
We used the same binaries each guest had already compiled. Across the
two invocations this accounts for all **575 distinct Rust tests**.

Ten input files covered a classic volume, modern metadata checksums,
an explicit checksum seed, several block groups, journal recovery
and a chain of unlinked inodes left by Linux. The guests also exercised
writeback and replacement during a checkpoint. Both preserved every
input. The host extracted the outputs and compared all eleven files
byte for byte. Each of the five ordinary images passed a read-only
filesystem check. Six contained intentional journal interruptions.
The tests read the x86-64 disk contents as data under Arm software emulation.

The [record](record.json) includes the input and test program hashes,
the commands and clean filesystem reports. Each guest also recorded
the output digests in its transcript. The [replay guide](../../../../bootstrap/EXT4.md)
explains the three setup invocations of the writeback test.
