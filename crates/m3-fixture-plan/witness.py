#!/usr/bin/env python3
"""Explicit-path offline witness for the frozen M3 fixture.

One descriptor is opened non-blocking, fstat'ed and rejected unless it is a
regular file, then read unbuffered for at most 401 bytes. Exactly 400 bytes
followed by an observed EOF is required; size metadata alone is never trusted.
The pinned full-file SHA-256 and the pinned copied-prefix SHA-256 are checked on
that same in-memory snapshot, which is then piped byte-exactly to the in-tree
Rust harness. The harness receives no path and no caller-supplied digest,
re-inspects the same bytes, and compares the plan and a two-page model against
independent literal values.

The harness is not selectable from the command line: this script builds nothing
and runs only the harness that `witness.sh` built from this directory with the
pinned local toolchain. Treating an arbitrary executable as the witness would
prove nothing.
"""

import argparse
import hashlib
import os
import stat
import subprocess
import sys
import tempfile

FIXTURE_LEN = 400
HARNESS_NAME = "m3-real-witness"
FULL_SHA256 = "cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34"
PREFIX_LEN = 0xBB
PREFIX_SHA256 = "896bbc717422d68e7a0aa8f0b691b605ed0b478b7f2526d2c0de66802a4606f6"

# The generated stack recipe, pinned independently of the fixture: the 144-byte
# suffix at the plan's stack pointer, and the whole zero page plus that suffix.
# These are values of *our* recipe, not observations of Linux.
PAGE_LEN = 0x1000
SUFFIX_OFFSET = 0xF70
SUFFIX_LEN = 0x90
SUFFIX_SHA256 = "43312bb9a6a449c4ff21c132b0c467f11b516e368127deb4ca23cddcbe035e4e"
STACK_PAGE_SHA256 = "e3277935d1c3b2dd0dedc430f2f78a6f43a722122268c60f4af24359e36bb046"
PAGE_LINE = "witness: stack-page-hex "


class Refusal(Exception):
    """A custody, admission or structural check refused the artifact."""


def load_exact(path):
    """Return exactly 400 bytes read once from `path`, non-blocking.

    A buffered `open` can park before any bound is applied (a FIFO with no
    writer never delivers a byte) and may prefetch past the allowed window, so
    custody is: one `os.open` with `O_NONBLOCK|O_CLOEXEC`, `fstat` on that same
    descriptor and a non-regular rejection before any read, then unbuffered
    `os.read` calls whose total never exceeds `FIXTURE_LEN + 1`.
    """
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC
    try:
        fd = os.open(path, flags)
    except OSError as error:
        raise Refusal(f"cannot open {path}: {error}") from error
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise Refusal(
                f"{path}: not a regular file "
                f"(st_mode {stat.S_IFMT(info.st_mode):#o})"
            )
        chunks = []
        total = 0
        while total <= FIXTURE_LEN:
            chunk = os.read(fd, FIXTURE_LEN + 1 - total)
            if not chunk:
                break
            chunks.append(chunk)
            total += len(chunk)
        data = b"".join(chunks)
        if len(data) != FIXTURE_LEN:
            raise Refusal(
                f"{path}: expected exactly {FIXTURE_LEN} bytes then EOF, "
                f"read {len(data)}"
            )
        if os.read(fd, 1) != b"":
            raise Refusal(f"{path}: trailing data after {FIXTURE_LEN} bytes")
    finally:
        os.close(fd)
    return data


