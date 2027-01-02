#!/usr/bin/env python3
"""Verify the guarded Xavier NVMe window and exercise the linked root driver."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/xavier/root_window.rs")
PROOF = Path("verification/xavier-root-window/proof.rs")
MUTATIONS = (
    (SOURCE, "replace a full page with half a page",
     "SECTORS: u64 = 8", "SECTORS: u64 = 4"),
    (SOURCE, "accept unaligned guard placement", " || head % SECTORS != 0", ""),
    (SOURCE, "allow a partition to extend beyond the namespace",
     "last >= total", "last > total"),
    (SOURCE, "omit the tail guard from the admitted extent",
     "(blocks as u64 + 2) * SECTORS", "(blocks as u64 + 1) * SECTORS"),
    (SOURCE, "reject a window that ends exactly at the partition boundary",
     "if end > last + 1", "if end >= last + 1"),
    (SOURCE, "map block zero onto the head guard", "data: head + SECTORS", "data: head"),
    (SOURCE, "allow the tail guard as a data block",
     "if block >= self.blocks", "if block > self.blocks"),
    (SOURCE, "use a one-sector stride",
     "Ok(self.data + block as u64 * SECTORS)", "Ok(self.data + block as u64)"),
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    target = ROOT / "target/verification/xavier-root-window"
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-window-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        env["CARGO_TARGET_DIR"] = str(scratch / "cargo")
        env.pop("KERUBA_X86_TEST", None)
        tests = subprocess.check_output([
            "cargo", "test", "--offline", "--locked",
            "--manifest-path", "kernel/xavier-net/Cargo.toml", "--features", "xavier-root",
            "--bin", "keruba-linux", "--release", "--target", host, "xavier_root::tests::",
        ], cwd=ROOT, env=env, text=True, timeout=180)
        print(tests, end="")
        count = re.search(r"test result: ok\. (\d+) passed;", tests)
        if not count or int(count[1]) < 7:
            raise ValueError("missing native Xavier root tests")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Xavier root window verification failed: {error}")
