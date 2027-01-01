# Linux reference runs for a protected futex requeue

Linux 6.12.121, x86-64, four virtual CPUs on QEMU 9.2 KVM.
The [manifest](manifest.json) identifies the guest probes, fixture disks,
commands, console digests and exit statuses. The gzip files contain the
complete consoles with only the Linux banner's build identity removed.
QEMU exited with status zero and empty stderr on all five boots.
Two boots had a failing guest case.

- [Original probe](unbound.c), [console](unbound.serial.gz). In the
  first attempt at the combined check for `51754dc`, the Linux guest
  moved one waiter to the protected destination. A disjoint wake
  returned zero and so did the matching wake. Case 05 exited 1.
  The run stopped there. The other five cases in that guest passed.
- [First instrumented probe](observe.c), [console](observe.serial.gz).
  In iteration 4 the matching wake missed and a subsequent wake found
  one waiter on the original word. After 13 completed iterations a
  source wake found one waiter immediately after the move, failing
  the empty-source check.
- [Measurement probe](measure.c), [first](measure-1.serial.gz),
  [second](measure-2.serial.gz) and [third](measure-3.serial.gz) consoles.
  This version counts a missed destination wake, checks the source
  and joins the waiter. Its process status indicates completion of the
  measurement. A miss remains a miss.

Each of the three measurement boots ran four groups of 500 iterations
in the same order. The `late` field encodes the placement and logging
schedule. Bit 0 defers the first two step lines until after join.
Bit 1 restricts the initiating thread and its child to CPU 0.

| Mode | Affinity | Step lines | Misses in boot 1 | Boot 2 | Boot 3 |
| --- | --- | --- | ---: | ---: | ---: |
| 0 | Unrestricted | Inside the wait | 23 | 39 | 15 |
| 1 | Unrestricted | After join | 42 | 50 | 48 |
| 2 | CPU 0 | Inside the wait | 0 | 0 | 0 |
| 3 | CPU 0 | After join | 0 | 0 | 0 |

In all 217 misses the waiter was on the source again. The first source
wake found it 85 times and the source wake after the failed destination
wake found it 132 times. All joined with over five seconds remaining on
the six-second deadline. These observations explain why an earlier
requeue count alone cannot establish where a waiter will be later.
They leave the cause of the original miss unresolved. Keep unrestricted
trials separate from the [paired placement checks](../wake-placed.json).

From the repository root, run
`python3 -B -m unittest compat.threads.test_wake_placement`. The tests
check the sources, launch arguments, every observed miss, iteration
counts, guest statuses and the current paired shutdowns.
