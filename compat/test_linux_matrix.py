#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the published comparison records without requiring VM artifacts.

Raw transcript, command, tool and disk checks belong to the capture reviewers.
These tests check the links from the matrix, common observations and the
specific architecture-dependent differences in the December 2026 records.
"""
from hashlib import sha256
import json
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent
ARM = "aarch64-lp64"
X86 = "x86_64-lp64"


def read(path):
    return json.loads(path.read_text())


def result(name):
    return read(HERE / "results" / (name + ".json"))


MATRIX = read(HERE / "linux-matrix.json")
ROWS = {row["id"]: row for row in MATRIX["surfaces"]}


def observation(case, arch):
    path, pointer = ROWS[case]["evidence"][arch].split("#")
    if Path(path).parent != Path("compat/results") or not pointer.startswith("/"):
        raise ValueError(f"invalid observation path for {case} on {arch}")
    doc = read(HERE.parent / path)
    for key in pointer.split("/")[1:]:
        doc = doc[key.replace("~1", "/").replace("~0", "~")]
    return doc


def effects(suites):
    # Disk contents include native programs and fresh filesystem identities.
    return {key: {name: value for name, value in entry.items()
                  if name not in ("readonly_sha256", "interrupted_sha256")}
            for key, entry in suites.items()}


class MatrixTests(unittest.TestCase):
    def test_all_measurements_have_resolvable_evidence(self):
        self.assertEqual(len(ROWS), len(MATRIX["surfaces"]))
        for case, row in ROWS.items():
            self.assertEqual(row["status"].keys(), MATRIX["reference"]["profiles"].keys())
            for arch, status in row["status"].items():
                with self.subTest(case=case, arch=arch):
                    self.assertIn(status, MATRIX["status_definitions"])
                    if status in ("match", "mismatch", "unsupported"):
                        self.assertTrue(observation(case, arch))
        for name, gate in MATRIX["gates"].items():
            for case in gate["linux_cases"]:
                self.assertEqual(ROWS[case]["status"][gate["profile"]], "match", name)

    def test_same_workloads_and_outcomes(self):
        gate = MATRIX["gates"]["x86_64"]
        self.assertEqual(gate["profile"], X86)
        self.assertEqual(len(set(gate["linux_cases"])), 19)
        for case in gate["linux_cases"]:
            self.assertEqual(ROWS[case]["status"], {ARM: "match", X86: "match"})
        corpus = observation("m4-busybox-corpus", X86)
        self.assertEqual(len(corpus), 21)
        self.assertEqual(corpus, observation("m4-busybox-corpus", ARM))
        for case in (key for key in ROWS if key.startswith("m3-")):
            for arch in (ARM, X86):
                self.assertEqual(observation(case, arch), corpus[case])
        self.assertEqual(observation("m4-serial", ARM), observation("m4-serial", X86))
        ssh = observation("dropbear-ssh", ARM)
        other = observation("dropbear-ssh", X86)
        for key in ("boots_per_kernel", "statuses", "matched_streams", "pty_transcript"):
            self.assertEqual(ssh[key], other[key], key)
        self.assertEqual(other["consecutive_logins"], 25)

    def test_q35_coverage(self):
        data = result("x86_64-2026-12-31")
        self.assertEqual(data["corpus"]["linux"]["commit"], MATRIX["reference"]["commit"])
        self.assertEqual(data["accel"], MATRIX["reference"]["profiles"][X86]["accel"])
        self.assertEqual(data["profiles"].keys(), {"serial", "network"})
        self.assertEqual(data["checks"], 34)
        self.assertEqual(data["immediate_interrupts_per_kernel"], 500)
        self.assertEqual(data["profiles"], observation("smp-context", X86))
        self.assertIn(b"smp-context-status=0\r\n", bytes.fromhex(data["smp_payload_hex"]))
        for profiles in data["profiles"].values():
            self.assertEqual(profiles.keys(), {"1", "2", "3", "4"})
            for n, run in profiles.items():
                self.assertEqual(run["paired_boots_per_kernel"], 2)
                self.assertEqual(run["smoke_boots"]["cases"], 29 if n == "1" else 31)
                if n != "1":
                    self.assertEqual(run["smp"]["online"], int(n))
                    self.assertEqual(run["smp"]["parked"], int(n) - 1)
                    self.assertGreater(run["smp"]["overlap_ns"], 0)
                    self.assertTrue(all(cpu["timer"] for cpu in run["smp"]["per_cpu"]))
        self.assertEqual(len(data["ssh_disk"]["boots"]), 4)
        self.assertEqual({k: len(v["boots"]) for k, v in data["install"].items()}, {"1": 7, "4": 7})

    def test_context_pairs_use_the_recorded_image_set(self):
        context = result("x86_64-context-2026-12-31")
        parent = HERE / "results/x86_64-2026-12-31.json"
        self.assertEqual(context["comparison_sha256"], sha256(parent.read_bytes()).hexdigest())
        self.assertEqual(context["boots"].keys(), {
            f"{device}-{cpus}-{guest}-{i}" for device in ("serial", "network")
            for cpus in range(1, 5) for guest in ("linux", "keruba") for i in (1, 2)
        })
        self.assertEqual(bytes.fromhex(context["expected_hex"]).splitlines(), [
            b"CONTEXT_BEGIN", b"signal-ok", b"signal=0", b"signal-context-ok",
            b"signal-context=0", b"preempt-ok", b"preempt=0", b"CONTEXT_END",
        ])

    def test_all_39_ext4_workloads(self):
        disk = result("x86_64-ext4-2026-12-31")
        x86 = result("x86_64-2026-12-31")
        self.assertEqual(disk["kernel_sha256"], x86["kernels"]["disk.Image"])
        self.assertEqual(disk["guestbin"]["bzImage"], x86["corpus"]["linux"]["sha256"])
        self.assertEqual(disk["guestbin"]["busybox"], x86["corpus"]["busybox_sha256"])
        self.assertEqual(disk["totals"], {"clean": 760, "recovery_required": 16, "keruba": 400, "linux": 376})
        profiles = observation("ext4-rw", X86)
        self.assertEqual(profiles.keys(), {"1", "2", "3", "4"})
        common = effects(profiles["4"]["suites"])
        self.assertEqual(len(common), 39)
        for profile in profiles.values():
            self.assertEqual(profile["boots"], {key: value // 4 for key, value in disk["totals"].items()})
            self.assertEqual(len(profile["fixture_passes"]), 15)
            self.assertTrue(all(n > 0 for n in profile["fixture_passes"].values()))
            self.assertEqual(effects(profile["suites"]), common)
        runs = observation("ext4-rw", ARM)
        arm = effects({k: r["effects"] for k, r in runs.items() if k.startswith(("classic-", "modern-", "journal-"))})
        self.assertEqual(common.keys(), arm.keys())
        # Native BusyBox sizes differ. The cache workload adjusts the copy
        # count to exceed 20 MiB and stay below 6 MiB per file on either ISA.
        for facts, size, copies in ((arm, 1312536, 4), (common, 1242944, 5)):
            initial = facts["journal-cache"].pop("initial_bytes_per_file")
            self.assertEqual(initial, size * copies)
            self.assertTrue(4 * initial > (20 << 20) and initial + 2 <= (6 << 20))
            for name in ("modern-groups", "journal-groups"):
                used = facts[name].pop("blocks_used_by_group")
                length = facts[name].pop("file_bytes")
                self.assertEqual(length, 5 * size)
                self.assertGreaterEqual(sum(n > 0 for n in used), 2)
                self.assertEqual(sum(used), (length + 4095) // 4096 + 3)
        self.assertEqual(arm, common)

    def test_cross_architecture_disk_chain(self):
        trip = result("cross-ext4-2026-12-31")
        stages = trip["stages"]
        self.assertEqual(stages["arm"]["keruba"], stages["return"]["keruba"])
        self.assertEqual(stages["x86"]["keruba"], result("x86_64-ext4-2026-12-31")["kernel_sha256"])
        previous = stages["arm"]["boots"][0]["before"]
        changes = []
        for stage in ("arm", "x86", "return"):
            for boot in stages[stage]["boots"]:
                self.assertEqual(boot["before"], previous)
                changes.append((boot["name"], boot["after"] != previous))
                previous = boot["after"]
        self.assertEqual(changes, [("0-keruba", True), ("1-linux", False),
                                   ("0-keruba", True), ("1-linux", True), ("2-keruba", False),
                                   ("0-linux", True), ("1-keruba", False)])
        self.assertEqual(previous, trip["final_sha256"])


if __name__ == "__main__":
    unittest.main()
