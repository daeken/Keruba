# Linux-created indexed directories

`test_indexed.py` creates a disposable 16 MiB direct-root fixture with 4096
inodes. Linux creates 64 files with distinct names of approximately 140 bytes
using BusyBox shell builtins, syncs them, and remounts root read-only before
poweroff. The script runs `e2fsck -fn` and independently inspects the raw
filesystem, requiring `EXT4_INDEX_FL`, a real `dx_root` with zero indirect
levels, and at least two distinct leaf blocks. It checks the names in the leaf
records and saves the indexed source image and its digest.

Keruba then boots a read-only copy, checks every file's exact contents, and
must leave the image byte-identical. On the first writable boot Keruba
runs `chmod 750` on the directory. Raw inspection requires the new mode,
the original index flag and identical directory block hashes. A second
boot renames and unlinks entries, creates and syncs a new file, and shuts
down. The checker must pass. Raw inspection requires a linear directory
with the index flag cleared. Linux then boots it and verifies the remaining
content. The runner also checks the original indexed image's hash.

```sh
python3 -B compat/ext4/test_indexed.py --linux-only --journal --cpus 1 \
  --out /private/tmp/indexed-linux-run
python3 -B compat/ext4/test_indexed.py --kernel target/linux/image,disk/Image \
  --journal --cpus 1 --out /private/tmp/indexed-paired-run
```

`--linux-only` substitutes Linux for Keruba and checks the same content and
consistency, but does not require index conversion after the write. Journaled
ext4 is the default. `--modern` selects modern ext4 without a journal. The
runner accepts `--cpus 1` through `--cpus 4`, `--linux-image`, `--qemu`, and a
per-boot `--timeout`. `--out` must name a new local directory. It retains three
raw images, raw-inspection JSON, commands, serial logs and checker reports.
The runner prints the path once Linux creates and validates the source.
Linux's written image includes runtime metadata and is not byte-reproducible
across boots. QEMU attaches only local disposable images; the host never
mounts them. The fixed initial fixture uses the pinned Docker image, BusyBox,
and Linux reference described in [README.md](README.md).
