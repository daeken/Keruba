"""Replay captured or synthetic client output through the unmodified log checks."""

import os
from pathlib import Path
import socket
import subprocess
import tempfile
import unittest

RUN = Path(__file__).with_name("run.sh")
GL = "GL_RENDERER: zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))\n"
VK = "Selected GPU 0: GV11B Tegra (NVK GV11B)\n"
PASS = "GV11B_NVK_WAYLAND_PASS "


def replay(tool, output, status=0):
    with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_UNIX) as sock:
        root = Path(tmp)
        # Redirect the two absolute install paths for a host-only fixture.
        run = root / "run"
        run.write_text(RUN.read_text().replace("/opt/", "$base/"))
        lib = root / "zink/lib"
        lib.mkdir(parents=True)
        for name in ("lib/libvulkan_nouveau.so", "vulkan.json", "mesa-egl.json"):
            (root / "zink" / name).touch()
        loader = lib / "ld-linux-aarch64.so.1"
        loader.write_text('#!/bin/sh\ncat "$DEMO_LOG"\nexit "$DEMO_STATUS"\n')
        loader.chmod(0o700)
        log = root / "client.log"
        log.write_text(output)
        sock.bind(str(root / "wayland-test"))
        env = dict(os.environ, XDG_RUNTIME_DIR=tmp, WAYLAND_DISPLAY="wayland-test",
                   TMPDIR=tmp, DEMO_STATUS=str(status), DEMO_LOG=str(log))
        return subprocess.run(["sh", run, tool], env=env, capture_output=True,
                              text=True, timeout=5)


class Launch(unittest.TestCase):
    def test_valid_renderer(self):
        for tool, line in (("glmark", GL), ("vkcube", VK)):
            result = replay(tool, line)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(result.stdout.endswith(PASS + tool + "\n"))

    def test_protocol_error_even_with_score(self):
        # Boot 153. The application reported a score and returned zero.
        log = GL + ("[jellyfish] duration=70:[destroyed object]: error 7: "
                    "importing the supplied dmabufs failed\n"
                    " FPS: 3 FrameTime: 491.695 ms\nglmark2 Score: 2\n")
        result = replay("glmark", log)
        self.assertEqual(result.returncode, 2)
        self.assertIn(log, result.stdout)
        self.assertNotIn(PASS, result.stdout)

    def test_status_and_identity(self):
        for line, status, expected in ((GL, 7, 7), ("GL_RENDERER: llvmpipe\n", 0, 2)):
            result = replay("glmark", line, status)
            self.assertEqual(result.returncode, expected)
            self.assertNotIn(PASS, result.stdout)


if __name__ == "__main__":
    unittest.main()
