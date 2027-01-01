#!/usr/bin/env python3
"""Verify and host-test the Linux user-range page walk."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[2]
SUITE = "verification/range"
BOOTSTRAP = ("--cfg", "keruba_x86", "--cfg", 'feature="bootstrap"')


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

    command = (verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent")
    for cfg in ((), BOOTSTRAP):
        run(*command, *cfg, f"{SUITE}/proof.rs")

    with TemporaryDirectory(prefix="keruba-range-") as directory:
        host_test = str(Path(directory) / "host")
        for cfg in ((), BOOTSTRAP):
            run("rustc", "--edition=2024", "--test", "-D", "warnings", *cfg,
                f"{SUITE}/host.rs", "-o", host_test)
            run(host_test)
        env["CARGO_TARGET_DIR"] = str(Path(directory) / "target")
        run(
            "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
            "--features", "image", "--bin", "keruba-linux", "--target", rust["host"],
            "memory::tests",
        )


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        sys.exit(f"range verification failed: {error}")