def host_target():
    """Return the host triple reported by the pinned local toolchain."""
    try:
        reported = subprocess.run(
            ["rustc", "-vV"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True
        )
    except (OSError, subprocess.CalledProcessError) as error:
        raise Refusal(f"cannot determine the host target from rustc -vV: {error}") from error
    for line in reported.stdout.decode("utf-8", "replace").splitlines():
        if line.startswith("host: "):
            return line[len("host: "):].strip()
    raise Refusal("rustc -vV did not report a host target")


def built_harness(script_dir):
    """Return the harness this directory's `witness.sh` built, if present."""
    path = os.path.join(script_dir, "target", host_target(), "debug", HARNESS_NAME)
    if not os.path.isfile(path):
        raise Refusal(f"harness {path} is missing; run witness.sh to build it")
    return path


def run_harness(harness, data):
    return subprocess.run(
        [harness], input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )


def pinned_stack_page(stdout):
    """Return the harness-emitted stack page and check the pinned recipes.

    The bytes are built by the harness from the plan's own recipe fields, so
    these digests bind the plan to the reviewed suffix and page values rather
    than to a Python restatement of them.
    """
    lines = [line for line in stdout.decode("utf-8", "replace").splitlines()
             if line.startswith(PAGE_LINE)]
    if len(lines) != 1:
        raise Refusal(f"harness reported {len(lines)} stack pages, want exactly 1")
    try:
        page = bytes.fromhex(lines[0][len(PAGE_LINE):])
    except ValueError as error:
        raise Refusal(f"stack page is not hexadecimal: {error}") from error
    if len(page) != PAGE_LEN:
        raise Refusal(f"stack page is {len(page)} bytes, want {PAGE_LEN}")
    suffix = page[SUFFIX_OFFSET:]
    if len(suffix) != SUFFIX_LEN:
        raise Refusal(f"stack suffix is {len(suffix)} bytes, want {SUFFIX_LEN}")
    suffix_digest = hashlib.sha256(suffix).hexdigest()
    if suffix_digest != SUFFIX_SHA256:
        raise Refusal(
            f"stack suffix sha256 mismatch: got {suffix_digest}, want {SUFFIX_SHA256}"
        )
    page_digest = hashlib.sha256(page).hexdigest()
    if page_digest != STACK_PAGE_SHA256:
        raise Refusal(
            f"stack page sha256 mismatch: got {page_digest}, want {STACK_PAGE_SHA256}"
        )
    return page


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
    pinned_stack_page(result.stdout)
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

        # A real-derived structural success that digest admission must still
        # refuse: `p_memsz = 0x100` stays inside the same page, so the layout is
        # admissible, but the file digest no longer matches.
        grown = bytearray(data)
        grown[0x68:0x70] = (0x100).to_bytes(8, "little")
        if bytes(grown) == data:
            raise Refusal("self-test memsz mutation changed nothing")
        declared = os.path.join(scratch, "memsz")
        with open(declared, "wb") as handle:
            handle.write(grown)
        expect_refusal(
            "actual fixture BSS header (p_memsz) change",
            declared,
            harness,
            "full-file sha256 mismatch",
        )

        # Special files are refused before any read, so an unwritten FIFO cannot
        # park the witness and a directory cannot be consumed as bytes.
        fifo = os.path.join(scratch, "fifo")
        os.mkfifo(fifo)
        expect_refusal("unwritten fifo", fifo, harness, "not a regular file")
        directory = os.path.join(scratch, "directory")
        os.mkdir(directory)
        expect_refusal("directory", directory, harness, "not a regular file")

        # The recipe binding must be live, not decorative: a single flipped byte
        # in an otherwise valid emitted page has to be refused.
        page = pinned_stack_page(real_stdout)
        tampered = bytearray(page)
        tampered[0x100] ^= 0x01
        if tampered == page:
            raise Refusal("self-test page mutation did not change anything")
        forged = (PAGE_LINE + bytes(tampered).hex() + "\n").encode()
        try:
            pinned_stack_page(forged)
        except Refusal:
            print("witness: self-test stack page: forged byte refused")
        else:
            raise Refusal("stack page digest check accepted a forged page")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--path", required=True, help="frozen 400-byte fixture path")
    args = parser.parse_args()

    script_dir = os.path.dirname(os.path.abspath(__file__))
    try:
        harness = built_harness(script_dir)
        data, output = admit(args.path, harness)
        print(
            f"witness: host snapshot identity matched: {args.path}, "
            f"{FIXTURE_LEN} bytes, sha256 {FULL_SHA256}"
        )
        for line in output.decode("utf-8", "replace").splitlines():
            if not line.startswith(PAGE_LINE):
                print(line)
        print(f"witness: stack recipe: suffix sha256 {SUFFIX_SHA256}")
        print(f"witness: stack recipe: page sha256 {STACK_PAGE_SHA256}")
        self_test(data, harness, output)
    except Refusal as error:
        print(f"witness: FAIL: {error}", file=sys.stderr)
        return 1
    print(
        "witness: host witness complete: identity matched, recipe pinned, "
        "refusal self-tests passed"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
