#!/usr/bin/env python3
"""Verify local socket send admission and test the linked queue."""

from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/unix/send.rs")
PROOF = Path("verification/unix-send/proof.rs")
TEST_PREFIX = "unix::tests::"
TESTS = (
    "blocking_stream_waits_before_publishing_a_prefix_but_nonblocking_makes_progress",
    "blocked_stream_retry_leaves_bytes_and_records_unmodified",
    "packet_sends_preserve_boundaries_when_bytes_or_records_run_out",
    "send_span_wraps_without_overflow_at_machine_word_limits",
)
MUTATIONS = (
    (SOURCE, "reject a packet exactly as large as the receive capacity",
     "packet && length > capacity", "packet && length >= capacity"),
    (SOURCE, "allow a partial blocking send that could fit whole",
     "let whole = packet || (!nonblock && length <= capacity);", "let whole = packet;"),
    (SOURCE, "wait for a blocking stream that cannot fit whole",
     "let whole = packet || (!nonblock && length <= capacity);", "let whole = packet || !nonblock;"),
    (SOURCE, "wait for a nonblocking stream that could send a prefix",
     "let whole = packet || (!nonblock && length <= capacity);", "let whole = packet || length <= capacity;"),
    (SOURCE, "accept a send without a record slot", "if !can_record || ", "if "),
    (SOURCE, "succeed without progress on a nonempty send", " || (size == 0 && length != 0)", ""),
    (SOURCE, "move the wrapped tail forward one byte", "queued - to_wrap", "queued - to_wrap + 1"),
    (SOURCE, "copy the entire send before wrapping",
     "let first = size.min(buffer - tail);", "let first = size;"),
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    target = ROOT / "target/verification/unix-send"
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-unix-send-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        env["CARGO_TARGET_DIR"] = str(scratch / "cargo")
        env.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
        env.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
        env.setdefault("CARGO_INCREMENTAL", "0")
        env.pop("KERUBA_X86_TEST", None)
        tests = subprocess.check_output([
            "cargo", "test", "--offline", "--locked",
            "--manifest-path", "kernel/xavier-net/Cargo.toml", "--features", "xavier-root",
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
        sys.exit(f"local socket send verification failed: {error}")
