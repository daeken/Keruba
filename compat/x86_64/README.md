# Native x86-64 guest checks

For an interactive distribution, use [Alpine](alpine/README.md) or
[Ubuntu Server](ubuntu/README.md). Both boot their own x86-64 user programs.
Ubuntu's systemd checks use a [dedicated Linux build](ubuntu/README.md#reproduce-the-comparisons).

The checks below run the same static Linux x86-64 programs on the reference and Keruba. A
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

## Use Apple Silicon

Copy the pinned `guestbin/` directory to `~/keruba-oracle/x86_64/`.
With the Rust target and QEMU installed, the x86-64 launchers choose
TCG by default on macOS. The serial shell needs no container. For disk
creation and SSH, start Docker Desktop and cache both helper images.

```sh
docker --context desktop-linux pull --platform linux/arm64 \
  debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f
docker --context desktop-linux pull --platform linux/amd64 \
  alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412
```

The disk formatter uses the default Docker context and runs Debian
e2fsprogs on a copy. The SSH helper uses `desktop-linux` and needs
the **amd64** Alpine variant to execute the pinned x86-64 `dropbearkey`.
An ARM-only cache of the same digest is insufficient. The helper runs
offline. The guest itself runs in QEMU.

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

### Diagnose Linux batch output under TCG

For a local SMP smoke or BusyBox comparison, add `--accel tcg --tcg-diagnostics`
to the corresponding command above. The diagnostic comparison omits one
complete timestamped line per known Linux TSC calibration message inside
the batch, in the observed order. The raw `serial.bin` or `serial.log`
still contains every byte. Boot and shutdown checks and the BusyBox
interactive transcript use the original capture.

The diagnostic uses a separate evidence schema. KVM release comparisons
retain the strict capture rules. In either mode, `reference-error` marks a
Linux capture that failed validation. For BusyBox, `mismatch` records a
Keruba result that differs from an accepted Linux reference.

## Check storage

Install e2fsprogs on Linux. The x86-64 guest tests format and check private
regular files without mounting anything on the host. On macOS the formatter
runs in the same pinned container as the ARM profile. Use a fresh output
directory per invocation and allow a few GiB for the retained disk images.

```sh
disk=$(scripts/linux_build.sh --x86_64 --disk)
python3 -B compat/x86_64/check_disk.py --kernel "$disk" \
  --busybox "$bin/busybox" --linux "$bin/bzImage" --cpus 4 --out "$run/ext4"
python3 -B compat/x86_64/check_disk.py --review "$run/ext4"
python3 -B scripts/linux_install.py --x86_64 --kernel "$disk" --cpus 4 \
  --busybox "$bin/busybox" --linux-image "$bin/bzImage" --check-archive --out "$run/install"
```

The [disk reviewer](check_disk.py) checks the shared plan, image and
probe hashes, suite commands, guest device settings, boot and shutdown
records, ext4 effects and offline filesystem reports. The evidence uses
the original Python and QEMU executables and matching source inputs.
Each complete guest plan has 100 Keruba and 94 Linux boots. Four forced
interruptions leave work for journal recovery. The other 190 require
clean filesystems. The installer is a separate seven-boot test.

## Run and review both complete suites

