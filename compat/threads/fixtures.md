# Prepare thread gate fixtures offline

Run the fixture builder from the repository root on the macOS development
host. It creates thirty-one Ubuntu Base images and one Alpine image for a single
guest architecture. The gate uses the same inputs for both kernels.

## Cached inputs and tools

- Python 3.11 or newer and Docker Desktop with access to the checkout and
  output directory. Docker must support the selected Linux platform.
- The locally cached [pinned Debian compiler images](build.py) and the
  selected `arm64-debs` or `amd64-debs` package cache. The default cache
  root is `target/integration/amd64-20261231/ltp`. Use `--toolchains DIR`
  to point to a cache prepared with the [LTP tools](../ltp/README.md#prepare-the-images).
- The pinned Ubuntu Base 26.04.1 archive and BusyBox for the guest
  architecture. See the [Arm instructions](../ubuntu/README.md#start-a-shell)
  and [x86-64 instructions](../x86_64/ubuntu/README.md#smaller-images).
  The Ubuntu image builder uses the cached formatter for the host
  architecture. On Apple Silicon, that formatter is the Arm Debian image.
- Clang and either `ld.lld` or the repository Rust toolchain's `rust-lld`,
  the pinned Alpine 3.25.1 minirootfs for the guest architecture, and the
  pinned `musl-dev-1.2.5-r14.apk`. The [Alpine thread builder guide](../alpine/threads/README.md#build-from-the-offline-cache)
  lists the input paths. Use `--archive FILE`, `--headers FILE`, or
  `--clang COMMAND` to override the corresponding locations.
  The x86-64 Alpine formatter also needs its own
  [pinned Debian image](../x86_64/alpine/base.py).

Cache the inputs before invoking the command. The original builders
verify the pins and run their containers without network access or image
pulls. Allow space for 7 GiB of logical image data and temporary formatter
files. Build each architecture into a separate new directory.

```sh
arch=aarch64                    # or x86_64
fixtures="target/integration/thread-gate-$arch/fixtures"
python3 -B compat/threads/fixtures.py "$arch" "$fixtures"
```

The output contains `native.img`, `exit.img`, `sync.img`, `process.img`,
`requeue.img`, `procfs.img`, `ioprio.img`, `cpu.img`, `affinity.img`, `limits.img`,
`release.img`, `files.img`, `tid.img`, `vm.img`, `robust.img`, `wake.img`,
`failed.img`, `interrupt.img`, `arguments.img`, `fdshare.img`, `locks.img`, `clone3.img`,
`atfork.img`, `capacity.img`, `nice.img`, `policy.img`, `itimer.img`, `fault.img`,
`fenv.img`, `wake-op.img`, `futex2.img` and `musl.img`. Each is read-only.
The command prints its SHA-256 hash when all thirty-two builds succeed. A builder
failure stops the sequence and leaves the output directory empty. Use a
new destination on retry.

## Transfer to the QEMU host

Create a new destination directory on the QEMU host. Copy all thirty-two
images together, keeping their names and read-only modes. For example,
set `QEMU_HOST` and `QEMU_FIXTURES` to that host and directory.

```sh
rsync -aS "$fixtures/" "$QEMU_HOST:$QEMU_FIXTURES/"
```

On the QEMU host, run `(cd "$QEMU_FIXTURES" && sha256sum *.img)` and
compare each digest to the preparation output. Pass that directory as
`--fixtures` to [the thread gate](gate.py) for the same architecture. Use
`--part native` to run the thirty-two fixture suites independently.
