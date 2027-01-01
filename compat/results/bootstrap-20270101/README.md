# Keruba builds and checks itself

On 1 January 2027 we gave each build VM an empty work directory, Git,
a Linux Rust toolchain and cached public dependencies. Each VM downloaded
[`4f701da`](https://github.com/daeken/Keruba/commit/4f701da821f7d87465d166659cbff473e9bace20)
over HTTPS, checked the Git objects, and built its own release kernel.
The Linux build booted Keruba. Keruba built the next kernel, which did
the same thing again on a fresh disk. Each new kernel matched the Linux
build on the same architecture, byte for byte.

| Machine | Linux control | Keruba build 1 | Keruba build 2 | Release bytes | Second kernel booted offline |
| --- | ---: | ---: | ---: | ---: | --- |
| x86-64 KVM | [22.60 s](x86_64/cycle/linux.serial.txt) | [1m 43s](x86_64/cycle/first.serial.txt) | [1m 46s](x86_64/cycle/second.serial.txt) | 1,235,432 | [Rust and 51 proof runs](x86_64/cycle/boot.serial.txt) |

Times are the release builds reported by Cargo. They exclude cloning,
disk checks and proofs. The host compared both the Cargo output and the
copy at `/work/kernel` after every shutdown. It then booted the second
guest build from a copy of its own checkout, with QEMU outbound access
disabled. Inside that VM, rustc compiled a new program that printed its
architecture. Verus and Z3 ran against the same checkout.

## What the second build could do

Every one of the **51 positive proof configurations** matched the
[separate native Linux run](linux-verus.txt). The sum of **2,146**
includes repeated checks of the same code in different configurations.
This covers the [listed contracts](../../../verification/profiles.md).
Proving the whole kernel, Git, Rust and the toolchain remains open.

The [x86-64 comparison](x86_64/native/README.md) compiled the kernel
tests again on copies of the two checkout disks. The Linux and Keruba
executables matched byte for byte. Each ran 568 tests successfully
and ignored 15.

The [five memory suites](x86_64/memory/README.md) then exercised the
same test cases as Linux on separate copies of the checkout. They
rejected 35 incorrect variants and passed 147 native tests. These
overlap with the runs above.

## Check the evidence offline

From the repository root, with Python 3.11 or newer, run

```sh
python3 -B compat/results/bootstrap-20270101/check.py
```

The checker requires the pinned source, release digests, startup
arguments, guest commands, per-command exit status, proof results and
clean read-only ext4 reports. It connects the separate native test
runs to the disks and kernels from the original builds. The
[x86-64 record](x86_64/cycle/record.json) uses the original schema
defaults of x86-64 and KVM. The [manifest](x86_64/cycle/tools.json)
lists the guest files, symlinks and tool hashes.

The records contain text and checksums. The original VM disks and
binaries are outside Git. The checker cannot authenticate the original
machine or redo the byte comparisons from a log alone.
[Run the VMs](../../bootstrap/README.md) to repeat the experiment.
The host supplies QEMU, disk copies, a Linux control kernel and the
tools on the initial disk. All kernel builds run as guest processes.

## Earlier runs

The first [x86-64](first/README.md) and [Arm](arm-first/README.md)
builds and the [first 50-case guest proof run](verus-first/README.md)
are separate observations at earlier revisions. They remain unchanged.
