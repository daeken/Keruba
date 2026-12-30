# Direct-root ext4 interoperability

This runner boots the `--boot` fixture as the root filesystem, without an
initrd. It keeps one disposable image across three sequential boots from Keruba to
Linux and back to Keruba. Each guest uses the actual BusyBox login shell on the disk.
It creates or verifies files, hard links, a symlink, permissions and exact
contents, executes the disk's BusyBox, syncs changes, and powers down. An
offline `e2fsck -fn` checks a container-side copy after each boot.

A fourth, separate Keruba boot attaches the same image read-only, verifies
persisted data and metadata, and requires a write to fail. The runner hashes
the image before and after that guest and requires identical bytes. It also checks
`stat -f`, `df -k` and `df -ki` against the raw superblock, then runs
`e2fsck -fn` again. `--linux-only` substitutes Linux for all four boots to
exercise the reference independently.

`--size-mib` and `--blocks-per-group` let the formatter build a different
geometry. `--cross-groups` selects a separate [four-group workload](GROUPS.md)
that stresses allocation, hard links and reclamation.

```sh
python3 -B compat/ext4/test_root.py --linux-only \
  --out ~/keruba-oracle/root-linux-test
python3 -B compat/ext4/test_root.py --kernel target/linux/image,disk/Image \
  --out ~/keruba-oracle/root-paired-test --cpus 1
```

`--out` must be a new local directory. It contains the
raw test disk, commands, serial and stderr logs, hashes, and checker reports.
The runner requires the locally cached Docker image and pinned BusyBox from
`fixture.py`, QEMU, and the pinned Linux Image at
`~/keruba-oracle/6.12.121/out/Image` (or `--linux-image`). It supports
`--cpus 1` through `--cpus 4` and a per-boot `--timeout` in seconds. Guest
output is limited to 4 MiB per boot. No host mount is used; QEMU attaches the
image as a VirtIO block device.

The boot profile ends with BusyBox `poweroff -f`. On Linux, the runner
first calls `sync` and `mount -n -t ext4 -o remount,ro /dev/vda /` on a
writable root. This lets Linux finish the counters and clean flag before
the forced poweroff. Keruba finishes the volume in the kernel shutdown
path, after draining the tasks. The checker requires a clean superblock
and rejects diagnostics even if `e2fsck -fn` exits zero.
