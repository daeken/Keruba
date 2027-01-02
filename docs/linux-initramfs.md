# The AArch64 initramfs image

This is the contract for [keruba-linux](../kernel/linux/src/main.rs) and its
opt-in [network build](../kernel/linux-net/Cargo.toml). Both run one trusted
root workload at a time on one to four QEMU CPUs. Independent processes
can run in parallel under [one dispatcher](smp.md). Threads sharing an
address space take turns unless [paired entry](smp.md#paired-user-entry)
is enabled by the Server build or `--paired`. The original M1, M2b and M3 probes
retain their own profiles and acceptance criteria.

The [disk build](linux-storage.md) adds a VirtIO block device and
persistent ext4 storage. It can also boot [Alpine with OpenRC](../compat/alpine/README.md)
directly from a raw disk.
The RAM filesystem and initramfs limits below apply to the archive path.

## Reproduce a boot

The serial shell uses Rust 1.100.1 with its locked components, QEMU 11.1.4
and Python 3.10+. The guest probes also need Clang. Inputs and raw
evidence stay outside Git. A cold checkout can reproduce the
[BusyBox binary](../compat/m4/README.md) in
`~/keruba-oracle/m4-busybox/build/busybox`. Linux itself is needed only for
the paired checks. The network build has a separate, locked, no-std
dependency graph. Fetch it once before using SSH.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
bash scripts/linux_build.sh
python3 -B scripts/linux_shell.py --kernel target/linux/image/Image
```

The serial launcher packs one executable into a new external CPIO.
`/init` points to `bin/busybox`. The [inittab](../compat/shell/inittab)
starts a proc mount, a login shell with its own session and controlling
terminal, and finally a poweroff command after the shell exits. The
[profile](../compat/shell/profile) sets the prompt and environment.
With no `--kernel` the launcher builds the current source. To retain the
archive add `--archive-out` with a new filename. Add `--pack-only` to
generate it without a compiler or emulator. Try the following in ash.

```sh
tty
ps
printf 'Keruba\n' >/tmp/message
cat /tmp/message
seq 1 50000 | wc -l
sleep 1 & wait
exit
```

For a separate boot, use a host `cpio` to package
the [shell script](../compat/shell/simple-init.sh) as PID 1. This test
runs the same archive twice per kernel. Its manifest records the exact
QEMU commands, including `-kernel`, `-initrd` and the console arguments.

```sh
python3 -B compat/shell/test_cpio.py --kernel target/linux/image/Image \
  --linux-image "$HOME/keruba-oracle/6.12.121/out/Image" \
  --out "$HOME/keruba-oracle/system-cpio-example"
```

SSH also uses the local Docker daemon to run the pinned AArch64
`dropbearkey` offline, plus the host OpenSSH tools. Follow the
[Dropbear recipe](../compat/dropbear/README.md) for the local artifacts.

```sh
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
python3 -B scripts/linux_ssh.py
```

For ordinary kernel development `bash scripts/linux_build.sh --network`
produces `target/linux/network/Image`. Add `--trace` to either build for a
separate diagnostic image that prints syscall numbers, returns and faults.
Tracing changes the console stream and is excluded from byte comparisons.

The [network manifest](../kernel/linux-net/Cargo.toml) points its library
and binary at the same sources as the serial build. Its [platform manifest](../kernel/linux-net/arch-aarch64/Cargo.toml)
compiles the shared architecture crate in that workspace. This keeps Cargo
package identities relative to the workspace. The build script remaps the
Cargo registry source path in network panic messages to `/cargo/registry/src`.
Leave the target flags from `.cargo/config.toml` in effect to reproduce
the recorded builds. The serial image still builds without registry crates.

## Ingress and physical ownership

The boot input is a raw arm64 Image. Its 64-byte header describes the text
offset and full in-memory size, including NOBITS pages. No initramfs, ELF
fixture or applet lives in the kernel. QEMU supplies the FDT address in x0
and places the uncompressed archive using `-initrd`. See the checked-in
[launch command](../compat/run-busybox-reference.py), the
[entry and vectors](../kernel/linux/src/entry.S) and the
[linker script](../kernel/linux/linker.ld).

The launcher is part of the trust boundary. It supplies one to four Cortex-A72 CPUs
with EL1h entry, translation and caches initially disabled, DAIF masked,
GICv3, PL011, PL031, physical timer and PSCI through HVC. Use the pinned
`virt-10.0` board with 512 MiB, TCG, no firmware or drives. The baseline
omits DMA-capable VirtIO devices. There is no guest attestation of the
launcher, memory topology or peripherals.

| Half-open physical interval | Use and exclusion |
| --- | --- |
| `0x40000000..0x40080000` | Loader prefix, permanently withheld |
| `0x40080000..0x44000000` | Kernel reservation. The linked image has RX text, read-only XN data, writable XN storage and guarded stacks. CPU 0 has 8 MiB, secondaries 128 KiB each and every CPU has a 32 KiB emergency stack |
| `0x44000000..0x48000000` | 16,384 separately leased 4 KiB user frames. No identity map |
| `0x48000000..0x60000000` | Privileged read-only XN input reservation, including the FDT and initrd, withheld for the entire boot |

The optional Arm `--large-root` build adds a second 64 MiB bank of
private frames at `0x4a000000..0x4e000000` and 16 MiB of shared file
frames at `0x4e000000..0x4f000000`. The Arm `--server-root` build also
reserves `0x4f000000..0x55c00000` for the VFS tables and 44 MiB of file
storage. It adds two more private banks at `0x55c00000..0x5dc00000` for a
total of 256 MiB of private memory. The 20 MiB disk writeback staging
area occupies `0x5dc00000..0x5f000000`. Another 4,095 pages at
`0x5f000000..0x5ffff000` hold immutable text snapshots. CPU 0 has a
40 MiB stack on Server.

Boot admission rejects an FDT or initrd overlapping those fixed regions.
On Server, `0x48200000..0x4a000000` can supply another 30 MiB of shared
file frames. This space starts just beyond the usual 2 MiB FDT allowance.
If either input overlaps it, the entire optional area stays read-only and
the file cache retains its original capacity. Otherwise CPU 0 removes
the read-only entries, invalidates the old translations and installs
writable, non-executable entries before starting any secondary.
Only CPU 0 maps shared file frames and the VFS areas in its privileged map.
Private banks have no identity mapping. The [descriptor proof](../verification/retirement/README.md)
covers private frame words in the one-, two- and four-bank builds.
The boot checks, shared mappings and hardware interpretation need
separate evidence.

The bootstrap first establishes the fixed privileged mappings and range
checks the FDT header and declared size before reading through them.
[The parser](../kernel/linux/src/fdt.rs) requires one available memory bank,
an empty reserve map, no reserved-memory children and chosen initrd bounds.
Memory status must be absent, `ok` or `okay`.
[Platform admission](../kernel/linux/src/fdt/platform.rs) checks the
CPU nodes for contiguous physical affinities from zero and PSCI over HVC.
The runner supplies `rdinit=/init`. The FDT is at most 2 MiB, the initrd
at most 16 MiB. [Layout admission](../kernel/linux/src/layout.rs) checks
the linked end and exact RAM bank, containment and page-rounded separation
of the two inputs, and the exact output pool before minting its sole owner.
A rejected layout, archive or init reports a reason and stops before EL0.
Unexpected privileged faults and hardware invariant failures are terminal.

[The newc reader](../kernel/linux/src/newc.rs) checks lengths, alignment,
padding, names, types and trailer. It accepts regular files, directories,
symlinks and character nodes. Paths cannot escape the root. There is no
archive hard-link reconstruction or decompression. Failure discards the
whole partially constructed namespace by ending the boot.

## Translation and lifetime

[The memory service](../kernel/linux/src/memory.rs) serializes every
operation. A private generation identifies a space slot. A bound context
carries its principal and the exact space key. PIDs and virtual addresses
convey no authority. A checked batch reserves IDs before mutating the
allocator or installing pages. Exhausted capacity or identity space returns
`ENOMEM`. There are 24 address-space slots, with up to 32 separate 2 MiB
regions backed by private L3 tables per space. ASID zero is shared. A root
change breaks the old mapping and completes a full local invalidation
before installing a replacement.

The [frame index allocator](../kernel/linux/src/frame_ids.rs) keeps a
cursor into unused frames and a stack of scrubbed indices. Issue and
release each take constant time. Its [proof](../verification/frame-ids/README.md)
checks that the unused suffix, recycled indices and charged leases form
a partition. A lease stays charged through cut and acknowledgement.
Physical withdrawal, scrub and exclusive ownership are caller obligations.

The page-table backend uses the [verified descriptor functions](../verification/retirement/README.md#user-page-descriptors)
to form user L3 words and recover the frame index from readback. Zero is
vacant. Changing a resident mapping to `PROT_NONE` retains the frame
address with no valid bit. A fresh anonymous reservation has no leaf.
The backend stops on an unknown encoding and checks the entire word
against the active effect. The proof concerns the supplied software
values. Selecting the actual hardware table and leaf remains open.

Each frame record retains its lease, revision, owner, VA, code or data
class and current permission.
A first use zeroes the uninitialized suffix through the exclusive privileged
scratch VA `0x60000000`. A clean reused page already has a verified zero
suffix. The scratch mapping is retired before publishing the user mapping.
The ELF loader and private file mappings can create executable user pages.
Anonymous mappings cannot request execute access. A dynamic linker can
use `mprotect` to hide a code page and later restore execute access.
Code cannot become writable and data cannot become executable. The
[record proof](../verification/retirement/README.md) checks the class
on each new lease and permission change. Host tests also cover fork and
unbacked pages beyond the end of a file. Reads and writes check
the active space, overflow and the exact permissions of every covered
page. The [range proof](../verification/range/README.md) covers arithmetic
and iteration. The [copy proof](../verification/space/README.md#user-copies)
checks the loop that selects the slot and frame records and accepts or
rejects the whole request. It relies on the memory service to supply the
current tables and a stable view of the active root and page mappings.
Physical access and the adapter from the MMU to that view remain unproved.
Copies take place with the affected process stopped and the ledger borrowed.
A remote process has no local context until it restores its idle root,
completes a local invalidation and returns the matching execution receipt.
No borrow survives a scheduling point.

A space cut blocks new translations and selects the idle root if necessary.
For each effect the software cut precedes the invalid store. The
[backend](../kernel/linux/src/platform.rs) checks the old descriptor,
completes prior accesses and issues `DSB ISHST`, `TLBI VMALLE1`, `DSB ISH`,
`ISB` after clearing the entry. A readback precedes the single-use
withdrawal. Reprotection keeps the same binding and advances the revision.
Release consumes the withdrawal, zeroes the frame, checks all 512 words
with volatile loads, and withdraws scratch before returning that frame to
the free stack. Draining a space retires every resident effect before
making its slot available. The normal poweroff path requires every slot
vacant and the entire managed pool accounted for.

`keruba.audit=memory` enables an A/B check in the same image. A is written
and withdrawn, B is installed at the same VA and read independently, then
A is scrubbed, reissued under a fresh lease and read as all zero. Old access
is refused after the frame cut and after the space cut. The original
400-byte M3 ELF also runs directly as PID 1. The smoke requires its status
and a second audit after all 130 pages have retired, including real reuse
of the last frame without another initialization pass.

## Process and ABI boundary

[The executable loader](../kernel/linux/src/exec.rs) checks little-endian
AArch64 ELF64. Fixed-address `ET_EXEC` programs occupy `0x10000..0x08000000`.
These can be static or specify a dynamic interpreter, as Ubuntu's Python
does. The interpreter handles relocations in a dynamically linked main
program. The static image checks still apply to files without one.
The [segment planner](../verification/elf-load/README.md) also accepts
position-independent `ET_DYN` executables with a `0x00400000` bias
and a separate `ET_DYN` interpreter at `0x0c000000..0x10000000`.
Each image can have up to 16 readable, disjoint, page-congruent load
segments. Writable executable segments, executable stacks and nested
ELF interpreters are refused.

For a main image with `PT_INTERP`, the kernel maps both files, reports
the main image through `AT_PHDR`, `AT_ENTRY` and `/proc/self/exe`,
sets `AT_BASE` to the interpreter bias and enters the interpreter.
Alpine's musl and Ubuntu's glibc load libraries and apply relocations in userspace.
Executing the loader directly uses the main image placement and
`AT_BASE=0`, as needed by `ldd`. A bounded shebang can name a script
interpreter. A failed exec destroys any candidate mappings and leaves the
calling image intact. A successful exec switches the bound context and
closes close-on-exec descriptors.

For `execveat` with an empty pathname, the loader keeps `/dev/fd/N` for
`AT_EXECFN`. The task name comes from the selected directory entry or
the resolved interpreter for a script. Each regular file open keeps the
full basename, parent and entry's distinct serial number. Renaming
that link updates every matching open description. Unlinking it preserves
the last name. Opening a different hard link or reusing the vacated slot
cannot redirect the update. An ordinary pathname exec uses its basename.
The task name keeps at most 15 bytes. The process separately holds the
resolved executable's full directory entry. Fork retains that entry.
Exec replaces it only after loading the new image. A later rename
changes the path reported by `/proc/self/exe` and leaves the task name
alone. A running binary can be reopened and executed again through that
link after all its names disappear.

All processes in this profile share a single trusted root identity.
The [proc resolver](../kernel/linux/src/mount.rs) also accepts a live
process's numbered `/proc/PID/exe` as a final component for readlink,
stat, open and exec. The process directory's generation must still
match its published process. The last thread's exit releases the executable
entry before the parent reaps the zombie. Reusing the leader slot leaves old
directories invalid. Descriptor, working-directory and root links remain
restricted to the caller. The profile has no general Linux credential or
ptrace access policy.

The initial 16-byte-aligned stack has argc, argv, environment, auxiliary
vector and the executable name. Argument and environment storage together
fit in 32 KiB and 256 strings. The 512 KiB RW/NX stack ends at
`0x3ff00000` with an unmapped guard below. The RX signal-return trampoline
is at `0x3ffff000`. A separate `brk` and private anonymous or file-backed
mappings in `0x10000000..0x38000000` support musl and glibc.

A private, anonymous fixed mapping can also replace pages entirely
inside the existing `brk` heap. Musl uses this operation to put a
guard on its first heap page. The kernel retires the old frames and
installs zeroed private pages, even for `PROT_NONE`. Restoring access
cannot reveal the old bytes. `MAP_FIXED_NOREPLACE` checks for occupied
pages first. `munmap` can release heap pages without changing the
break. The final page counts when the break falls inside it. The
operation cannot cross into the executable or extend the heap.
The [hosted tests](../kernel/linux/src/process/tests/heap.rs) check
siblings, fork snapshots, unmap and regrowth through both syscall ABIs.

Inside the usual mapping arena a fresh anonymous `PROT_NONE`
mapping reserves addresses without allocating
physical pages or attaching leaf tables. A [20 KiB bitmap](../kernel/linux/src/sparse.rs)
per space covers the 640 MiB mapping arena. A reservation can occupy
pages in more than 32 regions. When `mprotect` grants access, Keruba
checks every page and the total demand for tables, private frames and
mapping identities before modifying permissions or supplying zero-filled
pages. The 32-region limit applies to attached tables, including those
holding file tails. Removing access to resident data preserves its contents.
[Thread fault delivery](../compat/thread-fault/README.md) reports
`SEGV_ACCERR` when the mapping exists but its permissions prohibit
the access. A missing mapping gives `SEGV_MAPERR`. The paired path
classifies a synchronous fault before a sibling syscall can change
that mapping.
Fork copies untouched reservations without allocating frames for them.
The [paired reservation checks](../compat/reservations/README.md)
include a 96 MiB span, 33 scattered pages, partial replacement and fork.
For a non-fixed request Keruba honors a usable hint, then falls back to
first fit. Each address space remembers how far the search has observed
a contiguous run of mapped pages at the start of each arena. Small
holes remain eligible even when they cannot satisfy the current request.
The search always checks the proposed span. Unmapping or replacing pages
moves the search back first. Fork and exec start fresh searches.

`MAP_FIXED` can replace a complete or partial range within this arena.
`MAP_FIXED_NOREPLACE` also detects [reserved pages](../verification/file-tail/README.md)
wholly beyond the file, where a permitted access raises `SIGBUS`.
The unused tail of a partially populated page reads as zero.
Private file mappings are snapshots. Subsequent changes to file length
do not update them. In the Server build, processes mapping executable
pages of the same file can share frames when the offset and every byte,
including zero padding, match. Existing mappings retain their versions
after a file changes. The last reference releases the frame after
withdrawal and scrub.

The dynamic loader often maps a whole library before replacing its
writable segment. If the snapshot store fills partway through the next
mapping, Keruba keeps the prefix when it contains reused pages. Only
the remaining file data needs private frames. Without any reused pages,
the entire mapping falls back to private frames. For `MAP_FIXED`, the
loader checks space and reserves identities for the private pages
before removing any old mapping. A failed allocation drops the temporary
references and leaves the old bytes and permissions in place. The
[host tests](../kernel/linux/src/shared_tests.rs) exercise replacement,
fork, end-of-file faults and cleanup.

The [descriptor proof](../verification/text-leaf/README.md)
covers the allowed words, including rejection of writes. Reference
counts, byte comparison and the hardware mapping sequence remain outside
that proof.
`mprotect` can make relocated data read-only in the main image,
interpreter and library ranges.

With `--large-root` or `--server-root`, `MAP_SHARED` works for files on
mounted tmpfs and [ext4](linux-storage.md#shared-file-mappings). [The file cache](../kernel/linux/src/shared.rs)
keeps one frame per file page. Mappings of the same page see each
other's writes, including after fork. File I/O and `msync` synchronize
with those frames. Each mapped page must begin before the end of the
file. The tail of the last page starts at zero. Mappings cannot execute
code. Shrinking a mapped file or remounting the filesystem read-only
while pages are pinned returns `EBUSY`. The last unmap writes the page
back, scrubs it and drops its reference to the file, even after close
and unlink. A failed disk writeback leaves frames pinned for retry.
[Anonymous shared mappings](linux-storage.md#anonymous-shared-mappings)
use fresh zeroed slots in the same pool and stay shared across fork.
They have no writeback step.

### Threads and scheduling

The Server and Xavier disk-root builds have 32 task slots. Other builds
have 16. Each thread has its own TID, register context, user stack, TLS,
affinity and signal mask. `gettid` returns the caller's TID. `getpid` returns the
common process PID. Threads share the address space, working directory,
umask, signal dispositions and interval timer. They can share a
descriptor table or start with a copy. The supported thread forms of
`clone` and `clone3` use a caller-supplied stack and can install TLS
and set or clear TID words for glibc.

Both interfaces also accept waitable process requests with `SIGCHLD`.
`CLONE_VM` and `CLONE_FILES` select memory and file sharing independently.
`CLONE_VFORK` requires `CLONE_VM` and holds the caller until exec or exit.
For a process, `clone3` accepts a zero stack and size to keep the current
stack pointer, or a base and length for a new stack. The kernel reads
the 64-, 80- and 88-byte layouts, allowing zero extensions up to one page.
It supports `CLONE_CLEAR_SIGHAND` for processes and can store both a pidfd
and a parent TID through distinct pointers. Legacy `clone` has only one
pointer for these outputs. Unsupported process forms such as cgroup
placement or caller-selected PIDs retain the `ENOSYS` fallback. A
`vfork` child cannot create threads before replacing its image.

The proc root lists process IDs. A direct lookup of a worker by
`/proc/TID` also works. The `/proc/self` link selects the process and
`/proc/thread-self` selects the caller under `/proc/PID/task/TID`.
These directories expose each task's identity, name and CPU time.
`/proc/PID/stat` accounts for the whole group. Reading `stat` under
`task/PID` gives just the leader's CPU time. A sibling can rename a
thread through its `comm` file. Open files from a retired worker cannot
follow the slot when it is reused. Synthetic names have their own
fixed table so they do not consume ordinary directory entries.

Each thread also has a [Linux I/O priority](../kernel/linux/src/priority.rs).
`ioprio_set` and `ioprio_get` accept a TID, process group or the single
guest UID. Setting a group updates its current members. An explicit
class is inherited at fork and thread creation and survives exec.
A per-thread read returns the raw setting. For group queries, threads
without a class contribute the best-effort level derived from CPU
niceness. The block driver handles one request at a time, so these
settings do not reorder I/O. `CLONE_IO` sharing is unsupported.

Fork creates a new process, eagerly copies private pages and makes a
separate descriptor table that retains the existing open descriptions.
Vfork also creates a new process with a separate descriptor table. Its
child uses a separate continuation in the caller's address space. The
calling thread stays parked until the child commits exec or exits.

A process has one membership bit per task slot, with space for all 32
slots on Server. A successful thread clone adds its new slot. Retiring
the same slot twice or adding an existing slot is an internal error.
The last departure releases the current directory and executable.
Stopped and vfork-blocked threads remain members. An exited leader can
keep its PID and proc directory without owning a live slot. A nonleader
exec moves the one surviving membership to the reserved leader slot.

At shutdown the kernel reconstructs membership from live tasks using
the full process identity. It checks the exact slot set, so swapping
one worker for an unrelated slot is visible even with an unchanged
thread count. Diagnostics also sample this check at stable boundaries.

The raw `exit` syscall retires its calling thread. When the leader exits
first, its slot preserves the process ID until the remaining threads exit.
`exit_group` retires all remaining threads. A waiting parent gets one
process exit status. The kernel releases each address space and closes
each descriptor table when its last reference goes away. A successful
exec retires the other threads and makes the caller the leader with the
original process PID. If a vfork peer still uses the old address space,
exec also clears the caller's registered TID word in that space.

By default, a thread may wait for children created by its siblings.
`__WNOTHREAD` restricts the wait to children owned by the caller.
When the last thread exits, PID 1 adopts any remaining children.
For a child that already exited, the kernel queues `SIGCHLD` for the
adopter unless it ignores that signal. With `SIG_IGN` or `SA_NOCLDWAIT`,
the kernel also releases the child's slot without requiring a wait.

A process-directed signal is consumed by one eligible thread. Thread-directed
signals from `tkill` and `tgkill` are queued for the specified TID. The
[futex subset](../kernel/linux/src/futex.rs) supports wait and wake
operations, including bitsets and wait deadlines. Private futexes use
the address-space generation and virtual address. A private wake checks
alignment and the user address range without reading the word. It can
reach an existing waiter after a page becomes inaccessible or a waiter
moves there by requeue. A wait still needs to compare the word. A
non-private wake still requires a readable mapping. Non-private futexes
use a shared backing word when the mapping has one and otherwise use
the address-space generation and virtual address with a separate key.
When another task still owns the address space, clearing a registered
TID word on exit requests a wake using the non-private key.

`FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE` can wake some waiters and
transfer others to the end of a second queue. A zero wake count moves
waiters without waking any. The comparison variant checks the source
word before touching the queues. Moved waiters keep their original
bitsets and deadlines. Requeue to the same key counts each eligible
waiter at most once and leaves its place unchanged. Keruba uses this
path for Alpine musl condition broadcasts. Priority inheritance remains
unsupported. See the [paired musl cases](../compat/alpine/threads/README.md).

The [single-word futex2 calls](../compat/thread-futex2/README.md)
`futex_wake`, `futex_wait` and `futex_requeue` use these same queues.
They support 32-bit words, private or shared, on both native ABIs.
Timed waits take absolute monotonic or real-time deadlines. A zero
wake limit leaves all waiters queued. Vector waits (`futex_waitv`)
and NUMA placement hints are unsupported.

[`FUTEX_WAKE_OP`](../compat/thread-wake-op/README.md) can update a
second word and wake threads on two queues in one call. The comparison
uses the old signed value. The second wake runs only when the comparison
holds. Both addresses can identify the same queue. A thread completed
by the first wake cannot be counted again.

Each CPU saves general registers, TLS, FP and SIMD on a trap. The dispatcher
rotates eligible tasks and respects their affinity masks. Siblings can run
on allowed CPUs. With paired entry CPU 0 can run a second sibling on
the same immutable translations. When a secondary runs a thread in a
shared address space or with mutable shared mappings, CPU 0 waits for
both CPUs to return before continuing dispatch or accessing user data.
Independent address spaces can still overlap.

The physical timer uses about 20 ms on a single CPU. With multiple CPUs
each user entry starts a fresh quantum of about 2 ms.
[Deferred calls](../kernel/linux/src/blocking.rs) retain their native
number and scalar arguments together with the decoded operation,
deadline, temporary signal mask and futex enrollment as needed.
Both architectures use the same restart policy. Without `SA_RESTART`,
a caught signal interrupts a futex wait with `EINTR`. With `SA_RESTART`
the legacy `futex` call can re-enter only for an untimed wait. The newer
`futex_wait` syscall can re-enter with or without an absolute deadline.
Both restart paths check the original word again. A blocked call
retried by the scheduler keeps its original deadline.
Only a call with no completed transfer can be deferred. Retries
that use descriptors or buffers resolve and check them again. After a
full pass with all live calls blocked, the scheduler waits for a short
timer tick, polling serial and optional devices again about 2 ms later.
The services are serialized.

The [selection rule](../verification/selection/README.md) gives a slot that
stays eligible in the final candidate mask a turn within one table
length of decisions with connected cursors (16 by default, 32 on Server).
If a live task has nonzero niceness, [weighted scheduling](smp.md#paired-user-entry)
narrows that mask to the slots with the highest credit. The cursor bound
only applies while a slot stays in the mask. It gives no wall-clock bound.

The raw AArch64 affinity calls use a one-word mask. New processes and
threads inherit the caller's mask, and exec preserves it. Changing a
peer's mask waits for an excluded processor to give up that peer before
returning success. `getcpu` reports the CPU that took the caller's trap
and node zero. `sched_yield` ends the current turn through the regular
syscall path.

[Normal scheduling](../compat/thread-policy/README.md) uses `SCHED_OTHER`
and priority zero. Both ABIs support `sched_getscheduler`, `sched_getparam`,
`sched_setscheduler` and `sched_setparam` by TID or with zero for the
caller. Setting the current policy or priority leaves the nice value
and scheduling credit alone. `sched_get_priority_min` and
`sched_get_priority_max` return the Linux ranges. The kernel does not
implement real-time, batch, idle, deadline or extension policies, or
the reset-on-fork flag.

The personality supports child wait and reaping, process groups and
sessions, a bounded Linux signal subset, clock and interval timers,
supplementary groups and selected system queries. Unknown syscall numbers
return raw `-ENOSYS`. Unsupported options can return specific errors.
The service has one root identity. It does not isolate multiple users or
implement general credentials, namespaces or resource accounting.

### Memory and clock queries

`sysinfo()` and `/proc/meminfo` report the same private frame pool.
Its size is 64 MiB by default, 128 MiB with `--large-root` and 256 MiB
with `--server-root`. The rest of the 512 MiB guest has other uses,
including the kernel, boot inputs and separate file storage. The
allocator counts free frames directly. Shared pages do not reduce the
free count once per alias. With no swap or reclaimable cache in that
pool, `MemAvailable` equals `MemFree`. The proc file uses KiB.

The fixed `RLIMIT_AS` reports the 1 GiB user address ceiling. Image,
heap, interpreter, stack and mmap ranges have separate placement rules.
A permitted virtual size can still exceed the available tables or frames.
`/proc/PID/status` reports reserved and resident bytes in `VmSize` and
only resident pages in `VmRSS`, both converted to KiB. Fields 23 and 24
of `/proc/PID/stat` use bytes and pages respectively. A remote worker's
counts are captured when its address space leaves CPU 0.

`clock_gettime` and `clock_getres` support process and thread CPU time,
coarse realtime and monotonic time, and realtime and boottime alarm
clocks. Coarse timestamps round down to the 2 ms scheduler tick. Reading
an alarm clock does not provide a way to wake a suspended machine.

[CPU clock queries](../compat/thread-cpu/README.md) support glibc's
`pthread_getcpuclockid` and `clock_getcpuclockid`. A thread can read
another thread's clock in its own group. The process clock adds completed
intervals from both live and departed threads. A child process remains
visible until reaped. Saved clock IDs hold no references. Each lookup
uses the numeric TID or PID anew.

The virtual clock counts user time. Profiling and scheduler clocks both
use the sum of user and kernel time in this implementation. The scheduler
clock reports a nominal 1 ns resolution. Profiling and virtual clocks
report 4 ms to match the 250 Hz Linux builds. Neither value describes
the accuracy of a particular sample.

With [getitimer and setitimer](../compat/thread-itimer/README.md), the
process owns three independent timers. `ITIMER_REAL` uses elapsed time.
`ITIMER_VIRTUAL` counts the group's user time and sends `SIGVTALRM`.
`ITIMER_PROF` adds system time and sends `SIGPROF`. Both CPU timers
include joined threads, exclude child processes and survive `exec`.
They start disabled in a fork child. The first CPU expiry includes one
extra 4 ms tick, matching the two Linux builds. Each subsequent expiry
advances one period from its previous deadline. Standard signals can
coalesce. Keruba samples after completed user slices and syscall work,
so a delivery can be late. This interface does not add POSIX
`timer_create` with a CPU clock ID.

## RAM files and terminals

The default RAM filesystem has a 16 MiB arena, 128 inode slots, 192 directory
entries and generation-checked node identities. A retained executable,
working directory or open file can outlive its directory entry. The open
description owns the offset, status flags and advisory `flock` lock on
a regular file. Duplication and fork share these. Competing descriptions
can hold shared locks or one exclusive lock. A nonblocking conflict
reports `EAGAIN`. The final reference drops any lock and its backing object.

The optional `large-initrd` Cargo feature raises the RAM root limits
to 1,024 inodes and 1,536 names. Like the disk profile, it uses up
to 1 MiB of statically reserved tables outside the boot stack. CPU 0
lends these tables once to the VFS. The 16 MiB file arena, 16 MiB
archive limit and separate process entries stay the same. Adding a
name or inode beyond either quota fails with `ENOSPC`. Unlinking
the last name of an unreferenced inode frees both slots. A rejected
archive stops the boot before init. No block device is required.

The archive profile supports `statfs` and `fstatfs` for the RAM root,
proc and devpts on both ABIs. The root reports tmpfs. Free space counts
whole 4 KiB blocks outside the extents held by live files. Unlinking a
file still held by a descriptor releases its space on final close.
Alpine's `apk` uses the filesystem type to warn when a local package
would be lost at shutdown.

The `fcntl` byte-range table supports both traditional process locks and
Linux open-file-description locks (`F_OFD_GETLK`, `F_OFD_SETLK` and
`F_OFD_SETLKW`). The two kinds conflict with each other. Classic locks belong to
the descriptor table. Closing an ordinary descriptor drops that table's
locks on the file. Threads that split their tables can conflict even when
they report the same process ID. A joined range retains the PID of the
leftmost existing lock of the same kind. An open description lock survives `dup` and `fork` until the last reference closes.
A query reports PID −1 for a blocking open description lock.

The default limits are 64 descriptors per table, 256 open descriptions and
16 pipes. The Server build raises these to 256, 1,024 and 64
respectively. Each allocation checks the calling process's current
`RLIMIT_NOFILE`, including duplication and receiving an open description
through `SCM_RIGHTS`. Lowering the soft limit leaves higher descriptors
usable and closable. Each pipe holds 4 KiB. A reader observes EOF only after
all write descriptions close and buffered data drains. With `pipe2`
and `O_DIRECT`, writes use packet mode. A short read discards the
unread tail of that packet. A write larger than 4 KiB can return a
short count. `F_SETFL` switches the mode for later writes.

The staged I/O path handles up to 16 KiB and 64 vector entries in one
transfer. `preadv` and `pwritev` use an explicit file position. Their
v2 forms also accept offset −1 to use and update the shared descriptor
offset. Sync and append options apply to the current call. Atomic writes
and `RWF_NOWAIT` are unsupported.

Both builds have four PTYs. Network builds support 32 Unix domain
sockets by default and 96 on Server.
The queued descriptor ownership check covers the entire socket table.

The Arm Server build exposes `/dev/kmsg` as a character device. It
retains 64 records of up to 1,024 message bytes each. Separate opens
have independent cursors. Duplicated and inherited descriptors share a
cursor. Readers that fall behind see `EPIPE` and resume at the oldest
retained record. The boot record and messages written by userspace are
available to journald. The ring does not mirror all serial diagnostics.

Regular-file `/proc/self/fd/N` links preserve the selected alias. Each
open description holds one reference to its parent. A cross-directory
rename transfers that reference. On removal the last name remains
visible with ` (deleted)` appended. A removed directory with an outstanding
reference holds its own parent until final release. A separate 32 KiB
table stores up to one such basename per RAM inode. These names are
invisible to lookup, readdir and directory size accounting. Reopening
through proc uses the retained inode, applies the requested flags and
starts with a fresh file offset, even when all its names have gone.
On normal shutdown the kernel checks that the last task and descriptor
have released every inode reference and every retained directory name.

File accounting tracks 4 KiB pages written, including writes of zeros.
Growing a file by truncation creates holes. Reads return zeros there and
`stat` omits those pages from its count of 512-byte blocks. The allocator
still reserves contiguous RAM for the full logical length. Directory size
is 40 bytes plus 20 per name. The metadata test compares a short transcript
including sparse files, hard links, symlinks and `du` on both kernels.

`sendfile` stages at most 16 KiB from a regular RAM file and advances the
shared or explicit input position by the bytes the output accepted.
The filesystem commits data and metadata directly to RAM. `sync`,
`syncfs`, `fsync` and `fdatasync` order these stores. Descriptor-based
calls reject closed and path-only descriptors. The two file-level calls
also reject pipes and terminals. No disk writeback or persistence is implied.

The serial console has canonical and raw input, echo, job control and a
bounded output queue. Before filling the last slot in the 4096-byte
canonical input queue, the driver gives readers a turn if a complete line
is present. An overlong line keeps 4095 data bytes and its delimiter.
The next record remains readable on both the console and a PTY.
When `IXOFF` is set, the PL011 sends the configured stop character with
fewer than 128 slots free and data available to a reader. It sends the
paired start character once at most 128 completed bytes remain. A lone
unfinished canonical line must still be able to receive its delimiter.
Committing a console write precedes service of the
queued bytes at the next trap. This ordering lets the writer advance before
a host reacts to the last byte. PTYs support the master and slave operations
needed by Dropbear. Unsupported line-discipline modes and general device
discovery remain outside this contract.

Each thread has a 16-byte name, including the terminator.
`PR_SET_NAME` copies up to 15 bytes, stopping at NUL. `PR_GET_NAME`
copies the entire zero-padded field. Changing the name leaves argv alone.
Fork and thread creation copy the caller's name. Exec replaces it on success.

A proc mount publishes read-only entries in 100 dedicated metadata
slots. The PID is also the generation. Reaping drops those entries, so an
old descriptor cannot read a new task in the same slot. The view includes
`self`, `uptime`, [CPU times in the global stat file](smp.md#cpu-time),
processor numbers in `cpuinfo`, `comm`, affinity and the thread count in
`status`, the first 24 fields of per-process `stat` and the processor in field 39
(zeros in fields 25–38). It shows up to 4096 bytes of the original argv
region in `cmdline`. The loader saves
its bounds. On each return from EL0 the dispatcher samples the bytes
through that task's checked mappings. This observes in-place rewrites by
`init` without following guest-supplied pointers or extending the read
into the environment. A proc read sees the latest sample. Process CPU times
sum completed EL0 execution and syscall service across the process's
threads, with untracked fault and child counters left at zero. Reads can
observe changes between calls. Final-component
`fd/N`, `cwd` and `root` links resolve for the caller. The `exe` link
also resolves in other live tasks' numbered process directories.
There is no arbitrary access to another process's memory or descriptors.
The devpts mount accepts only the documented guest setup. These are small
views for the measured programs, with no general mount or unmount service.

## Optional network boundary

The network build adds [VirtIO MMIO](../kernel/linux/src/virtio.rs) and
[smoltcp 0.14.0](../kernel/linux-net/Cargo.lock). Four privileged Device
pages at `0x0a000000..0x0a004000` cover 32 transports. The driver expects
one modern QEMU Ethernet device with the prescribed MAC and one entropy
device. It uses split rings of depth eight, fixed descriptor buffers and
polling. The private cursor checks completions against outstanding work,
including 16-bit wire wrap. RX relies on the pinned device completing in
publication order. TX and entropy have one request in flight at a time.
The driver performs full-system barriers and bounded completion waits.
Its BSS pages stay pinned outside the user pool for the whole boot.
Ordinary shutdown resets the devices and checks queue state. An archive
or init refusal after device setup stops the posted queues before poweroff.

The launcher and QEMU are trusted to provide coherent identity DMA and to
touch only posted buffers. There is no SMMU or hardware enforcement of
this assumption. The entropy device is backed by host `/dev/urandom`.
Only this profile supplies `AT_RANDOM`, `getrandom` and random device
bytes. Device and transport design references are the
[VirtIO 1.2 specification](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)
and [QEMU network options](https://www.qemu.org/docs/master/system/invocation.html).

The guest configures `eth0` at `10.0.2.15/24`. There are 12 TCP endpoints
with one pending connection per listener, four UDP endpoints, and 16 KiB
per direction per endpoint. TCP accept hands off the connected socket
and installs a successor behind the existing listener description. This
profile supports inbound SSH over restricted QEMU user networking, with
a single dynamic port on `127.0.0.1`. It has no external route, DNS,
DHCP or general outbound TCP client. The launcher uses fresh disposable
client and server keys, strict host-key checking and a public-key-only
server. A paired test uses one private archive for all four boots.
Handled exits remove the credentials and the archive. Host crashes and
uncatchable termination remain outside cleanup guarantees.

## Evidence

- [BusyBox acceptance](../compat/m4/README.md) specifies exact streams,
  EOF, status, filesystem effects, `getcpu` behavior and the raw
  serial transcript. [Direct shell tests](../compat/shell/README.md)
  exercise job control and immediate interrupts separately.
- [Guest probes](../compat/smoke/README.md) cover actual faults, teardown,
  signal return, preemption, terminal I/O and boot refusals.
- [Multicore workloads](smp.md) compare affinity, integer and SIMD state,
  private page lifetime, job control, CPU time and shutdown with live
  workers on both device profiles.
- The separate [native pthread probe](../compat/threads/README.md) ran all
  13 cases on Keruba with Ubuntu Base on AArch64 and x86-64 at one and four
  vCPUs. It covers thread identity and TLS, shared descriptors, mutex and
  condition waits, directed signals, joins, fork and process teardown.
- [SSH comparison](../compat/dropbear/README.md) covers an unrecognized
  key, authenticated commands, binary transfer, PTY and shutdown.
- [Verification](verification.md) scopes the software proofs. The
  [inventory](../verification/inventory.json) keeps the linked allocator,
  launch provenance, architecture, drivers, filesystem and Linux behavior
  open. No result here establishes safety for arbitrary guest programs.
