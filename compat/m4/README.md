# AArch64 BusyBox reference

The M4 runner boots a shared external `newc` archive on the pinned Linux
reference. A paired run replays the Linux QEMU command twice with the Keruba
artifact as the only substituted guest input. The [Linux comparison](../../docs/linux-compatibility.md)
explains how this evidence maps to the M3 and BusyBox rows. The earlier
Linux-only collector remains independently runnable.

## Inputs and profile

| Input | Pin |
| --- | --- |
| Linux | v6.12.121, commit `9d1a0a88d90ae4f45ec1a123b0a20ffd35ae54e4` |
| Linux Image | `3f7de53d70a08dd6c0e82df9662562bb6165f6d6edb6612dbdbdba9f1ac48096` |
| Linux config | `5829d0ac95989bfdd7850b9d77cabc2f80e23b0ec710bc8f19a7c6f910c32c85` |
| QEMU | v11.1.4, `virt-10.0`, GICv3, Cortex-A72, 512 MiB, one vCPU with single-threaded TCG by default |
| BusyBox | Upstream 1.37.0, unmodified source, native AArch64 GCC 14.2.0-r6 and musl 1.2.5-r14 |
| BusyBox source SHA-256 | `3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4` |
| BusyBox executable SHA-256 | `825568c0ad3370d917553f5979e24086cefaf1db43fa8af362433cd10188bbf5` |
| BusyBox config SHA-256 | `010fd8684baa74f5d917ab21070208c956346f12c6210c26996a3027236f9ea3` |
| Freestanding executables | Homebrew LLVM Clang 21.1.6 and Rust 1.100.1 LLD 23.1.5 on the original host |
| Original archive SHA-256 | `bf9c49191d2fae520b67e4e9f864bd0a1bdef017310de274362f4c66e2bc506c` |

The current AArch64 archive has SHA-256
`f6abcc3dc6269c92adf03026dd194238d1f52fe1415688e00fe9cd5a3e275a3b`.
The collector pins the interactive shell to CPU 0 before exec. Its
children inherit this affinity. The batch cases, SMP probes and x86
collector keep their original scheduling. Some multithreaded TCG
Linux controls emitted the echo of Ctrl-C after the shell's new line.
Pinning keeps the shell's part of that exchange on one CPU. We still
require the original byte order, including the echo, on both kernels.
The original archive above remains the input for the historical results.

For [SMP](../../docs/smp.md), pass the same `--cpus 2`, `--cpus 3` or
`--cpus 4` option to the `linux` and `paired` subcommands. Each switches
to multithreaded TCG. The integrated `scripts/linux_check.py --smp`
builds the CPIO once and boots it twice per kernel at all four counts.
The runner checks processor counts in the boot output and worker
shutdown after collection. The 21 batch cases, interactive input,
pause before Ctrl-C and byte comparisons stay the same across counts.

BusyBox uses `make defconfig` with static linking, the x86-only SHA-1
acceleration code disabled for this AArch64 build, and the traffic control
applet disabled because Linux 6.14 headers removed the CBQ interface it expects.
Two clean offline container builds yielded identical BusyBox and config bytes.
The packaged ELF is 1,312,536 bytes, with no interpreter, dynamic table,
relocations or loadable TLS image. Its `ET_EXEC` entry is `0x4044c4`.

| Segment | Offset | VA | File bytes | Memory bytes | Alignment |
| --- | ---: | ---: | ---: | ---: | ---: |
| `PT_LOAD`, RX | `0x0` | `0x400000` | `0x136ea0` | `0x136ea0` | `0x10000` |
| `PT_LOAD`, RW | `0x13cad0` | `0x54cad0` | `0x3851` | `0x50d0` | `0x10000` |

The writable segment requires `0x187f` bytes of zero fill. `PT_GNU_STACK`
declares an RW stack, and `PT_GNU_RELRO` describes `0x3530` bytes at
`0x54cad0`. The startup code reads argc/argv from the initial stack and
aligns SP to 16 bytes. Keruba supplies argc, argv, envp and auxv including
mapped program headers and the page size. The offline profile has no
entropy device and omits `AT_RANDOM`. Only the separate network image
supplies it from VirtIO RNG. Musl sets and uses `TPIDR_EL0` for the main
thread. Guest ELF headers and tool hashes are in the generated `archive.json`.

The guest runs serial-only without a network or attached drives. The exact QEMU
argv in each run manifest disables default devices, user config, virtio MMIO
transports and fw_cfg DMA. The command line is
`console=ttyAMA0,115200n8 rdinit=/init panic=1`. The archive contains owned root
entries, a fixed mtime and one record per file, symlink or character device.
The collector supplies explicit argv and environment for every child.

## Reproduce

Run from the repository root. On the original host, the Linux inputs already
exist under `~/keruba-oracle/6.12.121/out`. To regenerate Linux, use the
[pinned build recipe](../../docs/linux-compatibility.md), then check the Image
and config digests above before running. The runner requires the recorded Image
bytes for this reference.

