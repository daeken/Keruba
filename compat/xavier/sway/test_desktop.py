"""Exercise on-demand desktop staging and lifecycle without guest graphics or mounts."""

import hashlib
import io
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import time
import unittest


MOUNT = """#!/bin/sh
set -eu
printf '%s %s %s %s 0 0\n' "$5" "$6" "$2" "$4" >>"$FIXTURE/proc/mounts"
"""

STAT = """#!/usr/bin/env python3
import os
import sys
assert sys.argv[1:3] == ["-c", "%u:%a"]
st = os.stat(sys.argv[3])
print(f"{st.st_uid}:{st.st_mode & 0o7777:o}")
"""

START = """#!/usr/bin/env python3
import os
from pathlib import Path
import signal
import socket
import sys
import time

root = Path(os.environ["FIXTURE"])
case = os.environ["SCENARIO"]
if sys.argv[1:] or case == "foreground":
    print("Sway", *sys.argv[1:])
    sys.exit(0)
if case == "early":
    sys.exit(42)

xdg = Path(os.environ["XDG_RUNTIME_DIR"])
paths = [xdg / name for name in ("wayland-1", "keruba-sway.sock")]
sockets = []
def stop(*_):
    for path in paths:
        path.unlink(missing_ok=True)
    (root / "desktop.stopped").touch()
    sys.exit(143)

signal.signal(signal.SIGTERM, stop)
for path in paths[:1 if case == "missing-ipc" else 2]:
    s = socket.socket(socket.AF_UNIX)
    s.bind(str(path))
    sockets.append(s)

time.sleep(0.06)
if case != "no-ready":
    (root / "desktop.ready").touch()
    print("Sway desktop ready on wayland-1 with Zink on NVK GV11B", flush=True)
while True:
    time.sleep(0.02)
"""

SHOWCASE = """#!/usr/bin/env python3
import os
from pathlib import Path
import signal
import sys
import time

root = Path(os.environ["FIXTURE"])
xdg = root / "opt/xdg"
assert os.environ["WAYLAND_DISPLAY"] == "wayland-1"
assert os.environ["XDG_RUNTIME_DIR"] == str(xdg)
assert os.environ["SWAYSOCK"] == str(xdg / "keruba-sway.sock")
assert (root / "desktop.ready").exists()
assert (xdg / "wayland-1").is_socket() and (xdg / "keruba-sway.sock").is_socket()
if "--cuda" in sys.argv:
    assert (root / "opt/cuda/lib/libcuda.so.1").is_file()
if "--capture" in sys.argv:
    assert os.access(root / "opt/hdmi-clip", os.X_OK)
def stop(*_):
    (root / "showcase.stopped").touch()
    sys.exit(143)

signal.signal(signal.SIGTERM, stop)
(root / "showcase.launched").touch()
print("Showcase", *sys.argv[1:], flush=True)
case = os.environ["SCENARIO"]
if case == "interrupt":
    while True:
        time.sleep(0.02)
sys.exit(23 if case == "showcase-fails" else 0)
"""


