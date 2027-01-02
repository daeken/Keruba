#!/usr/bin/env python3
"""Verify the executable donation scan for each supported task limit."""
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/futex/pi/donation.rs")
PROOF = Path("verification/pi-donation/proof.rs")
NATIVE = PROOF.with_name("native.rs")
MUTATIONS = (
    (SOURCE, "skip the initial pass", "let mut changed = true;", "let mut changed = false;"),
    (SOURCE, "skip the last donor", "while (i < TASKS)", "while (i + 1 < TASKS)"),
    (SOURCE, "index an unvalidated owner slot", "j < TASKS && ", ""),
    (SOURCE, "ignore the donation", "let donated = values[i];", "let donated = values[j];"),
)


def main():
    verus, _, env = pinned()
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    with tempfile.TemporaryDirectory(prefix="keruba-pi-donation-") as directory:
        scratch = Path(directory)
        for capacity, cfg in ((16, []), (32, ["--cfg", "server_root"]),
                              (64, ["--cfg", "xavier_root"])):
            print(f"Checking {capacity} slots", flush=True)
            proof = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent",
                     *cfg, str(PROOF)]
            subprocess.run(proof, cwd=ROOT, env=env, timeout=verus_timeout(env), check=True)
            mutations = MUTATIONS
            if capacity == 64:
                mutations += (
                    (SOURCE, "omit donors in the upper 32 slots", "while (i < TASKS)",
                     "while (i < TASKS && i < 32)"),
                )
            check_mutations(proof, env, scratch, inputs, mutations)
            binary = scratch / "native"
            subprocess.run(["rustc", "--edition=2024", "--test", *cfg, str(NATIVE),
                            "-o", str(binary)], cwd=ROOT, env=env, timeout=45, check=True)
            subprocess.run([str(binary)], cwd=scratch, env=env, timeout=30, check=True)


if __name__ == "__main__":
    main()
