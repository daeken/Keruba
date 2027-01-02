# Building from an empty Cargo cache

At [`e98c618`](https://github.com/daeken/Keruba/commit/e98c618c523ce6a0142e4c22cc13b94c0eefd1c3)
the guest started with Git, Rust, build tools, certificates and Verus,
but no source or Cargo registry. Its hosts file contained only
`localhost`. On each architecture, the Linux control and two
separate Keruba boots used DNS and HTTPS to get the repository and
the eight dependencies in
[Cargo.lock](../../../../kernel/linux-net/Cargo.lock).
The release compilation used Cargo's offline mode. QEMU also blocked
outbound connections for the final boot and all follow-up tests.

| Machine | Linux build | First rebuild | Second rebuild | Release bytes | Offline boot |
| --- | ---: | ---: | ---: | ---: | --- |
| Arm on Apple silicon | [11.52 s](aarch64/cycle/linux.serial.txt) | [39.65 s](aarch64/cycle/first.serial.txt) | [37.64 s](aarch64/cycle/second.serial.txt) | 1,024,000 | [Rust and Verus](aarch64/cycle/boot.serial.txt) |
| x86-64 on KVM | [54.41 s](x86_64/cycle/linux.serial.txt) | [3m 25s](x86_64/cycle/first.serial.txt) | [3m 25s](x86_64/cycle/second.serial.txt) | 1,253,016 | [Rust and Verus](x86_64/cycle/boot.serial.txt) |

These are the times reported by Cargo on the test machines. They
exclude downloads, startup and proof runs. The hosts had different
loads, so the times are only a record of these runs. Each VM had one CPU,
3 GiB of RAM and a private 2 GiB ext4 disk. Each shut down cleanly
and passed all five stages of a read-only filesystem check.

The host reread every crate from the stopped disks and checked its
SHA-256 against the lockfile. It compared the kernel at the compiler's
output path and the copy at `/work/kernel`. Each rebuild matched the
Linux control for its own architecture byte for byte. The
records include the disk hashes, launch settings, crate hashes and
output digests. These are the release kernel SHA-256 values.

| Machine | SHA-256 |
| --- | --- |
| [AArch64](aarch64/cycle/record.json) | `f4e618af31a88fadd6353eed47d9048b380a1f3d77560c3790f961e3b142ef5b` |
| [x86-64](x86_64/cycle/record.json) | `a45e60155077b74a18802e40bf9a5abe036a4fc834ee0d3bb3d5071e503937c2` |

Each second-generation kernel booted offline, compiled and ran a new
Rust program and passed all **52 positive proof configurations**.
Every count matches the [independent native Linux run](linux-verus.txt).
The sum of 2,154 verified items includes repeats for different profiles.
The new [UDP batch proof](../../../../verification/datagram-batch/README.md)
checks the iteration order, addresses and return count in the send loop.
It does not cover DNS, the network stack or the whole kernel.

## Repeat the Arm run on an x86-64 host

QEMU also ran the Arm guest through software emulation (TCG) on an
x86-64 machine. It used the same [tools and base disk](aarch64/tcg/tools.json)
and the same Linux control kernel as the Apple silicon run. The three
VMs fetched new copies of the repository and all eight crates.

| Arm guest | Linux control | First Keruba | Second Keruba | Final boot |
| --- | ---: | ---: | ---: | --- |
| QEMU TCG | [18m 29s](aarch64/tcg/linux.serial.txt) | [41m 38s](aarch64/tcg/first.serial.txt) | [31m 02s](aarch64/tcg/second.serial.txt) | [Rust and Verus](aarch64/tcg/boot.serial.txt) |

The [record](aarch64/tcg/record.json) gives the same release digest.
We copied the three emulated builds back to the Mac and compared each
of them to each of the three HVF builds. **All six Arm files were
identical.** The emulated kernel also booted offline and matched all
52 proof counts. The Arm tests below used HVF.

## Rust tests on the rebuilt kernels

Each Linux and Keruba pair used copies of their own build disks.
Their library and kernel test binaries matched byte for byte. Every
test name and outcome matched as well.

| Machine | Default library | Default kernel | With disk fixtures | Total |
| --- | ---: | ---: | ---: | ---: |
| [Arm](aarch64/native/second.serial.txt) and [Linux](aarch64/native/linux.serial.txt) | 302 | 267 | [15](aarch64/ext4/second.serial.txt) | 584 |
| [x86-64](x86_64/native/second.serial.txt) and [Linux](x86_64/native/linux.serial.txt) | 307 | 270 | [15](x86_64/ext4/second.serial.txt) | 592 |

The two architectures share 577 test names. Seven are specific to
Arm and 15 to x86-64. This gives **599 distinct names** across both,
including the fixture tests. Differences include page-table layouts,
x86-64 signal frames and the VirtIO PCI transport.

The first Arm run passed 569 tests but the terminal clipped the
command at 160 columns. The reviewer rejected that log. The rerun
used the same Rust test settings and the default output format.

The [Arm](aarch64/ext4/record.json) and [x86-64](x86_64/ext4/record.json)
fixture runs started from the stopped test disks and supplied ten
input images. The existing library binary then passed exactly the
15 tests set aside in the first run. Every one of the eleven output
images matched across all four guests. We compared the files directly
as well as checking the hashes. Five passed immediate filesystem checks.
Six captured interrupted journal transactions. The
[x86-64 recovery comparison](x86_64/recovery/README.md) then booted
the six snapshots on Linux and Keruba. All twelve boots passed. Two
more boots checked that Linux could read a file after Keruba recovered
a Linux write and added a file of its own.

## Change a line, boot it, then undo it

On a private disk for each architecture, Keruba changed the version
line in `kernel/linux/src/system.rs` and rebuilt offline. We booted
the modified kernels, read the new labels from `uname -v` and
`/proc/version`, then used Git inside each guest to restore the file.
The next two builds recovered every byte of the original releases.
Both original kernels booted with a clean checkout.

| Source edit | Reported by the modified kernel | Restored release |
| --- | --- | ---: |
| [Arm](aarch64/edit/edit.serial.txt) | [`Keruba rebuild f5d3013e103ef2ca`](aarch64/edit/restore.serial.txt) | [1,024,000 bytes](aarch64/edit/boot.serial.txt) |
| [x86-64](x86_64/edit/edit.serial.txt) | [`Keruba rebuild 3d1315d28d049818`](x86_64/edit/restore.serial.txt) | [1,253,016 bytes](x86_64/edit/boot.serial.txt) |

The [full-history follow-up](../history/README.md) also ran the
repository's Git checker inside a newly built kernel.

## Linux comparison

Both rebuilt kernels matched the positive Verus counts from the
[full Linux run](../../../../verification/results/e98c618.json).
The x86-64 kernel built in Keruba then booted offline under KVM to
[run the full suites](x86_64/linked/record.json). Every native test
name and every deliberately rejected change matched the [Linux case
lists](linux.json), including repeated cases. The 38 linked suites
recorded **1,802 verified items, 1,399 rejected variants and 951
passing tests**. The positive bootstrap above repeats some proofs in
different configurations, so its total is larger.

The [standalone checks](x86_64/linked/standalone.serial.txt) also
matched, including 52 Rust tests, 33 tool tests, 13 compiler checks
and the arithmetic proof. The [futex wake suite](x86_64/linked/futex-wake.serial.txt)
alone checked 272 items and rejected 490 changes in the guest.

These results combine seven batches on the same kernel and disk.
The initial futex wake VM failed its filesystem check. We discarded
that incomplete result and reran the suite from a fresh disk copy.
Every accepted boot shut down cleanly and passed its own read-only
ext4 check. The [offline checker](../check.py) validates the recorded
launches, serial transcripts and filesystem reports against the
pinned Linux control. It can run without a VM.

### The Arm run in one boot

The [self-built Arm kernel](aarch64/gate/second/record.json) ran the
entire repository command in one boot. The [Linux control](aarch64/gate/linux/record.json)
used a separate VM, also in one boot. Both machines used one virtual
CPU, 3 GiB of RAM, HVF and a copy of their own build disk. The guests
had no outbound network access. The Keruba session took 33,768 seconds,
about 9 hours and 23 minutes. An earlier Arm attempt was interrupted.
The successful session started the verification command again from the
beginning. No partial results were combined.

The [Keruba transcript](aarch64/gate/second/serial.txt) and
[Linux transcript](aarch64/gate/linux/serial.txt) match the same
[case lists](linux.json) used for x86-64. All 38 linked suites,
including repeated tests and all 1,399 expected rejections, matched.
The standalone checks also matched. Both guests checked the Git
repository before and after running the command. Both shut down cleanly
and passed the [Keruba](aarch64/gate/second/e2fsck.txt) and
[Linux](aarch64/gate/linux/e2fsck.txt) filesystem checks.

This is a test of the checkout at `e98c618`. Newer kernel changes
and newer proof suites need independent runs. See the [one-boot
procedure](../../../bootstrap/README.md#run-the-entire-verifier-command-in-one-boot)
and run `python3 -B compat/results/bootstrap-20270101/check.py --git`
from the project root to check the saved runs.

## Reproduce the comparison

Use the current [runner](../../../bootstrap/README.md#start-with-an-empty-cargo-home)
and supply the exact revision and tree below. Use the pinned Rust
1.100.1 and Verus release. The compiler, initial Linux image, verifier,
solver and host remain trusted inputs. This builds Keruba itself.
It does not build Rust or Verus from source.

```sh
commit=e98c618c523ce6a0142e4c22cc13b94c0eefd1c3
tree=65c40e2589c0eeb5c89ceb254d186116703b1b11
```

To check all the saved records offline from the repository root, run
`python3 -B compat/results/bootstrap-20270101/check.py`. In a full Git
clone, add `--git` to compare the inputs and source edits to the local
Git objects. The
[earlier cached builds](../README.md) remain separate.
