# Ext4 free-block search

The shared `claim` function uses a bitmap where each byte covers eight consecutive physical blocks and bit zero is the lowest block in that byte. Given `2 <= cursor <= blocks <= bitmap.len() * 8`, it returns the first clear block in `cursor..blocks`, followed by `2..cursor`. This excludes physical blocks 0 and 1, even when their bits are clear.

The proof checks bounded indexing, scan termination, exact search order, the update to the chosen bit alone, and advancement to `chosen + 1`. Failure means every allocatable block is occupied and both the bitmap and cursor are identical to their inputs. The mounted ext4 geometry and inode group hint establish the input bounds. Other reserved metadata blocks are represented by occupied bits.

Run from a scratch checkout on the internal volume with the pinned Verus binary. The suite checks the proof using `--no-cheating`, checks that faulty variants fail the contracts, and runs disk-feature host tests for scan order, wraparound, and exhaustion at partial and full bitmap boundaries.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-search/verify.py
```
