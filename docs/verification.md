# Verification workflow

**Specify before implementing; defer proofs, not provability.** Give each new
interface an abstract state and document legal inputs, success and failure
transitions, concurrency and progress guarantees, and authority/lifetime effects.
A `Result` type, a successful Verus run, or a host test isn't a substitute for
those contracts.

## Running the proof and host checks

For a quick status report, run `python3 -B verification/verify.py --status`.
This reads the [claim inventory](../verification/inventory.json), checks
for duplicate IDs, missing dependencies and stale source references,
and lists the open M4 obligations. It reads recorded claims without
invoking the solver or running tests.

The [profile table](../verification/profiles.md) maps each claim to its
builds and source entry points. To filter it to a particular Linux guest,
select the architecture, root profile and any optional features.
The default root is the initramfs. Server includes paired user entry.
Select `--root bootstrap` for the developer kernel, which also uses networking.
For smaller profiles use `--paired` to include that code. The following
commands show two Arm builds and x86-64 Ubuntu Server.

```sh
python3 -B verification/profiles.py --arch aarch64
python3 -B verification/profiles.py --arch aarch64 --paired
python3 -B verification/profiles.py --arch x86_64 --root server-root --network
```

Use the following filters to see just the Xavier-specific claims. The
[fixed-pool initramfs](../verification/xavier-leaf/README.md) uses a
descriptor format for a fixed set of user frames. The [disk image](../verification/xavier-root-window/README.md)
uses dynamic memory and checks which sectors can hold a guarded root.
The [capture image](../verification/xavier-capture-window/README.md)
also checks HD60 Pro buffer offsets and the copy interval. The
[GPU image](../verification/gv11b-gpfifo/README.md) checks how the
driver encodes the address and length of a command buffer. Its
[queue cursor](../verification/gv11b-cursor/README.md) checks slot
advancement, consecutive releases and the completion decision. The
[host1x counter proof](../verification/nvgpu-sync/README.md) checks
when the Tegra driver can retire a fence or advance its recorded
submission count, including when the counter wraps.
The [KMS color proof](../verification/xavier-color/README.md) checks
how one input pixel and the three color ramps produce the four bytes
sent to the inherited display. A separate model covers bank selection
and channel routing for a shared curve. AArch64 tests exercise the
actual NEON instructions. The [NvMap range proof](../verification/nvmap-registration/README.md)
checks which length takes priority and that every requested byte fits
inside the minimum page span without address overflow. Page pinning
and GPU writes have separate hardware tests. The [GV11B lane
proof](../verification/gv11b-pairs/README.md) checks a channel number
against the size of a reservation and selects its queue. The runner
also explores allocation and retirement in a six-pair table.
The [DRM synchronization object proof](../verification/drm-syncobj-handles/README.md)
checks the Rust operations that maintain one render file's handle table.
It covers growth, lookup, head updates, deletion and the absence of
retired handles. It leaves completion of the GPU work to separate tests.
The [KMS CLOSEFB proof](../verification/drm-closefb/README.md) checks
how closing the selected ID transfers its backing to the retained slot.
A release error preserves the selection and reference for a retry.
Each board suite has its own runner. The generic Arm view omits the board-specific
claims.

```sh
python3 -B verification/profiles.py --xavier fixed-initramfs
python3 -B verification/profiles.py --xavier root
python3 -B verification/profiles.py --xavier capture
python3 -B verification/profiles.py --xavier gpu
python3 -B verification/profiles.py --xavier gpu-capture
```

Keep `profiles`, `call_sites` and `use` in the inventory alongside the
claim. Each source anchor is a literal fragment from a caller or entry
point. A design-only contract has no executable caller. The profile
filter selects likely uses based on the build flags. A matching anchor
cannot prove that an image calls a function correctly. After an edit,
regenerate and check the table with

```sh
python3 -B verification/profiles.py > verification/profiles.md
python3 -B -m unittest verification.test_profiles
```

Install Rust through rustup. The root `rust-toolchain.toml` selects the compiler
and bare-metal target used for the kernel. For the verifier, also install the host
components required by the pinned Verus distribution:

```sh
rustup component add --toolchain 1.100.1 rustc-dev llvm-tools
```

The UDP batch suite compiles the developer kernel's network tests
with Cargo offline. On a fresh machine, first populate the Cargo cache
for this separate workspace. The other suites use the root workspace,
including the scheduler tests for Xavier disk root.

```sh
cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
```

