# Run the opt-in ext4 tests

The native run leaves two test programs on each developer disk.
The library test program has 15 cases that need disk images. These
checks supply the images on **new copies** of those disks and run
the original test programs. The original native result still shows
15 ignored tests.

Use a Linux x86-64 host with KVM, Python 3.11 or newer, QEMU,
`debugfs`, `e2fsck`, `mke2fs`, `tune2fs`, and the
[pinned x86-64 BusyBox](../x86_64/README.md). Use trusted private
disks. The first command starts Linux guests to create journal and
orphan fixtures. Keep the disk images private and disposable. The
formatter inputs use a fixed umask. Live Linux journal transactions
can change the hashes across independent runs.

```sh
sh compat/bootstrap/prepare_ext4.sh data-x86 "$BUSYBOX_STATIC" \
  "$LINUX_BZIMAGE" "$(command -v qemu-system-x86_64)"
python3 -B compat/bootstrap/ext4_cases.py run-x86 test-x86 fs-x86 \
  "$commit" "$tree" --linux "$LINUX_BZIMAGE" --inputs data-x86/inputs
python3 -B compat/bootstrap/ext4_cases.py run-x86/evidence test-x86/evidence \
  fs-x86/evidence "$commit" "$tree" --review
```

The first two directories come from the [release and native runs](README.md).
Use the Arm directories and Linux Image with `--accel tcg` for an Arm
comparison on an x86-64 host. Both architectures can read the same
ten data files. The Rust tests manipulate their bytes without running
the x86-64 code inside them. The boot tests below require x86-64.

The fixture preparation step uses Linux and KVM. The resulting
`inputs` directory can also travel to an Apple silicon Mac alongside
the Arm test disks. Preserve sparse files when copying it. Run
`ext4_cases.py` with the Arm cycle and native directories, the
matching Arm Linux Image and `--accel hvf`. Use local APFS space for
the disposable copies and put the e2fsprogs utilities on `PATH`.
To compare outputs across architectures, reuse the exact same input
images on both hosts.

Before adding any files, the runner checks each stopped native test
disk against its SHA-256. The Linux disk must match the Linux record
and the Keruba disk must match the Keruba record. It checks the copy
again and records both the prepared disk and the disk after shutdown.
The offline reviewer follows these hashes from the release build to
the fixture tests. Older native runs did not save the last disk hash.
For those records it can still check the executable and the image
results, but cannot verify that disk handoff.

Each guest checks the hash of its test executable. It first prepares
three images with the VFS test, then runs the full list of ignored
cases and reports image hashes. The three setup calls repeat an
existing test. They do not increase the number of distinct passes.
The host checks that the inputs stayed intact and compares all 11
output images from the stopped guests byte for byte. Five outputs
must immediately pass `e2fsck -fn`. The other six model interruptions
during a journal transaction and must still request recovery.

## Boot the interrupted images

```sh
python3 -B compat/ext4/test_recovery.py --out replay-x86 \
  --x86_64 --accel kvm --cpus 1 --inodes 4096 --bootstrap \
  --kernel run-x86/second/kernel --linux-image "$LINUX_BZIMAGE" \
  --busybox "$BUSYBOX_STATIC" --qemu "$(command -v qemu-system-x86_64)" \
  --checkpoints fs-x86/second/readback
```

The 3 GiB developer kernel expects a VirtIO NIC and entropy device.
An initial disk-only launch without them stopped during device setup.
`--bootstrap` supplies both devices with QEMU networking restricted
and no forwarded ports. The regular disk test keeps its 512 MiB VM
without a network card.

The runner boots fresh copies of the six images with Linux and with
the guest-built Keruba kernel. It also performs two boots of another
disk. Keruba recovers a forced Linux shutdown, writes a file, and
Linux then reads that file. The runner requires a successful shell
status and clean read-only filesystem checks after every boot.
[See the 14 boots](../results/bootstrap-20270101/x86_64/recovery/README.md).
