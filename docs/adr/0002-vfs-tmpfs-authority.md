# 0002: One-component VFS authority and a bounded tmpfs

**Reviewed for a standalone host slice only.** Design based on
`77484705bab2832d2df6adb2926c1704bfb4630f` and the public
[architecture](../architecture.md), [contracts](../contracts.md), and
[authority ADR](0001-core-authority-boundaries.md). Not a dependency of M2b/M3
or of the ext4/XFS readers.

## Decision and scope

- A **name** is one byte-string component: 1–31 bytes, no NUL or `/`, neither
  `.` nor `..`; compare bytes exactly. A namespace binding is
  `(directory incarnation, name) → file incarnation` within a VFS instance.
  Neither a name nor an object ID grants access. A mount would attach a
  filesystem root at a namespace location. This slice has two independently
  provisioned flat roots, no attachments or traversal. A root selector is a
  scope check, not a credential or a way to obtain a grant.
- A **directory grant** authorizes `Create` and/or `Lookup` in exactly one
  directory, with a ceiling on issuable file rights. A **file grant** names the
  exact file incarnation, not its binding. I/O and revoke take the file grant
  alone; they do not resolve names again. Create is the only namespace mutation.
  Later unlink/rename would edit bindings, not retarget open grants. Reclaiming
  files would require a separate contract for links, live grants and drained uses.
- Private host fixture entry provisions the store, directory grants and
  authenticated principal bindings. Requests can't choose a principal or
  bootstrap a store. Pass private typed grants explicitly; no raw-handle import,
  whole-domain resolver, global root lookup or service fallback. Check and commit
  under one serialized, non-reentrant owner. Record the authorizing directory
  grant at file issue; it stays live for the store's lifetime. This is explicit
  VFS issuance on checked create/lookup, not C3 attenuation (which keeps the
  same object). No change to the M2a authority core.
- Linux syscall/fd policy (offsets, path resolution, flags, credentials and
  errno translation) stays above VFS. Here offsets are explicit and stateless.
  No POSIX contract, recursive walk, symlinks, UNIX permission model, mount
  lifecycle, cache, persistence, concurrency or mmap.

## Host transition contract

Each root has one entry/file slot (256 inline bytes and logical length) and two
reusable file grant slots. Instance IDs are privately issued and never reused
in the host process; refuse a new store before wrap. Directory and file
identities are not recycled in an instance. Private tokens carry instance,
root, holder incarnation and exact grant selector, so scope checks don't need to
consult a foreign table. A file selector includes slot and generation. Check the
record's binding to that token, live object and source directory grant, then its
rights. Copying a token creates no new grant. `want` is a nonempty subset of
`{Read, Write}`. Compute `issued = want ∪ {RevokeSelf}` and require
`issued ⊆ ceiling` before consulting the binding or grant pool. For example,
`want = {Read}` with `ceiling = {Read}` returns `Denied` with no state change.
Allocate the lowest free non-retired slot of that root.

`want` limits the newly issued grant, not the file: there is no file ACL. A
`Lookup` holder with `Write` in its ceiling can acquire `Write` for any bound
file in its root even if the creator asked for `Read` only. The two grant
slots are a shared root-local quota, not reserved per holder; lookup alone
can exhaust it. `Create` alone can distinguish `Exists` from a full root for
an unbound name. This is not a name-secrecy boundary.

| Call (all take a target root and the explicit grant) | Admitted result and state frame |
| --- | --- |
| `create(dir, name, want)` | With `Create` and no existing binding for `name`, install one binding to a fresh zeroed file (length 0) and issue one file grant to the bound caller, atomically. Same name: `Exists`; different name with slot occupied: `NoSpace`. |
| `lookup(dir, name, want)` | With `Lookup`, issue one file grant to the bound caller for the bound object; change only the grant slot. No binding for that name: `NotFound`. Either issuing operation returns `NoSpace` if a grant slot is unavailable. |
| `read(file, offset, n)` | With `Read`, copy exactly `min(n, max(0, len − offset))` bytes from `offset` (zero bytes at or beyond EOF); return owned bytes, zeroing any unused fixed result-buffer suffix. No state change. |
| `write(file, offset, bytes)` | With `Write`, require `offset ≤ len` (no holes). Replace exactly `[offset, end)`, set `len = max(len, end)` and return the full count. No truncation or partial success. Empty write at a valid offset returns 0 with no change. |
| `revoke(file)` | With `RevokeSelf`, return `Complete`: invalidate exactly this live slot and advance its generation before marking it free, or retire it permanently at max. Invalidation and retirement are one commit because no use survives a call. No other grant, name, length or data changes. |

For I/O, express offset and count in `u64` (check length conversion if needed).
Check `end = offset + count` for overflow and `end ≤ 256`, even for an EOF read,
before converting to indices. Transfer only safe host bytes; no backing
references, callbacks, or pending work escape. Host bytes are not C4 frames;
there are no mappings or hardware retirement receipts. Dropping a token does
not close anything. Revoke cuts use of that grant, not other grants, previously
returned bytes, or later reissue through a live directory grant. The file
remains named with zero live grants.

Check in order: wrong instance → `Stale`; wrong root/holder → `Denied`; absent
or mismatched grant, object or recorded source incarnation → `Stale`; missing
operation right → `Denied`; malformed name/rights request or invalid I/O range
→ `Invalid`; valid issuance rights beyond the ceiling → `Denied`; then binding
result before pool capacity. Every error leaves all entries, bytes, lengths,
grants and generations unchanged. On success only the listed fields change;
other roots and unrelated records are untouched. No pending status or fake
success for absent operations.

## Backing seam and next runnable slice

Later read-only readers need only an explicitly provided **immutable image
extent**, stable for the reader lifetime, with known length and bounded exact
copies of checked half-open byte ranges. A reader validates its own format/block
geometry and checks multiplication/addition to translate blocks to byte ranges;
the provider independently bounds each range to the supplied extent. No short
success or writable alias. An in-bounds range is not proof of valid metadata or
authority to open any object. No shared FS trait, devices, cache or POSIX policy
at this seam. ext4/XFS can use their own host readers now; a later VFS adapter
still needs separate authority and admission review.

After review, build one standalone Rust module with the arrays above and a
private fixture dispatcher (`rustc --test`, no workspace/kernel linkage):

1. Create `f` in A, check empty read, write a marker, check the exact EOF-short
   read. Lookup `f`, revoke the first grant, and read through the second; the
   binding and contents survive.
2. Give the same principal grants in A and B. Use `f` in both with coincident
   grant slots/generations. Use A's live grant to write at B: `Denied`; B's
   distinct bytes are unchanged. Revoke A's grant, lookup to reuse the slot,
   then replay old write and revoke requests at A: `Stale`; fresh reads still
   succeed. Check a rejected out-of-bounds write leaves bytes and length unchanged.

Also test a valid grant presented by the wrong holder in its own root
(`Denied`), a grant from another independently bootstrapped store with matching
local selectors (`Stale` before local lookup), and valid lookup with both slots
occupied (`NoSpace`, exact state unchanged). Exercise read-only creator versus
write-capable lookup and atomic over-ceiling rejection. The store is not
clonable; its private process-local issuer does not accept caller IDs or wrap.
Fixture entry points select fixed bindings independently of the supplied grant.

Status: `specified_unverified`. Tests exercise host transitions under trusted
fixture entry/instance issuance and serialized ownership, not kernel
caller authentication, isolation against privileged code, or hardware behavior.
Admitted work is bounded by the fixed sizes; no scheduling or deadline
guarantee. No mount, runnable VFS, compatibility, or M2b/M3 progress claim.
