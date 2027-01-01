# Taking references for a private descriptor table

Two descriptors can refer to the same open file description. For example,
after a program duplicates one end of a pipe, both numbers count toward
the lifetime of that end. A child with a private descriptor table needs
a reference for each number. A child sharing its parent's table needs
no extra references to the descriptions.

[Files::fork](../../kernel/linux/src/fd.rs) runs the [checked copy](../../kernel/linux/src/fd/copy.rs)
when [creating a child](../../kernel/linux/src/process.rs) with its own
table or [splitting a shared table](../../kernel/linux/src/system/local.rs).
The normal build has 64 descriptors per table and 256 open descriptions.
Server has 256 and 1,024. The proof imports the same size choices,
descriptor and table declarations, all three loops and the success
and error returns. The other fields of each open description are
represented by one opaque value.

## What the proof checks

1. Count each occupied entry, including duplicates and descriptors
   marked close-on-exec. At every step, each counter equals the number
   of references in the prefix scanned so far. No counter can exceed
   that prefix length. An invalid index returns `EBADF`.
2. Check all additions before changing the pool. For the first
   referenced slot in index order that cannot accept the extra
   references, return `EBADF` for a missing or zero-count description
   or `ENFILE` for overflow. An unreferenced slot cannot block the copy.
   Every failure leaves the entire pool unchanged.
3. Increment each live count by its exact multiplicity. Preserve all
   other fields, every unrelated slot, and every descriptor number and
   flag. The result has no POSIX record-lock owner. The separate
   [publication proof](../resource-lifetime/README.md#splitting-a-shared-descriptor-table)
   checks when a shared-table caller may bind its new identity.

This is a local change to the current counts. It does not establish
that the initial counts cover every table or queued message, that
callers publish or unwind every prepared copy, or that the last close
always releases its underlying object.

## Reproduction

With the [pinned tools](../../docs/verification.md), run

```sh
python3 -B verification/file-copy/verify.py
```

[Verus](proof.rs) checks both sizes with cheating disabled. At each
size the [runner](verify.py) requires 17 individual changes to fail
verification and runs four [host tests](../../kernel/linux/src/fd/copy_tests.rs).
They include a full table of aliases, a late missing entry, an addition
that fits exactly, and the first increment beyond it.
