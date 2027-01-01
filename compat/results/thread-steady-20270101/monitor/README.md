# Waiting for QEMU to exit

The timing runner starts QEMU with `-no-shutdown` so it can read the
final block counters after the guest powers off. The guest can finish
successfully while the emulator is still running. The test requires a
clean emulator exit too.

The [previous observer](https://github.com/daeken/Keruba/blob/3b2f25071c314426f26f846bf5c0e22077bfd192/compat/diagnostics/block_latency.py)
sent a quit request and closed the connection immediately. The
[current observer](../../../diagnostics/block_latency.py) keeps the
socket open, checks the matching reply, then writes the measured
counters. A delayed reply must still arrive before the monitor
deadline. A missing reply, an error or a different command ID
invalidates the measurement. Only events through the final sample
belong to the measured boot. The host still checks QEMU's process
status, stderr, the saved console and the stopped disk separately.

## Comparing two ways to close the monitor

We ran QEMU itself with no guest OS, virtual disk or network. The
[raw observations](idle.json.gz) use the same two QEMU executables
as the Server comparisons. Each process stayed in the `prelaunch`
state. We negotiated QMP over a private Unix socket, checked that
the emulator was stopped, then requested quit. The check allowed
800 ms for the process to exit after closing the socket. For the
second method in the table we waited for a matching reply before
closing it.

| Method | Arm QEMU 11.1.4 | x86-64 QEMU 9.2.1 |
| --- | ---: | ---: |
| Send quit, close the socket immediately | 50 of 50 exited | 49 of 50 exited |
| Send quit, wait for its reply, then close | 50 of 50 exited | 50 of 50 exited |

Each executable ran the 50 confirmation checks first. All 20
earlier trial launches, five per method per executable, exited
within the same limit. The one outstanding x86-64 process returned
status zero after the runner requested termination. We counted it
as pending. Its elapsed time includes that cleanup. The 800 ms
threshold is specific to this diskless test.

This comparison demonstrates that an immediate close can leave an
exit unconfirmed. It cannot establish what happened inside an earlier
QEMU process or estimate how often the problem will recur.

## Check the results

[The comparison tool](../../../diagnostics/monitor_exit.py) repeats
these measurements. Use the appropriate command for the machine.
The x86-64 run requires KVM access.

```sh
python3 -B compat/diagnostics/monitor_exit.py "$arm_qemu" > arm-observations.json
python3 -B compat/diagnostics/monitor_exit.py "$x86_qemu" --kvm > x86-observations.json
```

To check the saved records and the matching, delayed and missing
monitor replies without running QEMU, use the host tests.

```sh
python3 -B -m unittest compat.diagnostics.test_block_latency compat.diagnostics.test_monitor_exit
```