class Desktop(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="kd-", dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.share = self.root / "share"
        for directory in ("dev/pts", "opt", "run/lock", "proc", "bin", "share"):
            (self.root / directory).mkdir(parents=True)
        (self.root / "proc/mounts").touch()
        self.executable("bin/mount", MOUNT)
        self.executable("bin/stat", STAT)
        self.archive("zink.tgz", {"opt/zink/staged": "Zink"})
        self.archive("weston.tgz", {"opt/weston/start-desktop":
                     '#!/bin/sh\nprintf "Weston %s %s\\n" "$WAYLAND_DISPLAY" "${1:-}"\n'})
        self.archive("sway.tgz", {"opt/sway/start-desktop": START, "opt/sway/showcase": SHOWCASE})
        self.archive("demos.tgz", {"opt/wayland-demos/run": "original launcher"})
        self.archive("cuda.tgz", {"opt/cuda/lib/libcuda.so.1": "CUDA",
                               "opt/tide/tide-dmabuf": "Tide", "opt/tide/tide.ptx": "shader"})
        (self.share / "run-demos").write_text("#!/bin/sh\necho exact launch wrapper\n")
        (self.share / "hdmi-clip").write_text("#!/bin/sh\necho recorder\n")
        self.write_manifest()
        script = Path(__file__).with_name("keruba-desktop").read_text()
        script = re.sub(r"(?<![\w./-])/(?:dev|opt|proc|run)\b",
                        lambda match: f"{self.root}{match[0]}", script)
        script = script.replace("/usr/local/share/keruba-desktop", str(self.share))
        script = script.replace("-C /\n", f"-C {self.root}\n")
        script = script.replace('"$tries" -lt 120', '"$tries" -lt 20').replace("sleep 1", "sleep 0.03")
        self.executable("desktop", script)

    def executable(self, name, text):
        path = self.root / name
        path.write_text(text)
        path.chmod(0o755)

    def archive(self, name, files):
        with tarfile.open(self.share / name, "w:gz") as archive:
            for path, text in files.items():
                payload = text.encode()
                entry = tarfile.TarInfo(path)
                entry.size = len(payload)
                entry.mode = 0o755
                archive.addfile(entry, io.BytesIO(payload))

    def write_manifest(self):
        entries = "".join(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                          for path in sorted(self.share.iterdir()) if path.name != "SHA256SUMS")
        (self.share / "SHA256SUMS").write_text(entries)

    def spawn(self, *args, scenario="normal"):
        env = dict(os.environ, SCENARIO=scenario, FIXTURE=str(self.root),
                   PATH=f"{self.root}/bin{os.pathsep}{os.environ['PATH']}")
        return subprocess.Popen([self.root / "desktop", *args], env=env, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def run_desktop(self, *args, status=0, scenario="normal"):
        with self.spawn(*args, scenario=scenario) as proc:
            stdout, stderr = proc.communicate(timeout=5)
        self.assertEqual(proc.returncode, status, (stdout, stderr))
        return stdout, stderr

    def test_prepare_checksums_mounts_and_reuse(self):
        self.run_desktop("prepare")
        expected = {
            "opt": "tmpfs size=1g,mode=0755",
            "run": "tmpfs size=8m,mode=0755",
            "dev/shm": "tmpfs mode=1777,size=64m",
            "dev/pts": "devpts mode=0620,ptmxmode=0666",
        }
        mounts = (self.root / "proc/mounts").read_text()
        self.assertEqual(mounts, "".join(f"{options.split()[0]} {self.root / path} {options} 0 0\n"
                                         for path, options in expected.items()))
        self.assertTrue((self.root / "run/udev/data").is_dir())
        self.assertEqual((self.root / "opt/xdg").stat().st_mode & 0o777, 0o700)
        wrapper = self.root / "opt/wayland-demos/run"
        self.assertEqual(wrapper.read_bytes(), (self.share / "run-demos").read_bytes())
        self.assertTrue(os.access(wrapper, os.X_OK))
        self.assertTrue((self.root / "opt/tide/tide.ptx").exists())
        self.assertTrue(os.access(self.root / "opt/hdmi-clip", os.X_OK))
        (self.share / "zink.tgz").unlink()
        self.run_desktop("prepare")
        self.assertEqual((self.root / "proc/mounts").read_text(), mounts)

    def test_nonempty_opt_and_unverified_payload(self):
        foreign = self.root / "opt/.custom"
        foreign.touch()
        _, err = self.run_desktop("prepare", status=1)
        self.assertIn("refusing to mount over nonempty", err)
        self.assertTrue(foreign.exists())
        self.assertFalse((self.root / "proc/mounts").read_text())
        foreign.unlink()
        (self.share / "run-demos").write_text("corrupt fixture")
        self.run_desktop("prepare", status=1)
        self.assertEqual(list((self.root / "opt").iterdir()), [])
        self.assertFalse((self.root / "dev/.keruba-desktop-prepare.lock").exists())

    def test_base_commands_ignore_optional_payloads(self):
        (self.share / "cuda.tgz").write_text("corrupt optional fixture")
        self.assertIn("Sway --check", self.run_desktop("check")[0])
        self.assertFalse((self.root / "opt/cuda").exists())
        self.assertFalse((self.root / "opt/hdmi-clip").exists())
        self.assertIn("Sway", self.run_desktop(scenario="foreground")[0])
        self.assertIn("Weston wayland-0 --check", self.run_desktop("weston", "--check")[0])
        self.run_desktop("demo", "--cuda", status=1)
        self.run_desktop("demo", "--bogus", status=2)

    def test_console_requires_both_verified_inputs(self):
        self.run_desktop("console", status=1)
        self.executable("share/keruba-seat", '#!/bin/sh\nprintf "seat %s %s\\n" "$XDG_RUNTIME_DIR" "$1"\n')
        coldplug = self.share / "coldplug.sh"
        coldplug.write_text("fixture")
        self.write_manifest()
        coldplug.write_text("changed")
        self.run_desktop("console", status=1)
        self.assertFalse((self.root / "opt/sway").exists())
        coldplug.write_text("fixture")
        out, _ = self.run_desktop("console")
        self.assertIn(f"seat {self.root}/opt/xdg {coldplug}", out)
        self.assertFalse((self.root / "opt/cuda").exists())
        self.run_desktop("console", "extra", status=2)

    def test_demo_arguments_and_failure_cleanup(self):
        out, _ = self.run_desktop("demo", "--cuda", "--capture")
        self.assertIn("Showcase --cuda --capture", out)
        self.assertTrue((self.root / "desktop.stopped").exists())
        xdg = self.root / "opt/xdg"
        self.assertFalse((xdg / "wayland-1").exists())
        log, = xdg.glob("demo.*/showcase.log")
        self.assertIn("Showcase --cuda --capture", log.read_text())
        self.run_desktop("demo", status=23, scenario="showcase-fails")
        self.assertFalse((xdg / "keruba-sway.sock").exists())

    def test_requires_readiness_line_and_both_sockets(self):
        for scenario, status in (("no-ready", 1), ("missing-ipc", 1), ("early", 42)):
            with self.subTest(scenario=scenario):
                self.run_desktop("demo", status=status, scenario=scenario)
                self.assertFalse((self.root / "showcase.launched").exists())

    def test_term_cleans_up_owned_session(self):
        with self.spawn("demo", scenario="interrupt") as proc:
            try:
                deadline = time.monotonic() + 4
                while not (self.root / "showcase.launched").exists() and time.monotonic() < deadline:
                    self.assertIsNone(proc.poll())
                    time.sleep(0.02)
                self.assertTrue((self.root / "showcase.launched").exists())
            finally:
                if proc.poll() is None:
                    proc.terminate()
                proc.communicate(timeout=5)
        self.assertEqual(proc.returncode, 143)
        self.assertTrue((self.root / "showcase.stopped").exists())
        self.assertTrue((self.root / "desktop.stopped").exists())


if __name__ == "__main__":
    unittest.main()
