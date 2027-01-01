#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify and host-test the Linux boot geometry."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/geometry.rs")
PROOF = Path("verification/geometry/proof.rs")
HOST = Path("verification/geometry/host.rs")
MUTATIONS = tuple((SOURCE, *edit) for edit in (
    ("report an image error for bad RAM", "return Err(Error::Ram);", "return Err(Error::Image);"),
    ("drop the low bank reservation", "input.low_shared &&", "false &&"),
    ("reserve the bank on every build", "input.low_shared &&", "true &&"),
    ("invert the bank selection", "input.low_shared &&", "!input.low_shared &&"),
    ("exclude an image ending at the bank", "input.image_end > LOW_SHARED_START",
     "input.image_end >= LOW_SHARED_START"),
    ("shift the bank up by a page", "0x43e0_0000", "0x43e0_1000"),
    ("admit a partial image page", "input.image_end % PAGE != 0", "false"),
    ("allow an empty image", "input.image_end <= IMAGE_START", "input.image_end < IMAGE_START"),
    ("change the private bank size", "0x4800_0000", "0x47ff_f000"),
    ("relax tree alignment", "addr % 8 != 0", "addr % 4 != 0"),
    ("allow an empty archive", "archive.end <= archive.start", "archive.end < archive.start"),
    ("reject adjacent inputs", "dtb_pages.start < archive_pages.end",
     "dtb_pages.start <= archive_pages.end"),
    ("lose the final occupied page", "{ index } else { index + 1 }", "{ index } else { index }"),
))


def main():
    verus, _, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, timeout=verus_timeout(env), check=True)
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-geometry-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        host = str(scratch / "host")
        disk = ['feature="disk"']
        large = [*disk, 'feature="large-root"', 'keruba_shared']
        for profile in ([], disk, large, [*large, 'feature="server-root"']):
            flags = [part for cfg in profile for part in ("--cfg", cfg)]
            print(f"geometry host test profile {profile}", flush=True)
            subprocess.run(["rustc", "--edition=2024", "--test", "-D", "warnings", *flags,
                            str(HOST), "-o", host], cwd=ROOT, env=env, timeout=60, check=True)
            subprocess.run([host], cwd=ROOT, env=env, timeout=60, check=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        sys.exit(f"geometry verification failed: {error}")
