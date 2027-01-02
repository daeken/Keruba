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
| AArch64 HVF | [45.15 s](aarch64/cycle/linux.serial.txt) | [4m 03s](aarch64/cycle/first.serial.txt) | [3m 00s](aarch64/cycle/second.serial.txt) | 1,011,712 | [Rust and 51 proof runs](aarch64/cycle/boot.serial.txt) |
| x86-64 KVM | [22.60 s](x86_64/cycle/linux.serial.txt) | [1m 43s](x86_64/cycle/first.serial.txt) | [1m 46s](x86_64/cycle/second.serial.txt) | 1,235,432 | [Rust and 51 proof runs](x86_64/cycle/boot.serial.txt) |

Times are the release builds reported by Cargo. They exclude cloning,
disk checks and proofs. The host compared both the Cargo output and the
copy at `/work/kernel` after every shutdown. It then booted the second
guest build from a copy of its own checkout, with QEMU outbound access
disabled. Inside that VM, rustc compiled a new program that printed its
architecture. Verus and Z3 ran against the same checkout.

The [first complete empty-cache run](cold-first/README.md) also used
guest DNS and downloaded every locked crate. The
[next revision](cold/README.md) added a UDP proof and a comparison of
each Rust test by name. Both rebuilt kernels matched the full Linux
proof results, including every expected rejection. Arm ran [the whole
verification command in one boot](cold/README.md#the-arm-run-in-one-boot).

## What the second build could do

Every one of the **51 positive proof configurations** matched the
[separate native Linux run](linux-verus.txt). The sum of **2,146**
includes repeated checks of the same code in different configurations.
This covers the [listed contracts](../../../verification/profiles.md).
Proving the whole kernel, Git, Rust and the toolchain remains open.

On separate copies of the checkout disks, both rebuilt kernels compiled
their own test executables. Both the library and kernel test binaries
matched their architecture's Linux controls byte for byte. The default
test runs passed [560 on AArch64](aarch64/native/README.md) and
[568 on x86-64](x86_64/native/README.md), with 15 ignored on each.

With the missing filesystem fixtures, the same binaries passed all
15 additional tests. This brings the totals to [575 on Arm](aarch64/ext4/README.md)
and [583 on x86-64](x86_64/ext4/README.md). Every one of the eleven
output images matched byte for byte across both architectures and
both kernels. On x86-64, Linux and Keruba each booted a copy of the
six interrupted filesystems. Including a separate handoff, the
recovery comparison passed [all 14 boots](x86_64/recovery/README.md).

The [five memory suites](x86_64/memory/README.md) then exercised the
same test cases as Linux on separate copies of the checkout. They
rejected 35 incorrect variants and passed 147 native tests. These
overlap with the runs above. The [standalone scripts](x86_64/standalone/README.md)
on the same kernel passed another 52 Rust tests and 33 tool tests.
All 13 compiler checks produced the expected Rust diagnostics.

The [full Linux control](../../../verification/results/4f701da.json)
ran 37 linked suites at the same revision. The Linux verifier counts
agree with the offline boots on both architectures. Every named case
in the five x86-64 suites and the standalone checks matches the
[Linux case lists](linux.json). The other linked suites in this Linux
run have positive guest results only at this revision.

## Changing the source inside Keruba

At `3f38da8` a fresh x86-64 bootstrap produced the same release kernel.
We then [changed its version](full/x86_64/README.md) in the checked-out
source and booted the result. Git and Cargo running inside that kernel
restored the original version and reproduced the original bytes.
The modified and restored boot logs are part of the offline check.
The guest's positive verifier runs also match the [37 linked suites and
standalone checks](full/linux.json) in the [Linux control](../../../verification/results/3f38da8.json).
This comparison covers verifier counts. The detailed Linux file also
records individual mutation and test names for comparison with guest runs.

The [full-history run](history/README.md) used both self-built kernels
to clone all 822 commits, rebuild once more and run this checker inside
the guest. Both reproduced the Linux report on the earlier results.

## Check the evidence offline

From the repository root, with Python 3.11 or newer, run

```sh
python3 -B compat/results/bootstrap-20270101/check.py
```

With a full Git clone, add `--git` to run `git fsck`, check each
commit's root tree and read the pinned lockfiles and build scripts
from the local object database. This also reconstructs the source
edits and checks their SHA-256 values, the line numbers and both
Git object IDs shown by the guest diffs. The first build disks used
scripts later published in [`86a2db5`](https://github.com/daeken/Keruba/commit/86a2db5222f38dbb92139017c26bcfd42e4afe58).
The later disks used scripts from their recorded source revisions.
Neither mode fetches objects or starts a VM.

The checker requires the pinned source, release digests, startup
arguments, guest commands, per-command exit status, proof results and
clean read-only ext4 reports. It connects the separate native test
runs to the disks and kernels from the original builds. The
[x86-64 record](x86_64/cycle/record.json) uses the original schema
defaults of x86-64 and KVM. The [manifest](x86_64/cycle/tools.json)
lists the guest files, symlinks and tool hashes.
The [Arm record](aarch64/cycle/record.json) also includes the hash
before removing a trailing space from the Linux boot log. The
[Arm manifest](aarch64/cycle/tools.json) lists tool and package versions.
The Arm builds used Apple hardware virtualization. The additional Arm
test runs used software emulation.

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
