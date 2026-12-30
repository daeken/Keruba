#!/usr/bin/env python3
"""Run Keruba's linked and standalone proof suites with the pinned Verus release."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
LINKED = ("frame-window", "retirement", "frame-ids", "space", "geometry",
          "range", "virtqueue", "handoff", "exchange", "selection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--linked", action="store_true",
                        help="run only contracts and tests for code linked into kernel images")
    args = parser.parse_args()
    lock = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    verus = os.environ.get("VERUS", "verus")
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = lock["rust"]
    # Use the solver in the pinned Verus distribution, not a local override.
    env.pop("VERUS_Z3_PATH", None)
    try:
        version = json.loads(subprocess.check_output(
            [verus, "--version", "--output-json"], env=env, text=True,
        ))["verus"]
        if (version["version"], version["commit"]) != (
            lock["verus"]["release"], lock["verus"]["commit"],
        ):
            sys.exit(f"wrong Verus version: need {lock['verus']['tag']}")
        # Report failures in the active kernel before the longer standalone
        # authority checks. Each suite also runs its own integration tests.
        for suite in LINKED:
            print(f"== linked: {suite}", flush=True)
            status = subprocess.run(
                [sys.executable, "-B", f"verification/{suite}/verify.py"],
                cwd=ROOT, env=env, check=False,
            ).returncode
            if status:
                return status
        if args.linked:
            return 0
        print("== standalone proofs and tool checks", flush=True)
        status = subprocess.run(
            [verus, "--no-cheating", "--crate-type=lib", "verification/checked_byte_end.rs"],
            cwd=ROOT, env=env, check=False,
        ).returncode
        if status:
            return status
        status = subprocess.run(
            [sys.executable, "scripts/rust_tools_test.py"],
            cwd=ROOT, env=env, check=False,
        ).returncode
        if status:
            return status
        for script in ("scripts/authority-verify.sh", "crates/memory-plan/check.sh"):
            status = subprocess.run(
                ["bash", script], cwd=ROOT, env=env, check=False,
            ).returncode
            if status:
                return status
        return 0
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        sys.exit(f"cannot use pinned Verus (see docs/verification.md): {error}")


if __name__ == "__main__":
    sys.exit(main())
