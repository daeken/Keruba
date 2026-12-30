# Ext4 read-only and read-write remounts

Keruba supports `mount -n -o remount,ro /mnt` and
`mount -n -o remount,rw /mnt` on the live ext4 mount. Use `/` as the target
when ext4 is the boot root. Open read descriptors, current directories, and
inode identities survive the transition. `/proc/mounts` reflects the current
mode.

The mount syscall uses the target to find the existing mount. Source and
filesystem type strings are optional and their contents do not affect the
operation. The accepted flags are `MS_REMOUNT`, `MS_RDONLY`, `MS_SILENT`
and `MS_RELATIME`. Filesystem options must be empty. Unsupported flags or
options return `EOPNOTSUPP`.

A transition to read-only returns `EBUSY` while any task holds a writable
ext4 file description or a reference to an unlinked ext4 inode. After those
references are released, the volume writes pending changes, flushes, and
publishes its clean state before making the mount read-only. A read-write
remount starts a new writable session before it permits writes. A physically
read-only drive refuses that transition with `EACCES`. See the Linux
[mount syscall specification](https://man7.org/linux/man-pages/man2/mount.2.html)
and [superblock reconfiguration](https://github.com/torvalds/linux/blob/v6.12/fs/super.c#L955).

Run the comparison against the pinned Linux image and a disposable disk
for each guest. The runner saves serial logs, launch commands, disk images,
and `e2fsck` results in the requested directory.

```sh
bash scripts/linux_build.sh --disk
python3 -B compat/ext4/test_remount.py --out target/integration/remount-legacy
python3 -B compat/ext4/test_remount.py --modern --inodes 4096 --cpus 4 \
  --out target/integration/remount-modern
python3 -B compat/ext4/test_remount.py --journal --inodes 4096 --cpus 4 \
  --out target/integration/remount-journal
```

The fixture defaults to 256 inodes. `--inodes` also accepts 512, or 4096
with `--modern` or `--journal`. `--journal` selects the modern format with
an internal journal. A journaled volume can have `s_state=1` with
`needs_recovery` set during a writable mount. The offline check after
shutdown requires `s_state=1` and `needs_recovery` clear.

The nested mount test checks descriptors held by a child process, unlinked
open files, preserved reader state, and saved writes after another mount.
The direct-root test changes modes in place. The read-only drive test checks
the remount errno and verifies that the whole raw image stays byte-identical.
