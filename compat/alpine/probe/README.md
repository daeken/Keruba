<!-- SPDX-License-Identifier: MIT -->
# Alpine AArch64 dynamic-linking probe

The probe links a PIE against the musl loader from the SHA-256-pinned Alpine
3.25.1 minirootfs. A linked shared object and a separately `dlopen`ed shared
object both contain TLS. The guest compares the kernel-supplied
program headers and entry to the PIE's own ELF header. It also checks
that the loader is a distinct AArch64 ELF, that `AT_EXECFN` and
`/proc/self/exe` identify the main program, and that UIDs and GIDs match
their auxiliary entries. It checks BSS and TLS, dynamic calls, fork isolation and exit status, `MAP_FIXED` replacement, and SIGBUS on
an access beyond a file-backed mapping. A successful probe exits with status 73.

The runner requires the pinned archive used by `compat/alpine/fixture.py`,
Clang, `ld.lld` or Rust's `rust-lld`, the pinned Docker image used by that
fixture, and `qemu-system-aarch64`. It does not download anything. From the
repository root, run with a **new** output directory.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
python3 -B compat/alpine/probe/run.py target/alpine-probe/example \
  --kernel "$(scripts/linux_build.sh --disk)" \
  --linux-image ~/keruba-oracle/6.12.121/out/Image --cpus 4
```

Use `--cpus 1` to run the single-CPU case, and `--timeout` to set the per-guest
QEMU timeout in seconds (default 60, maximum 300). The runner makes a separate read-only
image and retains `linux/serial.bin` and `keruba/serial.bin` plus QEMU stderr.
It requires one exact contiguous block of probe output and the observed shell
status. Terminal echo cannot supply either. A nonzero runner status indicates a
failed or incomplete case. Existing output directories are never overwritten.

Other callers may load `build.py` with `runpy` and call `build(out, archive)`
with a new output directory. The function returns guest-relative paths mapped to bytes
for the executable and two libraries. Image creation is separate from that API.
The host-only oracle and overwrite checks can be run with
`python3 -m unittest compat.alpine.probe.test_probe -v`.
