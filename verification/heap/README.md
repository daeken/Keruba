# Admission of page ranges in the process heap

Musl can reserve a guard on the first page of the heap during startup.
The VM code permits a fixed private anonymous replacement in a process's
allocated heap. The initial executable remains below the heap floor.
For a break that ends one byte into a page, the entire page belongs to
the heap. The first page starting at or above the break does not.

## What is verified

The [kernel implementation](../../kernel/linux/src/vm/heap.rs) and
[Verus proof](proof.rs) expand the same executable bodies. The
specification calculates byte and page ends using unbounded integers.

* The rounding operation rejects a misaligned start or zero length
  with `EINVAL`. It rejects an unrepresentable exclusive page end with
  `ENOMEM`, including overflow introduced by rounding alone. Success
  gives the least page boundary at or above the requested byte end.
* Given a page-aligned floor, the live byte break, a start and a byte
  count, the predicate accepts exactly nonempty page ranges wholly
  inside the supported heap. The floor must be at least 64 KiB and
  the break at most 128 MiB on the standard profiles or 160 MiB on
  the [Xavier profile](../elf-load/README.md). Every page in an accepted
  range starts below that break.
* Combining the operations covers all requested bytes and includes
  no trailing page past the last requested byte.

The VM adapter supplies the current process limits and checks the
mapping flags. The arithmetic proof does not cover that selection,
the occupied-page test, zeroing, page-table updates, translation
withdrawal or the ownership of live frames. The
[hosted syscall tests](../../kernel/linux/src/process/tests/heap.rs)
and [musl comparisons](../../compat/results/README.md#thread-resource-use)
exercise those paths.

## Run

Use the [pinned verifier](../../docs/verification.md) from the repository
root.

```sh
python3 -B verification/heap/verify.py
```

The runner checks 17 separate alterations for each window in a temporary tree. It
requires a Verus contract failure on each, then runs the range and
syscall tests through both ABI configurations. The host range tests
also compare against Rust's checked arithmetic and enumerate every
byte break near the last four heap pages.
