# The first Xavier kernel built on the Xavier

On January 2, 2027 UTC, a physical Jetson AGX Xavier running Alpine 3.25.1
under Keruba `1115167` built a Xavier kernel at `57aae0e`. Two Alpine AArch64
Linux builds matched its ELF and Image byte for byte. The Image booted Alpine
twice from a writable ext4 disk in QEMU. The first physical CBoot run
entered Keruba and stopped at eMMC CMD1 before mounting the root filesystem.

## Native build and Linux comparisons

The board build used the clean checkout at `/mnt/fresh`, Cargo home
`/opt/cargo` and target directory `/opt/board`. The checkout reported commit
`57aae0ed3a0474c4052e159e0310284ed0e15bfe` and Git tree
`2d7b5b1f0f37702b319c70096cf5741f54ed2984`. It used Rust and Cargo 1.100.1
on `aarch64-unknown-linux-musl`, with Alpine LLD 23.1.6 selected through a
rustc wrapper. Cargo recorded 84m 27s. Shell timing recorded 1h 24m 29s
elapsed, 4m 36.83s user and 1h 19m 14s system.

| Board output | Bytes | SHA-256 |
| --- | ---: | --- |
| Image | 12,435,568 | `42b3f7e95e4da096e6cc7d97adc1a9404646b37774d7e3ef2802d47ddc8f1143` |
| ELF | 12,712,416 | `a78f221d6c54eb20d8b36c45915095e07c9e79d7566bd3255415f3b4eb64612d` |
| Build log | 588 | `b3575df2b99f861987e3f0ae113177cc508fb3bd0274b466d2cca93f8d160cee` |

Both matching Alpine controls used the same revision, verified Rust packages,
source path and Cargo home. The first used the board's Alpine LLD 23.1.6
wrapper and took 21.91s. The second used bundled rust-lld 23.1.5 for host
tools and the configured target linker and took 20.31s. An earlier Alpine
control built the same revision from `/src` with a different build setup. It
took 34.77s and produced a different ELF and Image. The measured matches
cover the two path-matched configurations.

For a rebuild, populate `/opt/sdk` with the [verified Rust packages](../record.json),
including LLVM tools, and seed the locked dependencies in `/opt/cargo`.
The board kept Alpine LLD and its runtime libraries under `/opt/linkroot`.
It used this launcher as `/opt/ld.lld`.

```sh
#!/bin/sh
export LD_LIBRARY_PATH=/opt/linkroot/usr/lib:/opt/linkroot/lib
exec /opt/linkroot/usr/bin/ld.lld "$@"
```

Cargo used this rustc wrapper as `/opt/lld`.

```sh
#!/bin/sh
rustc=$1
shift
for arg do
    case "$arg" in
        --target|--target=*)
            exec "$rustc" "$@" -Clinker=/opt/ld.lld -Clinker-flavor=ld.lld
            ;;
    esac
done
exec "$rustc" -Clinker=/opt/ld.lld -Clinker-flavor=ld.lld \
    -Ctarget-feature=+crt-static -Clink-self-contained=yes "$@"
```

```sh
cd /mnt/fresh
git rev-parse HEAD 'HEAD^{tree}'
git status --porcelain
export PATH=/opt/sdk/lib/rustlib/aarch64-unknown-linux-musl/bin:/opt/sdk/bin:$PATH
export CARGO_HOME=/opt/cargo CARGO_TARGET_DIR=/opt/board
export CARGO_BUILD_JOBS=1 TMPDIR=/opt RUSTC_WRAPPER=/opt/lld
time cargo build --offline --locked --release --target aarch64-unknown-none-softfloat \
    --bin keruba-linux --manifest-path kernel/xavier-net/Cargo.toml \
    --features xavier-root,paired \
    --config 'target.aarch64-unknown-none-softfloat.rustflags=["--remap-path-prefix=/opt/cargo=/cargo"]'
elf=$CARGO_TARGET_DIR/aarch64-unknown-none-softfloat/release/keruba-linux
llvm-objcopy -O binary "$elf" /opt/Xavier.Image
sha256sum "$elf" /opt/Xavier.Image
```

## Two QEMU disk boots and the physical attempt

QEMU `virt` started the exact board-built Image with four CPUs and a private
copy of the 64 MiB Alpine fixture as writable ext4 on `/dev/vda`. Both boots
reached Alpine with CPUs `0-3` online, kept 20 child processes live, passed
the resolver and Ethernet ping checks, and powered down cleanly. Boot one
wrote and synced the marker. Boot two recovered it from the same disk copy.
The source fixture and the input Image kept their original hashes.

At 03:20:48 UTC, CBoot loaded the same Image from the test entry on the
physical Xavier. The [original kernel serial excerpt](first-attempt.bin)
records SDMMC4 CMD1 with interrupt status `98305`, followed by
`Keruba boot refused eMMC root errno 5`. The later writable eMMC success
used the Mac-built FIX kernel at `46652f8`. [Physical boot results](../../emmc-root/README.md)

## Evidence and replay

An app update detached the build console after a shell prompt at 02:16:31
UTC. The serial session reattached at 02:18:52 UTC, before the later USB
reconnect. The saved receive segments join at byte offset 95,925. Serial
emitted while detached is unknown. The [public excerpts](transcript.txt)
mark cuts and omit local console details, paths and network addresses.

[The record](record.json) lists the saved outputs, original capture digests,
both QEMU serial digests and the disk digests after each QEMU boot.
The checker validates the published evidence and accepts optional saved
build outputs and original QEMU streams. The Image, ELF and raw build
console are stored separately.

```sh
python3 -B compat/results/xavier-20270101/native-build/board/check.py
```

Run both disk boots on a saved Image and a fresh
[Alpine ext4 fixture](../../../../xavier/alpine_ext4.py) with the replay
script. The output directory must be new.

```sh
python3 -B scripts/xavier_root.py --kernel /path/to/first-xavier.Image \
    --smoke /path/to/alpine.ext4 --cpus 4 --out qemu-xavier-replay
```
