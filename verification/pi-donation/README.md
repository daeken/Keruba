# PI futex priority donation

Each task supplies its base nice value and the optional slot of the lock owner it is waiting for. Lower nice values represent higher urgency. The [kernel function](../../kernel/linux/src/futex/pi/donation.rs) scans those edges and lowers an owner's effective nice when a donor has a lower value. It stops after a pass with no changes. It uses one fixed-size working array and no heap allocations.

The [Verus harness](proof.rs) expands the kernel's executable macro at all three capacities. The default, server-root and Xavier disk-root builds use 16, 32 and 64 slots respectively. The donation calculation has no CPU-count input. Its contracts admit any signed 8-bit base nice value, missing edges, self-loops, cycles and out-of-range owner slots. An out-of-range owner contributes no edge. Slot-to-thread identity and validation of the waiter's current owner belong to the caller.

For each destination, the effective nice is the **minimum base nice of every donor with a directed path to it**. Every slot reaches itself. The proof establishes three facts.

1. Each result is at least as urgent as that slot's own base nice.
2. Some path ends at the slot and starts with a donor whose base nice equals the result.
3. Every in-bounds edge is stable on return. An owner's effective nice is at least as urgent as each direct donor's. The proved `donor_bound` lemma extends this bound along any finite path.

Every successful update strictly decreases the mathematical sum of all slot values shifted by 128. This nonnegative measure proves termination and covers the full signed 8-bit range. It is ghost state and adds no kernel work. The proof covers the array computation. Thread selection, owner lookup and changes to futex state are outside its contract.

From the checkout root, set `VERUS` to the verifier specified in [the toolchain lock](../toolchain.lock.json) and run the following command.

```sh
python3 verification/pi-donation/verify.py
```

The driver checks the pinned verifier and Rust version, runs Verus with `--no-cheating`, then requires four independent source mutations to fail verification at each capacity. The 64-slot case also rejects a scan that ignores donors in slots 32–63. It compiles the native kernel expansion with standalone `rustc` and compares it with an independent donor-by-donor walk. Tests cover every four-slot graph over six edge choices and all binary assignments of the two extreme nice values, plus a full-capacity chain in reverse slot order.
