#!/usr/bin/env python3
"""Verify the VirtIO block range operations shared with the disk driver."""
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path("kernel/linux/src/virtio_block_range.rs")
PROOF = Path("verification/block-range/proof.rs")
MUTATIONS = (
    (SOURCE, "accept unaligned whole spans", "len % SECTOR_SIZE != 0 || sector > capacity",
     "sector > capacity"),
    (SOURCE, "refuse an empty span at capacity", "|| sector > capacity", "|| sector >= capacity"),
    (SOURCE, "refuse an exact-fit span", "sectors > capacity - sector", "sectors >= capacity - sector"),
    (SOURCE, "check only half the sectors", "(len / SECTOR_SIZE) as u64", "(len / (2 * SECTOR_SIZE)) as u64"),
    (SOURCE, "allow an empty DMA transfer", "len != 0 && ", ""),
    (SOURCE, "allow a DMA transfer larger than the bounce buffer",
     " && len <= transfer_limit(server_root)", ""),
    (SOURCE, "use the Server bound in the disk profile",
     "if server_root { SERVER_TRANSFER } else { BASE_TRANSFER }", "SERVER_TRANSFER"),
    (SOURCE, "reduce the Server limit to one page",
     "SERVER_TRANSFER: usize = 64 * 1024", "SERVER_TRANSFER: usize = 4096"),
    (SOURCE, "double the Server limit",
     "SERVER_TRANSFER: usize = 64 * 1024", "SERVER_TRANSFER: usize = 128 * 1024"),
    (SOURCE, "fail to advance the chunk cursor", "next: chunk.end", "next: chunk.next"),
    (SOURCE, "forget the whole-transfer end", "end: range.end", "end: chunk.end"),
    (SOURCE, "decode the high capacity word at the wrong offset", "* 0x1_0000_0000", "* 0x1_0000"),
    (SOURCE, "allow unsupported sector sizes", " || sector_size != SECTOR_SIZE", ""),
    (SOURCE, "admit a zero-capacity device", "sectors == 0 || ", ""),
)


def main():
    verus, host, env = pinned()
    command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    target = Path(env.get("CARGO_TARGET_DIR", ROOT / "target/verification/block-range")).resolve()
    target.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="keruba-block-range-", dir=target) as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        env["CARGO_TARGET_DIR"] = str(scratch / "cargo")
        server_env = dict(env)
        server_env.pop("KERUBA_X86_TEST", None)
        for profile, profile_env in (("image,disk", env), ("image,server-root", server_env)):
            print(f"Checking native driver on {profile}", flush=True)
            tests = subprocess.check_output([
                "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                "--features", profile, "--bin", "keruba-linux", "--target", host,
                "virtio::block::tests::",
            ], cwd=ROOT, env=profile_env, text=True, timeout=120)
            print(tests, end="", flush=True)
            count = re.search(r"test result: ok\. (\d+) passed;", tests)
            if count is None or int(count[1]) < 7:
                raise ValueError(f"missing native driver tests in {profile}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"VirtIO block range verification failed: {error}")
