# x86-64 smoke fixtures

Build the freestanding Linux executables with Clang and LLD on macOS or Linux.
The build uses no libc or cross sysroot.

```sh
python3 -B compat/x86_64/smoke/build.py --out /tmp/keruba-x86-probes
```

Pass fixture names after `--out` to build a subset, such as `pipe preempt`.
`--clang` and `--ld` select explicit tool paths. By default the builder uses
`clang` and looks for `ld.lld`, `lld`, or the Rust toolchain's `rust-lld`.
The output directory contains one `<name>.elf` per fixture and its object files.

The probes use the same names, success markers and archive inputs as the
[AArch64 smoke suite](../../smoke/README.md). `exec` and `execat-groups` need
their respective helper installed as `/helper`. `pty-guest` needs `/dev/ptmx`
and a `/dev` directory. Run the main executable as `/init` with only standard
descriptors open. `exec-rollback` expects Keruba's fixed memory pool. `tty-input`
needs the canonical and raw serial input phases from the existing suite.

The shared C probes keep their original source. A header translates their raw
calls to the x86-64 syscall ABI, including the native signal restorer. The
architecture-specific signal and preemption probes check restored x86-64
general registers, FS base, SSE and x87 state.
