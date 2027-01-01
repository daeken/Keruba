# Scoped threads in Rust

The [program](guest.rs) uses the Rust standard library without external
crates. Three workers borrow a common start gate and barrier. Each has
a one-place job channel and a reply channel. Before a worker can take
the first job, the parent must see `TrySendError::Full` on a second
send. Once all three workers exist the parent opens the gate. If a
spawn fails, the workers already started can return without waiting
for an absent participant.

Each worker transforms 64 numbers per round for four rounds. The parent
checks each answer, verifies one barrier leader per round and joins the
workers. It then checks that every thread-local destructor ran once.
There are three batches, so each process checks 2,304 results and nine
worker lifetimes. The [console checker](check.py) computes the expected
sum independently in Python.

## First comparison

[Eight boots](../results/thread-rust-20270101/rust.json) passed at
`4860947`. For each architecture Linux 6.12.121 and the Keruba Server
candidate used the same Ubuntu Base 26.04.1 disk, once with one CPU
and once with four. Arm used QEMU TCG and x86-64 used KVM. Each boot
produced checksum **12,595,410,752** and nine destructor calls. This
checks behavior across thread lifetimes. For evidence of overlapping
CPU execution see the [image filter](../thread-phase/README.md).

Replay the [consoles](../results/thread-rust-20270101/rust) and the
shutdown checks from the repository root.

```sh
python3 -B compat/threads/record.py review --suite rust
python3 -B -m unittest discover -s compat/thread-rust
python3 -B -m unittest compat.threads.test_first_runs.ScopedRustArchiveTests
```

## Run a fresh comparison

Compile in the [source directory](.) on Linux for the guest architecture.
Both builds used the GNU target for their architecture and Rust 1.100.1
(`20ddd01716a87c0fcf06ae4752d85a4abc15bcdf`). Arm used the Bookworm
Rust container. The x86-64 host used its local Linux linker. This test
is separate from the GCC fixtures in the combined gate.

```sh
rustc --edition=2024 -O -C strip=debuginfo -Dwarnings guest.rs -o /tmp/rust-scoped
/tmp/rust-scoped 01
```

Move the executable to the fixture host. From the repository root,
prepare the [Ubuntu Base inputs](../threads/README.md#run-the-ubuntu-base-comparison).
Set `LINUX` to the matching reference image. For x86-64 use `arch=x86_64`,
the x86-64 executable, and `--x86_64` on the kernel build.

```sh
arch=aarch64
out=target/integration/rust-scoped-$arch
python3 -B compat/threads/base.py create "$arch" "$out/input" --binary /tmp/rust-scoped
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4
do
    for system in linux keruba
    do
        image=$kernel
        if [ "$system" = linux ]; then image=$LINUX; fi
        python3 -B compat/threads/base.py run "$arch" "$system" "$out/input/root.img" \
            "$out/$system-$n" --kernel "$image" --cpus "$n" --cases 01
        python3 -B compat/thread-rust/check.py "$out/$system-$n/serial.bin"
    done
done
```

Every launch uses a private disk copy. The first record pins hashes of
the source, two executables, disk images, QEMU and kernel inputs.
Capture reads each executable back from its ext4 image. Offline replay
uses the retained serial data, exit status, arguments and input hashes.
