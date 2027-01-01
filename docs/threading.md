# Threads on Keruba

Ubuntu's glibc, Alpine's musl, Rust's standard library and CPython
all create and join native threads on AArch64 and x86-64. The test
environment is a private QEMU machine with one to four CPUs.
[Run the comparisons](../compat/threads/README.md) or
[replay the saved results](../compat/results/README.md#combined-thread-comparisons).

## What a thread owns

| Scope | State | Example |
| --- | --- | --- |
| Thread | TID, saved registers, TLS, signal mask, affinity and blocked call | One worker can wait on a pipe while a sibling handles a signal. |
| Process | PID, signal dispositions, children, CPU timers and open-file limit | A worker can collect a child created by a different thread. |
| Address space | Mappings and private futex keys | A waitable child can share memory with its parent until it runs a new program. |
| File table | Descriptor numbers and close-on-exec flags | A worker can copy the table, close an entry and keep a shared file offset on the other entries. |

The [supported clone flags](linux-initramfs.md#threads-and-scheduling)
control these relationships. A thread can leave a process while its
memory and files stay in use. Keruba checks the last reference to each
resource separately. A sleeping owner still counts.

## Running on multiple CPUs

CPU 0 owns system calls, scheduling, page-table changes and devices.
The Server build enables [paired user execution](smp.md#paired-user-entry).
Smaller builds enable it with `--paired`. CPU 0 and one worker can
run two siblings together. Before handling either return, the
kernel must get both register frames back and withdraw both CPUs from
the shared translations. A first system call can retire an entire
thread group or replace the program. The scheduler checks that the
second trap still belongs to its original live thread.

In the [first 24 boots](../compat/thread-pair/README.md#first-observations)
the instrumented build recorded slices with the two expected TIDs
on different CPUs. Both architectures showed overlap on two, three and four CPUs.
One CPU gave zero overlap.

In [another 24 boots](../compat/thread-phase/README.md), two pthreads
filtered separate halves of an image. Their execution overlapped for
about 2 ms during the calculation on both architectures. The parent
checked every pixel against an independent result. The clocks measure
overlap in the guest. They do not measure speedup.
[Another 24 boots](../compat/thread-phase/README.md#with-pairing-enabled-by-default-on-server)
compared Linux with the ordinary and measured Server images built
from the same Keruba revision.

The [Ubuntu compression comparison](../compat/results/thread-compression-20270101/README.md)
shows why we check actual execution intervals. Two Python threads
returned correct results even when the scheduler ran them one at a
time. In the candidate with weighted selection, the two worker TIDs appeared
together inside their compression calls. The archive keeps the first
two failed overlap checks as well as the later successes.

## Placement and CPU time

[The scheduler](smp.md#ownership-and-ordering) checks the thread,
process and page tables before handing over the registers and again on
return. Before sending a worker, the kernel [counts the tasks using
its address space](../verification/resource-lifetime/README.md#counting-owners-before-a-handoff).
A sleeping parent still counts. A main thread that has already exited
no longer counts, even while its process is alive.

A stop signal cancels the turn before user code runs. A blocked read
can be retried on CPU 0, but its signal handler must wait for a CPU the
thread is allowed to use.

[The niceness comparison](../compat/thread-nice/README.md) changes one
worker's CPU priority, checks that the other threads keep theirs and
checks that a new thread inherits its creator's priority.
Threads can query and explicitly request the
[normal scheduling policy](../compat/thread-policy/README.md) through
glibc. The policy priority stays at zero when the nice value changes.

A thread can set a [CPU timer](../compat/thread-itimer/README.md) for
the whole process. The other threads can spend that budget and
handle the signal. A forked child starts with its own timers off.
The [timer proof](../verification/cpu-timers/README.md) checks the
deadline arithmetic. Guest comparisons check the signal delivery.

[Six placement cases](../compat/thread-affinity/README.md) move threads
between CPUs during condition waits, signal delivery and `exec`.
Two busy pthreads exposed a timer problem on x86. CPU 0 could lose
its turn while waiting for another CPU. It now pauses its own timer
during that wait.

In a [floating-point test](../compat/thread-fenv/README.md), the parent
rounded toward zero while its two workers rounded up and down. The
workers kept their own results across CPU changes and signal delivery.
The [permission tests](../compat/thread-fault/README.md) check that a
signal describes the faulting thread's own access. A second thread
can change the page permissions without changing the reported address.

A program can [measure another thread's CPU time](../compat/thread-cpu/README.md).
The process total still includes a worker after it joins. In one test a
worker spins without making any system calls. Its sibling wakes three
times and checks that the worker has done more work each time, even
on a single CPU.

[I/O priorities](../compat/thread-ioprio/README.md) follow individual
threads through creation, fork and exec. This lets systemd request the
idle I/O class for its temporary file cleanup job. That job previously
exited with `211/IOPRIO`. [Two starts per boot](../compat/ubuntu/service.md#temporary-file-cleanup)
now pass on both architectures. Disk operations are still synchronous,
so priority has no effect on disk request ordering.

## Creating and observing threads

The first [13 pthread tests](../compat/threads/README.md) use Ubuntu's own glibc.
They cover thread-local storage, shared descriptors, mutexes, condition
variables, timeouts, signals, and starting a new program from a worker.
One case creates and joins 128 workers in groups of four. Another has
the main thread exit while a worker stays alive.

A [Rust program](../compat/thread-rust/README.md) also runs on both
architectures. It starts three workers at a time, passes jobs through
bounded channels and checks every answer. After each group joins,
the parent checks that each worker cleaned up its thread-local data.
All [eight boots](../compat/results/thread-rust-20270101/rust.json)
matched the expected 2,304 results and nine destructor calls.

[Five procfs cases](../compat/thread-proc/README.md) let a program see its
own threads. A worker can look up its name and open descriptors through
`/proc/thread-self`. A sibling can rename it. Eight detached workers
each run their TLS destructor and disappear from `/proc/self/task` on exit.

[Six process-limit tests](../compat/thread-limits/README.md) follow what
happens when a worker changes the stack limit, starts another program
or outlives the main thread. Ubuntu's glibc picked up the requested
192 KiB default in the new program and used it for a real worker.
Keruba still caps the initial stack at 512 KiB.
[A Verus proof](../verification/exec-stack/README.md)
checks that the initial data fits the byte limit before the kernel
rounds the mapping to whole pages.

## Fork, exec and wait

[Five glibc fork cases](../compat/thread-atfork/README.md) run while another
thread is still alive. One worker forks and runs a new program. The
child sees the worker's thread-local value at fork, then a fresh value
after `exec`. Other cases check callback order, a mutex handoff, shared
file writes and which signals the child inherits.

A program can also use `clone(CLONE_VM | SIGCHLD)` to start a child
with its own PID and a copy of the parent's file table. They take
turns in the same memory. The parent can keep working and use
`waitpid` to collect the child. A child that calls `exec` switches
to a new address space. [Six glibc tests](../compat/thread-vm/README.md)
matched Linux on both architectures, including a child waking its
parent on a private futex.

The newer `clone3` interface can also create a [child the parent can wait
for](../compat/thread-clone3/README.md). The parent can receive both a
PID and a file descriptor that refers to the child. It can share
memory or open descriptors independently,
and can reset caught signal handlers while keeping ignored signals.
[Supported flags and limits](linux-initramfs.md#threads-and-scheduling)
cover both interfaces.

When one process calls `exec`, a [Verus proof](../verification/resource-lifetime/README.md#replacing-one-shared-vm-owner-at-exec)
checks the step that gives it new registers and a new address space.
Every other user keeps the old memory. Preparing the image and switching
the hardware page tables are separate steps.

A [failed exec](../compat/thread-failed/README.md) leaves the process
intact. In one test a worker tries to run a missing program while its
leader sleeps on a futex. The worker can still wake the leader. Another
test retries with a valid program and checks which pipe ends it inherits.

[Five process and signal cases](../compat/thread-process/README.md)
exercise interactions between workers. In one, a worker forks a child and exits.
A second worker waits for that child and receives its exit status.
In another check, eight workers start and join twelve times. The count
in `/proc/self/status` goes from one thread to nine and back every time.

## Descriptors and shared memory

[Four pipe tests](../compat/thread-release/README.md) show when the last
writer closes on exit and `exec`. A thread can start with a private
[descriptor table](../compat/thread-files/README.md) or split off later
with `unshare(CLONE_FILES)` or `close_range`. The copy shares file offsets
with the original. Each thread can then close its own descriptors.
The limit on open files belongs to the process, even after the main thread exits.

The reverse works too. A [waitable child](../compat/thread-fdshare/README.md)
can share a descriptor table with its parent, with or without shared memory.
Closing a file in the child closes it in the parent. A successful `exec`
splits the table before closing marked files. A failed `exec` leaves it shared.

[A Verus proof](../verification/resource-lifetime/README.md#splitting-a-shared-descriptor-table)
checks that only the caller moves to the new table, with its own record
lock identity. [A second proof](../verification/file-copy/README.md)
checks the copy itself. If two descriptors point to the same open file,
copying the table adds two references. If any addition would overflow,
the kernel leaves every count unchanged. If a later step fails, such
as opening a pidfd at the descriptor limit, [cancelling the copy](../verification/file-copy/README.md#cancelling-an-unpublished-copy)
restores the original counts without closing a parent file.

[Four tests](../compat/thread-capacity/README.md) fill a 12-descriptor
table and retry with one free slot. A worker repeats the cycle eight
times, reaping every child.

[Six lock tests](../compat/thread-locks/README.md) show why the distinction
matters. Two threads in one process can block each other when they have
separate tables, while two processes sharing a table can unlock each
other's byte ranges.

[The teardown proof](../verification/resource-lifetime/README.md#detaching-a-thread)
checks when the kernel can release a file table, an address space and
the last thread in a process. Each can happen at a different time.

Forked processes can [share anonymous memory](../compat/known-differences/README.md)
on the small kernel, which has a separate 2 MiB pool.
The kernel keeps processes with shared writable pages from running at
the same time. Shared files still need a large-root build.
A [musl program booted straight from the initramfs](../compat/shared-anon/README.md)
used a shared mutex and condition variable to pass a counter between
parent and child 16 times. It then created and joined 16 threads.
All 16 boots passed on Linux and Keruba across the two architectures.

## Waiting and waking

[Seven synchronization cases](../compat/thread-sync/README.md)
cover one-time initialization, reusable barriers,
read/write locks, timed semaphores, condition broadcasts and signals
directed to individual threads. In the last case, a parent and child use
a mutex and semaphores in shared memory to exchange a value across `fork`.

[Five requeue cases](../compat/thread-requeue/README.md) check how the kernel
moves waiting threads between futex queues. The original timeout and
wake mask follow each waiter. Two mappings of the same `memfd` can now
share a queue. Programs can also write through one mapping and read the
same bytes through the other mapping or the file descriptor.

Alpine's musl uses a different way to wake several threads waiting on
a condition variable. It asks the kernel to move waiters to the mutex
queue. After adding that operation, all three waiters observed each of
three broadcasts. The [Alpine thread tests](../compat/alpine/threads/README.md)
also check TLS, a single waiter, timeouts, fork and 128 create/join cycles.

A private futex wake can reach a waiter even when the program has
temporarily disabled access to the page. The wake uses the address.
A wait still has to read the word. [Six cases](../compat/thread-wake/README.md)
cover both operations and moving a waiter to a protected page.
The two cases that check the exact destination queue keep both threads
on [one CPU](../compat/thread-wake/README.md#requeue-and-cpu-placement).

For the [legacy futex syscall](../compat/thread-interrupt/README.md),
only an untimed wait can restart after a caught signal. A wait with a
deadline returns `EINTR`, even with `SA_RESTART`. The [newer
`futex_wait` syscall](../compat/thread-futex2/README.md) rechecks the
word in both cases under `SA_RESTART`. Both interfaces use the same 32-bit
queues. Either can wake or requeue a waiter registered by the other.

A [separate check](../verification/futex-wake/README.md#restoring-registers-on-interruption)
covers the saved register update. To restart, Keruba restores the native
number and all six arguments before it saves the signal frame. Returning
an error changes only the result register. The check takes the restart
decision and native call as inputs.

[Six more cases](../compat/thread-arguments/README.md) check which error
the caller gets when several arguments are invalid. A wait checks the
timeout first. A wake ignores that argument.

[`FUTEX_WAKE_OP`](../compat/thread-wake-op/README.md) changes a word,
wakes waiters on one queue and uses the old value to decide whether
to wake a second queue. The queues can refer to the same word.
[Four tests](../compat/results/thread-wake-op-20270101/wake-op.json)
check the arithmetic, both queue arrangements and when a failed
operation leaves a changed word. The [proof](../verification/futex-wake/README.md#updating-a-word-and-waking-two-queues)
assumes the memory adapter reads and writes the intended word and
no other CPU can change it during the operation.

## Exit, cancellation and cleanup

[Nine more glibc cases](../compat/thread-exit/README.md)
also passed on Linux and Keruba on both architectures at one and four CPUs.
They cancel a blocked worker, run its cleanup handler, and exercise robust
mutexes. If an owner exits or replaces its program while holding a robust
mutex, a waiter can detect the loss and repair the protected state.

[Six native tests](../compat/thread-robust/README.md) check the lock words
themselves. In one, the parent checks its child's old mutex while the new
program is still alive. Another checks all 2,049 entries of a list. Both
kernels stop at 2,048 and still handle the pending lock.
Priority-inheritance futexes are still unsupported.

When a thread exits, the kernel checks whether anyone else still uses
its address space before clearing its registered thread ID. A parent
can share a page with a child after `fork` and still have its own address
space. In that case the child leaves the parent's word alone.

[Five tests](../compat/thread-tid/README.md) also cover the case where
the word is read-only. A waiting thread still wakes up.
[A proof](../verification/futex-wake/README.md#clearing-the-thread-id)
checks when the kernel attempts the store and requests a wake.

To check what stays allocated after workers exit, a
[small musl program](../compat/diagnostics/README.md#reclaiming-resources-after-thread-batches)
created and joined 128 threads and reaped 32 child processes. Before
shutdown it held the same resources as a copy that ran no batches.
On both architectures only the original process and its three console
descriptors remained. The pipes, waits and shared pages were gone.

## Ubuntu Server and SQLite

On Ubuntu Server, Python 3.14.4 can start a thread, append a value to a
list and join the thread. A second check starts four workers together,
gives each one a private value and sets its CPU affinity. After eight
batches, both Python and `/proc/self/status` report one thread again.
[All eight boots](../compat/results/threads-20261231/python.json) passed
on the paired Linux and Keruba machines at one and four CPUs.

We also [measured the full Ubuntu boot](../compat/results/README.md#ubuntu-server-thread-resources)
with and without those 32 workers. Just before teardown, all ten
resource counts matched the single-thread control on each machine.
Only PID 1 remained, with four descriptors and two open files.
No blocked tasks, pipes or shared pages remained.

A [threaded SQLite service](../compat/threads/README.md#threaded-sqlite-service)
used four connections to one database. Writers took turns while readers
kept their old snapshots. All 16 boots passed, including reading the 12
committed rows and the previous journal after switching kernels.

A [longer service](../compat/threads/steady.md) ran 64 batches in the same
Python process. Each created four workers and joined all four. The test
checked the original file descriptors and the thread count after every
batch. A second writer had to see a busy database while the first held
its lock. The readers had to see their old snapshots until they ended
their own transactions. The [32 disk-backed boots](../compat/results/thread-steady-20270101/README.md#disk-backed-comparisons)
included 16 clean handoffs. In each, the next kernel read all 256 rows
and the writer's 66 journal messages. This test sampled resident memory
after every batch. Small leaks can still escape a run of this length.

A [further 16 boots](../compat/results/thread-steady-20270101/interval.md)
narrowed down when the disk was busy. QEMU counted completed disk
requests between two shell prompts, just before starting the service
and just after it returned. The guest ran other processes at the same
time. The next boot on the other kernel checked the data again.

In a [separate recovery test](../compat/threads/README.md#recover-a-sqlite-log-after-the-writer-exits),
a worker ended the process while a second thread had a read transaction
open. The other kernel recovered the four committed rows and none of
the 32 pending rows. All 16 boots passed. The filesystem shut down
cleanly, so this tests losing a process while SQLite is busy.

We also ran a [Python service under systemd](../compat/ubuntu/service.md)
five times per boot. It handles a signal during a pipe read, recovers from
running out of file descriptors and commits a row to SQLite on each start.
After a clean shutdown, Linux and Keruba could each read the other's five
rows and previous boot journal on both architectures.

A [separate check](../compat/ubuntu/service.md#watching-the-timezone-file)
confirmed that systemd noticed both the switch to Chicago time and the
return to UTC. It recalculated the same 12 timers each time.

## Limits of these results

The native gate runs individual glibc and musl cases on one and four
CPUs. Version 23 also checks floating-point state and `FUTEX_WAKE_OP`.
Version 24 adds six typed futex cases. The Rust and 64-batch SQLite
workloads and the timing measurements have separate records.
The Server tests use a fixed offline configuration with a firmware
refresh timer masked. The [results index](../compat/results/README.md#combined-thread-comparisons)
keeps the early mount failures separate from complete runs.
[Resource observations](../compat/diagnostics/README.md) compare counts
at named points in those runs. They cannot establish that every program
releases every resource. For the checked invariants and their assumptions
see the [proof inventory](../verification/profiles.md).
