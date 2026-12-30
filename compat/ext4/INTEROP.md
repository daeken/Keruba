# Offline ext4 guest interoperability

Create a fresh output directory and run the four-boot Linux reference sequence:

```sh
python3 -B compat/ext4/test_interop.py --linux-only --out ~/keruba-oracle/interop-linux
```

For the paired sequence, supply a Keruba Image built with disk support:

```sh
python3 -B compat/ext4/test_interop.py --kernel target/linux/image,disk/Image \
  --out ~/keruba-oracle/interop-paired
```

The runner requires QEMU, the cached Debian container and pinned BusyBox used
by `fixture.py`, and the Linux Image at `~/keruba-oracle/6.12.121/out/Image`
(or `--linux-image`). It creates the output directory exclusively and leaves
its disposable disk, phase-specific initramfs archives, QEMU commands, serial
and stderr logs, and e2fsck reports there. It never mounts the disk on the host.

The sequence boots Linux, Keruba, Linux, Keruba against the same raw disk;
`--linux-only` substitutes Linux for both Keruba boots. Each guest mounts proc
and ext4, runs the disk's BusyBox, checks expected bytes and metadata, unmounts
and powers down. The first boot creates nested directories, moves a file across
directories, makes hard links and fast and long symlinks, reads an open file
after unlink, writes multiple blocks and a sparse hole, truncates a file, and
fsyncs. The following guests verify those results, add their own files, and
check the preceding guest's changes. Every clean unmount is followed by an
offline `e2fsck -fn` on a container-side copy. This is a correctness test for
the explicitly exercised operations, not a crash-recovery test.
