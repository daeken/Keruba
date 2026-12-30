#!/usr/bin/env python3
"""Verify and host-test the Linux boot geometry."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[2]
SUITE = "verification/geometry"


def main():
    pin = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = pin["rust"]
    env.pop("VERUS_Z3_PATH", None)
    verus = env.get("VERUS", "verus")

    def output(*args):
        return subprocess.check_output(args, cwd=ROOT, env=env, text=True)

    def run(*args):
        subprocess.run(args, cwd=ROOT, env=env, check=True)

    actual = json.loads(output(verus, "--version", "--output-json"))["verus"]
    if (actual["version"], actual["commit"]) != (pin["verus"]["release"], pin["verus"]["commit"]):
        raise ValueError(f"need {pin['verus']['tag']} from the verifier lock")

    rust = dict(line.split(": ", 1) for line in output("rustc", "-vV").splitlines()[1:])
    if rust["release"] != pin["rust"]:
        raise ValueError(f"need Rust {pin['rust']} for the host tests")

    run(verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", f"{SUITE}/proof.rs")
    with TemporaryDirectory(prefix="keruba-geometry-") as directory:
        host_test = str(Path(directory) / "host")
        for cfg in ([], ["--cfg", 'feature="disk"']):
            run("rustc", "--edition=2024", "--test", "-D", "warnings", *cfg,
                f"{SUITE}/host.rs", "-o", host_test)
            run(host_test)


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        sys.exit(f"geometry verification failed: {error}")
