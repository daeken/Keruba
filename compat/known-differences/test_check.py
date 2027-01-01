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
        return classify(self.linux + self.keruba, retired=())

    def test_retired_cases_must_continue_to_match_on_every_boot(self):
        for boot in self.keruba:
            boot["cases"] = self.linux[0]["cases"].copy()
        matching = classify(self.linux + self.keruba)
        self.assertEqual(outcome(matching, []), ("accepted", 0))
        self.assertEqual(set(matching), set(CHECK["RETIRED"]))
        for case in CASES:
            with self.subTest(case=case.id):
                self.assertEqual(matching[case.id]["status"], "match")
                for regression in (case.keruba, -38):
                    self.keruba[-1]["cases"][case.record] = regression
                    current = classify(self.linux + self.keruba)
                    self.assertEqual(current[case.id]["status"], "regression")
                    self.assertEqual(outcome(current, []), ("review-needed", 1))
                self.keruba[-1]["cases"][case.record] = case.linux
        self.assertEqual(outcome(classify(self.linux + self.keruba[:1]), []), ("observation-error", 2))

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
    def test_paired_transitions_replay_the_original_probe_and_current_expectations(self):
        results = HERE.parent / "results"
        digest = CHECK["digest"]
        stages = (("limits", "07404583608d0fd112136545fd190d93d07d902d", {"KD-001", "KD-002"}),
                  ("shared", CHECK["LAST_ACCEPTED"]["revision"], CHECK["RETIRED"]))
        for arch in ("aarch64", "x86_64"):
            first = results / "known-differences-20261231" / arch
            original = json.loads((first / "manifest.json").read_bytes())["tested_on_this_build"]
            for stage, revision, passed in stages:
                with self.subTest(arch=arch, stage=stage):
                    directory = results / "known-differences-20270101" / stage / arch
                    manifest = json.loads((directory / "manifest.json").read_bytes())
                    self.assertEqual(manifest["arch"], arch)
                    self.assertEqual(manifest["profile"], "initramfs")
                    self.assertEqual(manifest["cpus"], 1)
                    self.assertEqual(manifest["last_accepted_at"], CHECK["ORIGINAL"])
                    self.assertEqual(manifest["result"], "review-needed")
                    self.assertFalse(manifest["changed_inputs"])
                    self.assertRegex(manifest["original_manifest_sha256"], r"^[0-9a-f]{64}$")
                    self.assertNotRegex(json.dumps(manifest), r"/(?:Users|Volumes|home)/")
                    build = manifest["tested_on_this_build"]
                    self.assertEqual(build["keruba_source"]["git_revision"], revision)
                    for key, before in original["inputs"].items():
                        if key != "keruba":
                            self.assertEqual(build["inputs"][key]["sha256"], before["sha256"])
                    self.assertEqual(digest(directory / "fixture/build.json"),
                                     original["inputs"]["guest_build"]["sha256"])
                    boots = manifest["boots"]
                    self.assertEqual([b["name"] for b in boots],
                                     ["linux-1", "linux-2", "keruba-1", "keruba-2"])
                    for boot in boots:
                        evidence = directory / boot["name"]
                        self.assertEqual(boot["qemu_status"], 0)
                        self.assertEqual(boot["guest"], boot["name"].split("-")[0])
                        for log in ("serial.log", "qemu-stderr.log"):
                            self.assertEqual(digest(evidence / log), boot["logs"][log])
                        self.assertEqual((evidence / "qemu-stderr.log").read_bytes(), b"")
                        cases = CHECK["PAIRED"]["parse_serial"]((evidence / "serial.log").read_bytes(),
                                                               boot["guest"], suite=CHECK["SUITE"])
                        self.assertEqual(cases, boot["cases"])
                    self.assertEqual(manifest["cases"], classify(boots, retired=()))
                    expected = {case.id: "unexpected-pass" if case.id in passed else "known-difference"
                                for case in CASES}
                    self.assertEqual({key: value["status"] for key, value in manifest["cases"].items()},
                                     expected)
                    self.assertEqual(outcome(classify(boots, retired=passed), []), ("accepted", 0))
                    self.assertEqual(outcome(classify(boots), [])[1], 0 if stage == "shared" else 1)

    def test_retained_boots_match_their_recorded_observations(self):
        root = HERE.parent / "results/known-differences-20261231"
        for arch in ("aarch64", "x86_64"):
            with self.subTest(arch=arch):
                directory = root / arch
                manifest = json.loads((directory / "manifest.json").read_text())
                self.assertEqual(manifest["arch"], arch)
                self.assertEqual(manifest["result"], "accepted")
                self.assertEqual(manifest["last_accepted_at"], CHECK["ORIGINAL"])
                self.assertEqual(manifest["cases"], classify(manifest["boots"], retired=()))
                current = classify(manifest["boots"])
                self.assertEqual({entry["status"] for entry in current.values()}, {"regression"})
                self.assertEqual(outcome(current, []), ("review-needed", 1))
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
