# Linux reference fixtures

These are Linux reference inputs, not Keruba code and not evidence by
themselves. They implement the Linux side of the positive `m3-write-exit`
observation described in [the compatibility plan](../../docs/linux-compatibility.md).
Nothing here changes a [matrix](../linux-matrix.json) status: no row becomes
`match` or `mismatch` without a paired Keruba observation.

## `m3-write-exit.S`

A project-owned, freestanding AArch64 fixture with no libc, TLS, relocations,
`PT_INTERP` or vDSO dependency. It is `ET_EXEC` with one executable `PT_LOAD`
segment. It issues raw Linux syscalls only:

- `write(1, "KERUBA M3" NUL LF, 11)`;
- `exit(42)` if the raw return was 11, otherwise `exit(40)`.

The payload includes the embedded NUL on purpose: the collector's framed hex
must contain `00` and `0a`, so a text scrub or CRLF conversion cannot pass.

## `collector.c`

A trusted static AArch64 `/init` (PID 1) for the external initramfs. It forks
the fixture as its one ordinary child with a pipe on fd 1, drains that pipe
through a bounded poll loop until EOF (512-byte capture with a saturating
byte counter and an overflow flag), reaps the child under the same deadline
with `waitpid(WNOHANG)`, prints four framed lines and powers the guest off.
The 30-second guest deadline is polling, not a signal handler: on expiry, a
read error or a clock error the child is `SIGKILL`ed while it is still
unreaped, so a reused PID can never be signalled, and the blocking reap that
follows a kill is safe. A child that closes stdout and then hangs is bounded
too. It never interprets the fixture, never reads the emulator's exit status,
and never scrapes serial text.

It assumes exactly one trusted, project-owned fixture as its only child. It
is not a sandbox: it does not defend against hostile children, extra
processes, fd attacks or output crafted to confuse the frames.

Accepted frames for the positive case (exact text, in order, once each):

```
KERUBA-ORACLE v1 begin uid=0
KERUBA-ORACLE v1 stdout len=11 eof=1 hex=4b4552554241204d33000a overflow=0
KERUBA-ORACLE v1 exit kind=exited code=42
KERUBA-ORACLE v1 end
```

Any other termination (`kind=signaled`, `kind=timeout`, `kind=wait_error`),
a missing EOF, an overflow, extra or missing frames, a different hex string,
or any line containing `KERUBA-ORACLE` that is not one of these four frames
exactly is a rejected run, not a tolerated variation.

## Limits

- One case only: the positive write/exit case. Negative and deferred cases are
  not implemented here.
- Guest bound: the 30-second polling deadline covers both the pipe drain and
  the non-blocking reap, kills and reaps the child, and reports
  `kind=timeout`; the host runner stops the emulator after its own, separate
  deadline (default 120 s).
- Capture bound: 512 bytes; the expected observation is 11 bytes.
- No untrusted executable, network device, disk, shared filesystem or loader is
  involved. The initramfs holds exactly `/init` and `/fixture`.
- Building the collector needs an AArch64 cross compiler with static glibc
  (the pinned Debian bookworm digest with `gcc-aarch64-linux-gnu` and
  `libc6-dev-arm64-cross` provides one). The runner downloads nothing and
  never builds the kernel.
- Both binaries are linked with `-Wl,--build-id=none -s` so repeated builds in
  one toolchain are byte-identical; the initramfs uses fixed ownership, modes
  and mtimes, so its digest is stable for a given fixture/collector pair.

## Running one observation

```sh
python3 compat/run-linux-reference.py --image IMAGE --config CONFIG
```

Every run creates a fresh scratch directory; `--workdir DIR` names only its
parent (the default is a fresh temporary directory) and `--keep` retains it.
A container compiler must see that directory at the same absolute path as the
host: mount the parent at the identical path and let the runner substitute
`{workdir}` (also exported as `KERUBA_WORKDIR`) so the compiler's working
directory is the run directory. For a container whose `/scratch/runs` is the
host's `/scratch/runs`:

```sh
python3 compat/run-linux-reference.py --image IMAGE --config CONFIG \
  --workdir /scratch/runs \
  --cc 'docker exec -w {workdir} keruba-oracle-cc aarch64-linux-gnu-gcc'
```

Host tests for the observation parser, the usage exits and these conventions,
with no QEMU boot: `python3 compat/test_run_linux_reference.py`.
