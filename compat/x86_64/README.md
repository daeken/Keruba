# Native x86-64 guest checks

The reference and Keruba run the same static Linux x86-64 programs. A
comparison uses one archive, one q35 configuration and clean guest boots.
The two kernel images have different boot protocols. Supply a Linux
`bzImage` and Keruba's unstripped PVH ELF.

## Build the reference inputs

Use an x86-64 Linux host. The measured toolchain is Ubuntu 25.04 with
GCC 14.2.0-19ubuntu2, binutils 2.44, GNU make 4.4.1, musl-dev and
musl-tools 1.2.5-2, and linux-libc-dev 6.14.0-37.37. Have a normal C
build environment with make, Perl, flex, bison, bc, libelf and OpenSSL
development headers, tar, xz and bzip2. Builds need no network access.
Place these unmodified upstream archives together in a directory.

* `busybox-1.37.0.tar.bz2`
* `dropbear-2026.95.tar.bz2`
* `linux-6.12.121.tar.xz`

From the checkout, set `inputs` to that directory and choose a new build
directory. Keep the BusyBox tarball for the paired collector build.

```sh
inputs="$HOME/keruba-oracle/x86-inputs"
mkdir -p "$HOME/keruba-oracle"
JOBS=6 compat/x86_64/build-guests.sh "$inputs" "$HOME/keruba-oracle/x86_64"
bin="$HOME/keruba-oracle/x86_64/guestbin"
```

The [build](build-guests.sh) checks every input digest, fixes the build
date and Linux version identity, then checks [all seven outputs](artifacts.sha256).
It uses a private directory for UAPI include links. BusyBox has 402
applets. Dropbear uses [the shared configuration](../dropbear/localoptions.h).
The Linux [config fragment](linux-6.12.121.defconfig) is applied with
`alldefconfig`. Toolchain differences can change the digests. Preserve a
failed build for comparison. The binary inputs and build trees stay
outside Git. Copy only `guestbin/` if building on a separate machine.

## Run a comparison

Use Python 3.11 or newer, the pinned Rust toolchain, Clang with x86-64
support, LLD or Rust's linker, and QEMU with `pc-q35-9.2`. KVM is the
default on Linux. Pass `--accel tcg` for software emulation. QEMU 9.2.1
on Linux with KVM and 11.1.4 on Apple Silicon with TCG have booted
this board. On Linux the user running the tests needs access to KVM.
If using a launcher, have it `exec` QEMU directly so the harness can
observe its termination, including forced power cuts.

```sh
rustup target add x86_64-unknown-none
run=$(mktemp -d)
base=$(scripts/linux_build.sh --x86_64)
python3 -B compat/x86_64/check_smoke.py --kernel "$base" --cpus 4 \
  --busybox "$bin/busybox" --linux "$bin/bzImage" --out "$run/smoke"
python3 -B compat/x86_64/m4/build.py --busybox-source "$inputs/busybox-1.37.0.tar.bz2" \
  --out "$run/archive"
python3 -B compat/x86_64/check_busybox.py --kernel "$base" \
  --linux "$bin/bzImage" --archive "$run/archive/initramfs.cpio" \
  --cpus 4 --out "$run/busybox"
```

Run the smoke and paired checks at each CPU count from one through four.
To test the network image, use the kernel built with `--network` and pass
`--network` to both checks. The network dependency graph is separate.
Prime it once with `cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml`.
SSH uses OpenSSH, ephemeral keys and a restricted loopback forward.
Serial and SSH archive tests require system `cpio`. Keep private key
material and raw SSH archives out of public evidence.

## Check storage

Install e2fsprogs on Linux. The x86-64 guest tests format and check private
regular files without mounting anything on the host. On macOS the formatter
runs in the same pinned container as the ARM profile. Use a fresh output
directory per invocation and allow a few GiB for the retained disk images.

```sh
disk=$(scripts/linux_build.sh --x86_64 --disk)
python3 -B compat/x86_64/check_disk.py --kernel "$disk" \
  --cpus 4 --out "$run/ext4"
python3 -B compat/x86_64/check_disk.py --review "$run/ext4"
python3 -B scripts/linux_install.py --x86_64 --kernel "$disk" --cpus 4 \
  --linux-image "$bin/bzImage" --check-archive --out "$run/install"
```

The [disk reviewer](check_disk.py) checks the shared plan, image and
probe hashes, suite commands, guest device settings, boot and shutdown
records, ext4 effects and offline filesystem reports. The evidence uses
the original Python and QEMU executables and matching source inputs.
Each complete guest plan has 100 Keruba and 94 Linux boots. Four forced
interruptions leave work for journal recovery. The other 190 require
clean filesystems. The installer is a separate seven-boot test.
