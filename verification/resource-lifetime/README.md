# Generation-checked resource slots

The CPU 0 [resource pool](../../kernel/linux/src/resources.rs) stores bounded
address-space and descriptor-table objects. Its keys name a slot and a
generation. Copying a key by itself changes no reference count.

The [proof](proof.rs) verifies the
[entry methods](../../kernel/linux/src/resources/lifetime.rs) that the
kernel calls. Rust and Verus expand the same executable bodies. The slot
starts at generation zero with no payload. A valid slot has a payload
exactly when its count is positive, within the configured reference limit.

- A vacant slot offers its generation plus one exactly when the sum fits in
  `u64`. Publication installs that generation, the supplied payload, and
  one reference. After the maximum generation's final release, the slot
  can never be offered again.
- Sharing a live generation below the limit adds one reference. Releasing
  a live generation subtracts one. Only the transition from one to zero
  returns the payload, and that transition leaves the slot empty.
- Lookup accepts only the live generation. Reuse strictly increases the
  generation, so keys for earlier lifetimes of the same slot cannot see
  the replacement. The proof also checks a retirement and reuse sequence
  against the linked methods.

- The owner scan accepts a supplied list exactly when the entry is
  valid, the number of keys naming this slot equals its reference count
  and every such key has its current generation. An unused task supplies
  a sentinel outside the slot range.
- Starting from agreement, publication into an unused position, copying
  a parent's key to an unused position and removing any one owner's key
  each preserve agreement for that entry. The [composition checks](proof.rs)
  call the production methods. Withdrawal returns the payload exactly
  when no other key names the slot. The proof covers any order of owners.

## Counting owners before a handoff

The [selected count](../../kernel/linux/src/resources/owners.rs)
reads the task table in place. The VM pool reads each task's `mm`.
The descriptor pool reads `fd_table`. The proof uses those same
field reads on a task with the two relevant typed keys. The loop never
infers ownership from the PID, process membership, or the presence of
saved registers. A worker can still own its VM while its registers are
on another CPU. A suspended `vfork` parent still owns its keys.

For each table size the query succeeds exactly when the task index is
in range, its key is live, and every key for that slot agrees with the
entry's count and generation. The returned count lies between one and
the table size. It exceeds one exactly when **another task holds the
same slot and generation**. The proof removes the selected key from a
mathematical copy and characterizes when the count left over is zero.

CPU 0 checks that count before [worker dispatch](../../kernel/linux/src/scheduler.rs),
[clearing a thread ID](../../kernel/linux/src/futex.rs), choosing a new
VM at exec and [splitting a descriptor table](../../kernel/linux/src/system/local.rs).
Retirement checks both resources before detach. A mismatch is an internal
invariant failure. The selected check is deliberately local to one slot.
At [shutdown](../../kernel/linux/src/process.rs), CPU 0 collects the workers
and checks the whole pool, including vacant entries. It checks key presence
against task state and checks process membership separately. After release
every reference count must be zero and every value absent.
[Diagnostic builds](../../kernel/linux/src/diagnostics.rs) also check the
whole table after selected process operations.

The proof assumes a stable array during a scan. It does not establish that
every transition published the right key, that the caller selected the
right task or that another CPU returned its registers correctly.

## Replacing one shared VM owner at exec

After sibling retirement, a different process may still use the
caller's old VM. The [commit step](../../kernel/linux/src/resources/exec.rs)
takes the actual task array and VM pool. It checks the old owner count,
the destination generation and every task key naming either slot. A
vacant entry with a stray owner key is rejected. A prepared image and
local registers are required. Refusal preserves the image, both slots
and all task fields in the projection.

On success, the selected task has the new context and is the only
owner of the prepared VM. It keeps its descriptor table. The old VM
has the same payload and generation and exactly one fewer owner.
At least one other task still has the old key. Every previously
consistent task still has a live key with an accurate owner count.
No other task or unrelated pool entry changes.

