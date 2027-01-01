# SPDX-License-Identifier: MIT
"""Replay the failed x86-64 immediate Ctrl-C stress capture offline."""

from hashlib import sha256
import json
from pathlib import Path
import unittest


FIXTURE = Path(__file__).resolve().parent / "results/x86_64-immediate-ec9a39f.json"


class X86ImmediateTests(unittest.TestCase):
    def setUp(self):
        self.record = json.loads(FIXTURE.read_bytes())

    def test_replay_all_captured_tails_in_serial_order(self):
        inputs = self.record["inputs"]
        workload = b"printf 'RACE_READY\\n'; while :; do :; done\n"
        marker = b"\r\nRACE_READY\r\n"
        prompt = b"keruba$ "
        expected_tail = b"^C\r\n" + prompt
        self.assertEqual(bytes.fromhex(inputs["workload_hex"]), workload)
        self.assertEqual(bytes.fromhex(inputs["ready_marker_hex"]), marker)
        self.assertEqual(bytes.fromhex(inputs["prompt_hex"]), prompt)
        self.assertEqual(bytes.fromhex(inputs["expected_tail_hex"]), expected_tail)
        self.assertEqual(bytes.fromhex(inputs["interrupt_hex"]), b"\x03")
        self.assertEqual(bytes.fromhex(inputs["exit_hex"]), b"exit\n")
        self.assertEqual(inputs["requested_iterations_per_guest"], 500)

        for guest, expected_errors in (("linux", [307]), ("keruba", [])):
            with self.subTest(guest=guest):
                run = self.record["runs"][guest]
                tails = []
                for group in run["tail_runs"]:
                    self.assertEqual(group["first_iteration"], len(tails))
                    self.assertGreater(group["count"], 0)
                    tail = bytes.fromhex(group["tail_hex"])
                    self.assertTrue(tail.endswith(prompt))
                    if tails:
                        self.assertNotEqual(tails[-1], tail)
                    tails.extend([tail] * group["count"])

                session = b"".join(workload[:-1] + marker + tail for tail in tails)
                self.assertEqual(len(session), run["serial_session"]["length"])
                self.assertEqual(sha256(session).hexdigest(), run["serial_session"]["sha256"])

                errors = [index for index, tail in enumerate(tails) if tail != expected_tail]
                duplicates = [index for index, tail in enumerate(tails) if b"RACE_READY" in tail]
                self.assertEqual(errors, expected_errors)
                self.assertEqual(duplicates, [])
                self.assertEqual(run["unexpected_tail_iterations"], errors)
                self.assertEqual(run["duplicate_ready_iterations"], duplicates)
                self.assertEqual(run["completed"], len(tails))
                self.assertEqual(run["completed"], 500)
                self.assertEqual(run["matching"], len(tails) - len(errors))
                self.assertEqual(run["launcher_status"], 0)
                self.assertEqual(run["check_status"], int(bool(errors)))
                self.assertEqual(run["completion_log_line"], (
                    f"Completed {len(tails)} iterations; unexpected tails: {len(errors)} {errors}; "
                    f"duplicate READY: {len(duplicates)} {duplicates}"
                ))
                if errors:
                    self.assertEqual(tails[errors[0]], b"\r\n^C" + prompt)

    def test_stress_failure_and_regular_pair_statuses_are_independent(self):
        inputs = self.record["inputs"]
        self.assertEqual(inputs["arch"], "x86_64")
        self.assertEqual(inputs["cpus"], 4)
        self.assertEqual(inputs["accel"], "kvm")
        self.assertEqual(inputs["writer"], "printf")
        self.assertEqual(inputs["pause_ms"], 0)
        runs = self.record["runs"]
        self.assertEqual(runs["linux"]["initramfs_sha256"], runs["keruba"]["initramfs_sha256"])
        self.assertEqual(self.record["result"], "failed")
        failed = [(run["check"], run["check_status"]) for run in runs.values() if run["check_status"]]
        self.assertEqual(failed, [("immediate-linux", 1)])
        failure = self.record["failure"]
        self.assertEqual(failure["check"], failed[0][0])
        self.assertEqual(failure["iteration"], 307)
        self.assertEqual(self.record["regular_paired_check_statuses"], {
            "paired": 0, "paired-2cpu": 0, "paired-3cpu": 0, "paired-4cpu": 0,
        })


if __name__ == "__main__":
    unittest.main()
