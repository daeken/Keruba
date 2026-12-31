# Linux behavior reference

Both native LP64 profiles use upstream Linux stable **v6.12.121** at
`9d1a0a88d90ae4f45ec1a123b0a20ffd35ae54e4`. This is a fixed reference in
the [6.12 longterm series](https://www.kernel.org/category/releases.html).
Changing the kernel, configuration, machine or oracle inputs requires a
new paired comparison. Each architecture has its own binaries and results.

## Measured x86-64 behavior

The [q35 profile](x86-linux.md) runs native static x86-64 programs in
ring 3. Linux uses a `bzImage` and Keruba uses a PVH ELF. The paired
runs share an initramfs, device configuration and CPU count. Each uses
the same 21 batch cases and exact interactive transcript as the ARM
profile, with architecture-specific process entry, syscall numbers and
terminal device. The six SMP programs check affinity, process turnover,
job control, register state and shutdown on two, three and four CPUs.
The migration check includes x87 state, XMM0–15, MXCSR and FS and GS
bases. SSH and persistent storage have their own device profiles.

Use the [native build and review instructions](../compat/x86_64/README.md#run-and-review-both-complete-suites)
to reproduce the comparisons. See the [observations](../compat/results/README.md#x86-64-on-q35)
for counts, source revisions, tool digests and observed Linux console
variation. The [matrix](../compat/linux-matrix.json) limits each claim to
its named behavior. The earlier [x86 boot probe](x86-boot-contract.md)
uses a different machine and has its own acceptance criteria.

## Measured AArch64 behavior

The [Alpine profile](../compat/alpine/README.md) tests dynamic loading
and OpenRC on one and four CPUs. The two kernels share a bootable
ext4 image and exchange package database changes. Each disk boot checks
its own kernel name and CPU count, then the same userspace and service
state for that stage. The program checks use identical user binaries
on both kernels. See the [scope and evidence](../compat/results/README.md#alpine-on-aarch64).
The existing BusyBox and x86-64 gates keep their original cases.

The [recorded comparison](../compat/results/arm64-2026-12-30.json) maps to
the finite rows in the [matrix](../compat/linux-matrix.json). The
[BusyBox corpus](../compat/m4/README.md) used one external archive for
two Linux boots and two Keruba boots. Only the kernel changed. All 21
batch cases agreed, including six M3 matches, three selected upstream
tests and three generated scripts. The raw interactive session also agreed
through Ctrl-C, a subsequent command and shell exit 7. Both kernels
accepted `getcpu`. The [multicore profile](smp.md) checks the results
after affinity changes on two, three and four CPUs.

The [six-program SMP comparison](../compat/results/arm64-smp-2026-12-30.json)
uses a separate archive. All 12 boots passed on Linux and Keruba at two,
three and four CPUs with and without VirtIO. A child preserved registers,
SIMD state, thread-local storage and floating-point controls while moving
between CPUs. In the job control case the parent stopped a child, changed
its affinity, resumed it and observed its exit. This result covers the
dedicated programs. The [development log](progress.md#multi-cpu-execution)
records the separate BusyBox comparisons and Linux echo differences.

Three further [initrd comparisons](../compat/shell/README.md) use the same
two boots per kernel. The first runs a shebang script in a system-packed
CPIO. The second follows `/init` to BusyBox, runs the init applet and
checks the PID 1 name, rewritten argv, `/proc/1/exe` link, serial terminal
and login shell.
The third runs the same freestanding task-name and executable descriptor
tests on both kernels as children of BusyBox ash. They check the fixed
name buffer, fork, group state, close-on-exec and the distinct sources
of the process name, argv[0] and `AT_EXECFN` after rename and unlink.
The helper also reads and re-executes its deleted binary through proc.
These archives have independent hashes and do not change the frozen corpus.
Another four boots use the direct login archive to compare the filesystem
transcript. The comparison checks file and directory metadata, hard-link
identity, two independent open descriptions, removal and replacement of
the file and its parent, and the path reported by the `readlink` applet.
A shell runs through a second hard link to BusyBox, renames and unlinks
it, and replaces it with a text file. Its children still resolve the
running executable through the shell's process directory and compare
the complete binary with `/bin/busybox`.

The [SSH comparison](../compat/dropbear/README.md) has a separate device
profile with a restricted loopback forward. All four boots shared one
temporary key-bearing archive. Only the kernel, host serial log and
ephemeral loopback port varied. The PTY shell saw `/sbin/dropbear`
for both PID 1 and its parent on all four boots. No general socket, networking or
authentication conformance follows from those cases. Broader Linux interfaces remain unmeasured.

Run `python3 -B scripts/linux_check.py --network --smp` with the
[local prerequisites](linux-initramfs.md) for the full set. Omit
`--smp` to run just the one-CPU profile. Add `--stress` for repeated
logins and immediate Ctrl-C. With `--smp` these extra trials use four
CPUs. Linux has occasionally reordered or omitted the Ctrl-C echo even
after the standard pause. Any difference fails the run. The runner
skips a Keruba pair if its Linux reference failed and continues the
independent checks. The [reviewer](../compat/results/README.md)
requires the full requested set of checks to pass. The run manifest
records the kernel source digests and copied images, including uncommitted
sources. Changes to either kernel or oracle inputs require new comparisons.

The [ext4 comparison](../compat/results/README.md#persistent-ext4-storage)
adds one modern VirtIO block device and starts its test clock at
2025-01-01 UTC. The two kernels share a disk across successive boots.
The [one-CPU](../compat/results/arm64-ext4-1cpu-2026-12-31.json) and
[four-CPU](../compat/results/arm64-ext4-2026-12-31.json) observations
cover both initrd-free BusyBox roots and separately mounted volumes.
They include full-disk writes, reuse after truncation, publication by
file descriptor, atomic name exchange and recovery after selected
interruptions. The [storage guide](linux-storage.md) gives the supported
formats, limits and persistence assumptions. General VFS compatibility
remains unmeasured.

## Pinned virtual machines

The offline corpus uses 512 MiB RAM, an external uncompressed `newc`
initramfs, one serial console and no drives or network devices. Start
with one vCPU. The [ARM contract](linux-initramfs.md) and [q35
contract](x86-linux.md) describe address spaces, DMA and optional devices.
Record the executable and boot artifact digests for each run.

| Item | AArch64 | x86-64 |
| --- | --- | --- |
| QEMU and accelerator | 11.1.4, `tcg,thread=single` | 9.2.1, KVM |
| ABI and pages | Little-endian LP64, 4 KiB base pages, 48-bit VA config; no AArch32 | Little-endian LP64, 4 KiB base pages, four-level paging; no i386 or x32 |
| QEMU board | `virt-10.0`, GICv3, no ITS/MSI or SMMU | `pc-q35-9.2`, ACPI and local APIC |
| CPU | `cortex-a72` | `host,-x2apic` |
| Boot | Direct Linux `Image`, QEMU-supplied FDT; ACPI, TrustZone and guest EL2 off; no UEFI or external firmware | `bzImage` via QEMU Linux boot with bundled SeaBIOS `bios-256k.bin`; no UEFI |
| Serial | PL011, `ttyAMA0`, 115200 8N1 | COM1/16550, `ttyS0`, 115200 8N1 |

The AArch64 [multicore checks](smp.md) use `-smp 2`, `-smp 3` or `-smp 4`
and `-accel tcg,thread=multi`. The board, CPU model, RAM and serial
device stay fixed. Within each BusyBox pair the kernel is the only
change. The [network profile](../compat/dropbear/README.md) adds VirtIO
devices and retains its own boot commands.

The [Keruba M1 smoke](boot-contract.md) uses `virt-10.0`, the same CPU, one core and PL011, but uses GICv2 (unused by the polled M1 serial path), 128 MiB and a bare-metal ELF. Its serial marker is not Linux userspace output. No change to the M1 smoke is implied by this reference. Confirm the Keruba M2b/M3 platform, closed DMA profile and C8 independently with [the foundational contracts](contracts.md); Linux's FDT or QEMU's board name is not authority provenance in Keruba.

The following commands show the single-CPU Linux profiles. Supply the
matching kernel and initramfs for each command. The ARM run uses a
file for its serial log. The [x86 paired runner](../compat/x86_64/check_busybox.py)
drives standard input and output for the interactive session.

```sh
qemu-system-aarch64 \
  -machine virt-10.0,gic-version=3,msi=off,iommu=none,virtualization=off,secure=off,acpi=off,dtb-randomness=off \
  -cpu cortex-a72 -accel tcg,thread=single -smp 1 -m 512M \
  -nodefaults -nic none -display none -monitor none -serial "file:$LOG" -no-reboot \
  -kernel "$IMAGE" -initrd "$INITRAMFS" \
  -append 'console=ttyAMA0,115200n8 rdinit=/init panic=1'

qemu-system-x86_64 \
  -machine pc-q35-9.2 -accel kvm -cpu host,-x2apic -smp 1 -m 512M \
  -no-user-config -nodefaults -display none -monitor none -serial stdio \
  -no-reboot -kernel "$BZIMAGE" -nic none -initrd "$INITRAMFS" \
  -append 'console=ttyS0,115200 rdinit=/init panic=-1'
```

Use the recorded QEMU firmware and a machine with KVM support to
reproduce the x86 profile. The [q35 launcher](../scripts/linux_x86.py)
also supports TCG with `qemu64` for development. Keep raw console and
emulator diagnostics. The collector records each child’s wait status
independently of guest shutdown.

## Reproduce the kernel configuration

For current x86-64 comparisons use the [native recipe](../compat/x86_64/README.md#build-the-reference-inputs)
and [output hashes](../compat/x86_64/artifacts.sha256). It builds the
Linux reference with GCC 14.2.0 and a dedicated configuration. The Debian
recipe below describes the AArch64 reference and a historical x86-64
configuration experiment. Only the ARM output of this recipe is used
in the measured profiles.

Do this in external scratch space, not in the Keruba repository. Don't copy Linux source, headers, generated tables, kernel images, or initramfs contents into Keruba. The [in-tree MIT shell recipe](../compat/configure-linux-reference.sh) invokes upstream build tools **in the external source tree**; it does not contain those tools. Start from an untouched release archive; do not use local `oldconfig`, distro defaults, or a `.config` from another profile.

From the Keruba worktree, in a shell with `curl`, `git`, `sha256sum` (or `shasum -a 256`) and Docker, fetch public source and pin the configuration host. The container is a **build host** running AArch64 Linux, not either of the test guests. `PUBLIC_CA_BUNDLE` names the host's public CA certificate bundle (e.g. `/etc/ssl/certs/ca-certificates.crt` on Debian, `/etc/ssl/cert.pem` on macOS).

```sh
repo=$(git rev-parse --show-toplevel)
scratch=$(mktemp -d)
stable=https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git
git ls-remote "$stable" 'refs/tags/v6.12.121' 'refs/tags/v6.12.121^{}'
# Annotated tag object: da50981d0dc596f463670330baee92a59aa2a020
# Peeled commit:        9d1a0a88d90ae4f45ec1a123b0a20ffd35ae54e4
curl -fL https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.121.tar.xz \
  -o "$scratch/linux-6.12.121.tar.xz"
(cd "$scratch" && echo '7b2d2012e6ec4014dd5c4762100e110bc48ee03852ca687afde8a21e85d62608  linux-6.12.121.tar.xz' | sha256sum -c -) || exit 1
docker run --rm -it --platform linux/arm64 \
  -v "$repo/compat:/recipe:ro" \
  -v "$scratch/linux-6.12.121.tar.xz:/tmp/linux.tar.xz:ro" \
  -v "${PUBLIC_CA_BUNDLE:?set to a public CA bundle}:/tmp/snapshot-ca.pem:ro" \
  docker.io/library/debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f sh -eu
```

In the container shell:

```sh
cat >/tmp/reference.list <<'EOF'
deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20261201T000000Z/ bookworm main
deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20261201T000000Z/ bookworm-updates main
deb [check-valid-until=no] https://snapshot.debian.org/archive/debian-security/20261201T000000Z/ bookworm-security main
EOF
refapt() {
  apt-get -o Acquire::https::CaInfo=/tmp/snapshot-ca.pem \
    -o Dir::Etc::sourcelist=/tmp/reference.list -o Dir::Etc::sourceparts=- "$@"
}
refapt update
refapt -y --no-install-recommends install bc binutils-aarch64-linux-gnu \
  binutils-x86-64-linux-gnu bison ca-certificates cpio file flex gcc \
  gcc-aarch64-linux-gnu gcc-x86-64-linux-gnu libc6-dev libelf-dev \
  libssl-dev make perl xz-utils
mkdir /external /out
tar -xf /tmp/linux.tar.xz -C /external
src=/external/linux-6.12.121
sh /recipe/configure-linux-reference.sh arm64 "$src" /out/arm64
sh /recipe/configure-linux-reference.sh x86_64 "$src" /out/x86_64
```

The dated Debian archive relaxes only `Valid-Until`; APT still checks signed release metadata. The script sets `ARCH`, cross prefix and a minimal make environment, seeds `defconfig` (arm64) or `x86_64_defconfig`, applies explicit settings with upstream `scripts/config`, runs `olddefconfig`, asserts the resolved values, and prints the final digest. In particular it enables built-in ELF, initramfs, console and the needed platform support, uses no embedded initramfs or forced kernel command line, disables kernel relocation randomization and debug info, and makes the ABI exclusions explicit. All other settings come from the pinned upstream seed and dependency resolution; this is not a hardened or minimal distribution. `RANDOMIZE_BASE=n` is a kernel setting, not a promise of fixed user addresses.

| `ARCH` | GCC version observed (binutils 2.40 for both) | Observed final `.config` SHA-256 |
| --- | --- | --- |
| `arm64` | `12.2.0-14+deb12u1` | `5829d0ac95989bfdd7850b9d77cabc2f80e23b0ec710bc8f19a7c6f910c32c85` |
| `x86_64` | `12.2.0-14` | `524853dd3260ba6fc97678f17bb2c3619370dfa739791cb4f6f0a4f4a8a3c6b8` |

Check the generated hashes against the table. In the same container,
build AArch64 with `make -C "$src" O=/out/arm64 ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- Image`.
Collect `arch/arm64/boot/Image` under the output directory, recheck
`.config` and record the image hash. Keep the artifacts outside Git.

### Run one Linux-side observation

`compat/run-linux-reference.py` builds the project-owned positive `m3-write-exit` fixture and its trusted initramfs collector from `compat/fixtures/`, packs a deterministic uncompressed `newc` initramfs into a fresh per-run scratch directory, boots an externally built pinned `Image`, and accepts the run only when the serial stream carries exactly these frames, once each, in order:

```text
KERUBA-ORACLE v1 begin uid=0
KERUBA-ORACLE v1 stdout len=11 eof=1 hex=4b4552554241204d33000a overflow=0
KERUBA-ORACLE v1 exit kind=exited code=42
KERUBA-ORACLE v1 end
```

It rejects a frame that is not a complete LF-terminated line (one trailing CR is tolerated); collector text outside the four exact frames (indented, re-versioned or trailing-space lines included); missing, duplicated, reordered or extra frames; any other hex string (the payload's embedded NUL and LF are required); missing pipe EOF or an overflow; any termination other than an exited code 42; kernel panic, BUG, Oops, unable-to-handle or call-trace text; anything other than exactly one complete 6.12.121 release record before the begin frame (the whole kernel line, including the `#N SMP PREEMPT` build trailer; a truncated prefix is not a record); a missing, repeated, early, non-whole-line or non-final `reboot: Power down`; an unterminated serial log or a bare CR inside a record (the serial file is read as raw bytes, never through universal-newline translation); a `.config` digest other than `5829d0ac...`; a QEMU other than 11.1.4; a host timeout; and a nonzero QEMU transport status (that always writes a failure manifest and exits 1, never an environment error); a zero QEMU status whose serial log cannot be read is an environment error (exit 3) with the same failure manifest. The QEMU status is judged before the serial log is required, so an emulator that fails before writing it is still a transport failure. Exit codes are 0 accepted, 1 a failed check, 2 host deadline, 3 unusable environment, 4 wrong invocation and 130 interrupted after QEMU was torn down. Each run writes `manifest.txt` with the runner, fixture and collector source, initramfs, fixture, raw serial and stderr logs and their digests (of the exact bytes read, or `<missing>`), config, Image and QEMU digests, the compiler identity, the exact emulator arguments, the four accepted frames, and the QEMU status kept separate from the fixture's exit code 42. SIGINT/SIGTERM/SIGHUP are deferred into a flag while QEMU runs, so an interrupt during startup or teardown still stops and reaps the emulator group before exit 130; the collector bounds the pipe drain and the post-EOF reap with one 30-second guest deadline. The manifest records `--image` and `--config` as trusted external inputs: the pinned `.config` digest identifies the reviewed recipe but cannot prove that the Image was built from it.

Host dependencies for the run: `python3`, a cross compiler command (`--cc`, default `aarch64-linux-gnu-gcc`, supplying static AArch64 glibc for the collector), QEMU 11.1.4 implementing `virt-10.0`, and the externally built `Image` with its `.config`. The runner fetches nothing and does not build the kernel; use the source and configuration recipe above. Every run gets a new scratch directory; `--workdir DIR` names only its parent and `--keep` retains it. On a host without a native cross compiler, give a pinned container (the Debian bookworm digest above, with `gcc-aarch64-linux-gnu` and `libc6-dev-arm64-cross` installed from the same snapshot) a bind mount of that parent at the identical absolute path, and pass a compiler command in which `{workdir}` (also exported as `KERUBA_WORKDIR`) is the run directory, for example `--workdir /scratch/runs --cc 'docker exec -w {workdir} keruba-oracle-cc aarch64-linux-gnu-gcc'` with the container mounting `/scratch/runs` at `/scratch/runs`. The runner never pulls or builds a container itself. Host tests for the observation parser and these conventions, with no QEMU boot, run with `python3 compat/test_run_linux_reference.py`.

This original runner observes only Linux `m3-write-exit`. Its December 10
replay reproduced the same four frames and power-down. The paired results
above use the later shared collector. No Linux sources, headers, binaries
or archives are included here.

## Milestones and matrix updates

- **M1**: Keruba's serial/boot smoke only. **M2a**: executable authority foundation. **M2b**: hardware-backed frame/translation/retirement foundation. These use their own architecture evidence, not Linux comparisons.
- **M3 delivery** is governed by [architecture and C8](contracts.md#c8--linux-init-fixture-at-el0-m3): one known AArch64 static Linux init ELF at EL0, a marker through the checked personality, and a controlled exit, subject to the foundation and teardown obligations. No scheduler, broad ELF/ABI conformance, real Linux PID 1 contract, or approval to run untrusted binaries.
- **M3 paired-observation claim**: the six cases below define the evidence for claiming this differential set, not additional requirements for delivery. All six AArch64 observations must match the Linux reference.
- **Alpine on AArch64** has separate cases for the OpenRC boot and package
  exchange, musl program startup and private file mappings. The
  [results](../compat/results/README.md#alpine-on-aarch64) cover one
  and four CPUs. All three cases remain open on x86-64.
- **x86-64** has an independent gate for the six M3 cases, BusyBox, SMP, Dropbear and ext4. Each paired fixture is byte-identical across kernels on the same architecture. Its machine code differs across architectures.
- Treat matrix rows as behavior-specific, not coverage units. `unknown` means no accepted result, `match` and `mismatch` require paired evidence, `unsupported` requires evidence of an explicit reviewed Keruba rejection, and `out_of_scope` defines an exclusion. Neither a reviewed rejection nor a skipped case is a Linux match. In each row, key `evidence` by profile and reference the accepted manifest(s); never promote an entire syscall family or one architecture on another case's evidence.

## M3 cases in the paired corpus

For `m3-write-exit` the AArch64 collector invokes the original
[400-byte fixture](../kernel/m3-fixture-probe/fixture/README.md) and the
x86 collector uses its [native counterpart](../compat/x86_64/m4/fixture.S).
The other five cases use [AArch64](../compat/m4/abi-probe.S) and
[x86-64](../compat/x86_64/m4/abi-probe.S) assembly probes.
Each runs as a child of the same architecture’s static PID 1 on
both kernels. The probe selects the case with one digit in `argv[1]` and
checks raw returns before exiting. The collector drains stdout and stderr
through EOF and records the child's actual wait status separately from
serial boot messages, guest shutdown and QEMU exit. The host checks
bounded frames, raw interactive bytes and each child's streams and status.

| Matrix ID | Inputs and acceptance condition |
| --- | --- |
| `m3-static-entry` | Enter the curated ELF at its user entry with the declared stack alignment; check one initialized datum and one zero-fill datum, then raw `exit(0)` with empty stdout. Keruba evidence must establish user entry at EL0 or ring 3. |
| `m3-write-exit` | Raw `write` of `KERUBA M3` followed by bytes `00 0a` to fd 1. Require return 11, exactly those 11 stdout bytes with no CRLF conversion, then raw `exit(42)` observed as an exited code 42. No subsequent user continuation or output. |
| `m3-bad-fd` | Write one valid byte to a known closed fd: raw `-EBADF`, empty stdout, normal fixture exit after confirming the errno. |
| `m3-bad-range` | Write one byte from address zero (unmapped in both controlled profiles) to valid fd 1: raw `-EFAULT`, empty stdout, normal fixture exit after confirming the errno. A kernel panic or signal is not an errno. |
| `m3-unknown-number` | Issue native syscall number `0x3fffffff` (verify unassigned at the pin, not an x32-tagged number). Require raw `-ENOSYS`, empty stdout, and normal exit after checking the result, not silently succeeding. |
| `m3-deferred-call` | Call `getcpu` (168 on AArch64, 309 on x86-64) with a writable destination initialized to `0x42`. Both kernels must report success and the probe must exit 0 with both streams empty. The name is historical. The [SMP probe](smp.md) checks the actual CPU and node values after migration. |

To record a **reproduced oracle observation**, retain a run manifest for the exact case/profile: tag and commit, archive/config/kernel/ROM/QEMU/initramfs/fixture digests as applicable, toolchain IDs, exact arguments and collector revision, bounded environment and run limits, raw logs and parsed results, and the observation repeated in a fresh Linux guest. No instrumentation may substitute for executing the fixture. A matrix `match` additionally needs the corresponding Keruba revision, launch/fixture provenance and paired observation. Byte comparisons are literal; any later normalization (e.g. addresses, times or PIDs) must be per case with raw values retained and an explicit semantic predicate. Missing results stay unknown; publish unexpected Linux outcomes rather than adjusting the comparator to make Keruba pass.

## Linux Test Project

[The first paired run](../compat/results/ltp-20260930/README.md)
covers 82 commands from LTP 20260930. The [profile](../compat/ltp/README.md)
lists the release, source commit, fixtures, VM configuration and reproduction
steps. The three test lists map command IDs and prerequisites to the
surfaces in [the matrix](../compat/linux-matrix.json). Only the named
programs run, each in its own disposable Ubuntu Base VM.

Treat a result as comparable only when the corresponding Linux run
passes. Keep failed assertions, setup errors, warnings, timeouts and
configuration skips separate. A setup error can prevent a test from
ever reaching the syscall it names. Use the transcripts to identify
the behavior to implement, then add a regression test for that behavior.
Retain the original run and publish subsequent measurements separately.
The results apply only to this profile. The two LTP entries in the
matrix require [a second run](../compat/results/ltp-20260930/README.md#independent-repeat)
on both kernels, including the matching Arm skip. Run
`python3 -B compat/ltp/history.py` to rebuild the comparisons from the
saved logs and check the [per-command table](../compat/results/ltp-20260930/history.csv).
General behavior outside these commands remains unmeasured.

Other public references: [upstream stable repo](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git), [kernel.org release archives and checksums](https://cdn.kernel.org/pub/linux/kernel/v6.x/), [Linux Kconfig](https://docs.kernel.org/6.12/kbuild/kconfig.html), [QEMU Arm virt](https://www.qemu.org/docs/master/system/arm/virt.html), [QEMU direct Linux boot](https://www.qemu.org/docs/master/system/linuxboot.html), [Arm ABI specifications](https://github.com/ARM-software/abi-aa), [x86-64 psABI](https://gitlab.com/x86-psABIs/x86-64-ABI), and Linux man-pages for [syscall conventions](https://man7.org/linux/man-pages/man2/syscall.2.html), [write](https://man7.org/linux/man-pages/man2/write.2.html), and [wait](https://man7.org/linux/man-pages/man2/wait.2.html). The public material guides the test; only captured behavior at the pin is oracle evidence.
