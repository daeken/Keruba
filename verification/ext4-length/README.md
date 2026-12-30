# Ext4 extent record lengths

The linked codec handles the 16-bit `ee_len` field. Raw values 1 through 32,768 store the initialized length directly. Raw values 32,769 through 65,535 encode unwritten lengths of 1 through 32,767. Raw zero is invalid. The maximum-length predicate used when appending to a run stops exactly where an additional block would cease to be representable.

The proof checks both codec directions. Each nonzero field decodes to a valid nonempty extent and encodes back to the same field. Every valid length and flag pair encodes safely and decodes back to the original pair. The arithmetic operates on the field value after the extent parser has read it in little-endian order.

Run from an internal checkout with the pinned Verus binary. The suite checks the shared code with `--no-cheating`, requires faulty variants to violate their contracts, and runs host tests for all field values and the actual extent-map split at the boundary.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-length/verify.py
```
