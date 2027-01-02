# Xavier pthread task slots

Run this fixture from a shell in an otherwise idle, dedicated 64-task Keruba Xavier root guest with procfs mounted. Keep the shell, init and other processes stable through both rounds. The binary requires an explicit switch and checks the AArch64 Keruba uname, the Xavier root profile's regular `/proc/self/maps` file and both soft and hard `RLIMIT_NPROC` values before creating threads.

```sh
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic -Wformat=2 \
    -static -pthread -o pthread-slots pthread-slots.c
./pthread-slots --isolated-xavier
```

Each round creates joinable pthreads on 128 KiB stacks. The workers publish their Linux TIDs and park on a condition variable. The leader requires more than 32 parked workers, `EAGAIN` on the next creation, and an exact match between its recorded TIDs and `/proc/self/task`. It counts numeric entries under each leader's `/proc/PID/task` and requires 64 guest tasks at the peak. After opening the gate, it checks every join result, confirms that its own thread directory contains only the leader, and requires the original guest task count. The second round repeats the same checks, including the peak.

The fixture uses at most 63 workers and one leader. It exits with status 77 before starting workers when the guest profile or available baseline is unsuitable. A 90-second process alarm bounds the two rounds. A successful run ends with `PASS pthread-slots`.
