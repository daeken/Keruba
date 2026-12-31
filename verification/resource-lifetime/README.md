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

The proof assumes the correct slot, an available reference for sharing,
live keys for release and uninterrupted preflight through publication.
The task projection, process-group accounting, transitions that change
several slots, CPU 0 serialization and the actual disposal of returned
objects remain outside this proof. A check at a stable point cannot
establish that every earlier transient state was correct.

The runner uses the [pinned toolchain](../../docs/verification.md). It runs
Verus with `--no-cheating`, requires 14 edits in private copies of the
linked source to fail verification and runs seven hosted pool tests.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/resource-lifetime/verify.py
```
