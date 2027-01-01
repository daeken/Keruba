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

## Rust tests on the rebuilt Arm kernel

Linux and Keruba worked from copies of their own build disks.
Both compiled the same test executables byte for byte. The
[Linux](aarch64/native/linux.serial.txt) and
[Keruba](aarch64/native/second.serial.txt) runs passed the same
302 library tests and 267 kernel tests. The reviewer checked every
name and outcome, including 15 tests set aside for real disk images.

The first 569 passes came with an incomplete transcript. The terminal clipped
the start of a command at 160 columns. The reviewer rejected that log. The rerun
uses the same Rust test settings with the default output format.
Both complete serial transcripts are saved here.

The [fixture run](aarch64/ext4/second.serial.txt) started from the
[stopped test disks](aarch64/native/record.json) and supplied the
ten missing images. The same test executable then passed exactly
those 15 remaining tests, for **584 passes**. All eleven outputs
matched [Linux](aarch64/ext4/linux.serial.txt). Five passed immediate
filesystem checks. The other six record interrupted journal transactions for subsequent
recovery tests.

## Change a line, boot it, then undo it

On a copy of the Arm build disk, Keruba
[edited the version line](aarch64/edit/edit.serial.txt) and rebuilt
the kernel. The [edited build](aarch64/edit/restore.serial.txt)
reported `Keruba rebuild f5d3013e103ef2ca` through `uname -v` and
`/proc/version`. It restored the tracked file with Git, recompiled
and recovered the original 1,024,000 bytes. The
[restored boot](aarch64/edit/boot.serial.txt) printed the original
version and showed a clean Git checkout.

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
