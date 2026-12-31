# Shared file mapping limits

Both architectures [plan a mapping](../../kernel/linux/src/shared.rs)
before installing it. A page is identified by the file's inode generation
and its page offset. Mapping that page at a second virtual address keeps
one copy in the shared pool.

[The decision](../../kernel/linux/src/shared_budget.rs) checks two limits.

- All resident pages plus the requested pages missing from the pool must
  fit in the cache.
- For a writable descriptor, the file's existing reservations outside the
  requested range plus the whole requested range must fit in the per-file
  writeback limit. Even a read-only mapping of a writable descriptor may
  gain write access later. A read-only descriptor adds no reservations.

The [proof](proof.rs) checks the executable decision against mathematical
sums for every machine-sized input, including inputs whose sum would
overflow. It then relates the counts to finite sets. Assume the current
reservations are resident and within each file's limit, the request
targets one file, and the caller supplies exact counts. The decision
accepts exactly when the new resident set and every file's resulting
reservation set fit. Aliases count once. Other files retain their
reservations. Applying the same reservation twice gives the same set.

Anonymous shared mappings use the same capacity check, with all
requested pages counted as missing and no writeback reservation.
Their live slots reduce the space available to file mappings. The
set argument for file offsets assumes a single file. The lifetime
of anonymous pages across fork and unmap is tested separately.

A separate [host test](../../kernel/linux/src/shared_tests.rs) compares
the page scan with a bitmap oracle. It tries all 81 arrangements of
four offsets, two aliases per mapped offset, a second file mapped at
all four offsets and every nonempty subrange. A larger test checks
the Server limit across files during journal rotation. The scan,
mapping installation, writeback and physical I/O are outside the proof.

Run with the [pinned toolchain](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus python3 -B verification/shared-budget/verify.py
```

The runner requires nine changes to the decision to fail verification,
then runs the native Arm Server mapping tests.
