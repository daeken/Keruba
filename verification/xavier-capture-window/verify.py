#!/usr/bin/env python3
"""Verify the shared HD60 slot and copy interval checks."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/xavier/hd60/window.rs")
PROOF = Path("verification/xavier-capture-window/proof.rs")
MUTATIONS = (
    (SOURCE, "accept the first out-of-range slot", "index >= SLOTS", "index > SLOTS"),
    (SOURCE, "overlap adjacent slots", "SLOT_WORDS: usize = SLOT_BYTES / 8",
     "SLOT_WORDS: usize = SLOT_BYTES / 16"),
    (SOURCE, "truncate the frame word count", "Some((index * SLOT_WORDS, bytes / 8))",
     "Some((index * SLOT_WORDS, bytes / 16))"),
    (SOURCE, "accept a backward poll sample", "if current < previous || end < current",
     "if end < previous || end < current"),
    (SOURCE, "accept a backward copy-end sample", "if current < previous || end < current",
     "if current < previous || end < previous"),
    (SOURCE, "accept a copy at the exact time limit", "elapsed >= COPY_WINDOW_NS",
     "elapsed > COPY_WINDOW_NS"),
)
NATIVE = (
    "hd60::window::tests::slot_offsets_and_lengths_keep_video_before_audio",
    "hd60::window::tests::elapsed_rejects_strict_bound_and_backward_ticks",
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    target = ROOT / "target/verification/xavier-capture-window"
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-capture-window-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "storage-tests"
        subprocess.run([
            "rustc", "--edition=2024", "--test", "--target", host, "-D", "warnings",
            "kernel/xavier/storage_tests.rs", "-o", str(binary),
        ], cwd=ROOT, env=env, check=True, timeout=60)
        tests = subprocess.check_output(
            [str(binary)], cwd=ROOT, env=env, text=True, timeout=60,
        )
        print(tests, end="")
        for name in NATIVE:
            if not re.search(r"^test " + re.escape(name) + r" \.\.\. ok$", tests, re.M):
                raise ValueError(f"missing native coverage for {name}")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Xavier capture window verification failed: {error}")
