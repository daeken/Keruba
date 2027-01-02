#!/usr/bin/env python3
"""Verify first-fit placement steps and run the live search tests."""

from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/vm/placement/step.rs")
PROOF = Path("verification/mmap-placement/proof.rs")
TEST_PREFIX = "vm::placement::tests::"
TESTS = (
    "all_small_layouts_match_uncached_first_fit_without_skipping_small_holes",
    "skips_to_the_aligned_limit_without_hiding_a_shorter_hole",
    "dense_prefix_is_scanned_once_and_lower_holes_reopen",
    "low_and_normal_searches_do_not_displace_each_other",
)
MUTATIONS = (
    (SOURCE, "admit a request longer than the arena end",
     "end.checked_sub(bytes)", "Some(end.saturating_sub(bytes))"),
    (SOURCE, "reject an exact fit at the arena end",
     "if candidate <= last {", "if candidate < last {"),
    (SOURCE, "omit the current request from the probe span",
     "Some(candidate + bytes)", "Some(candidate)"),
    (SOURCE, "retry the same occupied page",
     "let next = hit + PAGE;", "let next = hit;"),
    (SOURCE, "advance the cached prefix across a potential smaller hole",
     "if hit == *prefix {", "if hit >= *prefix {"),
    (SOURCE, "move the prefix beyond an invalidated page",
     "prefix.min(start)", "prefix.max(start)"),
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    target = ROOT / "target/verification/mmap-placement"
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-mmap-placement-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        env["CARGO_TARGET_DIR"] = str(scratch / "cargo")
        env.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
        env.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
        env.setdefault("CARGO_INCREMENTAL", "0")
        if host.startswith("x86_64-"):
            env["KERUBA_X86_TEST"] = "1"
        else:
            env.pop("KERUBA_X86_TEST", None)
        tests = subprocess.check_output([
            "cargo", "test", "--offline", "--locked",
            "--manifest-path", "kernel/linux-net/Cargo.toml", "--features", "bootstrap",
            "--bin", "keruba-linux", "--target", host, TEST_PREFIX,
        ], cwd=ROOT, env=env, text=True, timeout=180)
        print(tests, end="")
        for name in TESTS:
            if not re.search(r"^test " + re.escape(TEST_PREFIX + name) + r" \.\.\. ok$", tests, re.M):
                raise ValueError(f"missing native test {name}")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"mmap placement verification failed: {error}")
