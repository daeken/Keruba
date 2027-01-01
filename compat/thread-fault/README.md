# Synchronous signals and sibling mappings

The leader allocates one anonymous page, fills a byte, starts a
worker and changes the page permissions. A barrier keeps the worker
from accessing the byte until the change is complete.

* `01 fault-readonly` tries to write a read-only page.
* `02 fault-none` tries to read a page with no access.

Both pages still belong to the mapping. The worker's signal handler
must receive `SIGSEGV` with `SEGV_ACCERR` and the address of that byte.
It returns to the test with `siglongjmp`. Only that worker has armed
a thread-local recovery point. After join the leader checks its own
state, restores the page's permissions and checks the original byte.

The [hosted scheduler test](../../kernel/linux/src/scheduler/worker_tests.rs)
exercises the two traps in a single paired dispatch. One thread wants
to unmap the page while its sibling reports a write fault. Either CPU
can run either thread, and either thread can have the first turn.
The signal must describe the mapping at the fault. A control with the
page already unmapped must report `SEGV_MAPERR`. The guest tests use a
barrier to avoid a scheduling race and do not require paired execution.

Check a guest console and the marker contract from the repository root
with

```sh
python3 -B compat/thread-fault/check.py path/to/serial.bin
python3 -B -m unittest discover -s compat/thread-fault
```

## Recorded boots

At `3f5626e` [both x86-64 runs passed](../results/thread-fault-20270101/initial.json).
Arm reported the right address but returned `SEGV_MAPERR` for both
mappings on one and four CPUs. After the Arm change at `af60b41`,
[all eight Linux and Keruba boots passed](../results/thread-fault-20270101/fault.json)
on those same disks. Replay both records with

```sh
python3 -B compat/threads/record.py review --suite fault
python3 -B -m unittest compat.threads.test_first_runs
```
