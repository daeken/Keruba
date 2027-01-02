"""Host fixtures for the showcase's lifecycle and evidence checks."""

import os
from pathlib import Path
import socket
import subprocess
import tempfile
import unittest


def executable(path, source):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\nset -eu\n" + source + "\n")
    path.chmod(0o700)


# Report just one terminal until the mock applications have started.
IPC = r"""
[ "$1" = msg ]
if [ "$2" != -r ]; then
    [ "$CASE" != layout ] || exit 1
    exit 0
fi
if [ "$CASE" != terminal ] || [ ! -e vk ]; then
    echo '"pid": 10, "app_id": "org.freedesktop.weston.wayland-terminal"'
fi
[ "$CASE" != duplicate ] || echo '"pid": 11'
[ ! -e cu ] || echo '"app_id": "org.keruba.Tide"'
[ ! -e gl ] || echo '"app_id": "com.github.glmark2.glmark2"'
[ ! -e vk ] || echo '"name": "vkcube"'
"""

# Simulated clients stay up until the script requests the joint snapshot.
WAIT = r"""
until [ -e showcase.*/together.json ]; do sleep 0.01; done
sleep 0.15
"""
DEMOS = r"""
case "$1" in
    vkcube) touch vk ;;
    glmark) touch gl ;;
    *) exit 3 ;;
esac
""" + WAIT + r"""
if [ "$1" = vkcube ]; then
    n=420
    [ "$CASE" != short ] || n=419
    awk -v n="$n" 'BEGIN {for (i=0; i<n; i++) print "-> wl_surface#3.attach(wl_buffer#9, 0, 0)"}'
else
    echo '[jellyfish] duration=60: FPS: 10 FrameTime: 100.426 ms'
    [ "$CASE" != gl ] || exit 0
fi
echo "GV11B_NVK_WAYLAND_PASS $1"
[ "$CASE" != "$1" ] || exit 2
"""
TIDE = r"""
touch cu
""" + WAIT + r"""
echo 'wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2'
[ "$CASE" = loop ] || echo 'loop=pass unique_phases=120 repeated_frames=120 comparison=bytes'
echo 'PASS tide frames=240 rgba=960x540 stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass'
"""


def replay(scenario, *args):
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, socket.socket(socket.AF_UNIX) as wl, \
            socket.socket(socket.AF_UNIX) as ipc:
        root = Path(tmp)
        wl.bind(str(root / "wayland-1"))
        ipc.bind(str(root / "keruba-sway.sock"))
        script = Path(__file__).with_name("showcase").read_text()
        # Redirect guest paths and shorten window polling and settling times.
        script = script.replace("/opt/", "$s/").replace("sleep 2\n", "sleep 0.01\n")
        (root / "showcase").write_text(script.replace("sleep 1\n", "sleep 0.03\n"))
        executable(root / "run", IPC)
        executable(root / "wayland-demos/run", DEMOS)
        executable(root / "zink/lib/ld-linux-aarch64.so.1", TIDE)
        executable(root / "timeout", 'shift 3\nexec "$@"')
        for name in ("tide/tide-dmabuf", "tide/tide.ptx", "cuda/lib/libcuda.so.1"):
            path = root / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.touch()
        env = dict(XDG_RUNTIME_DIR=str(root), PATH=tmp + os.pathsep + os.environ["PATH"], CASE=scenario)
        return subprocess.run(["sh", "./showcase", *args], cwd=root, env=env, timeout=8,
                              capture_output=True, text=True)


class Showcase(unittest.TestCase):
    def test_clients_and_checks(self):
        for args in ([], ["--cuda"]):
            result = replay("pass", *args)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f"PASS Sway Vulkan and OpenGL ES, CUDA={len(args)}", result.stdout)

    def test_no_false_success(self):
        for case in ("duplicate", "layout", "short", "gl", "glmark", "vkcube", "loop", "terminal"):
            with self.subTest(case=case):
                result = replay(case, "--cuda")
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertNotIn("PASS Sway", result.stdout)

    def test_missing_recorder_and_unknown_flag(self):
        for arg in ("--capture", "--other"):
            self.assertNotEqual(replay("pass", arg).returncode, 0)


if __name__ == "__main__":
    unittest.main()
