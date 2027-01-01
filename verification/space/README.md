# Space authority, identity preflight and user copies

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/space/verify.py
```

The runner verifies the executable bodies from
[`authority.rs`](../../kernel/linux/src/authority.rs),
[`retirement.rs`](../../kernel/linux/src/retirement.rs),
[`range.rs`](../../kernel/linux/src/range.rs) and
[`access.rs`](../../kernel/linux/src/access.rs) together using
`--no-cheating` for the default layout and with
`--cfg keruba_x86 --cfg 'feature="bootstrap"'` for the x86-64 bootstrap
layout. The proof and kernel expand the same source. The host checks
run the linked memory-service functions against the software table
backend in an isolated build directory.

A slot is unused, vacant with a retained generation, live or draining. Only
the matching live key can authorize use. The exact cut closes admission
while allowing private lookup for cleanup. Reissue requires a vacant slot
and a strictly newer generation for that slot. The composed trace tests an
old record while its space drains and checks both directions of the
dependency mismatch after the exact frame and slot are reissued. It cannot
grant access through a stale space key or stale frame effect.

The verified serial-end helper accepts exactly the requests whose full
batch fits, including zero. The kernel reserves each complete batch before
its allocator or MMU mutations. Map charges a lease and a revision per
page, protect charges only changed pages, and duplicate charges the child
space, its reserved principal, and all its pages. Space creation reserves
the principal without changing the way callers bind a context. Replacement
retains the context's existing principal. Tests exercise every operation at
the serial limit, check that denials preserve ledger state, and check that a
failed duplicate leaves the active CPU root alone.

## User copies

[`Memory::check`](../../kernel/linux/src/memory.rs) calls `permits` before
the transfer. [The specification](copy.rs) characterizes both acceptance
and rejection. An empty request succeeds at any address without querying
the root or pages. A nonempty request must lie wholly in `[0, 1 GiB)`
or, under x86-64 bootstrap, wholly in `[4 GiB, 8 GiB)`. It must name the
exact live generation of the active slot. Every intersecting 4 KiB
page must have an observation for that address and space. Private frame
observations must select an active record containing the exact effect.
An immutable text alias admits reads with read or execute permission.
Anonymous and file aliases admit reads with read or write permission,
and writes with write permission.

The loop uses the [range contract](../range/contract.rs) and maintains
the condition for all pages preceding the cursor. A failed page witnesses
rejection. Reaching the end establishes coverage of the whole request.
The runner requires proof failures for fourteen changes to the executable
logic, including accepting a stale alias generation, testing writes as
reads, and stopping after one page. In the bootstrap proof it also
rejects three planner changes that would admit the supervisor gap or
refuse one of its adjacent user bytes. Hosted tests exercise mixed copies,
permission changes, rejection at the final page, fork, and last alias
removal. A recorded view checks which pages the walk queries.

The proof is conditional on the `PageSource` contract. The service must
supply the authoritative slices and `CopyPages` must report the actual
active slot and a stable page mapping for each query. For aliases this
includes the correct backing kind, space generation, address and leaf
permission. Those provider facts and their stability through the physical
transfer remain open under `PO-M4-COPY-VIEW`. The service also owns exact
ID charges, caller binding, exclusive sequencing, CPU withdrawal and
complete slot drain.
