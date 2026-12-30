# Ext4 mount lifecycle regression

The runner compares Linux and Keruba under QEMU at one and four CPUs using
fresh, unpartitioned images and an initramfs BusyBox shell. It uses the
existing `scripts/linux_disk.py` QEMU profile and saves a case-specific guest
script in the generated initramfs. It never mounts images on the host.

```sh
python3 -B compat/ext4/test_mount.py \
  --kernel target/linux/image,disk/Image \
  --out ~/keruba-oracle/mount-regression
```

The output directory must be a new local directory. The Keruba kernel defaults
to `target/linux/image,disk/Image`. The Linux image
defaults to `~/keruba-oracle/6.12.121/out/Image`. Use `--guest linux` or
`--guest keruba`, and `--cpus 1` or `--cpus 4`, to narrow the default matrix.
`--timeout` sets the per-boot deadline. QEMU, the cached fixture container, and the pinned
BusyBox binary are required.

For each guest and CPU count, two read-only mount boots use writable and
read-only block devices respectively. Both must read existing data, execute
BusyBox from disk, reject writes, unmount, and leave the complete image
byte-identical. A third image exercises busy unmount refusal for an open file
and a current directory, checks cross-device hard link failure, moves a
nonempty directory, verifies an open file after its pathname is replaced,
creates a sparse file by writing zeroes beyond a hole, and checks bytes,
permissions, hard links and symlinks after unmount/remount. A fourth boot
verifies the same persisted state after reboot. The checker runs `e2fsck -fn`
on a container-side copy after each guest, including failed guests.

The output retains raw images, SHA-256 results, initramfs archives, exact QEMU
commands, serial and stderr logs, and consistency reports. The guest does not
rely on `/proc/mounts` or `/proc/self/mountinfo` to detect mounts. The runner
continues through independent cases after a failure so that the logs show the
full comparison. It exits nonzero if any case fails.
