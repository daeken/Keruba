# Keruba

Keruba is an experimental operating system kernel written from scratch in
Rust. Its goal is to run ordinary Linux programs unchanged. Today you can
**boot Ubuntu Server 26.04.1 LTS and Alpine 3.25.1 on both AArch64
and x86-64** in QEMU. Ubuntu starts its own systemd, runs journald
and gives you a local Bash prompt with Python 3.14.4. Alpine starts
OpenRC, lets you log in over SSH and installs packages with `apk`.
Both distributions boot from writable ext4 disks.

On each architecture we booted Ubuntu with Linux, shut down, then
booted that disk with Keruba. We also did it in reverse. Ubuntu could
read the previous boot's journal and run a new service after each
switch. These tests use a local console target with cloud-init and
SSH disabled on Ubuntu.

Both architectures report `Linux 6.12.121-keruba` to `uname -sr`.
Programs that check for Linux see the expected system name. The release
suffix identifies Keruba, and `uname -v` prints `Keruba Linux personality`.
The matching files are `/proc/version` and `/proc/sys/kernel/{ostype,osrelease,version}`.
The version names our compatibility target. Some Linux features are
[still missing](docs/progress.md#boundaries-and-next-work).

Ubuntu Server on [Arm](#boot-ubuntu-server-on-aarch64) or [x86-64](compat/x86_64/ubuntu/README.md) ·
Alpine on [Arm](#boot-alpine-linux-on-aarch64) or [x86-64](compat/x86_64/alpine/README.md)

[![Ubuntu Server on Keruba showing four CPUs, systemd, the journal and Python](docs/images/ubuntu-server-aarch64.png)](docs/images/ubuntu-server-aarch64.png)

## What works today

| In QEMU | AArch64 (64-bit Arm) | x86-64 |
| --- | --- | --- |
| [BusyBox](docs/running.md) shell, pipes, scripts and job control | Yes | Yes |
| [Multiple CPUs](docs/smp.md) running separate processes | 1–4 | 1–4 |
| [Native glibc threads](compat/threads/README.md) on Ubuntu Base | 153 cases on 1 and 4 CPUs | 153 cases on 1 and 4 CPUs |
| [Alpine musl threads](compat/alpine/threads/README.md) | 6 cases on 1 and 4 CPUs | 6 cases on 1 and 4 CPUs |
| [Python threads](compat/threads/README.md#ubuntu-server-python) on Ubuntu Server | 32 workers in eight batches | 32 workers in eight batches |
| [Writable ext4](docs/linux-storage.md), direct disk boot and journal recovery | Yes | Yes |
| [Local SSH](compat/dropbear/README.md) with Dropbear | Yes | Yes |
| Program loading | Static programs, Alpine's musl programs and Ubuntu's glibc programs | Static, musl and glibc programs |
| [Alpine 3.25.1](compat/alpine/README.md) with OpenRC and `apk` | Shell, SSH and offline packages | [Shell, SSH and offline packages](compat/x86_64/alpine/README.md) |
| [Ubuntu Server 26.04.1 LTS](compat/ubuntu/cloud.md) | Full cloud root, systemd, Bash and Python 3.14.4 | [Full cloud root, systemd, Bash and Python 3.14.4](compat/x86_64/ubuntu/README.md) |
| [Ubuntu Base 26.04.1](compat/ubuntu/README.md) | Bash with job control, persistent files and offline `dpkg` installs | [Bash and offline `dpkg` installs](compat/x86_64/ubuntu/README.md#smaller-images) |
| [Smaller Ubuntu systemd console](compat/ubuntu/README.md#start-a-systemd-console) | Boots to Bash with journald active | [Bash and journald](compat/x86_64/ubuntu/README.md#smaller-images) |
| [Ubuntu Server service test](compat/ubuntu/server.md) | systemd runs a test service and powers off | systemd runs a test service and powers off |

**Use a private VM with trusted programs and disposable disks.** Everything
runs as root. The test machines have 512 MiB of RAM. Keruba has room for
16 task slots by default and 32 in the Server build. Processes and
threads draw from this same pool. CPU 0 handles system calls and devices.
Processes with separate address spaces can run in parallel.
The Server build can also [run two threads from one process together](docs/smp.md#paired-user-entry).
Smaller builds take turns unless built with `--paired`, which also
prints timings at shutdown. Both threads must stop before
the kernel handles either system call. In the [first 24 boots](compat/thread-pair/README.md#first-observations),
both architectures showed overlapping user intervals for the two
pthreads at two, three and four CPUs. The one-CPU controls showed none.

In [another 24 boots](compat/thread-phase/README.md), two pthreads
filtered separate halves of an image. Their execution overlapped for
about 2 ms during the calculation on both architectures. The parent
checked every pixel against an independent result. The clocks measure
overlap in the guest. They do not measure speedup.

[The scheduler](docs/smp.md#ownership-and-ordering) checks the thread,
process and page tables before handing over the registers and again on
return. Before sending a worker, the kernel [counts the tasks using
its address space](verification/resource-lifetime/README.md#counting-owners-before-a-handoff).
A sleeping parent still counts. A main thread that has already exited
no longer counts, even while its process is alive.
A stop signal cancels the turn before user code runs. A blocked read
can be retried on CPU 0, but its signal handler must wait for a CPU the
thread is allowed to use.
[The niceness comparison](compat/thread-nice/README.md) changes one
worker's CPU priority, checks that the other threads keep theirs and
checks that a new thread inherits its creator's priority.
Threads can query and explicitly request the
[normal scheduling policy](compat/thread-policy/README.md) through
glibc. The policy priority stays at zero when the nice value changes.
A thread can set a [CPU timer](compat/thread-itimer/README.md) for
the whole process. The other threads can spend that budget and
handle the signal. A forked child starts with its own timers off.
The [timer proof](verification/cpu-timers/README.md) checks the
deadline arithmetic. Guest comparisons check the signal delivery.
[Six placement cases](compat/thread-affinity/README.md) move threads
between CPUs during condition waits, signal delivery and `exec`.
Two busy pthreads exposed a timer problem on x86. CPU 0 could lose
its turn while waiting for another CPU. It now pauses its own timer
during that wait.
Booting directly on physical hardware is untested.

The first [13 pthread tests](compat/threads/README.md) use Ubuntu's own glibc.
They cover thread-local storage, shared descriptors, mutexes, condition
variables, timeouts, signals, and starting a new program from a worker.
One case creates and joins 128 workers in groups of four. Another has
the main thread exit while a worker stays alive.

[Six process-limit tests](compat/thread-limits/README.md) follow what
happens when a worker changes the stack limit, starts another program
or outlives the main thread. Ubuntu's glibc picked up the requested
192 KiB default in the new program and used it for a real worker.
Keruba still caps the initial stack at 512 KiB.
[A Verus proof](verification/exec-stack/README.md)
checks that the initial data fits the byte limit before the kernel
rounds the mapping to whole pages.

A program can also use `clone(CLONE_VM | SIGCHLD)` to start a child
with its own PID and a copy of the parent's file table. They take
turns in the same memory. The parent can keep working and use
`waitpid` to collect the child. A child that calls `exec` switches
to a new address space. [Six glibc tests](compat/thread-vm/README.md)
matched Linux on both architectures, including a child waking its
parent on a private futex.

[Five glibc fork cases](compat/thread-atfork/README.md) run while another
thread is still alive. One worker forks and runs a new program. The
child sees the worker's thread-local value at fork, then a fresh value
after `exec`. Other cases check callback order, a mutex handoff, shared
file writes and which signals the child inherits.

The newer `clone3` interface can also create a [child the parent can wait
for](compat/thread-clone3/README.md). It can return both a PID and a file descriptor that refers to the
child. The child can share memory or open descriptors independently,
and can reset caught signal handlers while keeping ignored signals.
[Supported flags and limits](docs/linux-initramfs.md#threads-and-scheduling)
cover both interfaces.

When one process calls `exec`, a [Verus proof](verification/resource-lifetime/README.md#replacing-one-shared-vm-owner-at-exec)
checks the step that gives it new registers and a new address space.
Every other user keeps the old memory. Preparing the image and switching
the hardware page tables are separate steps.

[Four pipe tests](compat/thread-release/README.md) show when the last
writer closes on exit and `exec`. A thread can start with a private
[descriptor table](compat/thread-files/README.md) or split off later
with `unshare(CLONE_FILES)` or `close_range`. The copy shares file offsets
with the original. Each thread can then close its own descriptors.
The limit on open files belongs to the process, even after the main thread exits.

The reverse works too. A [waitable child](compat/thread-fdshare/README.md)
can share a descriptor table with its parent, with or without shared memory.
Closing a file in the child closes it in the parent. A successful `exec`
splits the table before closing marked files. A failed `exec` leaves it shared.
[A Verus proof](verification/resource-lifetime/README.md#splitting-a-shared-descriptor-table)
checks that only the caller moves to the new table, with its own record
lock identity. [A second proof](verification/file-copy/README.md)
checks the copy itself. If two descriptors point to the same open file,
copying the table adds two references. If any addition would overflow,
the kernel leaves every count unchanged. If a later step fails, such
as opening a pidfd at the descriptor limit, [cancelling the copy](verification/file-copy/README.md#cancelling-an-unpublished-copy)
restores the original counts without closing a parent file.
[Four tests](compat/thread-capacity/README.md) fill a 12-descriptor
table and retry with one free slot. A worker repeats the cycle eight
times, reaping every child.
[Six lock tests](compat/thread-locks/README.md) show why the distinction
matters. Two threads in one process can block each other when they have
separate tables, while two processes sharing a table can unlock each
other's byte ranges.
[The teardown proof](verification/resource-lifetime/README.md#detaching-a-thread)
checks when the kernel can release a file table, an address space and
the last thread in a process. Each can happen at a different time.

Forked processes can now [share anonymous memory](compat/known-differences/README.md)
on the small kernel too. The small builds have a separate 2 MiB pool.
The kernel keeps processes with shared writable pages from running at
the same time. Shared files still need a large-root build.
A [musl program booted straight from the initramfs](compat/shared-anon/README.md)
used a shared mutex and condition variable to pass a counter between
parent and child 16 times. It then created and joined 16 threads.
All 16 boots passed on Linux and Keruba across the two architectures.

[Nine more glibc cases](compat/thread-exit/README.md)
also passed on Linux and Keruba on both architectures at one and four CPUs.
They cancel a blocked worker, run its cleanup handler, and exercise robust
mutexes. If an owner exits or replaces its program while holding a robust
mutex, a waiter can detect the loss and repair the protected state.
[Six native tests](compat/thread-robust/README.md) check the lock words
themselves. In one, the parent checks its child's old mutex while the new
program is still alive. Another checks all 2,049 entries of a list. Both
kernels stop at 2,048 and still handle the pending lock.
Priority-inheritance futexes are still unsupported.

When a thread exits, the kernel checks whether anyone else still uses
its address space before clearing its registered thread ID. A parent
can share a page with a child after `fork` and still have its own address
space. In that case the child leaves the parent's word alone.
[Five tests](compat/thread-tid/README.md) also cover the case where
the word is read-only. A waiting thread still wakes up.
[A proof](verification/futex-wake/README.md#clearing-the-thread-id)
checks when the kernel attempts the store and requests a wake.

[Seven synchronization cases](compat/thread-sync/README.md)
cover one-time initialization, reusable barriers,
read/write locks, timed semaphores, condition broadcasts and signals
directed to individual threads. In the last case, a parent and child use
a mutex and semaphores in shared memory to exchange a value across `fork`.

[Five process and signal cases](compat/thread-process/README.md)
exercise interactions between workers. In one, a worker forks a child and exits.
A second worker waits for that child and receives its exit status.
In another check, eight workers start and join twelve times. The count
in `/proc/self/status` goes from one thread to nine and back every time.

A [failed exec](compat/thread-failed/README.md) leaves the process
intact. In one test a worker tries to run a missing program while its
leader sleeps on a futex. The worker can still wake the leader. Another
test retries with a valid program and checks which pipe ends it inherits.

[Five requeue cases](compat/thread-requeue/README.md) check how the kernel
moves waiting threads between futex queues. The original timeout and
wake mask follow each waiter. Two mappings of the same `memfd` can now
share a queue. Programs can also write through one mapping and read the
same bytes through the other mapping or the file descriptor.

A private futex wake can reach a waiter even when the program has
temporarily disabled access to the page. The wake uses the address.
A wait still has to read the word. [Six cases](compat/thread-wake/README.md)
cover both operations and moving a waiter to a protected page.
The two cases that check the exact destination queue keep both threads
on [one CPU](compat/thread-wake/README.md#requeue-and-cpu-placement).
In [seven signal cases](compat/thread-interrupt/README.md), only
an untimed wait can restart after a caught signal. A wait with a deadline returns `EINTR`, even with
`SA_RESTART`.

[Six more cases](compat/thread-arguments/README.md) check which error
the caller gets when several arguments are invalid. A wait checks the
timeout first. A wake ignores that argument.

[Five procfs cases](compat/thread-proc/README.md) let a program see its
own threads. A worker can look up its name and open descriptors through
`/proc/thread-self`. A sibling can rename it. Eight detached workers
each run their TLS destructor and disappear from `/proc/self/task` on exit.

[I/O priorities](compat/thread-ioprio/README.md) follow individual
threads through creation, fork and exec. This lets systemd request the
idle I/O class for its temporary file cleanup job. That job previously
exited with `211/IOPRIO`. [Two starts per boot](compat/ubuntu/service.md#temporary-file-cleanup)
now pass on both architectures. Disk operations are still synchronous,
so priority has no effect on disk request ordering.

A program can [measure another thread's CPU time](compat/thread-cpu/README.md).
The process total still includes a worker after it joins. In one test a
worker spins without making any system calls. Its sibling wakes three
times and checks that the worker has done more work each time, even
on a single CPU.

Alpine's musl uses a different way to wake several threads waiting on
a condition variable. It asks the kernel to move waiters to the mutex
queue. After adding that operation, all three waiters observed each of
three broadcasts. The [Alpine thread tests](compat/alpine/threads/README.md)
also check TLS, a single waiter, timeouts, fork and 128 create/join cycles.

We also checked what stays allocated after the workers exit. A
[small musl program](compat/diagnostics/README.md#reclaiming-resources-after-thread-batches)
created and joined 128 threads and reaped 32 child processes. Before
shutdown it held the same resources as a copy that ran no batches.
On both architectures only the original process and its three console
descriptors remained. The pipes, waits and shared pages were gone.

On Ubuntu Server, Python 3.14.4 can start a thread, append a value to a
list and join the thread. A second check starts four workers together,
gives each one a private value and sets its CPU affinity. After eight
batches, both Python and `/proc/self/status` report one thread again.
[All eight boots](compat/results/threads-20261231/python.json) passed
on the paired Linux and Keruba machines at one and four CPUs.

We also [measured the full Ubuntu boot](compat/results/README.md#ubuntu-server-thread-resources)
with and without those 32 workers. Just before teardown, all ten
resource counts matched the single-thread control on each machine.
Only PID 1 remained, with four descriptors and two open files.
No blocked tasks, pipes or shared pages remained.

A [threaded SQLite service](compat/threads/README.md#threaded-sqlite-service)
used four connections to one database. Writers took turns while readers
kept their old snapshots. All 16 boots passed, including reading the 12
committed rows and the previous journal after switching kernels.

In a [separate recovery test](compat/threads/README.md#recover-a-sqlite-log-after-the-writer-exits),
a worker ended the process while a second thread had a read transaction
open. The other kernel recovered the four committed rows and none of
the 32 pending rows. All 16 boots passed. The filesystem shut down
cleanly, so this tests losing a process while SQLite is busy.

We also ran a [Python service under systemd](compat/ubuntu/service.md)
five times per boot. It handles a signal during a pipe read, recovers from
running out of file descriptors and commits a row to SQLite on each start.
After a clean shutdown, Linux and Keruba could each read the other's five
rows and previous boot journal on both architectures.
A [separate check](compat/ubuntu/service.md#watching-the-timezone-file)
confirmed that systemd noticed both the switch to Chicago time and the
return to UTC. It recalculated the same 12 timers each time.

[A disk handoff test](compat/results/ext4-shared-2ed9379/README.md)
caught a stack overflow while saving a directory. Keruba now writes
one directory block at a time. Linux and Keruba took turns writing
a memory-mapped file and checking all 12,325 bytes and 513 hard
links after reboot. Both directions passed on both architectures
with one and four CPUs.

**Disk activity can still stall other programs.** Grouping ext4 reads
reduced the number of requests on one workload from 18,138 reads to
1,334 for the same bytes. In [paired four-CPU x86 KVM runs](compat/results/README.md#comparing-ext4-reads-in-groups),
the 99th percentile for a pipe round trip during large `fsync` calls
fell from 484 ms to 134 ms. The [test](compat/latency/README.md) also
measures timers, fork/exec and shared writes on both architectures.
An optional [diagnostic build](compat/diagnostics/README.md) records the
last calls, waits and disk errors without putting them on the console.

[![Four-CPU Alpine boot showing Linux 6.12.121-keruba in OpenRC and uname](docs/images/alpine-aarch64.png)](docs/images/alpine-aarch64.png)

[See the SSH session and package install](docs/images/alpine-aarch64-ssh.png)
· [Read the test results](compat/results/README.md)
· [Follow development](docs/progress.md)

## Linux Test Project

Keruba now passes every command that Linux 6.12.121 passes in our
[82-command profile](compat/ltp/README.md). We run each command in
a fresh Ubuntu Base VM.

| Commands passed | [First run](compat/results/ltp-20260930/first/cases.csv) | [With memory reporting](compat/results/ltp-20260930/meminfo/cases.csv) | [After syscall changes](compat/results/ltp-20260930/after/cases.csv) | [Repeat](compat/results/ltp-20260930/repeat/cases.csv) | Linux |
| --- | ---: | ---: | ---: | ---: | ---: |
| AArch64 | 6 | 74 | 81 | 81 | 81 |
| x86-64 | 7 | 75 | 82 | 82 | 82 |

Initially, 75 commands on each architecture stopped in setup because
`/proc/meminfo` was missing. Once they could run, seven needed more
work on vector I/O, pipes, clocks and shared memory. Both Arm kernels
skip `futimesat01` because the test has no syscall number for that ABI.
We rebuilt the guest images and repeated all four runs. Every command
gave the same verdict and pass count. [Compare the 82 commands](compat/results/ltp-20260930/history.csv)
or [inspect the original logs](compat/results/ltp-20260930/README.md).
We also [rebuilt the original kernels](compat/results/ltp-20260930/README.md#rebuilding-the-first-kernels)
and reproduced the first results, including the setup errors.
Fresh runs after changes to [thread membership](compat/results/ltp-20260930/README.md#thread-membership-regression)
and [heap mappings](compat/results/ltp-20260930/README.md#heap-mapping-regression)
still matched Linux on every comparable command. These numbers describe
the selected commands only.

## Boot Alpine Linux on AArch64

Keruba starts Alpine's `/sbin/init` directly from writable ext4.
BusyBox runs as process 1. It asks OpenRC to set the hostname and start
services, then opens a shell.

On an Apple Silicon Mac, install [rustup](https://rustup.rs/), Python 3.10+,
QEMU 11.1.4 (`qemu-system-aarch64`) and Docker Desktop. The
[toolchain file](rust-toolchain.toml) selects Rust 1.100.1 and the Arm
target. Run these commands from the checkout.

**For a new disk**, cache the inputs and build a 64 MiB image.
Docker prepares the disk. The guest runs in QEMU.

```sh
docker pull --platform linux/arm64 debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f
python3 -B compat/alpine/base.py fetch
python3 -B compat/alpine/base.py create ~/keruba-oracle/alpine/aarch64/root.img
```

**To boot an existing disk**, run just this command. It builds Keruba
and opens a serial console. Only one VM should write to the image at a time.

```sh
python3 -B scripts/linux_disk.py --root --cpus 4 ~/keruba-oracle/alpine/aarch64/root.img
```

At the `alpine:~#` prompt, try the following.

```sh
uname -a
cat /etc/alpine-release
rc-status
apk --no-network --repositories-file /dev/null add /opt/apks/*.apk
echo '[2,3,5]' | jq add
exit
```

You should see `10`. The image includes four signed packages for offline
installation. `exit` shuts the guest down cleanly. Boot the same disk
again and `jq --version` will still work. Files under `/root` survive.
Files under `/run` disappear. The serial guest has no network interface.

For a **temporary SSH session**, follow the [Dropbear setup](compat/alpine/README.md#local-ssh-console)
and run `python3 -B compat/alpine/console.py --cpus 4`. It forwards a port
on localhost and throws away its private disk when you exit.

## Boot Ubuntu Server on AArch64

Use the [Arm prerequisites](#boot-alpine-linux-on-aarch64) and `xz`.
These commands download the Ubuntu Server root archive, create a 2 GiB
disk and boot a private copy on four virtual CPUs. Allow several minutes
for startup. The formatter needs 1.5 GiB of temporary RAM in Docker.

```sh
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py create --cloud target/ubuntu-server.img
python3 -B compat/ubuntu/systemd_console.py run --cloud --disk target/ubuntu-server.img
```

Here's what the four-CPU guest reported.

```text
ubuntu# uname -a
Linux ubuntu 6.12.121-keruba Keruba Linux personality aarch64 GNU/Linux
ubuntu# cat /proc/1/comm
systemd
ubuntu# systemctl is-system-running --wait
running
ubuntu# systemctl is-active systemd-journald
active
ubuntu# python3 -V
Python 3.14.4
ubuntu# dpkg-query -W -f='${db:Status-Status}\n' | grep -c '^installed$'
614
```

You can also [start a Python service](compat/ubuntu/cloud.md#run-a-python-service)
with `systemctl` and read its output in `journalctl`. Use `exit 0` to
shut down. [The Server guide](compat/ubuntu/cloud.md) explains how to
keep changes.

**Ubuntu can switch kernels between boots.** In the
[one- and four-CPU tests](compat/results/README.md#rebooting-the-same-ubuntu-installation),
Keruba booted Ubuntu disks last used by Linux, and Linux booted disks
last used by Keruba. Both could read the previous boot's journal.
A Python service logged the release of the kernel it was running on.
Linux verified the journals on read-only copies of all eight disks.
On both kernels, `dpkg` identifies the architecture as `arm64` and
Python selects the `linux-aarch64` platform for binary packages.

The 614 packages are what's installed on the image. Only some have
been tested. The VM boots to a local console with cloud-init and SSH
disabled. It skips the installer and multi-user login. Expect warnings
about unsupported features such as netlink and core dumps. D-Bus services
that need a separate user or group ID cannot start yet.

## Boot Ubuntu with systemd on AArch64

Use the [Arm build tools and formatter](#boot-alpine-linux-on-aarch64)
above. The first two commands fetch Ubuntu's archives. The last one
builds a disposable ext4 disk and starts a local root shell on four
virtual CPUs. Allow a few minutes for the first boot.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/systemd_console.py run
```

At `ubuntu# ` try `uname -a`, `cat /proc/1/comm` and
`systemctl is-active systemd-journald`. Type `exit` to power off.
[The console image](compat/ubuntu/README.md#start-a-systemd-console)
combines Ubuntu Base with selected Ubuntu Server files. It keeps
Ubuntu Base's package database and uses no BusyBox. The full cloud
installation and multi-user login are outside this image.

[![Ubuntu Bash on four Keruba CPUs showing systemd as PID 1 and journald active](docs/images/ubuntu-aarch64.png)](docs/images/ubuntu-aarch64.png)

## Boot Ubuntu Base on AArch64

Ubuntu Base provides the command-line programs. A small BusyBox init
starts the console. For Ubuntu's own init and services, see
[the Server boot](#boot-ubuntu-server-on-aarch64).

With the [pinned Arm BusyBox](compat/m4/README.md#reproduce) and the
formatter container above cached, run these commands from the checkout.

```sh
python3 -B compat/ubuntu/base.py fetch
python3 -B compat/ubuntu/console.py
```

At `ubuntu# ` try `uname -a`, `cat /etc/os-release` and
`dpkg-query -W bash dash libc6`. Type `exit` to shut down.
The launcher discards this disk on exit. The [Ubuntu guide](compat/ubuntu/README.md)
shows how to keep a disk and repeat the eight-boot shell comparison.

We also [tested package installs](compat/ubuntu/README.md#install-a-local-package)
by moving the same disk between Keruba and Linux. Each kernel could build
and install a `.deb`, verify a package installed by the other kernel and
remove it. All 12 boots passed with one or four CPUs. This test uses a
small local package without dependencies or install scripts.

## Boot Ubuntu Server's systemd on AArch64

The [Server test](compat/ubuntu/server.md) boots a selection of files from
Ubuntu's Arm cloud image. Systemd mounts `/tmp`, starts the journal and
runs a service that checks PID 1, the active journal service and glibc.
Then it remounts the root disk read-only and powers off. This image has
no BusyBox, installer, cloud-init or login prompt.

```sh
python3 -B compat/ubuntu/server.py fetch
python3 -B compat/ubuntu/server.py run --cpus 4
```

Look for the service's message on the serial console.

```text
KERUBA-UBUNTU-SERVER: Ubuntu 26.04.1 LTS | PID 1: systemd | aarch64 | glibc 2.43
```

After shutdown we booted Linux with a read-only copy of each test disk.
Ubuntu's own [journal checker](compat/ubuntu/server.md#read-the-journal-after-shutdown)
accepted all four logs from Keruba and Linux with one and four CPUs.
Each log contained the service's message and the final shutdown entry.

## How much is verified?

We check Keruba in two different ways.

- **Run the same programs on both kernels.** In one [12-boot comparison](compat/results/README.md#alpine-on-aarch64),
  Keruba installed four Alpine packages. Linux ran them and removed them.
  Then the two kernels traded places. The filesystem passed its check
  after every boot.
  The [compatibility matrix](compat/linux-matrix.json) records exactly
  which behaviors have a comparison. A [separate check](compat/known-differences/README.md)
  tracks differences in the default build. All three original probes
  now match Linux, including the stack-limit change and a shared
  anonymous page across fork. The original failures stay available.
- **Prove individual rules in the kernel.** For example, [Verus checks](verification/elf-load/README.md)
  that an accepted program segment fits in its address range and doesn't
  overlap an earlier segment. Whether the kernel reads the file correctly
  and installs those pages is a separate question.

The [proof inventory](docs/progress.md#proof-status) records **52 verified
claims, 6 conditional claims and 18 specified without proof**. There are
36 open proof obligations. The kernel as a whole remains unverified.
Run `python3 -B verification/verify.py --status` to read the inventory
or follow the [verification guide](docs/verification.md) to rerun the proofs.
For example, the [futex proof](verification/futex-wake/README.md) checks
which arguments the kernel reads and in what order. A failed request
check leaves the queue and counter alone. Retrying a wait cannot
extend its timeout. A wake already recorded
for a thread survives even if the thread resumes after the deadline.
The proof also checks which threads move to a second queue and that
each keeps its original timeout and wake mask. For a robust mutex,
[another check](verification/futex-wake/README.md#robust-mutex-ownership)
shows that only the departing owner can mark its word abandoned and
that this preserves the waiter bit. When a store is needed, the kernel
must get a successful result before requesting a wake. The
[list proof](verification/futex-wake/README.md#walking-a-robust-list)
also checks when to stop, even if the list loops back on itself, and
when to handle a pending lock. These checks assume accurate memory
access results and the right thread identity.

A worker can hand registers back only after it sees its idle page table
again. The [mailbox proof](verification/exchange/README.md#returning-a-saved-frame)
checks which registers go in, which come out and which thread gets
named on the reply. It assumes the processor reports the active table
correctly. Clearing stale translations still needs a hardware argument.

[CPU 0 checks its own table](verification/handoff/README.md#checking-the-local-page-table)
before user entry, on return and after switching back to idle. If
the hardware observation and the selected slot disagree, neither
thread can release the shared address space.

The [worker return proof](verification/handoff/README.md#returning-to-a-live-thread)
checks a worker's reply against the saved thread and address space.
On a mismatch the reservation stays intact. If two threads used the
same page tables together, CPU 0 has to stop using them before it can
accept the returned registers. The [paired dispatcher](verification/handoff/README.md#collecting-a-paired-reply)
leaves even an early worker reply unread if the local check fails.
A separate check restores the result
only to the same live owner. The proof relies on accurate identities
and on the platform saving the right registers.

Once both threads return, CPU 0
[accounts for both intervals](verification/selection/README.md#serving-the-two-traps)
before handling either trap. If one thread replaces the program, the
other thread’s old syscall must never run in the new program. Verus
checks that decision for any task table left by the first handler.
The proof assumes accurate task identities and trap classification.

A process tracks the exact slots occupied by its threads. When a worker
replaces the program with `exec`, it takes the leader's slot and releases
its old one. The [membership proof](verification/thread-members/README.md)
checks this move and shows that only the last live thread can leave the
group empty. It checks that the kernel asks to cancel every futex wait
in the group before retiring a sibling. A [test with a waiting child](kernel/linux/src/process/tests/siblings.rs)
shows why this matters. The child receives a wakeup that a departing
thread could have taken. At shutdown the kernel compares each set with the live task
table, catching wrong slots even when the count is right.

A separate [proof](verification/resource-lifetime/README.md#counting-owners-before-a-handoff)
checks how the kernel reads each task's address space and file table.
It shows when a second task holds the same resource, even if that task
is asleep or running on a worker CPU. The proof assumes that creating or
retiring a task has finished before the count starts. At shutdown the
kernel checks that all waits, open files and address spaces are gone.

One permission check now covers a buffer even if it crosses from
private memory into a shared mapping. Its [proof](verification/space/README.md#user-copies)
assumes the kernel reports the right pages and permissions and keeps
them stable through the copy.
The [proof inventory by build](verification/profiles.md) links each
claim to its callers. The [guide to running code](docs/running-providers.md)
explains which parts each build uses and where the proofs stop. The pthread results above
come from running programs in guests.

## Find your way around

In Keruba's [framekernel design](docs/architecture.md), privileged
components call each other directly and pass explicit permission to use
resources. A separate layer implements the system calls Linux programs
expect. The compatibility goal is to run Linux applications. Linux
drivers and kernel modules are outside that goal.

- [Run BusyBox on Arm](docs/running.md#run-busybox-on-aarch64) or [x86-64](docs/running.md#run-busybox-on-x86-64)
- [Install a disk, save files and test recovery](docs/running.md#save-files-on-an-ext4-disk)
- [Reproduce the comparisons](docs/running.md#check-the-userspace-image) or [try the small boot probes](docs/running.md#independent-boot-and-architecture-probes)
- [Architecture contracts](docs/contracts.md) · [Design decisions](docs/adr/0001-core-authority-boundaries.md) · [Linux compatibility](docs/linux-compatibility.md)

[MIT license](LICENSE)
