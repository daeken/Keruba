# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / "check.py"))
CASES = CHECK["DIFFERENCES"]
classify = CHECK["classify"]
outcome = CHECK["outcome"]


def captures(guest):
    values = {case.record: getattr(case, guest) for case in CASES}
    return [{"guest": guest, "cases": values.copy()} for _ in range(2)]


class ClassificationTests(unittest.TestCase):
    def setUp(self):
        self.linux = captures("linux")
        self.keruba = captures("keruba")
        self.case = CASES[0]

    def classify(self):
        return classify(self.linux + self.keruba)

    def test_expected_differences_are_accepted(self):
        cases = self.classify()
        self.assertEqual({case["status"] for case in cases.values()}, {"known-difference"})
        self.assertEqual(outcome(cases, []), ("accepted", 0))

    def test_unexpected_pass_and_changed_failure_have_separate_labels(self):
        other = CASES[1]
        for capture in self.keruba:
            capture["cases"][self.case.record] = self.case.linux
            capture["cases"][other.record] = -38
        cases = self.classify()
        self.assertEqual(cases[self.case.id]["status"], "unexpected-pass")
        self.assertEqual(cases[other.id]["status"], "changed-failure")
        self.assertEqual(outcome(cases, []), ("review-needed", 1))

    def test_disagreeing_repeats_require_review(self):
        self.keruba[1]["cases"][self.case.record] = self.case.linux
        cases = self.classify()
        self.assertEqual(cases[self.case.id]["status"], "changed-failure")
        self.assertEqual(cases[self.case.id]["observed_keruba"], [self.case.keruba, self.case.linux])

    def test_changed_linux_behavior_cannot_mark_a_keruba_pass(self):
        self.linux[0]["cases"][self.case.record] = self.case.keruba
        cases = self.classify()
        self.assertEqual(cases[self.case.id]["status"], "reference-error")
        self.assertEqual(outcome(cases, []), ("reference-error", 2))

    def test_incomplete_boot_and_changed_inputs_fail_the_observation(self):
        self.assertEqual(outcome(self.classify(), ["payload"]), ("observation-error", 2))
        self.keruba[1] = {"guest": "keruba", "error": "missing powerdown"}
        cases = self.classify()
        self.assertEqual(cases[self.case.id]["status"], "observation-error")
        self.assertEqual(outcome(cases, []), ("observation-error", 2))


class BaselineTests(unittest.TestCase):
    def test_retained_boots_match_their_recorded_observations(self):
        root = HERE.parent / "results/known-differences-20261231"
        for arch in ("aarch64", "x86_64"):
            with self.subTest(arch=arch):
                directory = root / arch
                manifest = json.loads((directory / "manifest.json").read_text())
                self.assertEqual(manifest["arch"], arch)
                self.assertEqual(manifest["result"], "accepted")
                self.assertEqual(manifest["last_accepted_at"], CHECK["LAST_ACCEPTED"])
                self.assertEqual(manifest["cases"], classify(manifest["boots"]))
                self.assertEqual(manifest["changed_inputs"], [])
                self.assertEqual(manifest["cpus"], 1)
                self.assertEqual(manifest["profile"], "initramfs")
                self.assertRegex(manifest["original_manifest_sha256"], r"^[0-9a-f]{64}$")
                self.assertNotIn("/Users/", json.dumps(manifest))
                self.assertNotIn("/Volumes/", json.dumps(manifest))
                self.assertEqual([boot["name"] for boot in manifest["boots"]],
                                 ["linux-1", "linux-2", "keruba-1", "keruba-2"])
                build_hash = manifest["tested_on_this_build"]["inputs"]["guest_build"]["sha256"]
                self.assertEqual(CHECK["digest"](directory / "fixture/build.json"), build_hash)
                paired = CHECK["PAIRED"]
                expected = {case["record"]: case["expected_linux"] for case in manifest["cases"].values()}
                suite = paired["Suite"]("archived GAPS v1 probe", HERE / "probe.c", manifest["schema"],
                                         b"GAPS v1 ", expected)
                for boot in manifest["boots"]:
                    with self.subTest(boot=boot["name"]):
                        evidence = directory / boot["name"]
                        self.assertEqual(boot["qemu_status"], 0)
                        self.assertEqual((evidence / "qemu-stderr.log").read_bytes(), b"")
                        for log in ("serial.log", "qemu-stderr.log"):
                            self.assertEqual(CHECK["digest"](evidence / log), boot["logs"][log])
                        cases = paired["parse_serial"]((evidence / "serial.log").read_bytes(),
                                                       boot["guest"], suite=suite)
                        self.assertEqual(cases, boot["cases"])
                        expected_boot = {case["record"]: case[f"expected_{boot['guest']}"]
                                         for case in manifest["cases"].values()}
                        self.assertEqual(cases, expected_boot)


if __name__ == "__main__":
    unittest.main()