Download the appropriate ZIP from [Verus release 0.2026.12.06.d8ac11a](https://github.com/verus-lang/verus/releases/tag/release/0.2026.12.06.d8ac11a).
Match its SHA-256 (`shasum -a 256 <archive>` or `sha256sum <archive>`) against
[`verification/toolchain.lock.json`](../verification/toolchain.lock.json) before
extracting. Keep the bundled solver and libraries together with the executable;
put that directory on `PATH` or set `VERUS` to its `verus` executable:

```sh
VERUS=/absolute/path/to/verus python3 verification/verify.py
```

For kernel development, add `--linked` to run the [suites for code
linked into images](../verification/verify.py), including their native
tests and negative controls. The full command runs these first,
then the standalone proofs and the compiler attribution tests.

The [VirtIO queue suite](../verification/virtqueue/README.md) allows
30 seconds per Verus process by default. Other timed linked proofs
allow 60 seconds. Older checkouts of the queue suite used a fixed
30 seconds even in slow guests. In current checkouts, set
`KERUBA_VERUS_TIMEOUT=300` to give these invocations five
minutes each. This changes only the runner's wall clock limit. The
solver settings, proof inputs, expected contract failures and compiler
timeouts stay the same. A timeout always fails the run.

To save a compact [record](../verification/results/e98c618.json) for a
clean checkout, capture both output streams and wait for the full run to
succeed. Set `VERUS` to the pinned executable as above.

```sh
mkdir -p target
rev=$(git rev-parse HEAD)
python3 -B verification/verify.py >target/verus.log 2>&1 &&
    python3 -B verification/summary.py target/verus.log --revision "$rev" >target/verus.json
```

Add `--cases` to the summary command to keep each Rust test name,
including repeated invocations, each rejected variant and each
standalone compiler diagnostic. See the [first bootstrap control](../compat/results/bootstrap-20270101/linux.json)
and its [guest comparisons](../compat/results/bootstrap-20270101/README.md).

The [summary tool](../verification/summary.py) checks the log for each
suite in order and the final standalone results. It records the supplied
revision and the log hash. It counts each invocation, including repeated
architecture and size profiles, and separates standalone results.
It cannot establish the checkout identity from the log alone. The
[claim inventory](../verification/inventory.json) counts named contracts
independently.

The full run checks `checked_byte_end`, an executable helper for checked half-open byte
range arithmetic. Its contract characterizes success **and** rejection for all
inputs, and guarantees the exact end on success. It also runs the
[host authority checks](authority-slice.md), including the internal transition
proofs, tests over the same source, and external API probes. The
[M2b interval planner](../crates/memory-plan/README.md) checks exact acceptance
and output geometry for a bounded descriptor, using the same source for the
proof and host tests. Those standalone targets remain unlinked.

The same command also checks the following executable decisions built from
the same Rust bodies as the corresponding images.

| Source and scope | What the proof establishes |
| --- | --- |
| [Shared window](../verification/frame-window/README.md) | One scratch window, exact publication or uncertainty, matching withdrawal and acknowledgement, and checked counter advancement |
| [Retirement](../verification/retirement/README.md) | Exact effect matching in a single software record, revocation, acknowledgement, scrub, reissue and permission change |
| [User page descriptors](../verification/retirement/README.md#user-page-descriptors) | Exact software encoding, classification, uniqueness and agreement with a supplied current record in the one-, two- and four-bank Arm builds |
| [Arm immutable text snapshots](../verification/text-leaf/README.md) | Exact physical frame, no writable encoding, bounds and unique recovery for all 4,095 Server text slots |
| [Shared page addresses](../verification/shared-cache/README.md) | Exact, aligned, disjoint pages in the 512-slot anonymous window on small kernels or the 4,096 base and 7,680 optional slots on larger kernels. The optional bank also excludes supplied boot data. |
| [Shared mapping limits](../verification/shared-budget/README.md) | Exact pool and writeback limits for fresh anonymous mappings and overlapping file aliases, given the page counts |
| [UDP message batches](../verification/datagram-batch/README.md) | Both LP64 addresses or overflow, bounded count, ordered attempts and the exact completed prefix on a failed call |
| [Arm developer kernel](../verification/arm-bootstrap/README.md) | Encoding and decoding private page descriptors for the 27 additional banks |
| [x86-64 large roots](../verification/x86-banks/README.md) | Private page words in two, four or 31 banks and immutable text below q35 firmware memory |
| [x86-64 user leaves](../verification/x86-leaf/README.md) | Exact 64-bit word classification, physical and permission fields, round trips and uniqueness in the x86-64 frame bank |
| [Heap ranges](../verification/heap/README.md) | Exact byte rounding, overflow and page containment for fixed anonymous replacement and unmap |
| [Stack limits and exec](../verification/exec-stack/README.md) | Limit updates, exact byte admission, page rounding and the source offset of every staged byte |
| [ELF load segments](../verification/elf-load/README.md) | Role and window selection, checked relocation, exact file and virtual ranges, permissions, prefix overlap and segment limit |
| [Private file mappings](../verification/file-tail/README.md) | Address-to-bit selection, reservation changes and the access classification for pages wholly beyond EOF |
| [Anonymous reservations](../verification/sparse-bitmap/README.md) | Containing-page selection, exact single-page insertion and removal, isolation of every other bit and out-of-arena lookup and removal |
| [Frame indices](../verification/frame-ids/README.md) | Partition of unused, recycled and leased indices, exact accounting, issue order, local updates and release after reported scrub |
| [Space authority](../verification/space/README.md) | Per-slot generation and cut, composition with a selected frame record and checked identity batch arithmetic |
| [Boot geometry](../verification/geometry/README.md) | The 512 MiB profile's accepted scalar inputs, exact pool and page-rounded disjointness of the input reservations |
| [User ranges](../verification/range/README.md) | Overflow-safe admission and exact page coverage of the low and split user address ranges, including empty and unaligned requests |
| [User copies](../verification/space/README.md#user-copies) | Exact acceptance and rejection across private, text, shared anonymous and shared file pages, conditional on stable active-root and page observations from the memory service |
| [VirtIO cursor](../verification/virtqueue/README.md) | Outstanding ring capacity, distinct heads, 16-bit index wrap, FIFO completion identity and counter exhaustion |
| [VirtIO block ranges](../verification/block-range/README.md) | Sector capacity, whole transfer admission, exact chunk progress and preservation of the exclusive sector end for 4 KiB or 64 KiB reads and writes |
| [JBD2 publication](../verification/journal-order/README.md) | Order of flushes, commit, checkpoint and retirement, error propagation and the abstract recovery result for any journaled home block at each action under the I/O contract |
| [JBD2 replay](../verification/journal-replay/README.md) | Which descriptor or revoke affects a home block at commit, pending reset and offset decoding |
| [JBD2 journal layout](../verification/journal-plan/README.md) | Exact transaction fit, payload locations, descriptor tag offsets and final markers |
| [ext4 extent lengths](../verification/ext4-length/README.md) | Initialized and unwritten length limits, decoding of every raw field and round trips |
| [ext4 range windows](../verification/ext4-window/README.md) | Source and destination slices for each edit, matching file offsets and earlier EOF prefix |
| [ext4 cache packing](../verification/ext4-packing/README.md) | Positions of all bytes after rotating a packed tail, bounds and pairwise separation of live extents |
| [ext4 block search](../verification/ext4-search/README.md) | Wraparound scan order, exact single-bit update, cursor advancement and exhaustion on a bounded allocation bitmap |
| [ext4 block groups](../verification/ext4-groups/README.md) | Geometry for up to 16 groups, block coverage through the final group, disjoint bitmap slices and exact inode lookup |
| [ext4 directory records](../verification/ext4-record/README.md) | Exact record acceptance and forward progress, aligned placement and legal final padding for both 4 KiB directory layouts |
| [Worker return](../verification/handoff/README.md#returning-to-a-live-thread) | Paired withdrawal, matching task and VM identity, [installation of the returned registers](../verification/handoff/README.md#installing-the-returned-registers), occupied-slot rejection and restoration through one admitted dispatch |
| [SMP reservations](../verification/handoff/README.md) | Disjoint worker reservations, exact free CPU mask, required return given owner and alias counts, [paired local and worker withdrawal](../verification/handoff/README.md#withdrawing-two-attachments), context recovery, stale receipt rejection and conditions for clearing all reservations |
| [Local user entry](../verification/handoff/README.md#checking-the-local-page-table) | Three checks of CPU 0's selected slot and installed page table. A failed check retains both reservations, conditional on accurate platform observations. |
| [Paired dispatcher](../verification/handoff/README.md#collecting-a-paired-reply) | Conditional on the engine and mailbox adapters, a local refusal leaves an early response unread. Successful recovery preserves both frames and the origin of each timing record |
| [SMP mailboxes](../verification/exchange/README.md) | Exclusive ownership, exact transfers and the saved response after observing the idle table, conditional on the atomic, cell and worker adapters |
| [Priority inheritance](../verification/pi-donation/README.md) | Exact minimum nice over all reachable donors on a supplied graph, including cycles, at both task limits |
| [Weighted turns](../verification/priority/README.md) | Eligible credits, maximum ties, saturation, rejected choices, exact winner debit and conservation away from saturation |
| [Scheduler decisions](../verification/selection/README.md) | First eligible slot, selection within one table length of 16, 32 or 64 decisions for every continuously eligible slot, four- and eight-CPU placement, local peer preference, [paired placement](../verification/selection/README.md#choosing-a-sibling), [accounting and service order after both traps](../verification/selection/README.md#serving-the-two-traps) |
| [Resource lifetimes](../verification/resource-lifetime/README.md) | Typed VM and file-table keys, the selected owner count across all task slots, publication, sharing, last-owner release, reuse and exclusion of stale keys |
| [Private descriptor copies](../verification/file-copy/README.md) | Count every alias, preserve descriptor flags and prove that cancelling a new copy restores the original counts |
| [Shared VM exec](../verification/resource-lifetime/README.md#replacing-one-shared-vm-owner-at-exec) | Transfer the prepared image to one owner and preserve every peer and its old VM |
| [Thread membership](../verification/thread-members/README.md) | Exact live slots, last-thread exit, group wait cancellation before sibling retirement and promotion at exec |
| [CPU timers](../verification/cpu-timers/README.md) | Initial tick, remaining duration and one periodic or one-shot expiration at a supplied sample, including saturation and overflow |
| [Futex entry](../verification/futex-wake/README.md#preparing-and-applying-a-request) | Resume a saved wait without user reads or apply the precise request for seven commands, checking reads, stores, one clock sample, status, counter and task table |
| [Futex wait](../verification/futex-wake/README.md) | Compare a copied word, allocate a fresh sequence, set the deadline, preserve an existing result and consume or cancel the wait |
| [Futex wake](../verification/futex-wake/README.md) | At both task limits, expire waits against one clock sample, complete the oldest matching waits and count distinct successes up to the requested limit |
| [Futex requeue](../verification/futex-wake/README.md#moving-waiters-between-queues) | Complete and move ordered prefixes, count same-key moves, preserve wait metadata and reject sequence exhaustion before waking |
| [Thread ID on exit](../verification/futex-wake/README.md#clearing-the-thread-id) | Use the old VM owner count to decide whether to attempt a zero store and whether to request a single non-private wake afterward |
| [Robust lists](../verification/futex-wake/README.md#walking-a-robust-list) | Decode the three-word header and check the exact ordered accesses and wake requests through a 2,048-link walk, pending operation and access errors |
| [Robust ownership](../verification/futex-wake/README.md#robust-mutex-ownership) | Reserve a 30-bit TID, resolve a tagged link and signed offset, and order the lock load, owner-death store and wake request even when a memory access fails |

The space runner also checks user copies. All suites use the pinned
Verus with `--no-cheating`. Standalone suites repeat some definitions, so
their counts cannot be added to obtain a count of distinct obligations.
None proves caller authentication, physical memory ownership, isolation or
hardware behavior. The [userspace image contract](linux-initramfs.md)
identifies where linked tests and assumptions take over.

Run the [Unix socket send proof](../verification/unix-send/README.md)
and the [mmap placement proof](../verification/mmap-placement/README.md)
separately with the network dependencies cached. They check the live
queue and first-fit calculations on both architectures. The placement
proof also checks why a search can skip an occupied page and still find
the earliest available range. The published bootstrap runs predate
both tests and retain their original counts.

The offline XFS v5 superblock decoder in
[`crates/xfs-geometry`](../crates/xfs-geometry/README.md) is host-tested only:
`bash crates/xfs-geometry/check.sh` runs its tests, a `no_std` build and a
fixture check, and it carries no proof either.

## Evidence and trust

[`verification/inventory.json`](../verification/inventory.json) tracks scope,
proof obligations, trusted code, external specifications, axioms, hardware
assumptions, and tool limitations. Update it with the change that introduces a
boundary or discharges an obligation. A status applies only to the stated scope:

- `verified`: the stated executable contract is proved, with normal toolchain
  trust, no project-local assumptions for that claim, and `--no-cheating`.
- `conditionally_verified`: a proof uses additional named external contracts or
  assumptions. Attach the exact obligations the proof has not discharged.
- `specified_unverified`: a contract exists, but the implementation has not been
  proved to satisfy it. Testing does not change this status.
- `unspecified`: no authoritative contract yet; not a verification claim.
  Name the gap and keep it out of any security or correctness claim.

Verify components against dependencies' public contracts. Composition proofs
must show that linked implementations establish those contracts, including the
call-site assumptions on ordering, authority, and lifetime. The monolithic
privileged image is not a hardware sandbox between Rust crates. Track unsafe
Rust, assembly, external specs, and hardware behavior as trust boundaries until
appropriate evidence narrows them. Pinning the tools makes the check repeatable;
it does not prove Rust lowering, linkage, Verus, the solver, or the machine.

Handle contract changes separately from proof fixes: surface any edits to
preconditions, postconditions, observable behavior, external specifications, or
assumptions, explain why, and coordinate with the contract owner and affected
consumers. Ask reviewers to try to satisfy a spec with the wrong implementation
(e.g. unconditional rejection), find uninhabitable preconditions, or exhibit a
missing failure or concurrent transition. Use `--no-cheating` wherever a
fully verified claim is made; do not paper over unfinished work with `assume`,
`admit`, `external_body`, or a vacuous specification.
