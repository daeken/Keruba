# JBD2 replay locations

Replay tracks a pending update and a committed overlay entry per home block. Each descriptor supplies a nonzero 15-bit journal offset and an escape flag. The pending code with only the escape bit set denotes a revoke. The proof checks that descriptors replace earlier descriptors for the same home block, while a revoke overrides descriptors both before and after it in the same transaction.

At commit, an absent update leaves the overlay entry unchanged, a revoke selects the home block, and a descriptor supplies its journal location. Every commit empties the pending entry. A committed journal location decodes to its nonzero offset and escape flag. The linked sequence proof checks that staged updates stay invisible before commit, that an arbitrary suffix of same-transaction descriptors cannot undo a revoke, and that a committed write in a later transaction supersedes it.

The proof applies pointwise to the slots selected by the replay parser. It assumes the reader's validated home address and nonzero offset below 32,768, and the zero-initialized overlay and pending table. Record validation, transaction framing, and checkpoint I/O use the existing code.

Run from an internal checkout with the pinned Verus binary. The suite checks the shared code with `--no-cheating`, requires faulty variants to violate their contracts, and runs native recovery tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
  VERUS=/path/to/pinned/verus python3 verification/journal-replay/verify.py
```
