# SPDX-License-Identifier: MIT
"""Replay failed AArch64 Linux controls for BusyBox and Alpine offline."""

from hashlib import sha256
import json
from pathlib import Path
import runpy
import unittest


HERE = Path(__file__).resolve().parent
FIXTURE = json.loads((HERE / "results/arm-controls-b5a1833.json").read_text(encoding="utf-8"))
RUNNER = runpy.run_path(str(HERE / "run-busybox-reference.py"))


def json_sha256(value):
    return sha256((json.dumps(value, indent=2) + "\n").encode("utf-8")).hexdigest()


class ArmControlTests(unittest.TestCase):
    def test_busybox_checker_rejects_the_captured_interactive_bytes(self):
        expected = RUNNER["expected_observation"](original_loop=True)
        self.assertEqual(FIXTURE["expected_interactive"], expected["interactive"])
        self.assertEqual(FIXTURE["batch_cases"], expected["cases"])
        self.assertEqual(len(FIXTURE["batch_cases"]), 21)
        self.assertEqual([run["cpus"] for run in FIXTURE["runs"]], [2, 3, 1])

        expected_bytes = bytes.fromhex(expected["interactive"]["transcript_hex"])
        for run in FIXTURE["runs"]:
            cpus = run["cpus"]
            self.assertEqual([boot["run"] for boot in run["boots"]], ["boot-1", "boot-2"])
            for boot in run["boots"]:
                with self.subTest(cpus=cpus, boot=boot["run"]):
                    actual = {"cases": FIXTURE["batch_cases"], "interactive": boot["interactive"]}
                    self.assertEqual(json_sha256(actual), boot["logs"]["result.json"])
                    self.assertEqual(boot["matching_cases"], len(actual["cases"]))
                    self.assertEqual(boot["qemu_status"], 0)
                    self.assertEqual(boot["interactive"]["status"], ["exit", 7])
                    if boot["run"] == "boot-1":
                        self.assertEqual(RUNNER["compare"](expected, actual), [])
                        self.assertEqual(boot["result"], "pass")
                        continue

                    actual_bytes = bytes.fromhex(boot["interactive"]["transcript_hex"])
                    offset = boot["first_differing_byte"]
                    self.assertEqual(offset, 87)
                    self.assertEqual(expected_bytes[:offset], actual_bytes[:offset])
                    self.assertEqual(expected_bytes[offset:offset + 4], b"^C\r\n")
                    echo = b"\r\n" if cpus == 3 else b"\r\n^C"
                    self.assertEqual(actual_bytes[offset:], echo + expected_bytes[offset + 4:])
                    with self.assertRaises(RUNNER["RunError"]) as caught:
                        RUNNER["compare"](expected, actual)
                    verdict = {}
                    RUNNER["record_failure"](verdict, caught.exception, reference=True)
                    self.assertEqual(verdict, {"result": "reference-error", "detail": boot["detail"]})
                    self.assertEqual(verdict["result"], boot["result"])

    def test_timer_notice_inside_alpine_output_is_part_of_the_observation(self):
        checker = runpy.run_path(str(HERE / "alpine/check.py"))
        case = FIXTURE["alpine"]
        excerpt = case["excerpt"].encode()
        self.assertEqual(sha256(excerpt).hexdigest(), case["excerpt_sha256"])
        self.assertEqual(case["status"], 0)
        self.assertEqual(case["logs"]["qemu-stderr.bin"], sha256(b"").hexdigest())
        history = []
        for ticket, system, action in checker["plan"](case["cpus"]):
            history.append(ticket)
            if ticket == case["ticket"]:
                break
        self.assertEqual(history[-1], "1cpu-04-linux-install")
        self.assertEqual((system, action), ("linux", "install"))
        with self.assertRaisesRegex(ValueError, "observation 3") as caught:
            checker["check_serial"](excerpt, case["cpus"], system, action, history)
        self.assertEqual(str(caught.exception), case["detail"])
        self.assertIn("1[   19.984889] hrtimer: interrupt took 54888992 ns", case["detail"])

    def test_recorded_runs_failed_and_blocked_their_pairs(self):
        inputs = FIXTURE["inputs"]
        self.assertEqual(inputs["serial_input_hex"], [command.hex() for _, command in RUNNER["LOOP_DRIVE"]])
        self.assertEqual(inputs["launch"]["interrupt_pause_ns"], 100_000_000)
        notices = [{"line": 355, "text": "[    3.656090] hrtimer: interrupt took 13459008 ns"}]
        for run in FIXTURE["runs"]:
            cpus = run["cpus"]
            with self.subTest(cpus=cpus):
                first, second = run["boots"]
                suffix = f"-{cpus}cpu" if cpus > 1 else ""
                # The third campaign was interrupted after this failed check.
                self.assertEqual(run["result"], "incomplete" if cpus == 1 else "failed")
                linux = run["linux_check"]
                self.assertEqual(linux["name"], f"linux{suffix}")
                self.assertEqual(linux["status"], 1)
                self.assertEqual(linux["detail"], f"Linux reference boot-2: {second['detail']}")
                self.assertEqual(sha256((linux["detail"] + "\n").encode()).hexdigest(), linux["log_sha256"])
                self.assertEqual(run["paired_check"], {
                    "name": f"paired{suffix}", "status": None,
                    "skipped": {"blocked_by": [linux["name"]], "missing_inputs": []},
                })
                self.assertEqual(first["linux_notices"], [])
                self.assertEqual(second["linux_notices"], notices if cpus == 3 else [])
                for boot in run["boots"]:
                    self.assertGreaterEqual(boot["interrupt_pause_ns"], inputs["launch"]["interrupt_pause_ns"])
                    self.assertEqual(boot["logs"]["qemu-stderr.log"], sha256(b"").hexdigest())
                    self.assertEqual(boot["logs"]["serial-input.json"], json_sha256(inputs["serial_input_hex"]))


if __name__ == "__main__":
    unittest.main()
