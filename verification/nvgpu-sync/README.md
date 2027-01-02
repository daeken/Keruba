# When has a Tegra GPU fence passed?

A 32-bit host1x counter eventually returns to zero. If the driver sees
`0xfffffffe` and has issued work through `1`, the pending thresholds are
`0xffffffff`, `0` and `1`. A wait on `0` must still block. An ordinary
unsigned comparison would let it finish early.

[The driver](../../kernel/linux/src/nvgpu/syncpoint_math.rs) and
[Verus](proof.rs) use the same Rust bodies. The specification splits the
circular intervals at zero and uses mathematical integers for differences.
It checks three decisions over all 32-bit inputs.

* With an issued maximum, the interval excludes the current sample and
  includes the maximum. Equal endpoints mean the interval is empty.
* Without a maximum, a threshold counts as reached for the first half of
  the circle starting at that threshold. This includes equality and
  excludes a distance of exactly 2³¹. The proof also checks equivalence
  with interpreting the wrapping difference as a signed integer.
* After a submission, the driver accepts only the successor of its saved
  maximum. The successor of `0xffffffff` is `0`. If the samples refer to the
  same counter and fewer than 2³² increments elapsed, acceptance means
  exactly one increment. A whole extra turn would be invisible.

[Waits](../../kernel/linux/src/nvgpu/host.rs) and
[submission](../../kernel/linux/src/nvgpu/queues/points.rs) use these
rules. The proof assumes the supplied counter values. Counter ownership,
the caller's lease check, ordering of device writes, delivery of interrupts
and eventual progress on the hardware are outside its scope.

Run from the repository root with the [pinned tools](../../docs/verification.md).

```sh
python3 -B verification/nvgpu-sync/verify.py
```

The runner checks eight Verus obligations with `--no-cheating`, requires
seven altered implementations to fail verification, and runs two native
Rust tests against the same helpers.
