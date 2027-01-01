# Developer memory suites on the x86-64 rebuild

Each run started the same kernel on its own copy of the
[second checkout](../cycle/record.json), with networking restricted.
Each ran the repository's unmodified `verification/<suite>/verify.py`
on `4f701da`, including compilation of its native tests by the guest.

| Suite and transcript | Verus results per invocation | Incorrect variants rejected | Native test passes |
| --- | ---: | ---: | ---: |
| [User address ranges](range.serial.txt) | 17, 17 | 0 | 37 |
| [Frame identities](frame-ids.serial.txt) | 47, 47 | 3 | 70 |
| [Arm descriptor encoding](arm-bootstrap.serial.txt) | 52 | 3 | 2 |
| [x86-64 physical banks](x86-banks.serial.txt) | 70, 70, 70 | 12 | 4 |
| [Address spaces and copying](space.serial.txt) | 76, 76 | 17 | 34 |
| **Total** | **542** | **35** | **147** |

The ten verifier invocations repeat a subset of the 51 checks in the
[offline boot](../cycle/boot.serial.txt). Some native tests also repeat
under different configurations. [Linux](linux.json) and Keruba agreed on the positive
counts, every rejection label and the names of all passing tests. The
range suite uses boundary tests and has no rejected variants.
The Arm row exercises the descriptor calculation on x86-64. Arm has
its own boot record.

For the rejection checks the suite makes a single change in a private
scratch copy, invokes Verus again, and requires a contract failure.
A compiler error, timeout or a verifier process that simply exits
cannot satisfy that check. Success also requires a clean checkout,
shutdown and read-only ext4 check for each machine.

[See the commands and digests](record.json) or
[repeat the comparison](../../../../bootstrap/README.md#run-the-memory-suites).
