# Regular-file I/O interoperability

`test_fileio.py` runs the freestanding AArch64 probe in
[fileio_guest.c](fileio_guest.c) against one disposable mounted ext4 image.
Four boots alternate between Linux and Keruba. The final boot
uses a read-only block device and must leave the image byte-identical.
`--linux-only` substitutes Linux for Keruba. Each guest unmounts the disk
before poweroff, and the runner attempts a strict read-only offline check after
each shutdown, including failed phases.

Linux first creates and fsyncs three blocks of deterministic binary data.
Keruba verifies them, checks that duplicated descriptors share offsets and
that positioned I/O does not move those offsets, then overwrites six bytes
across a 4096-byte boundary. It shrinks the file into the second block,
regrows it to its former length and checks both the preserved bytes and the
zero-filled region. Linux verifies that result after reboot, makes a second
positioned write, and Keruba verifies the complete final bytes and size.

The writable Keruba and Linux phases each also open and duplicate a file,
unlink its last name, check that the still-open inode has zero links, read and
write through its descriptors, and create a new file at the old pathname
before closing the old inode. They verify independent inode identities and
contents and fsync the files. The original file keeps its block and inode
charged until the final descriptor closes. Each guest verifies both
counters before and after that close. A second case renames another file over an open
target, verifies that the displaced descriptor still refers to the old inode,
writes it without changing the replacement, then closes it. The replacement
files are checked across subsequent boots. The probe fsyncs the parent
directory after its changes. Failures print `fileio-fail-NNN` with a stage
number from the source. Success requires exactly one `fileio-ok` marker.

```sh
python3 -B compat/ext4/test_fileio.py --linux-only --classic --cpus 1 \
  --out /tmp/fileio-linux
python3 -B compat/ext4/test_fileio.py --kernel target/linux/image,disk/Image \
  --journal --inodes 4096 --cpus 1 --out /tmp/fileio-paired
```

The default profile is classic; `--modern` selects no-journal modern ext4,
and `--journal` selects journaled modern ext4. `--inodes` accepts 256 or 512,
with 4096 additionally supported for modern or journaled images. `--cpus`
accepts 1 through 4. `--linux-image`, `--qemu`, `--clang` and the per-boot
`--timeout` can be overridden. `--out` must name a new local directory.

The runner uses the shared [probe builder](probe.py), pinned BusyBox and cached
Docker fixture image, Linux reference, QEMU, Clang and Rust linker. It stores
the raw disk, compiled probe, initramfs images, build and QEMU commands, serial
and checker logs, and per-phase hashes in the output. The host never mounts
the filesystem. The probe checks ordinary clean shutdowns. Crash recovery is covered
[separately](RECOVERY.md).
