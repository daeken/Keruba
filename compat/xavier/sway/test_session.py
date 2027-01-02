#!/usr/bin/env python3
"""Exercise the packaged Sway launcher on amd64 Linux with real headless clients."""

import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def terminal_count(node):
    children = node["nodes"] + node["floating_nodes"]
    terminal = (node.get("app_id") == "org.freedesktop.weston.wayland-terminal"
                and node.get("name") == "Keruba  /  x86_64")
    return int(terminal) + sum(terminal_count(child) for child in children)


def exercise(args, runtime):
    # The compositor and clients must use this test's private sockets.
    env = dict(PATH=os.environ["PATH"], HOME=str(runtime), XDG_RUNTIME_DIR=str(runtime),
               SWAY_WESTON_ROOT=str(args.weston), WESTON_ZINK_ROOT=str(args.zink))
    launch = [args.sway / "start-desktop", "--reference"]
    msg = [args.sway / "run", "--reference", "msg", "-r", "-t"]
    paths = [runtime / p for p in ("wayland-1", "wayland-1.lock", "keruba-sway.sock",
                                   ".start-desktop.lock")]

    def clean():
        require(not any(os.path.lexists(p) for p in paths), "leftover socket or lock")

    def run(cmd, expected=0):
        child = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                 text=True, start_new_session=True)
        try:
            out = child.communicate(timeout=75)[0]
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise
        require(child.returncode == expected, f"{cmd}: status {child.returncode}\n{out}")
        return out

    runtime.chmod(0o755)
    require("0700" in run(launch, 1), "accepted non-private directory")
    runtime.chmod(0o700)
    for path in paths[:-1]:
        path.write_text("existing")
        require("session path already exists" in run(launch, 1), "ignored stale path")
        require(path.read_text() == "existing", "overwrote stale path")
        path.unlink()
        clean()
    print("PASS runtime ownership and stale session paths")
    out = run([*launch, "--check", "--require-input"], 69)
    require("Missing keyboard input" in out and "PASS" not in out, out)
    clean()
    print("PASS empty input returned 69")
    out = run([*launch, "--check"])
    require("PASS Sway HEADLESS-1 Pixman software reference" in out, out)
    clean()
    print(out.strip().splitlines()[-1])

    output = runtime / "launcher.log"
    with output.open("w") as stream:
        child = subprocess.Popen(launch, env=env, stdout=stream, stderr=subprocess.STDOUT,
                                 start_new_session=True)
        try:
            deadline = time.monotonic() + 60
            while "Sway desktop ready on wayland-1 with Pixman" not in output.read_text():
                require(child.poll() is None and time.monotonic() < deadline, output.read_text())
                time.sleep(0.1)
            require("another launcher" in run(launch, 1), "accepted concurrent launch")
            require(json.loads(run([*msg, "get_version"]))["human_readable"] == "1.10.1",
                    "wrong Sway version")
            require(terminal_count(json.loads(run([*msg, "get_tree"]))) == 1,
                    "expected one Keruba terminal in Sway's tree")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=25)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()
                    raise
        require(child.returncode == 143, output.read_text())
    clean()
    print("PASS interactive terminal, duplicate rejection, IPC and SIGTERM cleanup")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("sway", "weston", "zink"):
        parser.add_argument(name, type=lambda p: Path(p).resolve(strict=True))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="sway-", dir="/tmp") as folder:
        exercise(args, Path(folder))


if __name__ == "__main__":
    main()
