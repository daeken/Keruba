#!/usr/bin/env python3
"""Verify and host-test the linked immutable Arm text leaf encoder."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/text_leaf.rs")
PERMISSION = Path("kernel/linux/src/retirement.rs")
PROOF = Path("verification/text-leaf/proof.rs")
HOST = Path("verification/text-leaf/host.rs")
MUTATIONS = (
    (SOURCE, "admit the first excluded frame", "index >= FRAMES", "index > FRAMES"),
    (SOURCE, "shift the physical bank by a page", "START: u64 = 0x5f00_0000",
     "START: u64 = 0x5f00_1000"),
    (SOURCE, "halve the page stride", "index as u64 * PAGE_BYTES", "index as u64 * 2048"),
    (SOURCE, "admit a writable snapshot", "Perm::Write => return None", "Perm::Write => USER + UXN"),
    (SOURCE, "allow execution of read mappings", "READ: u64 = USER + RO + UXN", "READ: u64 = USER + RO"),
    (SOURCE, "deny execution of executable mappings", "Perm::Execute => EXEC", "Perm::Execute => READ"),
    (SOURCE, "turn a hidden snapshot into a visible page", "Perm::None => 0", "Perm::None => READ"),
)


def main():
    verus, _, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in (PERMISSION, SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-text-leaf-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "host-test"
        subprocess.run(["rustc", "--edition=2024", "--test", "-D", "warnings", str(HOST), "-o", str(binary)],
                       cwd=ROOT, env=env, check=True, timeout=60)
        subprocess.run([str(binary)], cwd=ROOT, env=env, check=True, timeout=60)


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Arm text leaf verification failed: {error}")
