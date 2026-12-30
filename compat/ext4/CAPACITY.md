# Ext4 full-disk writes, reclaim and reuse

`test_capacity.py` runs the same AArch64 raw-syscall probe in two guests on
one disposable `capacity.img`. Keruba fills the filesystem in phase 0.
Linux boots in phase 1 with the drive read-only and verifies the results
after Keruba has unmounted it.

Keruba creates two files and reserves a result record before filling the
disk. It uses `f_bfree` to leave exactly one 4 KiB block. An 8 KiB append
to the empty second file must return exactly 4 KiB, below the syscall's
16 KiB staging limit. The next append must return `ENOSPC` with the same
descriptor offset, file end, saved prefix and free counters. An `fsync`
must succeed while the filesystem is full.

Truncating the filler releases two blocks. Keruba checks the free count
before and after syncing the truncate, then writes two blocks at the end
of the second file and syncs the files and their directory. Linux checks
every surviving filler byte, the original short-write prefix, the new
suffix, both exact lengths, and the final free counters.

```sh
python3 -B compat/ext4/test_capacity.py --kernel target/linux/image,disk/Image \
  --out /tmp/keruba-capacity-classic
python3 -B compat/ext4/test_capacity.py --kernel target/linux/image,disk/Image \
  --modern --inodes 4096 --out /tmp/keruba-capacity-modern
python3 -B compat/ext4/test_capacity.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --out /tmp/keruba-capacity-journal
```

Classic is the default. `--classic` selects it explicitly. Classic and
modern use empty 8 MiB images. The journaled profile uses a 16 MiB image
whose internal journal leaves at most 12 MiB for file data. The runner
requires the pinned Linux reference, BusyBox and cached e2fsprogs image,
QEMU, Clang, and the Rust linker. `--out` must be a new local directory.

Each phase retains its launch command, initramfs, serial log, stderr,
`e2fsck` report, and image SHA-256. The runner requires one `capacity-ok`
line and compares the phases' `capacity-bytes` lines, which contain the
original filler size, successful short count, retained filler size, and
reused byte count. The strict offline filesystem check runs after each
phase even if the guest fails. Linux verification must leave the image
byte-identical. Guest failures print the stage number from
[capacity_guest.c](capacity_guest.c).
