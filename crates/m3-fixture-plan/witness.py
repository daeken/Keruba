#!/usr/bin/env python3
"""Explicit-path offline witness for the frozen M3 fixture.

One open obtains at most 401 bytes. Exactly 400 bytes followed by EOF is
required; size metadata alone is never trusted. The pinned full-file SHA-256 and
the pinned copied-prefix SHA-256 are checked on that same in-memory snapshot,
which is then piped byte-exactly to the Rust harness. The harness receives no
path and no caller-supplied digest, re-inspects the same bytes, and compares the
plan and a two-page model against independent literal values.
"""

import argparse
import hashlib
import os
import subprocess
import sys
import tempfile

FIXTURE_LEN = 400
FULL_SHA256 = "cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34"
PREFIX_LEN = 0xBB
PREFIX_SHA256 = "896bbc717422d68e7a0aa8f0b691b605ed0b478b7f2526d2c0de66802a4606f6"


class Refusal(Exception):
    """A custody, admission or structural check refused the artifact."""


def load_exact(path):
    """Open `path` once and return exactly 400 bytes only if EOF follows."""
    try:
        handle = open(path, "rb")
    except OSError as error:
        raise Refusal(f"cannot open {path}: {error}") from error
    with handle:
        data = handle.read(FIXTURE_LEN + 1)
        if len(data) != FIXTURE_LEN:
            raise Refusal(
                f"{path}: expected exactly {FIXTURE_LEN} bytes then EOF, "
                f"read {len(data)}"
            )
        if handle.read(1) != b"":
            raise Refusal(f"{path}: trailing data after {FIXTURE_LEN} bytes")
    return data


def run_harness(harness, data):
    return subprocess.run(
        [harness], input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )


def admit(path, harness):
    """Return (snapshot, harness stdout) or raise Refusal."""
    data = load_exact(path)
    full = hashlib.sha256(data).hexdigest()
    if full != FULL_SHA256:
        raise Refusal(
            f"full-file sha256 mismatch: got {full}, want {FULL_SHA256}"
        )
    prefix = hashlib.sha256(data[:PREFIX_LEN]).hexdigest()
    if prefix != PREFIX_SHA256:
        raise Refusal(
            f"copied-prefix sha256 mismatch: got {prefix}, want {PREFIX_SHA256}"
        )
    result = run_harness(harness, data)
    if result.returncode != 0:
        detail = result.stderr.decode("utf-8", "replace").strip()
        raise Refusal(f"harness rejected the admitted snapshot: {detail}")
    return data, result.stdout


def expect_refusal(label, path, harness, needle):
    try:
        admit(path, harness)
    except Refusal as error:
        text = str(error)
        if needle not in text:
            raise Refusal(
                f"{label}: refusal did not mention {needle!r}: {text}"
            ) from error
        print(f"witness: self-test {label}: refused as expected")
        return
    raise Refusal(f"{label}: witness accepted a bad artifact")


def self_test(data, harness, real_stdout):
    with tempfile.TemporaryDirectory(prefix="m3-witness-") as scratch:
        expect_refusal(
            "absent source", os.path.join(scratch, "absent"), harness, "cannot open"
        )

        trailing = os.path.join(scratch, "trailing")
        with open(trailing, "wb") as handle:
            handle.write(data + b"\x00")
        expect_refusal(
            "trailing byte", trailing, harness, f"exactly {FIXTURE_LEN} bytes"
        )

        short = os.path.join(scratch, "short")
        with open(short, "wb") as handle:
            handle.write(data[: FIXTURE_LEN - 1])
        expect_refusal(
            "short read", short, harness, f"exactly {FIXTURE_LEN} bytes"
        )

        mutant = bytearray(data)
        mutant[0xBB] ^= 0x01
        mutant = bytes(mutant)
        if sum(left != right for left, right in zip(data, mutant)) != 1:
            raise Refusal("self-test mutation was not a single non-loaded byte")
        wrong = os.path.join(scratch, "wrong")
        with open(wrong, "wb") as handle:
            handle.write(mutant)
        expect_refusal(
            "wrong full-file digest", wrong, harness, "full-file sha256 mismatch"
        )

        # Digest admission denies the mutated suffix, but the structural plan and
        # the page model must be unchanged: the byte is outside the load span.
        changed = run_harness(harness, mutant)
        if changed.returncode != 0:
            detail = changed.stderr.decode("utf-8", "replace").strip()
            raise Refusal(
                "non-loaded suffix mutation changed the structural plan: "
                f"{detail}"
            )
        if changed.stdout != real_stdout:
            raise Refusal("non-loaded suffix mutation changed the harness output")
        print(
            "witness: self-test non-loaded suffix: digest denied, "
            "structural plan unchanged"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--path", required=True, help="frozen 400-byte fixture path")
    parser.add_argument("--harness", required=True, help="built witness harness")
    args = parser.parse_args()

    try:
        data, output = admit(args.path, args.harness)
        print(
            f"witness: admitted {args.path}: {FIXTURE_LEN} bytes, "
            f"sha256 {FULL_SHA256}"
        )
        print(output.decode("utf-8", "replace").rstrip())
        self_test(data, args.harness, output)
    except Refusal as error:
        print(f"witness: FAIL: {error}", file=sys.stderr)
        return 1
    print("witness: self-tests ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
