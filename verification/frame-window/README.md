# Shared scratch window proof

Run the standalone check from the repository root with the
[pinned tools](../../docs/verification.md) installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/frame-window/verify.py
```

The runner checks the Verus version and commit, verifies with `--no-cheating`,
and runs the same dependency-free frame-pool crate used by the image. Cargo
compiles the function bodies in
[`window.rs`](../../crates/frame-pool/src/window.rs) directly. The proof
runner includes that file and attaches Verus contracts to those bodies. Both
use the same [identity declarations](../../crates/frame-pool/src/identity.rs).

The window state admits a reservation or scrub pass exactly when vacant.
Publication matches the whole reservation. An uncertain install retains its
request, and withdrawal converts it to `ClearAfterUnknown` with the same
mapping identity. A known publication produces `Clear`. Either withdrawal
occupies the window until the entire receipt matches, including frame, effect,
incarnation, lease, revision, VA, permissions, space, PE and operation. The
proof also checks scrub pass equality and that identity counters advance only
when the result fits. The checked two-withdrawal trace exercises both report
paths, admits the second reservation after acknowledgement, and refuses the
first receipt while the second is pending.

Host regressions exercise both frame orders, all three callers of window
admission, retention through quarantine and counter exhaustion. The proof
covers the executable window decisions for one pool instance. Frame-phase,
quarantine, counter assignment and scrub updates in `Pool`, hardware
ordering, caller authentication, evidence provenance and cross-boot or
multiple-pool identities remain outside these Verus contracts. The linked
probe and its digest are separate evidence.
