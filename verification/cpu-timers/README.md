# Process CPU interval timer arithmetic

The AArch64 and x86-64 Linux images use the same
[timer arithmetic](../../kernel/linux/src/system/itimer_arithmetic.rs).
The [Verus harness](proof.rs) checks those bodies for every unsigned
64-bit sample, duration and interval.

- Setting a zero duration disarms the timer and retains the supplied
  period capped at `i64::MAX` nanoseconds. A nonzero duration adds the
  capped duration and exactly one CPU tick to the supplied sample. The
  computed deadline saturates at `u64::MAX`.
- Reading the remaining duration yields zero while disarmed, a single
  tick when armed and due, and the deadline minus the sample otherwise.
- A disarmed or early timer produces no event and keeps its state. A
  due timer produces one event. A one-shot clears its deadline. A
  periodic timer adds one period to its previous deadline, even when
  several periods are overdue. If the sum exceeds `u64::MAX`, it
  disarms. Expiration preserves the stored period in every case.

The proof takes elapsed CPU time as an input and covers the internal
nanosecond values and expiration decision. Clock sampling, syscall
encoding and signal delivery are outside its scope.

Run with the [pinned toolchain](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus python3 -B verification/cpu-timers/verify.py
```

The runner checks the shared code with `--no-cheating` and requires all
15 production mutations to fail a proof obligation. It also runs the
existing timer arithmetic and syscall tests under both hosted guest
ABIs.
