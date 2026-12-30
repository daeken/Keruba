# Complete BusyBox applet installation

`test_applets.py` checks a complete applet installation on a disk root.
It creates a fresh journaled 4,096-inode ext4 image and boots Keruba, Linux,
Keruba, and read-only Linux. It requires the Keruba namespace to accommodate
the complete applet directory. `--linux-only` runs the same phases using
Linux as a reference. The [disk checks](CHECK.md) include this case in
the journaled profile. Use `--inodes 512` for a tighter inode budget.

Keruba installs the pinned BusyBox applets using `--install -s` into
`/root/applets`. The probe requires exactly 402 names and compares the directory
to BusyBox's own sorted `--list`. Linux checks the complete name list and every
symlink target against `/bin/busybox`, writes a
marker through an installed applet, and renames the directory. Keruba reads the
marker through the installed `cat`, checks the list, renames the literal `[` and
`[[` entries to two test names, and writes another marker through the installed
`echo`. The final read-only Linux boot verifies both markers and every final
name and symlink target. The original pinned applet list and the expected
post-rename list are retained on the disk.

Each boot records its QEMU and guest commands, serial and stderr logs, image
SHA-256, and strict offline e2fsck report. Linux remounts writable root
read-only before shutdown. The last boot uses a read-only drive and its disk
hash must remain unchanged. Guest applet names are read and quoted literally,
including `[` and `[[`. Complete symlink checking runs a readlink for each
name, so the default per-boot timeout is 600 seconds.

```sh
python3 -B compat/ext4/test_applets.py --linux-only --cpus 1 \
  --out /tmp/applets-linux-new
python3 -B compat/ext4/test_applets.py --kernel target/linux/image,disk/Image \
  --cpus 4 --timeout 600 --out /tmp/applets-paired-new
```

`--out` must name a new local directory. `--linux-image`, `--qemu`, `--cpus`
and `--timeout` select local tools and the per-boot timeout. The pinned
formatter and BusyBox used by `fixture.py` are required. The runner uses disposable raw
image files and offline checks. Failed artifacts remain in
the output directory.