Run these commands at the repository root on x86-64 Linux with access
to KVM, rustup, the build tools above, e2fsprogs, OpenSSH and cpio.
Use a private work directory with at least 12 GiB free. Set `bin` and
`inputs` as in [the reference build](#build-the-reference-inputs).
The kernel builds use Cargo offline. Fetch the network sources once.

```sh
rustup target add x86_64-unknown-none
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
run=$(mktemp -d)
python3 -B compat/x86_64/check.py --guestbin "$bin" \
  --busybox-source "$inputs/busybox-1.37.0.tar.bz2" --out "$run/all" --stress
python3 -B compat/x86_64/check.py --review "$run/all"
python3 -B compat/x86_64/check_storage.py --guestbin "$bin" --jobs 4 \
  --out "$run/storage"
python3 -B compat/x86_64/check_storage.py --review "$run/storage"
```

The [comparison runner](check.py) builds serial, network, disk and
network-plus-disk kernels. It runs the serial and network workloads on
one, two, three and four CPUs. The 32 checks include independent
Linux and Keruba shell sessions, paired serial transcripts, concurrent
SSH sessions, 25 successive logins, live PTY hangup, writable disk
exchange over SSH and the installer at one and four CPUs. Two additional
checks with `--stress` require 500 immediate interrupts per kernel on
four CPUs. Even an occasional change in the order of Linux's console
echo fails that run. The ordinary paired test sends Ctrl-C after a
100 ms pause, [waits for its echo](../m4/README.md), then releases the
shell's interrupt trap. It requires the exact transcript and status 130.
The BusyBox comparison alone uses `pc-q35-9.2,i8042=off` for both
kernels. The shell uses the serial console. With the unused PS/2
controller enabled, a four-CPU Linux boot at `ec9a39f` printed a mouse
discovery message at byte 136 of the interactive transcript. That
comparison failed. All five four-CPU network repeats with the controller
absent matched on two fresh Linux and two Keruba boots each. The
reviewer checks the machine option and rejects stray transcript bytes.

The [storage runner](check_storage.py) builds a disk kernel in a fresh
source tree, runs Rust and formatter tests and starts four independent
guest plans with the same kernel. `--jobs` limits simultaneous plans
and defaults to one. Each owns its own files. The review checks that
all fixture-dependent Rust tests ran, then rechecks all 776 guest
boots. To run with existing guest tools, `check.py` accepts `--archive`
for the M4 cpio file and `--built` for a directory with `smoke/` and
`smp/` ELF files. For storage, `--probes` takes the directory of ext4
ELF files. These options still build Keruba.

Each successful run saves `manifest.json` and `review.json`. Keep the
raw directory private. Use the same source revision and tools for
`--review`. A compact review alone cannot reproduce the observations.

## Compare signal delivery and preemption

The [context comparison](check_context.py) uses a completed userspace
run to select the kernels, BusyBox and three freestanding programs.
It builds one archive with ash as PID 1. Each child must print its own
success marker and return zero. One changes integer and SSE registers
inside a handler. Another exercises the alternate stack, `SS_AUTODISARM`,
interrupted register image, red zone, signal mask, x87 state and MXCSR.
The preemption case runs two children in syscall-free loops.

```sh
python3 -B compat/x86_64/check_context.py --comparison "$run/all" --out "$run/context"
python3 -B compat/x86_64/check_context.py --comparison "$run/all" --review "$run/context"
```

Use the same `--qemu` executable for the initial capture if you supplied
one to `check.py`. Both kernels boot twice per CPU count and device
profile. The reviewer checks all 32 raw transcripts and their launch
commands against the original comparison. Keep both directories in place.

## Exchange a filesystem across architectures

The [round trip](check_exchange.py) uses one journaled volume, four
vCPUs, both Linux references and both Keruba disk kernels. With both
architectures' [inputs](../../docs/linux-initramfs.md) on one machine,
run the following from the repository root. The x86 stage defaults to
KVM on Linux. Add `--accel tcg` to that stage when needed.

```sh
trip=$(mktemp -d)
arm=$(scripts/linux_build.sh --disk)
x86=$(scripts/linux_build.sh --x86_64 --disk)
python3 -B compat/x86_64/check_exchange.py --stage arm \
  --kernel "$arm" --out "$trip/arm"
python3 -B compat/x86_64/check_exchange.py --stage x86 --kernel "$x86" \
  --busybox "$bin/busybox" --linux-image "$bin/bzImage" \
  --input "$trip/arm/boots/data.img" --out "$trip/x86"
python3 -B compat/x86_64/check_exchange.py --stage return --kernel "$arm" \
  --input "$trip/x86/boots/data.img" --out "$trip/return"
python3 -B compat/x86_64/check_exchange.py --review "$trip"
```

For a two-host run, transfer `arm/boots/data.img` after the first stage.
Build the x86 kernel and run the middle stage on the x86 host. Copy its
whole `x86/` directory back before the return stage. Each stage takes a
snapshot of its input. The reviewer checks the chain of disk hashes,
read-only boots, per-boot filesystem checks, archive bytes and guest
results across the three directories.
