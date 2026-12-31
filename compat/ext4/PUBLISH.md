# Unnamed file publication and exchange

Keruba supports [unnamed temporary files](https://man7.org/linux/man-pages/man2/open.2.html),
[linking by descriptor](https://man7.org/linux/man-pages/man2/link.2.html)
and [atomic name exchange](https://man7.org/linux/man-pages/man2/rename.2.html)
in the trusted root profile. A file opened without `O_EXCL` can acquire a
name while its link count is zero. After that first publication, ordinary
hard-link and unlink semantics apply. Unnamed files share the limit of
32 [open zero-link regular files](HELD.md) per disk. Atomic exchange is a
namespace operation. The separate [journal checks](RECOVERY.md) cover
selected crash points under their documented write and flush assumptions.

`test_publish.py` runs a small AArch64 raw-syscall probe on a disposable ext4
image. The standard four phases boot Linux, Keruba, Linux and read-only
Keruba. Use `--linux-only` for a Linux reference on all four boots. The fixture supports classic,
modern, and journaled profiles. Every guest must emit `publish-ok` exactly once,
shut down cleanly, and pass the strict offline filesystem check. The final
read-only phase must leave the disk hash unchanged.

Linux seeds a named target, two files, and two parents containing a nonempty
directory and a regular file. Keruba writes and fsyncs an `O_TMPFILE` while it
has zero links, publishes it with `linkat(AT_EMPTY_PATH)`, then renames it over
the target. The probe checks the new inode and link count and verifies that an
open descriptor to the replaced inode still reads the old bytes with zero
links. A second unnamed file is published through `/proc/self/fd` with
`AT_SYMLINK_FOLLOW`. The probe checks that it cannot be republished
after unlink. It also checks that `O_TMPFILE|O_EXCL` and a normally
unlinked file cannot be linked by empty path. After unlink and sync it
reserves another page, grows the file to a sparse 64 MiB and reads the
last byte through the open descriptor.

The probe exchanges the two file names while holding both open, then
exchanges the nonempty directory with a regular file across parent
directories, checking inode identities, contents and the directory's `..`.
Linux verifies this state on the next boot, repeats publication and exchanges
in the reverse direction, and Keruba verifies the persisted state on the final
read-only boot. That boot also requires unnamed creation and exchange to fail
with `EROFS`.

The [journal recovery test](RECOVERY.md) also interrupts a sync
containing both a replacement and an exchange. Both guests check
the recovered namespace and file identity.

`publish-fail-NNN` identifies a failed guest assertion. Each phase keeps its
CPIO, QEMU command, serial and stderr logs, strict e2fsck report and image hash.
Choose a new output directory. Failed runs retain their artifacts.

```sh
python3 -B compat/ext4/test_publish.py --linux-only --journal --inodes 4096 \
  --cpus 1 --out /tmp/publish-linux-new
python3 -B compat/ext4/test_publish.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --cpus 4 --out /tmp/publish-paired-new
```

The default is classic ext4. `--modern` and `--journal` select the other
profiles; 4096 inodes requires one of those. `--linux-image`, `--qemu`,
`--clang` and `--timeout` select local inputs and per-boot timeout. The runner
uses the pinned formatter and BusyBox inputs; it does not mount a disk on the
host or access a physical device.
