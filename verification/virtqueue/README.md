# VirtIO split-ring cursor

The [cursor module](../../kernel/linux/src/virtqueue.rs) supplies the safe
executable decisions used by the [VirtIO driver](../../kernel/linux/src/virtio.rs).
The production and proof macro expansions use the same Rust method bodies.
The proof expansion attaches the contracts and uses the pinned Verus release
with `--no-cheating`.

```sh
VERUS=/absolute/path/to/verus python3 verification/virtqueue/verify.py
```

The runner checks the locked Verus version and Rust toolchain, proves the
cursor contracts, requires each mutation to fail an executable postcondition,
and compiles the actual host ring tests directly with Rust. This check can
run offline without the network dependency cache. The mutation sources and
host binary are temporary and private.

## Checked behavior

- A fresh cursor starts with both counts zero. A queue fixes its outstanding
  limit at one or eight. A reserve succeeds exactly when there is capacity
  and advancing the unsigned 64-bit posted count is possible. It publishes
  the low 16 bits of the new count and selects the old posted sequence modulo
  eight. A full queue takes precedence over counter exhaustion. Both
  refusals preserve the cursor.
- The invariant is `completed <= posted` with at most eight outstanding
  entries. Distinct outstanding positions have distinct descriptor heads.
  A successful reservation has a head distinct from every position still
  outstanding. Successful retirement advances only the completed count.
- Given 16 bits sampled from the used index, an admissible prefix is the
  unique position between completed and posted whose low bits match that
  value. This includes wrap from 65535 to zero. The observation reports no
  progress at completed and the next FIFO head for a nonempty prefix. It
  rejects wire values with no matching position in that window.
- Retirement requires a pending position and its whole 32-bit head ID.
  A rejected ID leaves both counts unchanged. The last outstanding item can
  retire at the counter boundary. Subsequent reserves report exhaustion.

The proof covers the software counters and their returned decisions. The
device contract supplies FIFO completion, volatile access and barrier
ordering, placement and ownership of DMA storage, and trustworthy device
configuration. The queue call site obtains the index observation before it
reads and retires the corresponding used entry. Sample freshness and
hardware visibility remain device obligations.

The mutation checks independently alter capacity, head reuse, counter
exhaustion, wire wrap, acceptance beyond the published index, observation
order and used-entry identity. The host tests use inert ring storage and
include the wrap boundary and the final outstanding head at `u64::MAX`.