Obtain the official [BusyBox 1.37.0 source](https://busybox.net/downloads/busybox-1.37.0.tar.bz2)
and the Alpine v3.22 AArch64 package files listed in
[the toolchain lock](busybox-toolchain.sha256). The loop below fetches pinned
filenames. Keep the verified files in external storage for offline replay.

```sh
m4_dir="$HOME/keruba-oracle/m4-busybox"
mkdir -p "$m4_dir/inputs/apk" "$m4_dir/build"
curl -fLo "$m4_dir/inputs/busybox-1.37.0.tar.bz2" \
  https://busybox.net/downloads/busybox-1.37.0.tar.bz2
while read -r checksum package; do
  curl -fLo "$m4_dir/inputs/apk/$package" \
    "https://dl-cdn.alpinelinux.org/alpine/v3.22/main/aarch64/$package" || exit
done < compat/m4/busybox-toolchain.sha256

docker run --rm --network none --platform linux/arm64 \
  -v "$m4_dir/inputs:/m4/inputs:ro" -v "$m4_dir/build:/m4/build" \
  -v "$PWD/compat/m4:/recipe:ro" \
  alpine@sha256:4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412 \
  sh /recipe/busybox-build.sh >"$m4_dir/build.log" 2>&1
```

The OCI index selects AArch64 image
`sha256:24bb3511a0db7b5114a4aee033c65a8a4148f39b7b80a398e548546db967a36f`.
The build checks every package hash before installation and verifies the BusyBox
tarball digest before extracting it.

```sh
m4_lld="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
python3 -B compat/run-busybox-reference.py build \
  --clang /opt/homebrew/opt/llvm/bin/clang --linker "$m4_lld" \
  --busybox "$m4_dir/build/busybox" --busybox-config "$m4_dir/build/.config" \
  --busybox-source "$m4_dir/inputs/busybox-1.37.0.tar.bz2" \
  --out "$m4_dir/corpus-reproduction"

python3 -B compat/run-busybox-reference.py linux \
  --image "$HOME/keruba-oracle/6.12.121/out/Image" \
  --config "$HOME/keruba-oracle/6.12.121/out/config" \
  --archive "$m4_dir/corpus-reproduction/initramfs.cpio" \
  --out "$m4_dir/linux-reproduction"
```

For paired runs, use the reviewed kernel artifact and record its build revision
or working-tree ID. Output directories for each command must be fresh. Use the
Linux manifest that references the exact archive you want to replay.

```sh
python3 -B compat/run-busybox-reference.py paired \
  --baseline "$m4_dir/linux-reproduction/manifest.json" \
  --kernel "$keruba_image" --keruba-revision "$keruba_revision" \
  --out "$m4_dir/paired-reproduction"

python3 -B compat/test_run_busybox_reference.py
```

## Corpus and comparison

The runner records independent raw streams, both EOFs and actual Linux
`wait4` status for every batch child. PID 1, Linux powerdown and QEMU status are
separate transport observations. Use [the runner](../run-busybox-reference.py)
for literal expectations including file modes, file bytes and symlink targets.

| Cases | Exercises |
| --- | --- |
| BusyBox true, false, echo | Unmodified binary startup, exit 0, exit 1, byte-exact output |
| Six M3 cases | Static entry, frozen write/exit, EBADF, EFAULT, unknown number, getcpu |
| Files and missing path | Directory creation, binary data, redirection, chmod, symlink traversal and negative lookup. PID 1 checks directory modes, file contents, symlink target and absent path after the writer exits. |
| Pipeline | External `seq 1 50000` and `wc -l` transfer 288,894 bytes, then wait through EOF |
| Descriptors | FD 3 inherited by a separate shell, file and stderr writes, close and readback |
| Shebang and signal | Kernel script exec, argument with spaces, branching, real SIGTERM child status |
| Three upstream tests | BusyBox `ash-misc/pipefail`, `ash-misc/if_false_exitcode`, `ash-redir/redir5` |
| Generated seeds 17, 93, 513 | Deterministic positional parameters and quoting, branches, pipeline and external applet execution |
| Interactive | Launch `/bin/sh -i` on `/dev/ttyAMA0`, verify prompt and output, interrupt a foreground loop, acknowledge the tty echo, check status 130 and a second command, then exit 7 |

The upstream scripts are extracted unchanged from the verified source tarball.
Their expected stdout is checked against the upstream `.right` files during
packing. Generated scripts use the recorded seeds and `keruba-m4-script/1`
recipe. The archive manifest records every script digest and the expected
observations.

Each stream is bounded at 64 KiB. Capture uses `ppoll` to drain stdout and
stderr independently in chunks of up to 256 bytes. Chunk boundaries and
interleaving between the pipes vary with scheduling. Bytes within each stream
and each stream's EOF remain exact. Filesystem comparisons include only the
listed types, modes, contents, targets or absence of paths. File timestamps,
process IDs and boot log timing are outside the declared observations. The
interactive transcript comparison uses the exact serial bytes, including CRLF,
terminal echo and `^C`. Collector frame lines must use CRLF. Between the
collector's begin and interactive markers, the Arm Linux runner can also
recognize one complete timestamped `hrtimer: interrupt took N ns` notice
between records. It retains that line in the log and records the line
number and text in `linux_notices` for independent review. Split frames,
duplicate notices, other unframed text and changes to interactive bytes
still fail. The Keruba parser requires every batch line to be framed.
A Linux comparison failure carries the label `reference-error`. A
Keruba difference carries `mismatch`. Both stop the comparison. For a
transcript difference the runner reports the first differing byte
(counting from zero) and a short excerpt from each side. The
[failed Arm controls](../results/arm-controls-20270101.json) include
an example of each Linux terminal error and the original results.

The runner retains the full boot and powerdown logs and compares program
output separately. The deadline is 30 seconds and the serial log limit
is 1 MiB.

On both kernels the host waits at least 100 ms after observing the complete
`READY` line before sending Ctrl-C. Each boot records the observed marker and
send times using the host monotonic clock. This delay gives the foreground loop
time to start.

The live `echo-ack-crlf-v1` protocol keeps the shell in its interrupt
trap until the tty finishes echoing Ctrl-C. The trap reads one line.
Only after seeing the literal `^C` does the host send `seen\n`. The
trap restores the default handler and sends SIGINT to the same shell.
The next command must print `ALIVE seen 130` and then `1` for BusyBox
`false`. The check compares all six inputs, the full raw transcript and
the shell's exit status. The separate immediate-interrupt stress run
still exercises the unsynchronized console.

Older archive metadata selects the original loop. With standalone raw
logs use `compare --original-loop` for the original 21-case transcript
or `compare --initial` for the frozen nine cases. In
`check-20261230-08`, Linux boot 2 printed
`READY\r\n\r\n^Ckeruba$ ` after a 101 ms pause. The expected order was
`READY\r\n^C\r\nkeruba$ `. The comparison failed even though the next command
ran and the shell exited 7. The [regression test](../test_run_busybox_reference.py)
requires rejection of that reordering. Extra markers, prompts and differences
in line endings also fail.

The frozen ABI probe calls `getcpu` under its historical name
`m3-deferred-call`. Both guests must succeed and exit 0. The current
runner requires all 21 batch cases and the exact interactive transcript
to match. Its standalone diff mode can still read the previous exit-77
policy for historical captures. The [SMP tests](../../docs/smp.md)
check the CPU and node values themselves.

## Integrated run

`python3 -B scripts/linux_check.py --paired` rebuilds the current image,
produces a fresh full-corpus CPIO and runs both pairs. The
[reviewed result](../results/arm64-2026-12-30.json) identifies the exact
artifacts and records the observed cases. Add `--smp` to repeat the
comparison with two, three and four CPUs, or `--stress` for 500 immediate
Ctrl-C iterations on each direct shell. With both flags, the immediate
interrupt tests run on four CPUs.

## Earlier captures

The original Linux captures are in `~/keruba-oracle/m4-busybox/linux-corpus-1/`:
all 21 batch cases and the interactive transcript matched on two fresh boots
under the earlier line-normalizing runner. They are retained as historical
evidence and cannot serve as a baseline for the current raw-byte protocol.

The strict full-corpus Linux baseline is
`~/keruba-oracle/m4-busybox/linux-corpus-raw-delay100-v1/manifest.json`.
Both fresh boots used the original `corpus-1/initramfs.cpio` bytes, SHA-256
`bf9c49191d2fae520b67e4e9f864bd0a1bdef017310de274362f4c66e2bc506c`, and
matched all 21 cases and the exact raw interactive transcript. Its archive
manifest predates raw transcript comparison and contains an LF-form expected
transcript. The runner validates that historical metadata exactly and labels it
`legacy-lf-metadata-only`; neither kernel's captured output is normalized.

The corresponding paired manifest is
`~/keruba-oracle/m4-busybox/paired-corpus-raw-delay100-v1/manifest.json`.
Two fresh boots of frozen Keruba image
`c3dfa61a2e306bea0c7cbc81d460de8f1c8a8ebe56662483755ac0e71148d882`
matched 20 cases and the exact interactive transcript. The remaining
`m3-deferred-call` recorded the former policy difference. Linux succeeded
and the older Keruba image rejected it with the probe's exit 77.

Before the full-corpus run, fifteen paired development runs under
`~/keruba-oracle/m4-busybox/initial/paired-stress-100ms-v2-01` through `-15`
passed 30 fresh Keruba boots against the nine-case Linux baseline at
`~/keruba-oracle/m4-busybox/initial/linux-delay100-v2/manifest.json`. Each
matched eight batch cases and the interactive transcript with the same separate
policy rejection. Their manifests retain the earlier runner hash; the current
runner refuses to reuse that baseline because the explicit legacy archive
metadata check was added later. The older failed paired capture is retained.
The comparator tests exercise wrong bytes and statuses, lost EOF, unframed
output, duplicated markers, altered line endings, omissions, and both
directions of the deferred-call policy.
