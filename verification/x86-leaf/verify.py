#!/usr/bin/env python3
"""Verify and host-test the user leaf codec linked into the x86-64 image."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/x86/user_leaf.rs")
PERMISSION = Path("kernel/linux/src/retirement.rs")
PROOF = Path("verification/x86-leaf/proof.rs")
HOST = Path("verification/x86-leaf/host.rs")
MUTATIONS = (
    (SOURCE, "admit one extra frame", "frame >= FRAME_COUNT", "frame > FRAME_COUNT"),
    (SOURCE, "halve the frame stride", "frame as u64 * PAGE_BYTES", "frame as u64 * 2048"),
    (SOURCE, "remove the write flag", "USER + RW + NX", "USER + NX"),
    (SOURCE, "allow execution of read mappings", "const READ: u64 = USER + NX;", "const READ: u64 = USER;"),
    (SOURCE, "remove the access and dirty bits", "const USER: u64 = 0x65;", "const USER: u64 = 0x05;"),
    (SOURCE, "identify vacancy as a hidden frame", "return Ok(None);", "return Ok(Some((0, Perm::None)));"),
    (SOURCE, "decode the executable tag as writable", "else if tag == BASE + EXEC {\n                    Perm::Execute",
     "else if tag == BASE + EXEC {\n                    Perm::Write"),
    (SOURCE, "treat unknown words as vacant", "return Err(());", "return Ok(None);"),
)


def main():
    verus, _, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in (PERMISSION, SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-x86-leaf-") as directory:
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
        sys.exit(f"x86 user leaf verification failed: {error}")
