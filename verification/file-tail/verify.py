#!/usr/bin/env python3
"""Verify and host-test the reservation word and fault rules linked into the kernel."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/file_tail.rs")
PERMISSION = Path("kernel/linux/src/retirement.rs")
PROOF = Path("verification/file-tail/proof.rs")
HOST = Path("verification/file-tail/host.rs")
MUTATIONS = (
    (SOURCE, "select the next word in the region",
     "(page / 64, (page % 64) as u32)", "((page / 64 + 1) % WORDS, (page % 64) as u32)"),
    (SOURCE, "decode absent space as an inaccessible reservation",
     "if word.present & mask == 0 {\n                    return None;",
     "if word.present & mask == 0 {\n                    return Some(Perm::None);"),
    (SOURCE, "overwrite the whole presence word on set",
     "present: before.present | mask,", "present: mask,"),
    (SOURCE, "lose other pages' low permission bits on set",
     "low: (before.low & !mask) | low,", "low,"),
    (SOURCE, "decode execute permission as write",
     "(true, true) => Perm::Execute,", "(true, true) => Perm::Write,"),
    (SOURCE, "leave the selected high permission bit set on clear",
     "high: before.high & !mask,", "high: before.high,"),
    (SOURCE, "return the inverted previous presence on clear",
     "(after, before.present & mask != 0)", "(after, before.present & mask == 0)"),
    (SOURCE, "classify execution of writable pages as beyond EOF",
     "Perm::Write => !execute,", "Perm::Write => true,"),
    (SOURCE, "classify writes to executable pages as beyond EOF",
     "Perm::Execute => !write,", "Perm::Execute => true,"),
)


def main():
    verus, _, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (PERMISSION, SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-file-tail-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "host-test"
        subprocess.run(["rustc", "--edition=2024", "--test", "-D", "warnings", str(HOST), "-o", str(binary)],
                       cwd=ROOT, env=env, check=True, timeout=60)
        subprocess.run([str(binary)], cwd=ROOT, env=env, check=True, timeout=60)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"file tail verification failed: {error}")
