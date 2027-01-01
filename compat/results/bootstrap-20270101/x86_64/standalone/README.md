# Standalone checks in the x86-64 guest

The [second build](../cycle/record.json) ran these checks offline on
its own checkout of [4f701da](https://github.com/daeken/Keruba/commit/4f701da821f7d87465d166659cbff473e9bace20).
The guest used the same pinned Rust, Verus and Z3 tools as the 51
positive proof runs. It provided the missing `tee` command by linking
its BusyBox applet. The checkout stayed clean.

| Command | Verus results per invocation | Other checks |
| --- | ---: | --- |
| `verification/checked_byte_end.rs` | 1 | Checked arithmetic |
| `scripts/rust_tools_test.py` | | 33 Python tests |
| `scripts/authority-verify.sh` | 217, 217, 217 | 28 Rust tests and 13 expected compiler diagnostics |
| `crates/memory-plan/check.sh` | 60, 60 | 24 Rust tests and the structural check |

The repeated verifier calls compile the tests and the library used for
the public API checks. Each compiler probe has an expected error code
in [the pinned script](https://github.com/daeken/Keruba/blob/4f701da821f7d87465d166659cbff473e9bace20/scripts/authority-verify.sh).
These probes check which Rust operations are available to an external
caller. We count them separately from the linked proof mutations.

The [Linux control](../../linux.json) includes every Rust test name
and expected compiler diagnostic as well as the proof and tooling
counts. The guest matched them all.

See the [commands and output](standalone.serial.txt), [disk check](standalone.e2fsck.txt)
and [run record](record.json). [Repeat the run](../../../../bootstrap/README.md#run-the-memory-suites)
with `--suite standalone`.
