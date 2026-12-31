# Alpine 3.25.1 on x86-64 Keruba

The x86-64 fixture boots Alpine's BusyBox init and OpenRC directly from a writable ext4 disk. It uses the `pc-q35-9.2` board, 512 MiB, a COM1 serial console and one modern VirtIO block device. On x86-64 Linux, the launchers default to KVM. On macOS, they default to TCG.

## Build the disk

Use Python 3.11 or later, QEMU with `pc-q35-9.2`, and e2fsprogs on Linux. Install the [Keruba Rust toolchain and x86-64 guest inputs](../README.md#build-the-reference-inputs). To run the Linux side, supply the pinned 6.12.121 `bzImage` from that build. Docker is used to build the fixtures. On Apple Silicon, Docker must be able to run AMD64 containers. Also cache the [ARM64 Debian image](../README.md#use-apple-silicon) for filesystem checks.

```sh
docker pull --platform linux/amd64 \
  debian@sha256:bcaa875e17c4f1b71b5713e1ae5ae9ae71d1c4613ddd356fce7a6f5c27b6a82e
python3 -B compat/x86_64/alpine/base.py fetch
base="$HOME/keruba-oracle/alpine/x86_64/base.img"
python3 -B compat/x86_64/alpine/base.py create "$base"
```

`fetch` verifies the [official x86-64 minirootfs](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-minirootfs-3.25.1-x86_64.tar.gz.sha256) and [17 package archives](packages.sha256). Pass `--cache` to either subcommand to use a different local cache. `create` uses the cached archives in the pinned AMD64 Debian container with networking disabled. Alpine's own `apk` checks the package signatures and installs `alpine-base`, which includes OpenRC. The resulting 64 MiB disk has SHA-256 `8683a325c42f02608936c08260ee3250fe90ec0562c2b0ff903788c8ddc47387`.

## Boot to the serial shell

```sh
disk="$HOME/keruba-oracle/alpine/x86_64/root.img"
cp -n "$base" "$disk"
python3 -B compat/x86_64/alpine/boot.py "$disk" --cpus 4
```

OpenRC starts `hostname` and `local`, then BusyBox opens a root shell on `ttyS0`. Files under `/root` persist. The `/run` tmpfs starts fresh on each boot. This serial console is for a trusted local operator. Run one writer per disk.

```sh
apk --no-network --repositories-file /dev/null add /opt/apks/*.apk
jq -n '6 * 7'
tree -L 1 /opt
ed --version
exit
```

`exit` runs the OpenRC shutdown, syncs the disk, remounts it read-only and powers off. Boot the same disk again to use the installed `ed`, `jq`, `oniguruma` and `tree` packages. To boot it on Linux, pass `--linux-image "$HOME/keruba-oracle/x86_64/guestbin/bzImage"`. The serial Linux reference has a VirtIO RNG so `jq` can get entropy during early boot. Neither serial profile attaches a network device.

## Verify persistence and interchange

```sh
out=target/integration/x86-alpine-check
python3 -B compat/x86_64/alpine/check.py "$out" --disk "$base"
python3 -B compat/x86_64/alpine/check.py --review "$out"
python3 -B -m unittest compat.x86_64.alpine.test_alpine compat.alpine.test_check
```

The runner uses the [same six-boot disk exchange as the AArch64 fixture](../../alpine/README.md#repeat-the-disk-exchange) at one and four CPUs. It starts from a pristine base for each CPU count, checks local package installation and removal by both kernels and verifies package files, musl dependencies, OpenRC services and boot history. It records the QEMU invocations, kernel digests, serial bytes and disk digests. The review reconstructs the commands and runs `e2fsck -fn` on private copies of the retained filesystems. Select one CPU count with `--cpus 1` or `--cpus 4`, or supply an existing Keruba `--kernel` built with `--x86_64 --disk`.

## Check musl program loading and private mappings

Prepare the inputs with Clang, LLD or Rust's `rust-lld`, the pinned minirootfs archive and the same offline formatter. The preparation builds a PIE, two shared libraries and a freestanding mapper. It links the dynamic programs against Alpine's pinned musl and places them on a separate read-only ext4 disk.

```sh
inputs=target/integration/x86-alpine-program-inputs
python3 -B compat/x86_64/alpine/programs.py --prepare "$inputs"
```

You can copy the prepared directory to the x86-64 KVM host. Use two Keruba builds and the pinned Linux reference to run both probes at one and four CPUs.

```sh
out=target/integration/x86-alpine-programs
disk_kernel=$(scripts/linux_build.sh --x86_64 --disk)
mapper_kernel=$(scripts/linux_build.sh --x86_64)
linux="$HOME/keruba-oracle/x86_64/guestbin/bzImage"
python3 -B compat/x86_64/alpine/programs.py "$out" --inputs "$inputs" \
  --kernel "$disk_kernel" --mapper-kernel "$mapper_kernel" --linux-image "$linux"
python3 -B compat/x86_64/alpine/programs.py "$out" --review
```

The PIE checks interpreter identity, auxiliary entries, TLS, `dlopen`, fork isolation and mapping behavior, then exits with status 73. The freestanding mapper checks executable file data, zero fill at partial EOF, fixed private replacements and `SIGBUS` at a page beyond EOF. The [measured comparison](../../results/x86_64-alpine-programs-2026-12-31.json) records the captures from all eight boots.

## Open a local SSH console

The SSH launcher uses a temporary disk, the pinned x86-64 Dropbear tools from `guestbin/` and an ephemeral client key. OpenRC starts Dropbear with a guest-generated host key, which the launcher reads from the serial log and pins for the session. QEMU restricts networking and forwards a temporary port on `127.0.0.1`. Changes to this disk are discarded when the launcher exits.

```sh
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
python3 -B compat/x86_64/alpine/console.py --cpus 4
python3 -B compat/x86_64/alpine/console.py --check --cpus 4
python3 -B compat/x86_64/alpine/console.py --check --cpus 4 --linux
```

`--check` verifies the kernel identity, an SSH command's exit status, a PTY at `/dev/pts/0` and clean disk shutdown. For a custom artifact directory, pass `--guestbin`. To use an existing Keruba network and disk build, pass `--kernel` with a PVH ELF built with `--x86_64 --network --disk`.

To run on a Linux machine without Docker, create a keyless SSH template on a build host and copy it to the machine that will boot it.

```sh
ssh_disk="$HOME/keruba-oracle/alpine/x86_64/ssh.img"
python3 -B compat/x86_64/alpine/console.py --create-disk "$ssh_disk"
python3 -B compat/x86_64/alpine/console.py --disk "$ssh_disk" --check --cpus 4
```

The template has SHA-256 `0b56c1c177b28c152b8f521987fab5ced47fa57197977214fdcbf603e0b19c88`. The launcher verifies it and uses `debugfs` to install only the temporary client's public key on a private copy. The template contains no private keys.
