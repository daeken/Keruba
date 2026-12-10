#!/usr/bin/env python3
"""Run Keruba's current proof targets with the pinned Verus release.

The proof targets are the byte-end arithmetic, the claim checks below and the
host tests of the compiler choice every smoke shares. Those tests decide which
`rustc` the smokes use and refuse one they cannot attribute, so they run here
rather than only when someone remembers them (`scripts/rust_tools_test.py`).
"""

import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent


def main():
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
