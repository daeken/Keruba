# JBD2 transaction placement

The proof checks the executable planner shared with the ext4 journal writer. It uses a mathematical block count for the header at block zero, one descriptor per batch of at most 254 tags, one payload block per tag, a commit block, and a zero terminator. Its acceptance contract includes exact fits and bounds the log to 1,024 through 32,768 blocks.

The linked batch and tag functions place consecutive descriptor and payload runs before the commit. Each tag fits before the descriptor checksum, including the first tag's UUID, and the last-tag marker identifies the end of each batch. The proof also checks that a 1,024-block log admits at most 1,016 tags and a 32,768-block log admits at most 32,636.

Run from an internal checkout with the pinned Verus binary. The suite checks the proof with `--no-cheating`, requires contract failures for faulty arithmetic, and runs the disk-feature host tests.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/journal-plan/verify.py
```

This suite covers transaction placement and arithmetic. Device durability and journal recovery are exercised by separate integration tests.
