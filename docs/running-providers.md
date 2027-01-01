# Running providers and proof boundaries

Keep one serialized owner of kernel services. Use the
Linux image's current memory service as the integration point for frame and
mapping contracts. Keep Linux syscall policy in the personality and keep
architecture-specific translation and device operations behind their existing
adapters. The shared-file adapter handles inode pins and writeback. C1–C8 name
responsibilities in the [foundational contracts](contracts.md#common-transition-rules).

## Running profiles

The serial, network and ordinary disk builds of both architectures use private
user mappings. `--large-root` adds anonymous, tmpfs and ext4 shared mappings on
both architectures. `--server-root` adds immutable executable snapshots in a
separate bank. The two larger builds can therefore contain mixed page kinds in
one address space. See the [build selections](../scripts/linux_build.sh) and
[shared mapping feature gate](../kernel/linux/build.rs).

The guest records referenced here use AArch64 `virt` under TCG and x86-64
q35 under KVM. They identify the tested binaries and CPU counts. Both machines
use 4 KiB pages and a fixed topology of up to four CPUs. The ordinary disk runs
include clean boots and deliberate recovery tests at one and four CPUs.
Host tests of the memory service use a software table backend.
[Arm one-CPU disk record](../compat/results/arm64-ext4-1cpu-2026-12-31.json),
[Arm four-CPU disk record](../compat/results/arm64-ext4-2026-12-31.json),
[x86-64 disk record](../compat/results/x86_64-ext4-2026-12-31.json),
[host backend](../kernel/linux/src/test_platform.rs),
[compatibility matrix](../compat/linux-matrix.json).

The [claim-by-claim table](../verification/profiles.md) links the
recorded status, applicable builds and representative source calls.
[Filter it for one guest](verification.md#running-the-proof-and-host-checks)
to separate its code from the host models and opt-in probes.

## Contract map

| Contract | Running provider and call site | Linked proof and remaining assumptions |
| --- | --- | --- |
| C1 Platform ingress | Arm FDT and fixed-layout admission, or q35 PVH start-info and RAM checks, feed `start_personality`. [Arm platform](../kernel/linux/src/platform.rs), [q35 platform](../kernel/linux/src/x86/platform.rs), [common boot adapter](../kernel/linux/src/platform_common.rs) | Arm boot geometry is checked over parsed scalar inputs. Actual loader inputs, reservation completeness, q35 RAM admission and the one-time transfer of resources to the memory service remain composition obligations. [Geometry](../verification/geometry/README.md), `PO-M4-INGRESS` |
| C2 Execution gate | CPU 0 owns services. `Memory::enter`, `assign` and `collect` bind local entry and worker dispatch to the reservation table. Each worker enters user mode through its own architecture adapter. [Memory](../kernel/linux/src/memory.rs), [scheduler](../kernel/linux/src/scheduler.rs), [Arm worker](../kernel/linux/src/workers.rs), [q35 worker](../kernel/linux/src/x86/workers.rs) | Handoff proves exact issue, return and edit guards over supplied identities. Mailbox transfer is conditional on the raw atomic and cell adapters. Selection proves decisions over supplied candidates. Actual trap binding, register provenance, wake and timer progress, and park are open. [Handoff](../verification/handoff/README.md), [exchange](../verification/exchange/README.md), [selection](../verification/selection/README.md), `PO-M4-SMP`, `PO-M4-CONTEXT` |
| C3 Authority | `Memory::authorize` checks the live space generation and worker reservation before a space may be used or edited. The Linux space table drives admission, cut and final drain. [Memory](../kernel/linux/src/memory.rs), [live authority](../kernel/linux/src/authority.rs) | Space-generation transitions and exact selected effects are checked. Authenticating the actual caller's binding and selecting the authoritative records remain open. [Space](../verification/space/README.md), `PO-M4-CONTEXT`, `PO-M4-COPY-VIEW` |
| C4 Frames and C6 retirement | The memory service leases private frames through `FrameIds`. Withdrawal cuts the exact effect, clears the leaf locally and consumes the matching receipt. `Memory::recycle` scrubs before publishing the index for reuse. Shared pools use their own alias counts and final-release paths. [Memory](../kernel/linux/src/memory.rs), [MMU adapter](../kernel/linux/src/platform_common.rs), [alias paths](../kernel/linux/src/shared.rs) | Index accounting and exact per-record transitions are proved. Backend receipt provenance, absence of a live translation or DMA alias, actual zeroing, full drain and shared pool lifetime remain open. [Frame indices](../verification/frame-ids/README.md), [retirement](../verification/retirement/README.md), `PO-M4-MMU` |
| C5 CPU translation | `Mmu` installs and withdraws leaves through the common table code and architecture-specific root switches. Arm clears with barriers and TLBI. q35 reloads CR3 with PCID and global mappings disabled. [Common tables](../kernel/linux/src/platform_common.rs), [Arm](../kernel/linux/src/platform.rs), [q35](../kernel/linux/src/x86/platform.rs), [shared leaves](../kernel/linux/src/shared_leaf.rs) | Private leaf codecs cover the one-, two- and four-bank configurations on each architecture. Server text encoders and Arm shared-cache geometry have separate claims. Table selection, mutable alias descriptors, hardware page walks, and invalidation remain separate obligations. [Arm private](../verification/retirement/README.md#user-page-descriptors), [Arm text](../verification/text-leaf/README.md), [q35 default](../verification/x86-leaf/README.md), [q35 larger roots](../verification/x86-banks/README.md), [Arm cache geometry](../verification/shared-cache/README.md), `PO-M4-MMU` |
| C7 MMIO and DMA | The mounted ext4 path passes through `Disk` and the VirtIO block adapter. Arm uses its MMIO transport and q35 uses modern VirtIO PCI. [Disk](../kernel/linux/src/disk.rs), [block driver](../kernel/linux/src/virtio_block.rs), [q35 PCI](../kernel/linux/src/virtio/pci.rs) | Queue cursors and transfer bounds are linked checks. Reserved DMA storage, transport ordering, completion, reset and persistence depend on the actual platform and device. [Queue](../verification/virtqueue/README.md), [block ranges](../verification/block-range/README.md), `PO-M4-DMA` |
| C8 Linux personality | ELF installation and syscall dispatch use the live memory service. `mmap` selects private, anonymous shared, tmpfs or ext4 paths, with a separate Server text path. [Loader](../kernel/linux/src/elf.rs), [mapping dispatch](../kernel/linux/src/vm.rs) | Linked helpers cover segment planning, private file-tail reservations and copy admission across all four page kinds. Complete Linux behavior, mapping composition and transfer remain open. [ELF](../verification/elf-load/README.md), [file tails](../verification/file-tail/README.md), [copies](../verification/space/README.md#user-copies), `PO-M4-EXEC`, `PO-M4-PERSONALITY` |

The full verifier runs the linked suites first, then the standalone authority
and bounded memory-planner checks. `--linked` includes the scratch-window
proof used by the separate M2b frame probe. The Linux images use their own
authority and memory paths. Retain the M2a authority core, M2b interval planner
and frame probe as reference slices. Reuse their contracts where applicable.
A production integration would need its own adapter and composition evidence.
[Workflow](verification.md#running-the-proof-and-host-checks),
[runner](../verification/verify.py), [inventory](../verification/inventory.json),
[M2b window](../verification/frame-window/README.md).

## Copies, aliases and worker return

`Memory::check` calls [one permission walk](../kernel/linux/src/access.rs)
for private pages, immutable text, shared anonymous memory and shared files.
The [adapter](../kernel/linux/src/memory.rs) selects the region once per page
and reports a private frame effect or a [typed alias](../kernel/linux/src/shared.rs)
after checking the corresponding leaf. The [conditional proof](../verification/space/README.md#user-copies)
covers the walk across any mixture. It requires a stable, accurate view.
Validating the concrete table selection, backing identity, translations and
their stability through the byte transfer remains open under `PO-M4-COPY-VIEW`.
[Tests](../kernel/linux/src/shared_tests.rs) cross those boundaries and
exercise permission changes, fork, final alias removal and rejection
at the last page against the software table backend.

| Page kind | Lifetime and relevant observations |
| --- | --- |
| Private | The frame ledger owns the lease. Fork copies the pages. The paired Alpine mapper checks private file mapping behavior on both architectures at one and four CPUs. [Arm record](../compat/results/arm64-alpine-programs-2026-12-31.json), [x86-64 record](../compat/results/x86_64-alpine-programs-2026-12-31.json) |
| Immutable text | Server may reuse byte-identical executable snapshots across spaces. The snapshot store counts references and bypasses writeback. Its installed leaves are immutable. Host tests cover mixed text and private tails, and both Server workload records exercise dynamic programs. [Snapshot store](../kernel/linux/src/text_snapshot.rs), [host tests](../kernel/linux/src/shared_tests.rs), [Server records](../compat/results/README.md) |
| Shared anonymous | Fresh zeroed pool pages are shared across fork. Final withdrawal scrubs the page without inode work. The paired Ubuntu fork workload covers one and four CPUs on both architectures. [Host tests](../kernel/linux/src/shared_tests.rs), [Ubuntu record](../compat/results/ubuntu-syscalls-2026-12-31.json) |
| Shared file | A resident cache page is keyed by generational inode identity and page offset. Its VFS pin survives the last alias when writeback needs retry. The Arm handoff measures mapped-file effects and both kernel orders at one and four CPUs. The x86-64 Server record covers its journal and root handoff workload. [Arm disk handoff](linux-storage.md#disk-handoff), [x86-64 Server record](../compat/results/x86_64-ubuntu-server-2026-12-31.json) |

An address space has exclusive execution even when it contains a page shared
by several address spaces. CPU 0 waits for the worker running any space
with a file-cache or anonymous alias to trap and publish its return before
resuming service or dispatch. Already-running independent workers may
continue. Immutable text can stay mapped while distinct spaces run in parallel.
On both architectures the worker restores its idle translation before
publishing a reply. CPU 0 accepts the matching ticket before editing the space.
CPU 0 then clears the affected leaf itself before final frame retirement.
Shutdown collects outstanding tickets and parks workers before teardown.
The one-to-four-CPU q35 runs and the Arm dedicated SMP probes observe these
paths for their workloads. [Dispatch](../kernel/linux/src/scheduler.rs),
[space tests and guards](../kernel/linux/src/memory.rs),
[Arm SMP record](../compat/results/arm64-smp-2026-12-31.json),
[q35 runs](../compat/results/README.md#x86-64-on-q35).

## Untouched reservations

Every profile uses the same [anonymous reservation bitmap](../kernel/linux/src/sparse.rs).
Its [verified operations](../verification/sparse-bitmap/README.md) select
a page and test or change its bit. The memory service must select the right
bitmap, keep it consistent with private, file-backed and shared pages,
and copy or clear it at the right point in a space's lifetime. These
obligations are tracked in `PO-M4-SPARSE`.

## Thread ownership and waiting

The [process table](../kernel/linux/src/process/group.rs) records each live
thread's slot. The [membership proof](../verification/thread-members/README.md)
covers updates, the last member test and moving a survivor at exec.
The [two cleanup loops](../verification/thread-members/README.md#retiring-siblings)
also run in both kernels. The first requests wait cancellation for
every member before the second requests any sibling retirement.
The proof assumes accurate slot identities and a stable projection.
Clearing the actual wait, cleaning up resources and reserving the
leader's slot are separate obligations.

The [thread clone path](../kernel/linux/src/process/threads.rs) and
[descriptor operations](../kernel/linux/src/system/local.rs) can create
a private table in the same process. Copying retains each open file
description once per descriptor, including duplicated descriptors.
A fresh table gets its own [POSIX lock owner](../kernel/linux/src/fd/record_lock.rs)
at publication. A copy that fails before publication owns no locks. The
[copy routine](../kernel/linux/src/fd.rs) checks all increments before
updating counts. Its relationship to the live file objects is tested
separately from the pool proof. The [allocation routines](../kernel/linux/src/fd.rs)
take the caller's file limit explicitly. The process owns the limit, so
changing it requires no updates to the tables used by its threads.

Both architectures and all image profiles use the same entry operations in
[resource pools](../kernel/linux/src/resources.rs) for address spaces and
descriptor tables. The [entry proof](../verification/resource-lifetime/README.md)
covers publication, generation checks, sharing and final release for a
single slot. It also verifies the count and generation comparison against a
supplied list and the effect of adding or removing one owner. The
[detach proof](../verification/resource-lifetime/README.md#detaching-a-thread)
checks both arrays, context withdrawal and membership in the same step.
It distinguishes a final table close, a final VM release and a final
thread exit. The caller checks that the root is resident. Disposal of
the returned objects remains outside this proof.
[Shutdown](../kernel/linux/src/process.rs) checks the owner lists after
worker collection. It drains waits, file tables and address spaces, then
withdraws worker proc entries before their leaders. The
[thread paths](../kernel/linux/src/process/threads.rs) must still build the
right lists and balance every reference. A separate [reservation proof](../verification/handoff/README.md#waiting-for-a-shared-run)
shows that after assigning a shared root the table denies further admission
and mapping access until its matching receipt. It assumes the caller
supplies accurate counts and uses the guards at the right times.
The [worker return check](../verification/handoff/README.md#returning-to-a-live-thread)
follows the [chosen thread](../verification/selection/README.md)
through identity revalidation, ticket creation, reservation and return.
The scheduler supplies the actual task and root projections. The platform
supplies the returned registers and the ordering of the root switch.

[Futex dispatch](../kernel/linux/src/futex.rs) reads the user word and
optional timespec. The [verified transitions](../verification/futex-wake/README.md)
compare that copied word, set the deadline, allocate the sequence and
publish a wait. Retry checks the original deadline. Wake expires the table at one
clock sample and completes the requested number of oldest matching
waiters, or all remaining matches if fewer qualify. Both the 16-slot
and 32-slot builds use this loop. The [requeue path](../kernel/linux/src/futex/transfer.rs)
reserves sequence numbers for the moved waiters before waking anyone.
The proof checks the two limits, source order and the exact fields that
can change. The caller must form the keys and compare the word correctly,
prevent an intervening write or wake during enrollment, interpret the
user-supplied limit and order clock samples, signals and exit.
[Robust cleanup](../kernel/linux/src/futex/robust.rs) supplies the
retiring slot, old TID and registered head to the
[checked walker](../verification/futex-wake/README.md#walking-a-robust-list).
Its proof checks all three header reads and composes the per-lock operation
through the list limit or sentinel, including the pending unlock. The
adapter must use the right resident space and report accurate access
results. Binding the registration to the thread and ordering the call
relative to VM release remain outside that proof.

## Shared-file adapter decision

`map_shared` and `map_shared_disk` take concrete VFS and disk objects for range
preparation and reads. Ext4 preparation can materialize file blocks before
alias publication. Memory plans capacity, stages pages and publishes aliases
after reads and backing-store pin acquisition succeed. The backing store
acquires each batch of page pins as a unit and retains the generational inode
until its last page pin drops. Repeated aliases reuse those pages and pins. If
disk pin acquisition fails, memory scrubs the staged slots and leaves existing
aliases intact. While mapped, reads overlay cached bytes and file writes patch
the accepted range. The shared-budget proof assumes accurate input counts and
fresh anonymous identities. The linked journal ordering and replay proofs cover
their own contracts under stated I/O assumptions. End-to-end durability, accurate
alias lifetimes and failure behavior remain open under `PO-M4-EXT4`.
[Memory and pins](../kernel/linux/src/shared.rs),
[disk aliases](../kernel/linux/src/shared_disk.rs),
[VFS range adapter](../kernel/linux/src/vfs/disk/range/shared.rs),
[budget](../verification/shared-budget/README.md),
[journal ordering](../verification/journal-order/README.md),
[replay](../verification/journal-replay/README.md).

### Writeback ownership

For synchronous writeback, the backing store identifies inodes it handles and
accepts a batch for a single pinned inode. The memory service selects
the pages in slot order, lending a page loader and offset/slot pairs for
one synchronous call. Ext4 checks the current size, stages data and owns
the flush policy. A failure stops selection before later inodes. Earlier
commits stand. Memory keeps every pending page and pin until the full idle
drain succeeds. It then lends each idle page to the backing store for any
resident-file writeback, scrubs and frees the slot, and drops its pin.
[Backing-store interface](../kernel/linux/src/shared_disk/writeback.rs).

[The in-memory provider tests](../kernel/linux/src/shared_disk/writeback_tests.rs)
use the production selection code and check repeated aliases, read-only
pages, ordering, pin refusal during fixed replacement, and deferred
release and retry after an inode fails. A mixed batch checks that a later
disk error also defers the earlier resident page. Existing VFS tests cover
storage failures. Memory owns allocation, leaf publication, alias withdrawal and
frame retirement.
