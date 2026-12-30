# Space authority and identity preflight

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/space/verify.py
```

The runner verifies the executable bodies from
[`authority.rs`](../../kernel/linux/src/authority.rs) and
[`retirement.rs`](../../kernel/linux/src/retirement.rs) together using
`--no-cheating`. The proof and kernel expand the same source. The host
checks run the linked memory-service functions against the software table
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

The proof covers one slot, a correctly selected frame record, and the
actual conjunction used for software access. Slot and frame table
selection, exact charge counts across a batch, one-owner sequencing,
physical CPU withdrawal, and releasing a slot only after hardware and
ledger drain remain obligations of the surrounding memory service.
