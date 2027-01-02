#!/usr/bin/env python3
"""Check the CE2 cursor shared by the kernel and the Verus build."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

CURSOR = Path("kernel/xavier/gv11b/cursor.rs")
PROOF = Path("verification/gv11b-cursor/proof.rs")
MUTATIONS = (
    (CURSOR, "start with a stale release", "index: 0, fence: 0", "index: 0, fence: 1"),
    (CURSOR, "skip the last ring slot", "% ENTRIES,", "% (ENTRIES - 1),"),
    (CURSOR, "reuse the first release for every slot", "seed ^ (slot << 1)", "seed"),
    (CURSOR, "release the next slot early", "Self::token(seed, self.index)",
     "Self::token(seed, self.index + 1)"),
    (CURSOR, "retire without GP_GET", "Some(get == next.index && fence == next.fence)",
     "Some(fence == next.fence)"),
    (CURSOR, "retire without GP_PUT", "|| put != next.index", "|| false"),
    (CURSOR, "retire without the release", "Some(get == next.index && fence == next.fence)",
     "Some(get == next.index)"),
)
NATIVE = (
    "gv11b::submit::tests::completion_requires_fresh_get_put_and_release_across_wrap",
    "gv11b::arena::tests::blit_uses_byte_pitch_read_only_scatter_and_one_guarded_fence",
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    inputs = {path: (ROOT / path).read_text() for path in (CURSOR, PROOF)}
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    with TemporaryDirectory(prefix="keruba-ce2-cursor-") as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        binary = scratch / "storage-tests"
        subprocess.run(["rustc", "--edition=2024", "--test", "--target", host, "-D", "warnings",
                        "kernel/xavier/storage_tests.rs", "-o", str(binary)],
                       cwd=ROOT, env=env, check=True, timeout=60)
        output = subprocess.check_output([str(binary), *NATIVE], cwd=ROOT, env=env,
                                         text=True, timeout=60)
        print(output, end="")
        for test in NATIVE:
            if not re.search(r"^test " + re.escape(test) + r" ... ok$", output, re.M):
                raise ValueError(f"missing native coverage for {test}")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"GV11B cursor verification failed: {error}")
