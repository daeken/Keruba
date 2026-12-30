# Opt-in AArch64 guest probes

`scripts/linux_smoke.py` compiles these freestanding probes and boots them as
`/init`. Add `--pty-exec` for the PTY, executable-fd, group, file I/O,
task-name and exec rollback probes. The full set runs 26 fresh boots.

```sh
python3 -B scripts/linux_smoke.py --pty-exec --kernel /absolute/path/to/Image \
  --out /absolute/path/outside/the/repository
```

The output directory contains the snapshotted kernel, ELF files, archives,
QEMU commands, raw serial and stderr bytes, hashes, and case results. The
probes are checks of the supplied image, not an automatic proof or a substitute
for the separate Linux/BusyBox paired collector. Use `--network` with the
network image to repeat the probes on the VirtIO platform with no port
forwarding.

Use `--cpus 2`, `--cpus 3` or `--cpus 4` to run under multithreaded TCG.
For example, these commands need no Linux image or external BusyBox binary.

```sh
bash scripts/linux_build.sh
python3 -B scripts/linux_smoke.py --cpus 4 --pty-exec --kernel target/linux/image/Image
```

With `scripts/linux_check.py --smp`, the same programs run with one and
four CPUs. Adding `--network` repeats them on the VirtIO image. Each
successful launch requires the exact guest bytes and wait status, plus
the requested CPU count, one counter row per CPU, zero outstanding
contexts and all workers parked. Boot refusal checks still require the
exact refusal before worker startup. The [separate paired tests](../../docs/smp.md)
exercise all processor counts and shutdown with outstanding contexts.

`exec-rollback` checks the kernel's fixed-size memory pool. The candidate
image needs one code page followed by 64 MiB of zero-initialized data.
It cannot fit while the caller is live. After each of 32 `ENOMEM` returns
the caller checks its original data, close-on-exec flag, file offsets and
contents. A smaller exec then succeeds, closes just the flagged descriptor
and reads the next byte from the surviving one. The memory audit counts
the two complete images plus the 32 retired candidate pages and observes
all-zero reuse. The exact expected count comes from the linked ELF headers,
128 stack pages per image and one signal trampoline per image.

`file-io` checks regular-file, directory, pipe, terminal, path-only and
closed descriptors for the sync calls. It checks `sendfile` with separate
and shared positions, binary data, a pipe destination, EOF, a bad user
pointer, a nonseekable input and append mode. The C probes use
[`raw-call.h`](raw-call.h) and the same freestanding startup code.

`pty-guest` opens `/dev/ptmx`, gets the number using `TIOCGPTN`, checks the
locked slave and then opens the actual `/dev/pts/N` after unlocking. It covers
canonical input and echo, CR translation, raw bytes, synchronized FIONREAD,
shared master descriptions across dup/fork, foreground Ctrl-C to a slave in
its own controlling session, and final-close hangup, EOF and EIO. After a
child-ready handshake the parent waits 100 ms before Ctrl-C; this reduces but
does not prove the absence of a scheduling race. The FIONREAD checks first
wait for slave readability because line-discipline processing can be
asynchronous. A 5000-byte canonical line must deliver 4095 data bytes
and the newline, followed by a separate intact record.

`execat-groups` verifies supplementary groups across fork and exec, failed
`setgroups` without state change, `execveat(AT_EMPTY_PATH)` through a retained
fd after unlink, and both close-on-exec and non-close-on-exec cases.
It opens a symlink to a second hard link, renames and removes that link,
reuses the directory slot and finally removes the original. The child
`execat-helper` requires `renamed` for its task name, `helper` as argv[0]
and `/dev/fd/3` for `AT_EXECFN`.
The script case checks refusal when the interpreter would lose its
descriptor on exec. With the descriptor available, the task takes the
resolved interpreter's name and sees the script's descriptor path.
The parent mounts proc. The interpreter checks that `/proc/self/exe`
tracks a rename while its task name remains fixed. Both fd-exec cases
read the full `/renamed (deleted)` link and the executable's ELF header.
The close-on-exec case runs it again through `/proc/self/exe`. The other
uses `/proc/self/fd/3`. Both first require `AT_SYMLINK_NOFOLLOW` to fail
with `ELOOP`. A distinct argv makes an unexpected successful exec fail
the child check.

`task-name` checks the initial name, 15-byte truncation, 16-byte padded
reads, failed copies, inheritance and the parent's unchanged name after
the child renames itself. [The four-boot comparison](../shell/README.md)
runs these same ELF files as children of BusyBox on both kernels.

The other probes cover clock and interval timer behavior, anonymous mappings,
permission changes and reuse, actual access faults at the code and stack
boundaries, terminal ioctls and serial input, and failed exec/fork/vfork with
close-on-exec. They are ordinary bounded tests and do not assert Linux parity
outside their observations.

`preempt` forks two children with distinct general-register, TPIDR_EL0,
FPCR/FPSR, and SIMD sentinels. Each enters a syscall-free increment loop. The
parent sleeps for 300 ms, signals both, and joins them. The signal handler
changes the saved return PC to leave the loop and deliberately clobbers GPR,
SIMD and floating-point status/control registers; each child checks its own
restored state, TLS value and nonzero loop counter before exiting. Without
EL0 timer preemption the parent cannot complete and the host timeout fails the
case. This is a bounded observation of this schedule and signal return, not a
proof of scheduler fairness or all register states.

The `memory-reuse` case boots the frozen fixture with `keruba.audit=memory`.
Before the fixture, the linked image uses its real allocator and translation
backend to hold frame A withdrawn while mapping distinct B, then scrubs and
reissues A, checking stale authority is denied and the entire reused page is
zero. After the actual fixture exits, it drains the fixture's one code page,
128 stack pages and signal trampoline, checks all pool records are free, then
reissues the last frame under a newer lease and reads all 4096 bytes as zero.
The host checks the ordered audit lines, distinct A/B and fresh lease. These
are runtime checks on the pinned QEMU profile with the provider and hardware
operations in the trusted boundary; they are not a proof of refinement or of
SMP behavior.
