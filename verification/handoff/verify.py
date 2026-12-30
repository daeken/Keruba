#!/usr/bin/env python3
"""Verify the linked reservation logic and challenge its executable checks."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path("kernel/linux/src/handoff.rs")
PROOF = Path("verification/handoff/proof.rs")
MUTATIONS = (
    ("miss a held slot", "if t.slot == slot {", "if t.slot == slot && i != 2 {"),
    ("share a processor", "ticket.cpu == t.cpu || ", ""),
    ("share a task", " || ticket.task == t.task", ""),
    ("share an address space", "ticket.slot == t.slot || ", ""),
    ("share a principal", " || ticket.principal == t.principal", ""),
    ("assign the dispatcher", " || ticket.cpu == 0", ""),
    ("allow offline CPUs", "ticket.cpu >= count", "ticket.cpu >= CPUS"),
    ("allow generation zero", "ticket.generation == 0 || ", ""),
    ("wrap the sequence", "self.epoch.checked_add(1)?", "self.epoch.wrapping_add(1)"),
    ("ignore receipt CPU", "t.cpu != receipt.cpu || ", ""),
    ("ignore receipt task", " || t.task != receipt.task", ""),
    ("ignore receipt principal", "t.principal != receipt.principal || ", ""),
    ("ignore receipt slot", " || t.slot != receipt.slot", ""),
    ("ignore receipt generation", "t.generation != receipt.generation || ", ""),
    ("replay an old receipt", " || t.epoch != receipt.epoch", ""),
    ("leave the reservation active", "self.active[source] = None;", ""),
)


def check_mutations(command, env, scratch):
    (scratch / SOURCE.parent).mkdir(parents=True)
    (scratch / PROOF.parent).mkdir(parents=True)
    (scratch / PROOF).write_bytes((ROOT / PROOF).read_bytes())
    source = (ROOT / SOURCE).read_text()
    for name, original, change in MUTATIONS:
        if source.count(original) != 1:
            raise ValueError(f"mutation must match exactly once: {name}")
        (scratch / SOURCE).write_text(source.replace(original, change))
        result = subprocess.run(command, cwd=scratch, env=env, text=True, timeout=45,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if (result.returncode != 1 or "handoff.rs" not in result.stdout
                or not re.search(r"error: (postcondition|invariant) not satisfied", result.stdout)
                or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", result.stdout)):
            raise ValueError(f"missing executable contract failure for {name}\n{result.stdout[-1600:]}")
        print(f"proof rejected {name}", flush=True)


def main():
    lock = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    env = dict(os.environ, RUSTUP_TOOLCHAIN=lock["rust"])
    env.pop("VERUS_Z3_PATH", None)
    verus = env.get("VERUS", "verus")
    if os.path.dirname(verus):
        verus = str(Path(verus).resolve())

    def output(*args):
        return subprocess.check_output(args, cwd=ROOT, env=env, text=True, timeout=20)

    actual = json.loads(output(verus, "--version", "--output-json"))["verus"]
    if (actual["version"], actual["commit"]) != (lock["verus"]["release"], lock["verus"]["commit"]):
        raise ValueError(f"need {lock['verus']['tag']} from the verifier lock")
    rust = dict(line.split(": ", 1) for line in output("rustc", "-vV").splitlines()[1:])
    if rust["release"] != lock["rust"]:
        raise ValueError(f"need Rust {lock['rust']} for the host tests")

    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=45)
    with tempfile.TemporaryDirectory(prefix="keruba-handoff-") as directory:
        check_mutations(command, env, Path(directory))
        env["CARGO_TARGET_DIR"] = directory
        subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                        "--features", "image", "--bin", "keruba-linux", "--target", rust["host"],
                        "memory::"], cwd=ROOT, env=env, check=True)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"handoff verification failed: {error}")
