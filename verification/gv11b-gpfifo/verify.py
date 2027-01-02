#!/usr/bin/env python3
"""Check the GPFIFO encoder shared by the Verus and native Xavier builds."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

ENCODER = Path("kernel/xavier/gv11b/gpfifo.rs")
CALLER = Path("kernel/xavier/gv11b/copy.rs")
PROOF = Path("verification/gv11b-gpfifo/proof.rs")
MUTATIONS = (
    (ENCODER, "accept two-byte alignment", "push_va % 4", "push_va % 2"),
    (ENCODER, "accept an empty push", "word_count == 0 || ", ""),
    (ENCODER, "admit a count in the SYNC bit", "word_count > GPFIFO_MAX_WORDS",
     "word_count > GPFIFO_MAX_WORDS + 1"),
    (ENCODER, "reject a fetch ending at the VA limit", "push_end > 0x1_0000_0000",
     "push_end >= 0x1_0000_0000"),
    (ENCODER, "measure the push in halfwords", "word_count as u64 * 4", "word_count as u64 * 2"),
    (ENCODER, "encode the count in bit nine", "word_count as u32 * 1024", "word_count as u32 * 512"),
)


def main():
    caller = (ROOT / CALLER).read_text()
    if ('#[path = "gpfifo.rs"]\nmod gpfifo;' not in caller
            or "gpfifo::entry_words(push_va, word_count).map(|words| words.map(u32::to_le))"
            not in caller):
        raise ValueError("the native copy entry point must call the shared encoder")

    verus, host, env = pinned()
    inputs = {path: (ROOT / path).read_text() for path in (ENCODER, PROOF)}
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))

    target = ROOT / "target/verification/gv11b-gpfifo"
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-gpfifo-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "copy-tests"
        subprocess.run(
            ["rustc", "--edition=2024", "--test", "--target", host, "-D", "warnings", "-",
             "-o", str(binary)],
            input=f'#![allow(dead_code)]\n#[path = "{CALLER.as_posix()}"]\nmod copy;\n',
            cwd=ROOT, env=env, text=True, check=True, timeout=60,
        )
        output = subprocess.check_output([str(binary)], cwd=ROOT, env=env, text=True, timeout=60)
        print(output, end="")
        if not re.search(r"^test copy::tests::encodes_the_dword_count_and_bounds_gpfifo_fetches \.\.\. ok$",
                         output, re.M):
            raise ValueError("missing native coverage for the GPFIFO entry point")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"GV11B GPFIFO verification failed: {error}")