The proof uses arbitrary labels for VM and register payloads. It
checks their transfer without interpreting their contents. The task
projection includes the context, VM key and file-table key. The
caller owns the choice of task and the binding of the new registers
to the new page tables. Loading the image, retiring siblings, MMU
effects, sole-owner replacement and worker dispatch are outside
this transition. [Hosted tests](../../kernel/linux/src/scheduler/worker_tests.rs)
exercise the scheduler when either of two owners replaces its image.

## Splitting a shared descriptor table

A thread can request a private descriptor table via `unshare(CLONE_FILES)`
or `close_range`. A successful `exec` must also split the table if a
different process will keep using it. The [caller](../../kernel/linux/src/system/local.rs)
first reserves a vacant key and prepares a copy with its own descriptor
flags and references to the same open files.

The [publication step](../../kernel/linux/src/resources/files.rs)
and the [record lock owner binding](../../kernel/linux/src/fd/record_owner.rs)
are checked at 16, 32 and 64 slots. Publication requires a local caller with
a shared, accurately counted table, a prepared copy without a lock owner
and a fresh next generation with no task still naming that slot. Refusal
preserves both inputs, the task array and the pool. Success consumes the
copy, binds its lock owner exactly once to the fresh slot and generation,
and moves only this task to it. The caller keeps its VM key and saved
registers. All projected peer fields and unrelated slots stay unchanged.

The same owner-count argument covers file-table and VM splits. Both
leave at least one peer with the original payload and generation,
decrement the source count by one and preserve every previously
consistent owner count. The prepared descriptors have an opaque label.
The separate [copy proof](../file-copy/README.md) checks how a new
table acquires its open file references, including aliases. Neither
step proves when a syscall should split, how every later rollback
releases references or how locks are maintained.
[Hosted cases](../../kernel/linux/src/resources.rs) preserve a marked
pipe descriptor across refusals, then check it on the new table only.

## Detaching a thread

The [exit path](../../kernel/linux/src/process.rs) checks that the thread
has its local context and matching live translation root. It then passes
the actual membership word, saved context, VM key, file-table key and
both pools to [`detach`](../../kernel/linux/src/resources/detach.rs).
Sibling retirement during exec and final shutdown use the same step.

The proof covers the 16-, 32- and 64-entry pools. It checks the whole
operation, including both array indices. The kernel and verifier expand
the same membership removal, generation checks, releases, vacant key
and payload transfers. The verifier uses `PhantomData<T>` for the type
marker. The kernel uses `PhantomData<fn() -> T>`. Neither stores a value
or a function pointer.

- A refused detach preserves the member word, context, both keys and both
  arrays, including when only the second key is stale.
- Success requires a member within the active table size, a local context
  and two live keys. It clears that member bit, the context and both keys.
- Each selected count falls by one. Unrelated entries are unchanged.
  Each payload comes back exactly on its last reference. The member word
  independently determines whether the process lost its final thread.

These decisions can differ. A thread may close its own table after
`close_range(CLOSE_RANGE_UNSHARE)` while a sibling keeps running.
A vfork child can retain its parent's VM across process groups.

The entry proof assumes uninterrupted publication. The detach proof
assumes two initially valid pools and that the caller supplies the
correct task fields, process membership and resident root. It leaves
CPU 0 serialization, cancellation, file closure, executable release and
physical page reclamation to other checks. A stable owner count cannot
establish every earlier transient state.

The [pinned runner](../../docs/verification.md) uses `--no-cheating`.
It checks 14 changes to the generic entry operations. At each table width
it also checks 11 changes to owner selection, five to the common split
checks, 13 to shared exec, 16 to private tables, six to record lock
binding and 18 to detach. [Hosted tests](../../kernel/linux/src/resources.rs)
exercise stale keys, an absent context, all eight combinations of final
owners, payload identity and slot reuse. The RAM profile also runs
process-limit, join, descriptor split and worker tests. They inject an
extra key or count and check that refusal leaves the registers, root,
join address, waiter and descriptor state in place.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/resource-lifetime/verify.py
```
