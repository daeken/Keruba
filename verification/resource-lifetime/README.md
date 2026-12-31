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

The proof assumes each operation gets the intended slot, sharing starts
below the reference limit, releases use live keys, and publication follows
preflight without an intervening allocation in that pool. CPU 0 serialization,
pool array selection, the task-to-reference correspondence, and the lifetime
of objects after the last release are outside the proof.

The runner uses the [pinned toolchain](../../docs/verification.md). It runs
Verus with `--no-cheating`, requires nine edits in private copies of the
linked source to fail verification, and runs five hosted pool tests.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/resource-lifetime/verify.py
```
