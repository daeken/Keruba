#!/usr/bin/env python3
"""Verify and host-test frame retirement and AArch64 user leaf words."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[2]
SUITE = "verification/retirement"
LEAF = Path("kernel/linux/src/user_leaf.rs")
SERVER_LEAF = Path("kernel/linux/src/server_leaf.rs")
RECORD = Path("kernel/linux/src/retirement.rs")
sys.path.insert(0, str(ROOT / "verification"))
from linked_checks import check_mutations as require_rejections, verus_timeout

RECORD_MUTATIONS = (
    (RECORD, "writeable text", "Perm::Write => !text,", "Perm::Write => true,"),
    (RECORD, "execution of data", "Perm::Execute => text,", "Perm::Execute => true,"),
    (RECORD, "changed frame class",
     "&& same_space(left.space, right.space)\n                    && left.va == right.va\n                    && left.text == right.text",
     "&& same_space(left.space, right.space) && left.va == right.va"),
    (RECORD, "unchecked permission revision", "&& permitted(prior.text, new.perm) =>", "=>"),
)

PROFILE_MUTATIONS = (
    (LEAF, "offset a supplemental physical address by one page",
     "Some(pa + EXTRA_DELTA)", "Some(pa + EXTRA_DELTA + PAGE_BYTES)"),
    (LEAF, "reject the final supplemental frame",
     "if index >= EXTRA_FRAMES {\n                    return None;\n                }\n                let word",
     "if index >= EXTRA_FRAMES - 1 {\n                    return None;\n                }\n                let word"),
    (LEAF, "change the permission of a supplemental descriptor",
     "let word = encode(index, perm)?;", "let word = encode(index, Perm::Read)?;"),
    (LEAF, "clear a supplemental descriptor address bit",
     "let pa = word & ADDRESS_MASK;", "let pa = word & (ADDRESS_MASK ^ PAGE_BYTES);"),
    (LEAF, "remove one page from the supplemental translation offset",
     "word.checked_sub(EXTRA_DELTA)", "word.checked_sub(EXTRA_DELTA - PAGE_BYTES)"),
    (LEAF, "return a primary index for a supplemental descriptor",
     "let frame = FRAME_COUNT + index;", "let frame = index;"),
)

SERVER_MUTATIONS = (
    (SERVER_LEAF, "reject the final Server frame", "if frame >= END {", "if frame >= END - 1 {"),
    (SERVER_LEAF, "alias the two Server banks",
     "DELTA + (offset / BANK) as u64 * STRIDE", "DELTA"),
    (SERVER_LEAF, "offset a Server physical address by one page",
     "Some(bank_address(slot)? + shift)", "Some(bank_address(slot)? + shift + PAGE_BYTES)"),
    (SERVER_LEAF, "change the permission of a Server descriptor",
     "Some(bank_encode(slot, perm)? + shift)", "Some(bank_encode(slot, Perm::Read)? + shift)"),
    (SERVER_LEAF, "clear a Server descriptor address bit",
     "let pa = word & MASK;", "let pa = word & (MASK ^ PAGE_BYTES);"),
    (SERVER_LEAF, "return the next frame for a Server descriptor",
     "let frame = FIRST + ((pa - START) / PAGE_BYTES) as usize;",
     "let frame = FIRST + 1 + ((pa - START) / PAGE_BYTES) as usize;"),
)

MUTATIONS = (
    ("extra frame", "frame >= FRAME_COUNT", "frame > FRAME_COUNT"),
    ("write enabled on read", "USER + RO + UXN", "USER + UXN"),
    ("wrong frame stride", "frame as u64 * PAGE_BYTES", "frame as u64 * 2048"),
    ("empty leaf as hidden frame", "return Ok(None);", "return Ok(Some((0, Perm::None)));"),
    ("wrong permission on readback", "tag == BASE + WRITE", "tag == BASE + READ"),
    ("unknown word ignored",
     "return Err(());\n                };\n                Ok(Some((frame as usize, perm)))",
     "return Ok(None);\n                };\n                Ok(Some((frame as usize, perm)))"),
)


def check_mutations(command, env):
    """The same independent contract must detect each change to the implementation."""
    with TemporaryDirectory(prefix="keruba-leaf-check-") as temp:
        scratch = Path(temp)
        for file in ("kernel/linux/src/retirement.rs", f"{SUITE}/proof.rs", f"{SUITE}/leaf.rs"):
            (scratch / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / file, scratch / file)
        source = (ROOT / LEAF).read_text()
        for title, old, new in MUTATIONS:
            if source.count(old) != 1:
                raise ValueError(f"expected one mutation site for {title}")
            (scratch / LEAF).write_text(source.replace(old, new))
            result = subprocess.run(command, cwd=scratch, env=env, text=True, timeout=verus_timeout(env),
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if (result.returncode != 1 or "user_leaf.rs" not in result.stdout
                    or "error: postcondition not satisfied" not in result.stdout
                    or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", result.stdout)):
                raise ValueError(f"unexpected result for {title}\n{result.stdout[-1400:]}")
            print(f"rejected leaf mutation: {title}")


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

    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", f"{SUITE}/proof.rs"]
    run(*command)
    two_banks = [*command[:-1], "--cfg", "retirement_two_banks", command[-1]]
    check_mutations(two_banks, env)
    with TemporaryDirectory(prefix="keruba-record-check-") as directory:
        sources = (RECORD, LEAF, Path(SUITE) / "proof.rs", Path(SUITE) / "leaf.rs")
        inputs = {path: (ROOT / path).read_text() for path in sources}
        require_rejections(two_banks, env, Path(directory), inputs, RECORD_MUTATIONS + PROFILE_MUTATIONS)
    with TemporaryDirectory(prefix="keruba-server-leaf-check-") as directory:
        inputs = {**inputs, SERVER_LEAF: (ROOT / SERVER_LEAF).read_text(),
                  Path(SUITE) / "server.rs": (ROOT / SUITE / "server.rs").read_text()}
        require_rejections(command, env, Path(directory), inputs, SERVER_MUTATIONS)
    with TemporaryDirectory(prefix="keruba-retirement-") as directory:
        host_test = str(Path(directory) / "host")
        run("rustc", "--edition=2024", "--test", "-D", "warnings", f"{SUITE}/host.rs", "-o", host_test)
        run(host_test)
    with TemporaryDirectory(prefix="keruba-profile-leaf-") as directory:
        profile_env = dict(env, CARGO_TARGET_DIR=directory)
        profile_env.pop("KERUBA_X86_TEST", None)
        for features, module, test in (
            ("image,disk,large-root", "user_leaf", "profile_frames_round_trip_in_both_banks_only"),
            ("image,server-root", "server_leaf", "every_private_frame_round_trips_and_excludes_the_workspace"),
        ):
            tests = subprocess.check_output([
                "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                "--target", rust["host"], "--features", features, "--bin", "keruba-linux",
                f"{module}::tests::{test}",
            ], cwd=ROOT, env=profile_env, text=True, timeout=120)
            print(tests, end="")
            if f"{test} ... ok" not in tests:
                raise ValueError(f"missing native coverage for {features}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        sys.exit(f"retirement verification failed: {error}")
