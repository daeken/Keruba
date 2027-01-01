#!/usr/bin/env python3
"""Verify space authority and whole-range copy admission, then run the host tests."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[2]
PROOF = Path("verification/space/proof.rs")
ACCESS = Path("kernel/linux/src/access.rs")
RANGE = Path("kernel/linux/src/range.rs")
BOOTSTRAP = ("--cfg", "keruba_x86", "--cfg", 'feature="bootstrap"')
MUTATIONS = (
    ("empty request refused", "Plan::Empty => return true", "Plan::Empty => return false"),
    ("invalid range accepted", "Plan::Invalid => return false", "Plan::Invalid => return true"),
    ("inactive root accepted", " || !pages.active(key.slot)", ""),
    ("unmapped page accepted", "None => false", "None => true"),
    ("wrong page selected", "effect.va == page", "true"),
    ("write tested as read", "selected(slots, records, key, effect, write)",
     "selected(slots, records, key, effect, false)"),
    ("wrong alias address accepted", "alias.va == page", "true"),
    ("wrong alias slot accepted", "&& alias.space.slot == key.slot", ""),
    ("stale alias generation accepted", "&& alias.space.generation == key.generation", ""),
    ("immutable text written", "AliasKind::Text => !write &&", "AliasKind::Text =>"),
    ("executable shared data read", "(!write && matches!(alias.perm, Perm::Read))",
     "(!write && matches!(alias.perm, Perm::Read | Perm::Execute))"),
    ("alias write tested as read", "selected_alias(alias, key, page, write)",
     "selected_alias(alias, key, page, false)"),
    ("first page only", "walk = next;", "return true;"),
    ("valid request refused", "next_page(walk) else {\n                    return true;",
     "next_page(walk) else {\n                    return false;"),
)


RANGE_MUTATIONS = (
    ("supervisor gap admitted", "if addr < HIGH_START && LOW_END < end {",
     "if false && addr < HIGH_START && LOW_END < end {"),
    ("last low byte refused", "if addr < HIGH_START && LOW_END < end {",
     "if addr < HIGH_START && LOW_END <= end {"),
    ("first high byte refused", "if addr < HIGH_START && LOW_END < end {",
     "if addr <= HIGH_START && LOW_END < end {"),
)


def check_mutations(command, env, source_path, mutations):
    """Change only the executable step. A compile error is not a proof rejection."""
    with TemporaryDirectory(prefix="keruba-copy-contract-") as temp:
        root = Path(temp)
        for name in (PROOF, "verification/space/copy.rs", "verification/range/contract.rs",
                     "kernel/linux/src/authority.rs", RANGE, ACCESS,
                     "kernel/linux/src/retirement.rs"):
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, root / name)
        source = (ROOT / source_path).read_text()
        for title, before, after in mutations:
            if source.count(before) != 1:
                raise ValueError(f"expected one mutation site for {title}")
            (root / source_path).write_text(source.replace(before, after))
            result = subprocess.run(command, cwd=root, env=env, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if (result.returncode != 1 or source_path.name not in result.stdout
                    or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", result.stdout)
                    or not re.search(r"error: (postcondition|invariant|assertion)", result.stdout)):
                raise ValueError(f"unexpected verification result for {title}\n{result.stdout[-1400:]}")
            print(f"rejected copy mutation: {title}")


def main():
    pin = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = pin["rust"]
    env.pop("VERUS_Z3_PATH", None)
    verus = env.get("VERUS", "verus")
    if os.path.dirname(verus):
        verus = str((ROOT / verus).resolve())

    def output(*args):
        return subprocess.check_output(args, cwd=ROOT, env=env, text=True)

    def run(*args):
        subprocess.run(args, cwd=ROOT, env=env, check=True)

    actual = json.loads(output(verus, "--version", "--output-json"))["verus"]
    if (actual["version"], actual["commit"]) != (pin["verus"]["release"], pin["verus"]["commit"]):
        raise ValueError(f"need {pin['verus']['tag']} from the verifier lock")

    rust = dict(line.split(": ", 1) for line in output("rustc", "-vV").splitlines()[1:])
    if rust["release"] != pin["rust"]:
        raise ValueError(f"need Rust {pin['rust']} for the host tests")

    command = (verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent")
    normal = (*command, str(PROOF))
    bootstrap = (*command, *BOOTSTRAP, str(PROOF))
    run(*normal)
    run(*bootstrap)
    check_mutations(normal, env, ACCESS, MUTATIONS)
    check_mutations(bootstrap, env, RANGE, RANGE_MUTATIONS)
    with TemporaryDirectory(prefix="keruba-space-host-") as directory:
        env["CARGO_TARGET_DIR"] = directory
        run(
            "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
            "--features", "image", "--bin", "keruba-linux", "--target", rust["host"],
            "memory::tests",
        )
        run(
            "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
            "--features", "image,server-root", "--bin", "keruba-linux", "--target", rust["host"],
            "memory::shared::tests::mixed_copy",
        )


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
        sys.exit(f"space verification failed: {error}")
