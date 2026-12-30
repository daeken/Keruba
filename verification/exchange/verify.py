#!/usr/bin/env python3
"""Verify ownership transfer in the SMP exchange and exercise the raw adapter."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path("kernel/linux/src/exchange.rs")
PROOF = Path("verification/exchange/proof.rs")
MUTATIONS = (
    (SOURCE, "claim without holding", "self.acquire_if(expected, HELD)", "self.acquire_if(expected, expected)"),
    (SOURCE, "post over a response", "self.claim(EMPTY)", "self.claim(RESPONSE)"),
    (SOURCE, "begin a response", "self.claim(REQUEST)", "self.claim(RESPONSE)"),
    (SOURCE, "collect an empty slot", "self.claim(RESPONSE)", "self.claim(EMPTY)"),
    (SOURCE, "publish without writing", "permit.put(value);\n                    permit.publish(REQUEST);",
     "permit.publish(REQUEST);"),
    (SOURCE, "skip the worker", "permit.publish(REQUEST)", "permit.publish(RESPONSE)"),
    (SOURCE, "repeat a request", "permit.publish(RESPONSE)", "permit.publish(REQUEST)"),
    (SOURCE, "reissue a consumed response", "permit.publish(EMPTY)", "permit.publish(REQUEST)"),
    (SOURCE, "take twice", "Some(Work { permit, value })", "Some(Work { value: permit.take(), permit })"),
    (PROOF, "start with imaginary data", "Ghost(cell.id()), EMPTY,", "Ghost(cell.id()), REQUEST,"),
    (PROOF, "leave the permission available on claim", "compare_exchange(expected, next)",
     "compare_exchange(expected, expected)"),
    (PROOF, "claim after failed compare", "if result.is_ok() {", "if result.is_err() {"),
    (PROOF, "release permission while held", "=> store(next)", "=> store(HELD)"),
)


def check_mutations(command, env, scratch):
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    for path in inputs:
        (scratch / path.parent).mkdir(parents=True)
    for path, name, original, change in MUTATIONS:
        if inputs[path].count(original) != 1:
            raise ValueError(f"mutation must match exactly once: {name}")
        for file, body in inputs.items():
            (scratch / file).write_text(body.replace(original, change) if file == path else body)
        result = subprocess.run(command, cwd=scratch, env=env, text=True, timeout=45,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if (result.returncode != 1 or path.name not in result.stdout
                or not re.search(r"error: (?:(?:precondition|postcondition|invariant) not satisfied"
                                 r"|assertion failed|cannot show invariant holds at end of block)", result.stdout)
                or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", result.stdout)):
            raise ValueError(f"missing contract failure for {name}\n{result.stdout[-1600:]}")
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
    with tempfile.TemporaryDirectory(prefix="keruba-exchange-") as directory:
        check_mutations(command, env, Path(directory))
        env["CARGO_TARGET_DIR"] = directory
        tests = subprocess.check_output([
            "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
            "--features", "image", "--bin", "keruba-linux", "--target", rust["host"],
            "memory::platform::exchange::tests::",
        ], cwd=ROOT, env=env, text=True, timeout=90)
        print(tests, end="")
        if "test result: ok. 3 passed;" not in tests:
            raise ValueError("missing native exchange coverage")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"exchange verification failed: {error}")
