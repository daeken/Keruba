# AArch64 process scheduling on multiple CPUs

The [x86-64 Linux profile](x86-linux.md) shares this scheduler, mailbox and
ownership model. Its local APIC, CR3 switches, interrupt frames and
worker wakeups have their own platform implementations.

This extends the external initramfs profile on QEMU `virt-10.0`. The
historical M1, M2b, M3 and x86-64 probes keep their single-CPU contracts.
The working limit is four Cortex-A72 CPUs with contiguous Aff0 values
starting at zero. CPU 0 owns the distributor, UART, network devices and
all kernel service state. Secondary CPUs execute independent user
contexts and handle the corresponding exception return and local timer.
The topology is fixed for the boot. There is no hotplug.

## Run and measure

Both `python3 -B scripts/linux_shell.py --cpus 4` and
`python3 -B scripts/linux_ssh.py --cpus 4` use the normal BusyBox fixtures.
Try `nproc`, `taskset -p $$`, `taskset 8 nproc` and `cat /proc/cpuinfo`.
Each launcher defaults to the original one-CPU command. For two to four
CPUs the launcher selects [multithreaded TCG](https://www.qemu.org/docs/master/devel/multi-thread-tcg.html).

For the full integration check, use `python3 -B scripts/linux_check.py --network --smp`.
It replays the [frozen BusyBox corpus](../compat/m4/README.md) twice on
each kernel at one, two, three and four CPUs with one unchanged archive.
The [26 standalone Keruba probes](../compat/smoke/README.md) run at one
and four CPUs on each selected device profile. It also runs interactive
four-CPU serial sessions on both kernels, the four-CPU Dropbear console on Keruba,
two simultaneous SSH sessions on each kernel at one and four CPUs and
the paired workloads below. Omit `--network` to skip VirtIO and SSH.
With `--smp`, adding `--stress` runs the optional 500 immediate interrupts
per kernel and 25 sequential Keruba SSH sessions on four CPUs.

A Linux console message or a reordered Ctrl-C echo inside a transcript
fails the comparison. A failed Linux baseline prevents its Keruba pair
at that CPU count. The runner still collects independent comparisons
and returns failure. See the [development log](progress.md#multi-cpu-execution)
for observed variations.

The [reviewed six-program run](../compat/results/arm64-smp-2026-12-31.json)
used the serial and network images from the [one-CPU network run](../compat/results/arm64-2026-12-31.json)
at `63e70f5`. All 12 dedicated boots passed. Every Keruba boot
collected an outstanding context from each secondary before shutdown.
The [review instructions](../compat/results/README.md#standalone-smp-probes)
cover these checks separately from the full interactive comparison.

The separate [native pthread probe](../compat/threads/README.md) covers
glibc threads that share process state. All 13 cases passed on Keruba
with Ubuntu Base on AArch64 and x86-64, each at one and four vCPUs.

The [standalone paired check](../scripts/linux_smp.py) requires QEMU 11.1.4, the
pinned Linux and BusyBox binaries, Clang and Rust's linker. Use an empty
output path. On the development Mac, run

```sh
bash scripts/linux_build.sh
python3 -B scripts/linux_smp.py --kernel target/linux/image/Image \
  --image ~/keruba-oracle/6.12.121/out/Image \
  --busybox ~/keruba-oracle/m4-busybox/build/busybox \
  --clang /opt/homebrew/opt/llvm/bin/clang --out target/smp-run
```

One archive boots on Linux and Keruba with two, three and four CPUs.
Add `--network-kernel target/linux/network/Image` after building the
network image to repeat all six boots with VirtIO. The runner enables
the memory audit and retains the raw serial and QEMU error streams.
The archive runs six programs.

1. The [affinity probe](../compat/smoke/smp.c) forks two processes per
   CPU, checks inherited and narrowed masks, rejects an empty mask, spins
   on each assigned CPU and migrates. All children write to the same
   virtual address and must retain distinct values. The parent checks
   every exit and its own unchanged value.
2. The [register probe](../compat/smoke/smp-context.c) starts a child
   on each CPU. Each child moves through every CPU twice and checks
   `getcpu` at each destination. A small [assembly routine](../compat/smoke/smp-registers.S)
   keeps x19–x29, all 32 SIMD registers, TLS, FPCR and FPSR live across
   the affinity change, yield, CPU query and a bounded spin. The child
   compares all 624 bytes against a distinct pattern for that move.
3. The [lifetime probe](../compat/smoke/smp-lifetime.c) creates and reaps
   16 children in succession. The parent changes each child's affinity.
   Pipes order the observations. Each child protects and unmaps a private
   page, maps a new page at the same address and checks every word for zero.
4. The [job control probe](../compat/smoke/smp-job-control.c) starts a
   child on each secondary in turn. Its parent observes a stop with
   `wait4`, changes the child's CPU affinity while stopped, then checks
   the continue event. The child verifies its actual CPU and computation
   after resuming. Pipes order the checks independently of timer timing.
5. The [CPU time probe](../compat/smoke/smp-times.c) checks the aggregate
   and per-CPU records in `/proc/stat` before and after a sleep. It checks
   that at least two CPUs accrue idle time, that user and idle times never
   regress and that total idle time advances faster than wall time in an
   otherwise quiet guest.
6. The [poweroff probe](../compat/smoke/smp-stop.c) pins one child to each
   secondary. Every child reports its actual CPU before continuously
   updating its stack. The parent on CPU 0 requests shutdown with all
   children live. Keruba records outstanding work, collects the contexts,
   parks the secondaries, drains the frame pool and reissues the last
   frame with a fresh lease. The runner checks all 4 KiB were zeroed.

Keruba reports user entries and timer returns per CPU. A migration
is a change of CPU between successive entries of the same thread.
`overlap_ns` records the largest observed intersection between
entry-to-trap intervals for different thread IDs on different CPUs.
The independent-process probe uses single-threaded processes. In a
paired image, two siblings can contribute to this same counter. Use
[the per-pair observations](../compat/thread-phase/README.md) to
identify which workers ran together. Both measurements include
emulator scheduling delays. Every CPU must see a timer interrupt in
the probe. Ordinary shell sessions need not use every CPU.

## CPU time

The [Linux CPU records](https://github.com/gregkh/linux/blob/v6.12.121/fs/proc/stat.c)
use 100 ticks per second on this ABI. Keruba sums nanoseconds before
rounding the aggregate row. The second value in
[`/proc/uptime`](https://github.com/gregkh/linux/blob/v6.12.121/fs/proc/uptime.c)
uses the same aggregate idle counter in seconds with two decimal places.

User time covers the entry-to-trap intervals. When no task can run,
CPU 0 charges its scheduler wait to idle. Other time outside user
entry counts as system time, including a busy wait for a particular
worker to return. For workers, accounting starts when all CPUs are
online. Idle lasts from restoration of the idle root to
the next dispatch. Setup and return count as system time. While a packet
is outstanding, a read reports totals through dispatch. Completion adds
the measured intervals without estimating the split while a worker runs.
Untracked categories such as nice and iowait read as zero. Only the CPU
rows of `/proc/stat` are implemented.

The per-thread CPU clock reports the caller's completed user and kernel
time. The process CPU clock includes completed time from both live and
departed threads in that process. A paired return charges **both**
user intervals before handling either trap. Overlap counts toward
each thread's CPU time. The second syscall can also see kernel time
spent serving the first one.

[Hosted tests](../kernel/linux/src/scheduler/worker_tests.rs) model
100 ns on CPU 0 and 150 ns on a worker with 70 ns of overlap.
A process clock query at the first trap must report 250 ns. The tests
reverse both CPU assignment and trap order, then check the accounting
across exit and exec. They also check delivery of a due process alarm
when only the second sibling accepts it, and the weighted scheduling
path with a niced sibling.

## Ownership and ordering

CPU 0 serializes the checks and commits of every syscall, signal delivery,
identifier issue, mapping change and revocation. Only it can borrow the
kernel, scheduler, memory service or VFS. IRQs stay masked in EL1. The
only shared software channels are one single-producer/single-consumer
exchange per secondary and terminal error reporting. No service lock or
reference to guest bytes passes between CPUs.

Each runnable thread has a private continuation and a reference to its
address space. Fork eagerly copies private pages. Vfork gives the child
a separate continuation in the caller's address space and parks the
calling thread until the child commits exec or exits. CPU 0 may run a
context directly or pair the thread's continuation with its address
space and reserve a secondary. The reservation identifies the CPU, task,
principal, exact space generation and dispatch sequence. The same record
owns the dispatched context and its dispatch time. No other worker can
receive that task or space until return.

A matching ticket recovers the borrowed context. CPU 0 also keeps a
[record of its recipient](../kernel/linux/src/recipient.rs) alongside
that context. The record stays out of the mailbox. It includes the
worker CPU, task slot, TID, process leader slot, PID, VM pool slot and
pool generation. This generation identifies a live VM object. The
translation root has a separate generation in the ticket.

The [scheduler](../kernel/linux/src/scheduler.rs) takes the continuation
and root together. On return it compares the record with the live task
and checks that both slots are still empty before installing either
value. A mismatch stops the kernel. This is an internal invariant
failure, with no recovery or retry path. Shutdown also checks for
outstanding reservations before releasing the first task.

In builds without paired entry, threads sharing an address space take turns.
For a shared address space or one with mutable shared mappings,
CPU 0 waits for a secondary's slice to return before further dispatch
or access to shared state. Independent address spaces can still overlap.

Each mailbox has two channels. Boot and park use release and acquire
operations on the control word. A separate
sequentially consistent exchange carries the packet. A successful claim
takes exclusive ownership of the cell until publication. The worker
moves the request out, holds the cell through one EL0 entry and moves
the response back before notifying CPU 0.
The timer bounds CPU-bound work. Trap delivery transfers no capability
from user registers.

Each secondary has an exclusive root. Its upper mapping contains the
kernel and omits the scratch window. Its lower entry normally selects
the idle table. The secondary clears the lower entry, completes local
invalidation, selects the assigned table and synchronizes before entry.
After the trap it drains accesses, breaks the entry, invalidates and
restores idle before releasing a completion. CPU 0 requires an acquire
and the exact matching ticket before restoring the context. A stale,
duplicate or missing completion cannot permit reuse. The sole dispatcher
cannot edit an outstanding space. Consequently at withdrawal only CPU 0
can still have that translation, and must retire it locally. New work
cannot be issued during final drain. Shutdown requires every outstanding
context back and every secondary parked before releasing live tasks.
Protocol or timer failure is terminal, never an acknowledgement.

These rules rely on coherent QEMU RAM, the pinned PSCI and GICv3 model,
local translation maintenance and the assembly boundary. Concurrent
execution across mutable aliases in separate roots and parallel kernel
services remain outside the [ownership and retirement contracts](contracts.md).

## Paired user entry

Server builds enable paired entry on both architectures. To collect
timings use `scripts/linux_build.sh --network --server-root --paired`
for Arm or add `--x86_64`. This also enables paired entry in smaller
profiles. The instrumented image has its own output path. The standard
build with provenance omits the timing table and serial records.

[The scheduler](../kernel/linux/src/scheduler/paired.rs) considers
the next two scheduling choices in order. Both need the same process
and address space. One must be eligible on CPU 0 and the other on a
free worker. All other workers must be idle. The second thread must
have no pending syscall or deliverable signal. The first turn already
checked the process alarm. A retry, conflicting affinity, repeat
winner or unrelated next choice keeps the normal single-turn path.
Two successful choices advance the cursor twice.

Suppose thread A can run on CPUs 0 and 1 and the next thread B can
run only on CPU 1. A third thread can use CPU 0. The single-thread
placement would send A to CPU 1, leaving no place for B. The paired
scheduler first tries the worker for A and CPU 0 for B. If that fails,
it tries CPU 0 for A and a worker for B. The [selection proof](../verification/selection/README.md#choosing-a-sibling)
shows that either permitted arrangement is sufficient for these same
two winners at this step. The memory service must still admit the pair.
Only the final assignments update migration counts and last CPU.

If every live task has nice zero, the scheduler takes turns in table
order. Otherwise it uses [smooth weighted round robin](../verification/priority/README.md).
Each eligible slot earns `20 - nice` credits. The highest balance wins,
ties follow the cursor and the winner pays the sum of the weights.
A pending syscall retry can win a service turn. The second decision
uses the balances after the first debit and the current eligibility
snapshot. Only a successful reservation preflight commits it. In the
hosted 2-to-1 example the two siblings share four dispatches and the
higher-weight sibling gets four more turns alone. The policy counts
dispatches, so early traps can yield different amounts of CPU time.

[One reservation](../kernel/linux/src/paired.rs) holds the worker
continuation and the only right to edit the address space. CPU 0
borrows the other thread's registers. Before posting the worker, it
prepares both translations. Arm has distinct top-level entries pointing
at the same user subtree. On x86 both CPUs load the same CR3 with
accessed and dirty bits preset. Only user instructions may access
user data during this interval. Each CPU still has its own timer.

Each trap returns to its own kernel stack. Arm drains accesses, clears
the local entry, invalidates local translations and installs the idle
entry. x86 reloads the idle CR3 with PCID and global pages disabled.
CPU 0 checks the selected slot and the installed table before user entry
and again after the trap. After switching back it must observe both an
empty selection and the idle table before dropping its local ticket.
A disagreement stops the kernel with both reservations held. The worker
publishes its answer only after its own switch. CPU 0 acquires the
reply and checks the worker ticket, even if the worker finished first.
The [withdrawal proof](../verification/handoff/README.md#withdrawing-two-attachments)
covers the software ordering of receipts. A
[local execution proof](../verification/handoff/README.md#checking-the-local-page-table)
connects those receipts to the three observations. The
[paired dispatcher proof](../verification/handoff/README.md#collecting-a-paired-reply)
requires successful local withdrawal even to read the mailbox. A missing
or mismatched reply still leaves the worker reservation in place.
Hardware execution and
the effects of the barriers remain platform assumptions.

CPU 0 restores and accounts for both threads before serving either
trap. Synchronous faults take precedence over a syscall that might edit
the mapping. After the first trap, a second trap is serviced only if
the exact same thread, group, VM, principal and translation root are
still present. In particular an exec may have reused the leader slot.

With `--paired`, the shutdown line `Keruba pairs` counts all paired entries. For the first
32 distinct TID pairs, `Keruba pair` gives the sample with the greatest
overlap between the two entry-to-trap intervals. The line names the
TIDs, worker CPU, group PID, epoch and both generations. The timestamps
bracket the assembly entries and local withdrawals. They measure guest
intervals. The timing cannot identify which instructions ran together.
The omitted count tracks entries beyond the fixed table.

## Verification boundary

The [scheduling proof](../verification/selection/README.md) checks the
first eligible task and the choice of CPU. It binds that choice to the
identity read from the winning slot. Signal delivery can stop or retire a
thread, or install a handler in place of a pending retry. CPU 0 checks the
current thread, group, VM, execution principal and translation key again.
It uses a fresh free mask for handler placement. A pending syscall takes
only a service turn. If a slot stays eligible after priority filtering and
the dispatcher carries the cursor forward, it wins within 16 decisions
on the default build or 32 on the Server build.
These decisions may see different task tables and CPU masks. The proof
gives no wall-clock bound.

The [execution reservation proof](../verification/handoff/README.md)
covers issue, local admission, lookup, return and the edit guard.
For a dispatch with multiple owners or mutable aliases, the table
[denies new admission and mapping access](../verification/handoff/README.md#waiting-for-a-shared-run)
until the same worker returns its current receipt. Other workers can
finish without releasing that wait. This relies on the scheduler and
memory service supplying the right owner and alias counts.
The free CPU mask comes from the same table. It includes CPU 0 and
exactly the online workers with no outstanding reservation, even if a
worker has already published a response. The proof also establishes
that an unrelated transition cannot release a reserved space,
a matching return recovers exactly the dispatched context and an old
receipt cannot become current again. A [shutdown model](../verification/handoff/README.md#shutdown)
checks that a pass without new dispatches clears the table exactly when
no local ticket remains and all occupied workers are online and supply
matching replies. The
[mailbox proof](../verification/exchange/README.md) checks exclusive
ownership, initialization and the value carried on each transfer. The
[worker step](../verification/exchange/README.md#returning-a-saved-frame)
connects the claimed request to the reply. Both ports use the same
checks. An Arm worker reads its first root descriptor and an x86-64
worker reads CR3. A mismatch before entry or after withdrawal stops
the worker without publishing a response. This assumes accurate
observations and faithful atomic, cell and execution adapters. Proving
the assembly and the effects of invalidation remains open.
See `PO-M4-SMP` in the
[inventory](../verification/inventory.json).

The [worker return proof](../verification/handoff/README.md#returning-to-a-live-thread)
composes revalidation, ticket construction and paired slot transfers
with issue and exact receipt. A refused reservation leaves the thread and
root in place. It tracks the root, thread identity and replacement register
frame. [Recovery](../verification/handoff/README.md#installing-the-returned-registers)
now checks the saved continuation and the actual owned root before
removing the entry. If either disagrees with the reply, the old frame
and reservation remain intact. Accurate task and context projections
and the captured registers are inputs. The receipt alone cannot prove
the platform captured them correctly.

The pthread runs cover both serialized and paired threads sharing a
root. The proofs above cover scheduling, reservation and exchange, with
thread-group lifetime and futex behavior outside their scope.

[Shutdown](../kernel/linux/src/process.rs) collects outstanding worker
slices before checking each address-space and file-table count against
the task keys. Stopped tasks and suspended vfork parents still own their
keys. A departed leader may retain its PID and task directory while a
sibling continues, but has already surrendered both keys. The kernel
checks process membership separately. [Thread teardown](../verification/resource-lifetime/README.md#detaching-a-thread)
checks the local context and matching root, then removes membership and
both references together. It clears the pending call before disposing of
any final objects. A private file table can close before process exit.
A vfork child can keep the old address space live across exec.
During group exit or exec, the [membership walk](../verification/thread-members/README.md#retiring-siblings)
checks the caller and slot snapshot before requesting wait cancellation
for every live member. Only then does it retire siblings. Shutdown
withdraws worker proc entries before their leaders. The [resource proof](../verification/resource-lifetime/README.md)
covers the task key reads and count for either resource. Before sending a
worker, CPU 0 checks the selected VM against every task slot, including
slots whose registers are away. Only then does it take the registers and
root. The proof assumes the task table is stable and the caller selects
the right slot. The ordering with worker collection remains separate.
