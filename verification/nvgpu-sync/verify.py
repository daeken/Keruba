#!/usr/bin/env python3
"""Prove the linked host1x arithmetic, reject mutations, and test the Rust."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/nvgpu/syncpoint_math.rs")
PROOF = Path("verification/nvgpu-sync/proof.rs")
MUTATIONS = (
    (SOURCE, "exchanging the host-managed interval endpoints",
     "max.wrapping_sub(threshold) >= distance", "max.wrapping_sub(threshold) <= distance"),
    (SOURCE, "moving the host-managed equality endpoint",
     "max.wrapping_sub(threshold) >= distance", "max.wrapping_sub(threshold) > distance"),
    (SOURCE, "including the antipodal client threshold",
     "distance < 0x8000_0000", "distance <= 0x8000_0000"),
    (SOURCE, "removing clock wrap from expiry",
     "let distance = current.wrapping_sub(threshold);",
     "let distance = current.saturating_sub(threshold);"),
    (SOURCE, "accepting a two-step submit increment",
     "before.wrapping_add(1)", "before.wrapping_add(2)"),
    (SOURCE, "removing wrap from submit advancement",
     "before.wrapping_add(1)", "before.saturating_add(1)"),
    (SOURCE, "retaining the old maximum after a valid sample",
     "                    Some(live)\n", "                    Some(before)\n"),
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in (SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-host1x-mutations-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "nvgpu-sync-tests"
        subprocess.run([
            "rustc", "--edition", "2024", "--test", "--target", host, "-o", str(binary), str(SOURCE),
        ], cwd=ROOT, env=env, check=True, timeout=60)
        subprocess.run([binary], cwd=ROOT, env=env, check=True, timeout=60)


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Host1x arithmetic verification failed: {error}")
