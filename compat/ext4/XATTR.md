# Inline user extended attributes

Keruba uses the [ext4 inode attribute area](https://docs.kernel.org/filesystems/ext4/attributes.html)
for small `user.*` values on regular files and directories. Both modern
formats support the full set of path, no-follow and descriptor forms of
`setxattr`, `getxattr`, `listxattr` and `removexattr`. Each 256-byte inode
with 32 bytes of extra fields has 96 bytes to share among the header,
entry records, values, padding and terminator. A single `user.x` value can
occupy 68 bytes. Further growth returns `ENOSPC` without modifying the
old values. External attribute blocks and attribute inodes remain
unsupported.

The AArch64 `--server-root` profile preserves directory access and
default ACLs, regular-file access ACLs and regular-file
`security.capability` records. Linux journald creates `system.journal`
with an inherited access ACL and a `user.crtime_usec` attribute.
Keruba retains the ACL when changing user attributes. Only `user.*`
is exposed to guest programs. Keruba refuses edits to
files bearing capabilities and permission changes that would need an ACL
rewrite. It does not enforce ACLs, inherit them on creation or grant
privileges from file capabilities. Keep test disks and programs trusted.

`test_xattr.py` runs a small AArch64 raw-syscall probe on a disposable ext4
image across four boots. Linux creates attributes, Keruba
reads and changes them, Linux verifies and changes them again, and Keruba
verifies the final state on a read-only block device. `--linux-only` runs all
four phases on Linux as a reference. Each guest mounts the image at `/mnt`,
unmounts it before poweroff, and the host runs the strict read-only offline
checker afterward. If a guest fails, the runner still attempts the offline
check and saves its diagnostics. The last phase must leave the entire image
byte-identical.

```sh
python3 -B compat/ext4/test_xattr.py --linux-only --journal --inodes 4096 \
  --cpus 1 --out /tmp/xattr-linux-test
python3 -B compat/ext4/test_xattr.py --kernel target/linux/image,disk/Image \
  --modern --inodes 4096 --cpus 1 --out /tmp/xattr-paired-test
```

Journaled modern ext4 is the default. `--modern` selects the no-journal modern
profile. `--inodes` accepts 256, 512 or 4096 and defaults to 4096. `--cpus`
accepts 1 through 4. `--linux-image`, `--qemu`, `--clang` and the per-boot
`--timeout` can be overridden. `--out` must be a new local directory. The
runner requires the pinned Linux reference, BusyBox and cached Docker image,
QEMU, Clang and the Rust linker used by `test_remount.py`. It builds the
freestanding probe with the [shared builder](probe.py). The host never
mounts the filesystem. The output retains the disk, probe,
initramfs images, build and QEMU commands, serial and checker logs, and hashes.

The probe uses only `user.one` and `user.two` on a regular file and directory.
The guest checks that both hard links share the file's attributes.
Values include embedded NUL and non-ASCII bytes, a zero-length value, and
subsequent replacements. At most two attributes exist on any inode. The largest
inline layout uses 56 bytes, counting the 4-byte magic, 4-byte terminator,
two aligned 20-byte entries and aligned value storage. It stays within the
96-byte inline region of these 256-byte inodes, without external xattr blocks,
large values, ACLs, or attributes on symlinks. The `l*` calls are exercised on
ordinary files and directories.

The guest checks path, no-follow path, and descriptor operations for setting,
getting, listing and removing attributes. It checks size queries and short
buffers, parses lists without relying on order, exercises create and replace
flags, verifies hardlink visibility and removals across boots, changes file and
directory modes, and fsyncs the affected inodes and parent directory. It
requires `EEXIST` for creating an existing attribute, `ENODATA` for a missing
attribute, `ERANGE` for short get/list buffers, `EBADF` for invalid descriptors,
and `EROFS` for mutation on the final read-only mount. Guest failures print a
numbered `xattr-fail-NNN` stage corresponding to the source in
[xattr_guest.c](xattr_guest.c) and fail the run.
