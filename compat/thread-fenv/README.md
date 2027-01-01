# Floating-point state in sibling threads

The [program](pthread.c) starts two glibc workers with upward rounding
and the inexact flag set. The parent changes its own environment
before either child checks what it inherited. All three use the same
address space.

| Thread | Rounding | Inexact flag | `nearbyint(1.75)` | `nearbyint(-1.75)` |
| --- | --- | --- | ---: | ---: |
| Parent | Toward zero | Clear | 1 | −1 |
| Worker 0 | Downward | Clear | 1 | −2 |
| Worker 1 | Upward | Set | 2 | −1 |

The workers choose opposite ends of the available CPU range and swap
ends on every round. Each checks the CPU after a yield. Each takes a
thread-directed `SIGUSR1`, checks its own thread-local marker and checks
the rounding results and flag both before and after signal return.
The parent checks its own state across barrier waits and after joining
both workers. On one CPU all three threads take turns on CPU 0.

## First observations

[All eight Ubuntu Base boots](../results/thread-fenv-20270101/fenv.json)
passed on Linux 6.12.121 and the Keruba Server candidate at `4860947`.
We used one and four CPUs with AArch64 TCG and x86-64 KVM. Every boot
checked eight rounds and sixteen signal returns. This measures the
visible floating-point environment. The existing register tests for
[Arm](../smoke/smp-context.c) and [x86-64](../x86_64/smp/smp-context.c)
move separate processes between CPUs and check the individual registers.

```sh
python3 -B compat/threads/record.py review --suite fenv
python3 -B -m unittest discover -s compat/thread-fenv
python3 -B -m unittest compat.threads.test_first_runs.EnvironmentArchiveTests
```

## Rerun

Use the [Ubuntu Base and compiler inputs](../threads/README.md#run-the-ubuntu-base-comparison).
The compiler links the matching GNU math library and disables builtin
replacement of `nearbyint`. For example, build the Arm disk with

```sh
out=target/integration/fenv-arm
python3 -B compat/threads/build.py arm64 --probe fenv --out "$out"
python3 -B compat/threads/base.py create aarch64 "$out/input" --binary "$out/pthread-arm64"
```

For x86-64 use `amd64` in the compiler command and binary name, and
`x86_64` for the disk architecture. Use the normal Ubuntu Base boot
commands with `--cases 01`. Check the three program observations with
`python3 -B compat/thread-fenv/check.py "$out/keruba-4/serial.bin"`.
Archive replay also checks the initial CPU mask size, exit and shutdown.
This case runs separately from the combined thread gate.
