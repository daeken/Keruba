"""Run linked contracts and require genuine Verus failures on private edits."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CONTRACT_FAILURE = re.compile(
    r"error: (?:(?:precondition|postcondition|invariant) not satisfied"
    r"|precondition not met: index in bounds for this access(?:\r?\n|$)"
    r"|assertion failed|cannot show invariant holds at end of block)"
)


def verus_timeout(env, *, default=60):
    """Bound elapsed time per verifier process independently of the solver budget."""
    seconds = int(env.get("KERUBA_VERUS_TIMEOUT", default))
    if seconds <= 0:
        raise ValueError("KERUBA_VERUS_TIMEOUT must be a positive number of seconds")
    return seconds


def check_mutations(command, env, scratch, inputs, mutations):
    for path in inputs:
        (scratch / path.parent).mkdir(parents=True, exist_ok=True)
    for path, name, original, _ in mutations:
        if inputs[path].count(original) != 1:
            raise ValueError(f"mutation must match exactly once: {name}")
    for path, name, original, change in mutations:
        for file, body in inputs.items():
            (scratch / file).write_text(body.replace(original, change) if file == path else body)
        result = subprocess.run(command, cwd=scratch, env=env, text=True, timeout=verus_timeout(env),
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if (result.returncode != 1 or path.name not in result.stdout
                or not CONTRACT_FAILURE.search(result.stdout)
                or not re.search(r"verification results:: \d+ verified, [1-9]\d* errors", result.stdout)):
            raise ValueError(f"missing contract failure for {name}\n{result.stdout[-1600:]}")
        print(f"proof rejected {name}", flush=True)


def pinned():
    lock = json.loads((ROOT / "verification/toolchain.lock.json").read_text())
    env = dict(os.environ, RUSTUP_TOOLCHAIN=lock["rust"])
    env.pop("VERUS_Z3_PATH", None)
    verus = env.get("VERUS", "verus")
    if os.path.dirname(verus):
        verus = str(Path(verus).resolve())

    def output(*args):
        return subprocess.check_output(args, cwd=ROOT, env=env, text=True, timeout=20)

    actual = json.loads(output(verus, "--version", "--output-json"))["verus"]
    if (actual["version"], actual["commit"]) != (lock["verus"]["release"], lock["verus"]["commit"]):
        raise ValueError(f"need {lock['verus']['tag']} from the verifier lock")
    rust = dict(line.split(": ", 1) for line in output("rustc", "-vV").splitlines()[1:])
    if rust["release"] != lock["rust"]:
        raise ValueError(f"need Rust {lock['rust']} for the host tests")
    return verus, rust["host"], env


def verify(source, proof, mutations, test_filter, minimum, *,
           profile=("--features", "image", "--bin", "keruba-linux"), cfg=None, extra_sources=(),
           extra_filters=()):
    try:
        verus, host, env = pinned()
        inputs = {path: (ROOT / path).read_text() for path in (source, proof, *extra_sources)}
        command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(proof)]
        if cfg is not None:
            configs = (cfg,) if isinstance(cfg, str) else cfg
            for flag in configs:
                command[1:1] = ["--cfg", flag]
        subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
        with tempfile.TemporaryDirectory(prefix=f"keruba-{source.stem}-") as directory:
            check_mutations(command, env, Path(directory), inputs, mutations)
            env["CARGO_TARGET_DIR"] = directory
            filters = ("--", test_filter, *extra_filters) if extra_filters else (test_filter,)
            tests = subprocess.check_output([
                "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                *profile, "--target", host, *filters,
            ], cwd=ROOT, env=env, text=True, timeout=120)
            print(tests, end="")
            count = re.search(r"test result: ok\. (\d+) passed;", tests)
            if count is None or int(count[1]) < minimum:
                raise ValueError(f"missing native test coverage for {test_filter}")
            for name in extra_filters:
                if not re.search(r"^test " + re.escape(name) + r".* \.\.\. ok$", tests, re.M):
                    raise ValueError(f"missing native test coverage for {name}")
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"{source.stem} verification failed: {error}")


def verify_both_abis(source, proof, mutations, required):
    """Verify one linked implementation, then test every listed prefix on each ABI."""
    try:
        verus, host, env = pinned()
        command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(proof)]
        subprocess.run(command, cwd=ROOT, env=env, timeout=verus_timeout(env), check=True)
        inputs = {path: (ROOT / path).read_text() for path in (source, proof)}
        with tempfile.TemporaryDirectory(prefix=f"keruba-{source.stem}-") as folder:
            scratch = Path(folder)
            check_mutations(command, env, scratch, inputs, mutations)
            for abi in ("aarch64", "x86_64"):
                test = dict(env, CARGO_TARGET_DIR=str(scratch / abi))
                test.pop("KERUBA_X86_TEST", None)
                if abi == "x86_64":
                    test["KERUBA_X86_TEST"] = "1"
                print(f"hosted {source.stem} tests for {abi}", flush=True)
                tests = subprocess.check_output([
                    "cargo", "test", "--locked", "--offline", "-p", "keruba-linux",
                    "--features", "image", "--bin", "keruba-linux", "--target", host,
                    "--", *required,
                ], cwd=ROOT, env=test, text=True, timeout=180)
                print(tests, end="")
                for prefix, minimum in required.items():
                    passed = re.findall(r"^test " + re.escape(prefix) + r"\w+ \.\.\. ok$", tests, re.M)
                    if len(passed) < minimum:
                        raise ValueError(f"{abi} missing test coverage for {prefix}")
    except (KeyError, ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"{source.stem} verification failed: {error}")
