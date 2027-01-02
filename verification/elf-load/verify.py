#!/usr/bin/env python3
"""Verify the checked geometry used by Keruba's ELF loader."""

from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verify, verus_timeout

SOURCE = Path("kernel/linux/src/elf_load.rs")
PROOF = Path("verification/elf-load/proof.rs")
MUTATIONS = tuple((SOURCE, *edit) for edit in (
    ("place the default main image in the GIC block", "0x0800_0000", "0x0800_1000"),
    ("place the loader on VirtIO", "INTERP_BASE: usize = 0x0c00_0000",
     "INTERP_BASE: usize = 0x0a00_0000"),
    ("omit the load bias", "base.checked_add(va).ok_or(Error::Overflow)", "Ok(va)"),
    ("accept an executable writable load header", "matches!(h.flags, 4..=6)",
     "matches!(h.flags, 4..=7)"),
    ("make executable loads writable", "write: h.flags == 6,", "write: h.flags != 4,"),
    ("accept a non-power-of-two ELF alignment",
     "h.align & (h.align - 1) != 0 || h.offset % h.align != va % h.align",
     "h.offset % h.align != va % h.align"),
    ("ignore page offset congruence when p_align is small",
     "if h.offset % PAGE != va % PAGE {", "if h.align > 1 && h.offset % PAGE != va % PAGE {"),
    ("allow file data outside the image", "if file_end > len {", "if file_end > len && h.offset != 0 {"),
    ("round down a load ending one byte into a page", "end.checked_add(PAGE - 1)",
     "end.checked_add(PAGE - 2)"),
    ("accept a load extending past its window", "page_lo < window.low || page_hi > window.high",
     "page_lo < window.low && page_hi > window.high"),
    ("allow partial page overlap", "next.page_lo < other.page_hi && other.page_lo < next.page_hi",
     "next.page_lo == other.page_lo && other.page_lo < next.page_hi"),
    ("allow a seventeenth segment", "previous.len() >= MAX_SEGMENTS", "previous.len() > MAX_SEGMENTS"),
))


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in (SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-elf-load-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        for profile, minimum in (("AArch64", 19), ("x86-64", 19)):
            native_env = dict(env, CARGO_TARGET_DIR=str(scratch / profile))
            native_env.pop("KERUBA_X86_TEST", None)
            if profile == "x86-64":
                native_env["KERUBA_X86_TEST"] = "1"
            print(f"native ELF tests for {profile}", flush=True)
            result = subprocess.check_output([
                "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                "--lib", "--target", host, "elf::tests",
            ], cwd=ROOT, env=native_env, text=True, timeout=120)
            print(result, end="")
            count = re.search(r"test result: ok\. (\d+) passed;", result)
            if count is None or int(count[1]) < minimum:
                raise ValueError(f"missing native ELF tests for {profile}")

    xavier = ((SOURCE, "place the Xavier main image in the VirtIO table", "0x0a00_0000", "0x0a00_1000"),)
    verify(SOURCE, PROOF, xavier + MUTATIONS[1:], "elf::tests::", 16, cfg="keruba_xavier",
           profile=("--features", "xavier", "--lib"))


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"ELF load verification failed: {error}")
