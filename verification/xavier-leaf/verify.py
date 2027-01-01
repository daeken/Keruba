#!/usr/bin/env python3
"""Verify the linked Xavier user descriptor codec and run its native tests."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/xavier/user_leaf.rs")
BIAS = Path("kernel/linux/src/xavier/bias.rs")
PROOF = Path("verification/xavier-leaf/proof.rs")
INPUTS = (
    SOURCE,
    BIAS,
    PROOF,
    Path("kernel/linux/src/retirement.rs"),
    Path("kernel/linux/src/user_leaf.rs"),
    Path("verification/retirement/leaf.rs"),
)
MUTATIONS = (
    (SOURCE, "subtract one page less than the layout bias",
     "word.checked_sub(BIAS as u64)", "word.checked_sub(BIAS as u64 - PAGE_BYTES)"),
    (SOURCE, "clear the low frame index bit on readback",
     "virt::decode(raw)", "virt::decode(raw & !PAGE_BYTES)"),
    (SOURCE, "return an unrelocated frame address",
     "virt::address(frame)?.checked_add(BIAS as u64)", "virt::address(frame)"),
    (SOURCE, "emit an unrelocated descriptor",
     "virt::encode(frame, perm)?.checked_add(BIAS as u64)", "virt::encode(frame, perm)"),
    (SOURCE, "emit a writable descriptor for every permission",
     "virt::encode(frame, perm)?.checked_add(BIAS as u64)",
     "virt::encode(frame, Perm::Write)?.checked_add(BIAS as u64)"),
    (SOURCE, "reject the vacant descriptor", "return Ok(None);", "return Err(());"),
    (SOURCE, "recognize a second vacant word at the bias",
     "if raw == 0 {\n                    return Err(());",
     "if raw == 0 {\n                    return Ok(None);"),
    (SOURCE, "mask attributes before readback",
     "word.checked_sub(BIAS as u64)",
     "(word & 0x0000_ffff_ffff_ffff).checked_sub(BIAS as u64)"),
)
TESTS = (
    "memory::xavier_leaf::tests::relocated_bank_round_trips",
    "memory::xavier_leaf::tests::relocated_words_match_the_physical_address_and_permissions",
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in INPUTS}
    with TemporaryDirectory(prefix="keruba-xavier-leaf-") as directory:
        check_mutations(command, env, Path(directory), inputs, MUTATIONS)
        env["CARGO_TARGET_DIR"] = directory
        env.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
        env.setdefault("CARGO_INCREMENTAL", "0")
        env.pop("KERUBA_X86_TEST", None)
        log = subprocess.check_output([
            "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
            "--features", "xavier", "--bin", "keruba-linux", "--target", host,
            "memory::xavier_leaf::tests",
        ], cwd=ROOT, env=env, text=True, timeout=120)
        print(log, end="", flush=True)
        for test in TESTS:
            if f"test {test} ... ok" not in log:
                raise ValueError(f"missing native Xavier descriptor check for {test}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Xavier user leaf verification failed: {error}")
