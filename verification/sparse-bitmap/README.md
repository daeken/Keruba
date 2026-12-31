# Anonymous PROT_NONE bitmap

The [reservation map](../../kernel/linux/src/sparse.rs) stores one bit
per page in the anonymous mmap arena. The [proof](proof.rs) checks the
same [bitmap routines](../../kernel/linux/src/sparse/bitmap.rs) the kernel
uses for address selection, lookup, insertion and removal.

- Every address in the half-open arena selects its containing 4 KiB page.
  The page index selects an in-bounds word and one of its 64 bits.
- Lookup returns that page's current occupancy. Inserting a vacant page
  sets exactly its bit. Removing a page clears exactly its bit and
  returns its previous occupancy, including when the page was absent.
  Each edit preserves the occupancy of every other page.
- Out-of-range lookup and removal return false. An out-of-range removal
  leaves the entire bitmap unchanged.

The kernel asserts that the arena starts on a page boundary, spans
whole bitmap words, and uses the page size checked by the proof.
Insertion requires an in-range vacant page. The proof assumes the caller
supplies the correct bitmap and leaves VM admission, allocation, file
reservations, copying and bulk clearing outside its scope.

The runner uses the [pinned toolchain](../../docs/verification.md).
It requires ten source mutations to fail verification and runs four
hosted tests through the production reservation map.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/sparse-bitmap/verify.py
```
