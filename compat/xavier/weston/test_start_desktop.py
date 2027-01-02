"""Exercise the POSIX launcher with local Unix sockets and subprocesses."""
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

SOURCE = Path(__file__).with_name("start-desktop")
MOCK = r'''
import os, signal, socket, sys
from pathlib import Path

mode = sys.argv[1]
root = Path(__file__).parent
scenario = os.environ.get("SCENARIO", "")
def record(tag):
    with (root / "events").open("a") as f:
        print(tag, mode, os.getpid(), file=f)
record("start")
def stop(sig, frame):
    record("stop")
    if mode == "desktop" and scenario == "shutdown-error":
        sys.exit(29)
    sys.exit(23 if sig == signal.SIGUSR1 else 0)
signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGUSR1, stop)
def serve(path):
    s = socket.socket(socket.AF_UNIX)
    s.bind(str(path))
    s.listen(2)
    return s
if mode == "seatd":
    s = serve(os.environ["SEATD_SOCK"])
elif mode == "desktop":
    if scenario == "missing-input":
        sys.exit(69 if os.environ["WESTON_REQUIRE_INPUT"] == "1" else 1)
    s = serve(Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"])
    renderer = "llvmpipe" if scenario == "software" else "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
    print("GL renderer:", renderer)
    print("Seat opened with backend 'seatd'")
    print("Output 'HDMI-A-1' enabled with head(s) HDMI-A-1")
    print("launching '%s/desktop-client'" % root, flush=True)
elif mode == "info":
    s = socket.socket(socket.AF_UNIX)
    s.connect(str(Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]))
    if scenario != "hung-info":
        names = ["wl_compositor", "wl_shm", "wl_output", "wl_seat"]
        if scenario != "no-xdg":
            names.append("xdg_wm_base")
        for name in names:
            print("interface: '%s', version: 1, name: 2" % name)
        sys.exit(0)
elif mode == "terminal":
    assert sys.argv[2:] == ["--shell=" + str(root / "session")]
    if scenario == "terminal-error":
        sys.exit(31)
    if os.getenv("WAYLAND_DEBUG") == "client":
        print('xdg_toplevel#5.set_title("Keruba  /  aarch64")')
        print("wl_buffer#19.release()", flush=True)
else:
    sys.exit(64)
while True:
    signal.pause()
'''

class Launcher(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.socket = self.root / "seat.sock"
        self.xdg = self.root / "xdg"
        # seatd in the Debian binary has this compiled-in pathname. Relocate
        # only its default in the private copy so tests never need host /run.
        script = SOURCE.read_text()
        self.assertEqual(script.count("/run/seatd.sock"), 1)
        self.write("start-desktop", script.replace("/run/seatd.sock", str(self.socket)))
        self.write("run", "#!" + sys.executable + "\n" + MOCK)
        self.write("session", "#!/bin/sh\nexit 1\n")
        self.write("sleep", "#!/bin/sh\nexec /bin/sleep 0.05\n")
        (self.root / "events").touch()

    def write(self, name, contents):
        p = self.root / name
        p.write_text(contents)
        p.chmod(0o755)

    def start(self, *args, scenario="", external=False):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.xdg), WAYLAND_DISPLAY="test-0",
                   PATH=str(self.root) + ":" + os.environ["PATH"], SCENARIO=scenario,
                   WESTON_REQUIRE_INPUT="0", SEATD_SOCK=str(self.socket))
        if external:
            sock = socket.socket(socket.AF_UNIX)
            sock.bind(str(self.socket))
            sock.listen()
            self.addCleanup(sock.close)
        p = subprocess.Popen([os.getenv("TEST_SHELL", "/bin/sh"), str(self.root / "start-desktop"), *args], env=env,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                             start_new_session=True)
        def cleanup():
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.communicate(timeout=3)
        self.addCleanup(cleanup)
        return p

    def events(self):
        return [row.split() for row in (self.root / "events").read_text().splitlines()]

    def expect(self, proc, rc):
        output = proc.communicate(timeout=10)[0]
        self.assertEqual(proc.returncode, rc, output)
        self.assertFalse((self.xdg / ".start-desktop.lock").exists())
        return output

    def stops(self):
        return [mode for tag, mode, _ in self.events() if tag == "stop"]

    def wait_terminal(self):
        until = time.monotonic() + 4
        while time.monotonic() < until:
            if any(row[:2] == ["start", "terminal"] for row in self.events()):
                return
            time.sleep(0.02)
        self.fail("terminal never started")

    def test_check_owned_children(self):
        out = self.expect(self.start("--check", "--require-input"), 0)
        self.assertIn("PASS Weston HDMI", out)
        self.assertEqual(self.stops(), ["terminal", "desktop", "seatd"])
        self.assertEqual(self.xdg.stat().st_mode & 0o777, 0o700)
        self.assertTrue(next(self.xdg.glob("desktop.*/info.log")).is_file())

    def test_smoke_requires_clean_shutdown(self):
        out = self.expect(self.start("--check", scenario="shutdown-error"), 29)
        self.assertNotIn("PASS Weston HDMI", out)
        self.assertIn("weston exited with status 29", out)
        self.assertEqual(self.stops(), ["terminal", "desktop", "seatd"])

    def test_term_keeps_existing_seat(self):
        p = self.start(external=True)
        self.wait_terminal()
        p.terminate()
        self.expect(p, 143)
        self.assertEqual(self.stops(), ["terminal", "desktop"])
        self.assertTrue(self.socket.is_socket())

    def test_returns_compositor_status(self):
        p = self.start()
        self.wait_terminal()
        pid = int(next(n for _, mode, n in self.events() if mode == "desktop"))
        os.kill(pid, signal.SIGUSR1)
        self.expect(p, 23)
        self.assertEqual(self.stops(), ["desktop", "terminal", "seatd"])

    def test_wrong_renderer(self):
        self.assertIn("unexpected hardware renderer", self.expect(self.start("--check", scenario="software"), 1))
        self.assertEqual(self.stops(), ["desktop", "seatd"])

    def test_missing_global(self):
        self.assertIn("missing Wayland global xdg_wm_base", self.expect(self.start("--check", scenario="no-xdg"), 1))
        self.assertNotIn("terminal", [row[1] for row in self.events()])

    def test_hung_info_is_reaped(self):
        self.assertIn("timed out waiting for wayland-info", self.expect(self.start("--check", scenario="hung-info"), 1))
        self.assertEqual(self.stops(), ["info", "desktop", "seatd"])

    def test_compositor_input_policy_status(self):
        self.expect(self.start("--check", "--require-input", scenario="missing-input"), 69)
        self.assertEqual(self.stops(), ["seatd"])

    def test_terminal_startup_failure(self):
        self.expect(self.start("--check", scenario="terminal-error"), 31)
        self.assertEqual(self.stops(), ["desktop", "seatd"])

    def test_existing_display_is_preserved(self):
        self.xdg.mkdir(mode=0o700)
        with socket.socket(socket.AF_UNIX) as display:
            display.bind(str(self.xdg / "test-0"))
            self.assertIn("display path already exists", self.expect(self.start("--check"), 1))
            self.assertTrue((self.xdg / "test-0").is_socket())
        self.assertEqual(self.events(), [])

if __name__ == "__main__":
    unittest.main()
