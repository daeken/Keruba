# GV11B pair reservations across owner changes

A Tegra owner can keep two extension pairs whose entries in the primary
table look empty. The model checks whether another owner can take those
pairs before the first one retires.

The [explorer](model.rs) runs the actual [reservation code](../../kernel/linux/src/nvgpu/queues/pairs.rs).
It starts from the empty six-slot table and tries both kinds of allocation
for every owner, plus retirement for each live owner. Seven distinct OFD
values cover zero, the top of the LP64 range and values with identical low
32 bits. Each state has a fresh caller even when all six slots are occupied.

The independent occupancy map labels every physical slot with its owner
and logical pair number. A successful allocation may choose any available
slots. The explorer checks capacity, unique ownership, the primary slot,
and the channel pair returned for every admitted lane. On retirement it
clears the one published primary entry and removes that owner's labels.
The original labels of all other owners must still match their lookups.
Histories merge only after checking equality of the complete concrete
tables at a shared occupancy map.

On the measured six-slot implementation the closed graph had 70,113
states, 981,582 allocation decisions and 281,162 retirement transitions.
It covered all 64 occupancy masks, 31,920 states with both owner types,
and 420 with two simultaneous Tegra owners. Six compiled mutations
demonstrate checks for duplicate ownership, capacity, overlap,
fragmentation and survivor identity.

The [Verus harness](lane.rs.in) receives the production reservation fields,
capacity and exact executable body of `lane`. For every `u32` lane and a
count within the backing array, it proves exact acceptance or `EINVAL`,
the slot selected, and the channel within that slot. The runner checks
two lane mutations against that contract with `--no-cheating`.

Run with the [pinned toolchain](../../docs/verification.md) from the repository root.

```sh
python3 -B verification/gv11b-pairs/verify.py
```

The explorer covers arbitrary sequences in this finite model. It models
serialized publication at the chosen primary and final retirement there.
The [render dispatcher](../../kernel/linux/src/xavier/gpu/render.rs)
performs those actions in the kernel. Dispatcher execution, concurrent
calls, hardware attachment, DMA, close timing and the full OFD namespace
are outside the check. The lane proof assumes only the stated count bound.
