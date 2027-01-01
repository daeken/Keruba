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

At [shutdown](../../kernel/linux/src/process.rs) CPU 0 collects the
workers before projecting each task's VM and descriptor-table keys into
two lists. The kernel checks the slot bounds for active tasks, requires
absent keys for inactive tasks and runs the verified scan for each entry.
It checks group membership separately. After release, the kernel requires
every reference count to be zero and every value to be absent.
[Diagnostic builds](../../kernel/linux/src/diagnostics.rs) also check the
lists after selected process operations.

## Detaching a thread

The [exit path](../../kernel/linux/src/process.rs) checks that the thread
has its local context and matching live translation root. It then passes
the actual membership word, saved context, VM key, file-table key and
both pools to [`detach`](../../kernel/linux/src/resources/detach.rs).
Sibling retirement during exec and final shutdown use the same step.

The proof covers both the 16- and 32-entry pools. It checks the whole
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
It checks 14 changes to the generic entry operations and 18 more changes
to detach at each table width. [Hosted tests](../../kernel/linux/src/resources.rs)
exercise stale keys, an absent context, all eight combinations of final
owners, payload identity and slot reuse. The RAM profile also runs
process-limit and worker tests.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/resource-lifetime/verify.py
```
