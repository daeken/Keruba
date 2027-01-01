#!/usr/bin/env python3
"""Verify the VirtIO cursor and check that altered transition bodies fail."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, verus_timeout

CURSOR = Path("kernel/linux/src/virtqueue.rs")
PROOF = Path("verification/virtqueue/proof.rs")
MUTATIONS = (
    ("overfill", ">= capacity as u64", "> capacity as u64"),
    ("reuse an outstanding head", "let head = Self::head(self.posted);",
     "let head = Self::head(self.completed);"),
    ("wrap the monotonic counter",
     """let Some(posted) = self.posted.checked_add(1) else {
                        return Err(Invalid::Counter);
                    };""",
     "let posted = self.posted.wrapping_add(1);"),
    ("lose 16-bit wrap", "published.wrapping_sub(", "published.saturating_sub("),
    ("accept an index ahead of publication", "if delta > self.posted - self.completed {",
     "if delta > self.posted - self.completed + 1 {"),
    ("observe the tail instead of the head", "Ok(Some(Self::head(self.completed)))",
     "Ok(Some(Self::head(self.posted)))"),
    ("ignore completion identity", "if self.completed == self.posted || id != head as u32 {",
     "if self.completed == self.posted {"),
)


def version_details(env, verus):
    pin = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    env["RUSTUP_TOOLCHAIN"] = pin["rust"]
    env.pop("VERUS_Z3_PATH", None)
    version = subprocess.check_output(
        [verus, "--version", "--output-json"], cwd=ROOT, env=env, text=True, timeout=15,
    )
    actual = json.loads(version)["verus"]
    if (actual["version"], actual["commit"]) != (pin["verus"]["release"], pin["verus"]["commit"]):
        raise ValueError(f"need {pin['verus']['tag']} from the verifier lock")
    info = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, env=env, text=True, timeout=15)
    rust = dict(line.split(": ", 1) for line in info.splitlines()[1:])
    if rust["release"] != pin["rust"]:
        raise ValueError(f"need Rust {pin['rust']} for the ring tests")
    return rust["host"]


def check_mutations(command, env, scratch):
    source = (ROOT / CURSOR).read_text()
    (scratch / CURSOR.parent).mkdir(parents=True)
    (scratch / PROOF.parent).mkdir(parents=True)
    (scratch / PROOF).write_bytes((ROOT / PROOF).read_bytes())
    for name, original, altered in MUTATIONS:
        if source.count(original) != 1:
            raise ValueError(f"mutation target must match exactly once: {name}")
        (scratch / CURSOR).write_text(source.replace(original, altered, 1))
        result = subprocess.run(
            command, cwd=scratch, env=env, capture_output=True, text=True,
            timeout=verus_timeout(env, default=30),
        )
        output = result.stdout + result.stderr
        if (
            result.returncode == 0
            or "postcondition not satisfied" not in output
            or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", output)
        ):
            raise ValueError(f"mutation did not fail an executable postcondition: {name}\n{output}")
        print(f"proof rejected {name}", flush=True)


def main():
    env = os.environ.copy()
    verus = env.get("VERUS", "verus")
    host = version_details(env, verus)
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env, default=30))
    with TemporaryDirectory(prefix="keruba-virtqueue-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch)
        # These tests require only the ring code. Keep the root verifier
        # usable without fetching the optional network stack.
        binary = scratch / "virtio-tests"
        subprocess.run(
            ["rustc", "--edition=2024", "--test", "-A", "dead-code", "--target", host,
             "kernel/linux/src/virtio.rs", "-o", str(binary)],
            cwd=ROOT, env=env, check=True, timeout=30,
        )
        subprocess.run([str(binary)], cwd=ROOT, env=env, check=True, timeout=30)


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        sys.exit(f"virtqueue verification failed: {error}")
