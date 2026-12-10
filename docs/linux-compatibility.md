# Initial Linux behavior reference

**Pin:** upstream Linux stable **`v6.12.121`**, commit **`9d1a0a88d90ae4f45ec1a123b0a20ffd35ae54e4`**. This is a fixed point in the [6.12 longterm series](https://www.kernel.org/category/releases.html), not a floating `6.12.y`, a distro kernel, or a security-update policy. Use the same pin for both native LP64 profiles; AArch64 is primary, x86-64 is opt-in. A change of kernel, Kconfig, machine, or oracle inputs requires a new profile revision and paired reruns, not silent reuse of results.

**Evidence now:** the upstream tag and its peeled commit were checked, the official release archive matched the published SHA-256, and the Kconfig recipe was exercised for both architectures. Both selected QEMU machine/CPU configurations initialized in a paused, no-guest check. An external validation run on 2026-12-10 then built and booted the AArch64 guest and accepted one Linux-side positive `m3-write-exit` observation with the runner described below; that run is not committed evidence, the x86-64 guest has not been built or booted, and **no Linux/Keruba differential result exists for either profile.** This pin defines the proposed experiment, not a reproduced oracle observation or a proof of Keruba. The [compatibility matrix](../compat/linux-matrix.json) records this distinction. Review of this decision and its exclusions belongs to the orchestrator with architecture and adversarial input before integration.

## Pinned virtual machines

These are offline reference guests, not Keruba boot, memory-authority, or DMA contracts. Use QEMU **11.1.4**, full-system emulation with `-accel tcg,thread=single`, one vCPU, 512 MiB RAM, serial only, no networking, no drives, no added PCI or virtio devices, no host passthrough. Boot a matching native 64-bit Linux image and external, uncompressed `newc` initramfs containing a small trusted `/init` collector and the fixture; don't use a distro rootfs. Record hashes of the QEMU executable and boot artifacts for a run.

| Item | AArch64 primary | Early x86-64 opt-in |
| --- | --- | --- |
| ABI and pages | Little-endian LP64, 4 KiB base pages, 48-bit VA config; no AArch32 | Little-endian LP64, 4 KiB base pages, four-level paging; no i386 or x32 |
| QEMU board | `virt-10.0`, GICv3, no ITS/MSI or SMMU | `pc-q35-10.0`, ACPI and PC interrupt hardware; SMM and USB off |
| CPU | `cortex-a72` | `qemu64-v1` |
| Boot | Direct Linux `Image`, QEMU-supplied FDT; ACPI, TrustZone and guest EL2 off; no UEFI or external firmware | `bzImage` via QEMU Linux boot with bundled SeaBIOS `bios-256k.bin`; no UEFI |
| Serial | PL011, `ttyAMA0`, 115200 8N1 | COM1/16550, `ttyS0`, 115200 8N1 |

The [Keruba M1 smoke](boot-contract.md) uses `virt-10.0`, the same CPU, one core and PL011, but uses GICv2 (unused by the polled M1 serial path), 128 MiB and a bare-metal ELF. Its serial marker is not Linux userspace output. No change to the M1 smoke is implied by this reference. Confirm the Keruba M2b/M3 platform, closed DMA profile and C8 independently with [the foundational contracts](contracts.md); Linux's FDT or QEMU's board name is not authority provenance in Keruba.

Launch commands for the oracle run (`IMAGE`, `BZIMAGE`, `INITRAMFS`, `LOG`, and `SEABIOS` name external files; use separate log/initramfs files per profile). `compat/run-linux-reference.py` emits exactly the AArch64 arguments below:

```sh
qemu-system-aarch64 \
  -machine virt-10.0,gic-version=3,msi=off,iommu=none,virtualization=off,secure=off,acpi=off,dtb-randomness=off \
  -cpu cortex-a72 -accel tcg,thread=single -smp 1 -m 512M \
  -nodefaults -nic none -display none -monitor none -serial "file:$LOG" -no-reboot \
  -kernel "$IMAGE" -initrd "$INITRAMFS" \
  -append 'console=ttyAMA0,115200n8 rdinit=/init panic=1'

qemu-system-x86_64 \
  -machine pc-q35-10.0,smm=off,usb=off,acpi=on \
  -cpu qemu64-v1 -accel tcg,thread=single -smp 1 -m 512M \
  -nodefaults -nic none -display none -monitor none -serial "file:$LOG" -no-reboot \
  -bios "$SEABIOS" -kernel "$BZIMAGE" -initrd "$INITRAMFS" \
  -append 'console=ttyS0,115200n8 rdinit=/init panic=1'
```

For `SEABIOS`, use QEMU 11.1.4's bundled public SeaBIOS ROM; the local package's `bios-256k.bin` SHA-256 is `ae6f6aa973aaccc143f57aa960fb035fd9de4daee4ad0cd713322f8c259e7650`. Treat a different ROM or QEMU build as a provenance change to review. Record raw console and emulator diagnostics; do not treat VM exit status, serial presence, or a timeout as user exit evidence.

## Reproduce the kernel configuration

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

Check the generated hashes against this table. For a later build, use the same container and out-of-tree `make -C "$src" O=/out/arm64 ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- Image` or `make -C "$src" O=/out/x86_64 ARCH=x86_64 CROSS_COMPILE=x86_64-linux-gnu- bzImage`. Collect the binary from `arch/arm64/boot/Image` or `arch/x86/boot/bzImage` under the respective output directory. Recheck `.config`, record the complete build inputs and resulting image hash, and keep artifacts outside the repository. The image build targets are a recipe, not a completed image build or a bit-for-bit image claim.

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

A pass is a Linux-side observation for `m3-write-exit` only. It does not run Keruba, does not make a pair or a compatibility claim, and leaves the matrix unchanged: no row becomes `match` or `mismatch`. No Linux source, headers, toolchain, Image or initramfs is committed. An independent replay on 2026-12-10 re-ran the exact recorded Image, config, QEMU and initramfs digests with the documented command and reproduced the same four frames, exit code 42 and clean power-down; that is a replay of one Linux-side observation, not a second build, not a pair and not matrix evidence. Only this positive case exists; the other `m3-*` cases and the x86-64 profile are unexercised.

## Milestones and matrix updates

- **M1**: Keruba's serial/boot smoke only. **M2a**: executable authority foundation. **M2b**: hardware-backed frame/translation/retirement foundation. These use their own architecture evidence, not Linux comparisons.
- **M3 delivery** is governed by [architecture and C8](contracts.md#c8--linux-init-fixture-at-el0-m3): one known AArch64 static Linux init ELF at EL0, a marker through the checked personality, and a controlled exit, subject to the foundation and teardown obligations. No scheduler, broad ELF/ABI conformance, real Linux PID 1 contract, or approval to run untrusted binaries.
- **M3 paired-observation claim**: the six cases below define the evidence for claiming this differential set, not additional requirements for delivery. To claim the set, report all paired matches and the intentional policy rejection separately.
- **Early x86-64**: independent QEMU boot/serial is useful but proves no Linux ABI cases. Claim the analogous fixture behavior only after a separate x86-64 paired run; it is not an AArch64 M3 dependency. A fixture executable is identical across the two kernels **on each architecture**, never across ISAs.
- Treat matrix rows as behavior-specific, not coverage units. `unknown` means no accepted result, `match` and `mismatch` require paired evidence, `unsupported` requires evidence of an explicit reviewed Keruba rejection, and `out_of_scope` defines an exclusion. Neither a reviewed rejection nor a skipped case is a Linux match. In each row, key `evidence` by profile and reference the accepted manifest(s); never promote an entire syscall family or one architecture on another case's evidence.

## Small differential plan (not yet run)

1. **Freeze the input.** Use one known ELF per architecture, built externally from project-owned freestanding fixture source and audited before admission: native little-endian LP64 `ET_EXEC`, static with no `PT_INTERP`, simple disjoint `PT_LOAD` ranges, one entry/thread, no libc, TLS, runtime relocations or vDSO dependencies. Same ELF SHA-256 on both kernels; use the native raw syscall ABI and no probe fallback. Prescribe a minimal aligned entry stack; if using a case selector, use one fixed `argv[1]` token from a closed list, not general argv/envp compatibility. Fix a valid fd 1 sink and a known closed fd for the negative run. Record the exact case inputs and mark the Linux oracle environment as unfiltered (no seccomp or syscall interception). Eventual fixtures contain no copied Linux code or headers.
2. **Separate application observations from guest transport.** Run the ELF as an ordinary child of the Linux `/init` collector, not as Linux PID 1 (Linux's PID 1 termination behavior is not the comparison). Hand the child a pipe on fd 1, drain through EOF, and collect `waitpid` status, distinguishing code from signal. Keruba runs its trusted static init fixture and reports the raw bytes accepted by the actual checked output path and the recorded `exit` transition, separately from boot/log bytes. A proposed transport is a bounded case-ID/length/base64 frame plus a typed termination frame emitted by trusted collectors; do not scrape a congratulatory serial line. Test the collector with missing/duplicate frames and timeouts; these are infrastructure failures, not expected rejections. Keep deadlines and output bounds fixed and detect writes after termination. Do not use QEMU's exit code as the fixture's exit code.
3. **Require these observables** (proposed expectations, not measured Linux results). A fixture can check its raw return and use distinct `exit` codes for checks, avoiding a dependency on tracing. Use fresh boots or equivalent clean state; a separate invocation can select each subcase of the same audited ELF.

| Matrix ID | Inputs and acceptance condition |
| --- | --- |
| `m3-static-entry` | Enter the curated ELF at its user entry with the declared stack alignment; check one initialized datum and one zero-fill datum, then raw `exit(0)` with empty stdout. Keruba evidence must establish EL0 entry, not just a privileged marker. |
| `m3-write-exit` | Raw `write` of `KERUBA M3` followed by bytes `00 0a` to fd 1. Require return 11, exactly those 11 stdout bytes with no CRLF conversion, then raw `exit(42)` observed as an exited code 42. No subsequent user continuation or output. |
| `m3-bad-fd` | Write one valid byte to a known closed fd: raw `-EBADF`, empty stdout, normal fixture exit after confirming the errno. |
| `m3-bad-range` | Write one byte from address zero (unmapped in both controlled profiles) to valid fd 1: raw `-EFAULT`, empty stdout, normal fixture exit after confirming the errno. A kernel panic or signal is not an errno. |
| `m3-unknown-number` | Issue native syscall number `0x3fffffff` (verify unassigned at the pin, not an x32-tagged number). Require raw `-ENOSYS`, empty stdout, and normal exit after checking the result, not silently succeeding. |
| `m3-deferred-call` | Use an assigned call not in the fixture ABI, e.g. `uname` with a valid writable buffer prefilled with a sentinel. Linux is expected to succeed; Keruba is expected to return raw `-ENOSYS` and preserve the entire buffer. Encode the two outcomes in distinct normal exit codes, with no stdout. Report as a policy rejection, not as oracle parity. Internal `Unsupported` does not by itself establish the Linux-facing errno. |

To record a **reproduced oracle observation**, retain a run manifest for the exact case/profile: tag and commit, archive/config/kernel/ROM/QEMU/initramfs/fixture digests as applicable, toolchain IDs, exact arguments and collector revision, bounded environment and run limits, raw logs and parsed results, and the observation repeated in a fresh Linux guest. No instrumentation may substitute for executing the fixture. A matrix `match` additionally needs the corresponding Keruba revision, launch/fixture provenance and paired observation. Byte comparisons are literal; any later normalization (e.g. addresses, times or PIDs) must be per case with raw values retained and an explicit semantic predicate. Missing results stay unknown; publish unexpected Linux outcomes rather than adjusting the comparator to make Keruba pass.

## LTP later

After the prerequisite ABI surface exists, pin an upstream [Linux Test Project](https://linux-test-project.readthedocs.io/) release and commit **outside** Keruba. Start with selected fd, memory and process tests whose prerequisites are covered (libc/loader, child lifecycle, clocks, filesystems, privilege and kernel configuration as applicable). For each selected test, record suite version, test ID, args, prerequisites, fixture/rootfs provenance and mapping to a matrix row. Run the same reviewed test on both kernels in disposable offline guests, with timeouts. No broad admission of untrusted test binaries, destructive or stress cases, or network/device tests without a separately reviewed profile. Keep pass, behavioral failure, broken/harness, and unsupported/config skip distinct (e.g. LTP `TPASS`, `TFAIL`, `TBROK`, `TCONF`). Require a passing compatible Linux baseline before treating a discrepancy as a Keruba regression. Add reviewed behavior gates, not a percentage, headline count, or a default full-suite run.

Other public references: [upstream stable repo](https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git), [kernel.org release archives and checksums](https://cdn.kernel.org/pub/linux/kernel/v6.x/), [Linux Kconfig](https://docs.kernel.org/6.12/kbuild/kconfig.html), [QEMU Arm virt](https://www.qemu.org/docs/master/system/arm/virt.html), [QEMU direct Linux boot](https://www.qemu.org/docs/master/system/linuxboot.html), [Arm ABI specifications](https://github.com/ARM-software/abi-aa), [x86-64 psABI](https://gitlab.com/x86-psABIs/x86-64-ABI), and Linux man-pages for [syscall conventions](https://man7.org/linux/man-pages/man2/syscall.2.html), [write](https://man7.org/linux/man-pages/man2/write.2.html), and [wait](https://man7.org/linux/man-pages/man2/wait.2.html). The public material guides the test; only captured behavior at the pin is oracle evidence.
