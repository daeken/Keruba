#!/usr/bin/env python3
"""Check the shared arithmetic and exercise its real ioctl caller on the host."""
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

LINUX = Path("kernel/linux/src")
CALLER = LINUX / "nvgpu/nvmap.rs"
SOURCE = LINUX / "nvgpu/nvmap/registration.rs"
USER_MEMORY = LINUX / "nouveau/syncobj.rs"
PROOF = Path("verification/nvmap-registration/proof.rs")
MUTATIONS = (
    (SOURCE, "allowing a null base", "address == 0 || ", ""),
    (SOURCE, "accepting an unaligned base", " || !address.is_multiple_of(page)", ""),
    (SOURCE, "ignoring the short member", "short as u64 } else { wide", "wide } else { wide"),
    (SOURCE, "admitting implicit zero-length requests", "size == 0 || ", ""),
    (SOURCE, "rounding in half pages", "size.checked_next_multiple_of(page)",
     "size.checked_next_multiple_of(page / 2)"),
    (SOURCE, "checking only the unrounded end", "address.checked_add(bytes)",
     "address.checked_add(size)"),
)
CALLER_MUTATIONS = (
    ("reading flags as the short size", "word(data, 8), wide(data, 16), supported",
     "word(data, 12), wide(data, 16), supported", "from_va_prefers_the_short_size"),
    ("admitting the unsupported read-only flag", "!(TAG_MASK | CACHE_MASK | CACHE_SYNC)",
     "!(TAG_MASK | CACHE_MASK | CACHE_SYNC | READ_ONLY)", "from_va_rejects_alignment_overflow"),
    ("checking a different VA", "registration::rounded(address,", "registration::rounded(4096,",
     "from_va_checks_the_exclusive_end"),
)
HOST = "mod nouveau { pub mod syncobj; }\nmod nvgpu { pub mod nvmap; }\n"


def main():
    verus, host, env = pinned()
    proof = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(PROOF)]
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    with TemporaryDirectory(prefix="keruba-nvmap-registration-") as folder:
        work = Path(folder)
        for path, contents in inputs.items():
            (work / path.parent).mkdir(parents=True, exist_ok=True)
            (work / path).write_text(contents)
        subprocess.run(proof, cwd=work, env=env, check=True, timeout=verus_timeout(env))
        check_mutations(proof, env, work, inputs, MUTATIONS)
        (work / SOURCE).write_text(inputs[SOURCE])
        (work / USER_MEMORY.parent).mkdir(parents=True)
        shutil.copyfile(ROOT / USER_MEMORY, work / USER_MEMORY)
        (work / LINUX / "native.rs").write_text(HOST)
        caller = (ROOT / CALLER).read_text()
        binary = work / "nvmap-tests"
        build = ["rustc", "--edition=2024", "--test", "--target", host,
                 "-Adead_code", "-o", str(binary), str(LINUX / "native.rs")]

        (work / CALLER).write_text(caller)
        subprocess.run(build, cwd=work, env=env, check=True, timeout=60)
        tests = subprocess.check_output([binary, "nvgpu::nvmap::tests::"], text=True, env=env,
                                        cwd=work, timeout=30)
        print(tests, end="")
        for name, original, change, prefix in CALLER_MUTATIONS:
            matching = [line.split()[1] for line in tests.splitlines()
                        if line.startswith(f"test nvgpu::nvmap::tests::{prefix}") and line.endswith(" ok")]
            if len(matching) != 1 or caller.count(original) != 1:
                raise ValueError(f"missing unique caller or passing test for {name}")
            (work / CALLER).write_text(caller.replace(original, change))
            subprocess.run(build, cwd=work, env=env, check=True, timeout=60)
            run = subprocess.run([binary, "--exact", matching[0]], text=True, env=env, cwd=work,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
            if run.returncode != 101 or f"test {matching[0]} ... FAILED" not in run.stdout:
                raise ValueError(f"caller mutation survived or failed unexpectedly: {name}\n{run.stdout}")
            print(f"native test rejected {name}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"NvMap registration verification failed: {error}")
