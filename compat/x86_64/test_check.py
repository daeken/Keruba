# SPDX-License-Identifier: MIT
"""Host-only checks for the complete q35 comparison plan and evidence binding."""
import copy
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

REVIEW = runpy.run_path(str(Path(__file__).with_name("review.py")))
CHECK = REVIEW["CHECK"]
sha = CHECK["sha"]


class PlanTests(unittest.TestCase):
    def test_ssh_disk_capture_binds_the_shutdown_checker(self):
        reviewer = REVIEW["DISK"]
        sources = reviewer["SSH_DISK"]["source_fingerprints"]()
        self.assertIn("compat/disk_shutdown.py", sources)
        self.assertEqual(sources, {name: sha(CHECK["ROOT"] / name) for name in reviewer["SSH_SOURCES"]})

    def test_coverage(self):
        out = Path("/saved run")
        steps = CHECK["plan"](out, "/tools/qemu", "kvm", True)
        self.assertEqual(len(steps), 34)
        for cpus in range(1, 5):
            for network in (False, True):
                prefix = "network-" if network else ""
                suffix = f"-{cpus}cpu" if cpus > 1 else ""
                for group in ("guest", "paired"):
                    name = prefix + group + suffix
                    cmd = steps[name]["argv"]
                    self.assertEqual(cmd[cmd.index("--out") + 1], str(out / name))
                    self.assertEqual(cmd[cmd.index("--cpus") + 1], str(cpus))
                    self.assertEqual("--network" in cmd, network)
                    self.assertEqual("--linux" in cmd, group == "paired" or cpus > 1)
                    self.assertEqual(cmd[cmd.index("--kernel") + 1],
                                     str(out / ("network.Image" if network else "image.Image")))
        expected = {f"immediate-{guest}" for guest in ("linux", "keruba")}
        self.assertEqual(steps.keys() - CHECK["plan"](out, "/tools/qemu", "kvm", False).keys(), expected)
        for cmd in steps.values():
            args = cmd["argv"]
            self.assertEqual(args[args.index("--accel") + 1], "kvm")
            self.assertTrue((CHECK["ROOT"] / args[2]).is_file())

    def test_review_preserves_absolute_names_from_the_capture_host(self):
        import json
        with tempfile.TemporaryDirectory() as tmp:
            # A Linux /home capture can be reviewed on a machine where
            # /home is a symlink. Do not re-resolve that original name.
            prefix = Path(tmp).resolve() / "home"
            prefix.symlink_to(prefix.parent / "other", target_is_directory=True)
            image = prefix / "run" / "disk.img"
            argv = CHECK["X86"]["qemu_command"]("qemu", "kernel", "initrd", disk=image)
            spec = json.loads(argv[argv.index("-blockdev") + 1])
            self.assertEqual(spec["file"]["filename"], str(image))

    def test_artifact_pins(self):
        pins = CHECK["guest_pins"]()
        profile = CHECK["X86"]
        self.assertEqual(pins["bzImage"], profile["LINUX_SHA"])
        self.assertEqual(pins["busybox"], profile["BUSYBOX_SHA"])
        self.assertEqual(pins["dropbear"], profile["DROPBEAR_SHA"])
        self.assertEqual(pins["dropbearkey"], profile["DROPBEARKEY_SHA"])
        builder = runpy.run_path(str(CHECK["HERE"] / "m4/build.py"))
        self.assertEqual(pins["busybox.config"], builder["BUSYBOX_CONFIG_SHA"])
        self.assertEqual(pins["busybox"], builder["BUSYBOX_SHA"])


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = out = Path(tmp.name) / "moved"
        out.mkdir()
        qemu = out.parent / "qemu"
        qemu.write_bytes(b"test program")
        origin = out.parent / "old capture"
        kernels = {}
        for name in CHECK["KERNELS"]:
            (out / name).write_text(name)
            kernels[name] = sha(out / name)
        for name in ("guestbin", "probes"):
            (out / name).mkdir()
            (out / name / "fake").write_text(name)
        (out / "archive.cpio").write_bytes(b"ignored by this fixture")
        checks = {}
        for name, item in CHECK["plan"](origin, str(qemu), "tcg", False).items():
            log = out / (name + ".log")
            log.write_text(name)
            entry = {"argv": item["argv"], "status": 0, "log_sha256": sha(log)}
            if item["files"]:
                (out / name).mkdir()
                (out / name / "record").write_text(name)
                entry["artifacts"] = CHECK["GATE"]["artifact_hash"](out / name)
            checks[name] = entry
        self.manifest = {
            "schema": CHECK["SCHEMA"], "result": "pass", "origin": str(origin),
            "native_helper": False, "stress": False, "sources": {}, "accel": "tcg",
            "qemu": {"path": str(qemu), "sha256": sha(qemu)}, "kernels": kernels,
            "archive_sha256": sha(out / "archive.cpio"), "probes": CHECK["GATE"]["artifact_hash"](out / "probes"),
            "checks": checks,
        }
        self.patches = patch.dict(CHECK, {"fingerprints": lambda: {},
                                         "guest_pins": lambda: {"fake": sha(out / "guestbin/fake")}})
        self.patches.start()
        self.addCleanup(self.patches.stop)

    def test_relocated_capture_retains_original_commands(self):
        run = REVIEW["inputs"](self.out, self.manifest)
        self.assertEqual(run.recorded(self.out / "ssh"), Path(self.manifest["origin"]) / "ssh")

    def test_missing_or_misattributed_checks(self):
        for item in ("missing", "argv", "status", "stress"):
            record = copy.deepcopy(self.manifest)
            if item == "missing":
                del record["checks"]["network-guest-2cpu"]
            elif item == "argv":
                record["checks"]["shell-linux"]["argv"].append("--other")
            elif item == "status":
                record["checks"]["guest"]["status"] = 1
            else:
                record["stress"] = True
            with self.subTest(item=item), self.assertRaises(ValueError):
                REVIEW["inputs"](self.out, record)

    def test_changed_files(self):
        for file in ("disk.Image", "archive.cpio", "probes/fake", "shell-keruba.log", "ssh/record"):
            path = self.out / file
            saved = path.read_bytes()
            path.write_bytes(b"changed")
            with self.subTest(file=file), self.assertRaises(ValueError):
                REVIEW["inputs"](self.out, self.manifest)
            path.write_bytes(saved)


if __name__ == "__main__":
    unittest.main()
