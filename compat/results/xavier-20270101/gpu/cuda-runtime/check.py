"""Replay the original Xavier CUDA Runtime test, including its first failures."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
SOURCE = "8ea52cfe610aeecbf1253ff5eb186871fae8715ba0b2f082d19e4e07d4922921"
APP = b"2f9fb984b3f111fc089ac66078b884a6bcdf3f8d289a1ee060a06779bad0f76e  rt/tiled"
LIB = b"7179ac0a54081ae2ae5a926c9436e82d019dc3fd6ef8f6c07dd271d73fb5ca0b  rt/lib/libcudart.so.10.2"
BOOTS = {
    139: ("89e9ebf3", "4ccb817c17f280ed39a70777bd325d449c4b2d5f",
          "a00d6f1d1d567d639c7d86f4109430143b1aa89f9f0dc4aa3908795dc2943a46"),
}
MODES = [
    ("rt", "pinned", "pinned-async", "c255640a36b58ebd2ab758c45f5c3e269db4931d5b0b381b47ff06c3b326df39"),
    ("page", "pageable", "pageable-sync", "6968a8c77408d83754d16fc296506c8803efdf5676ff5d46b2d9ff7c9abb0440"),
]


def check(ok, message):
    if not ok:
        raise ValueError(message)


def receipts():
    files = {}
    for key, mode, copies, failure in MODES:
        device = f"device=0 name=Xavier sm=7.2 runtime=10020 driver=10020 copies={copies}\n"
        control = (HERE / f"linux-{mode}.txt").read_bytes()
        check(control == (device +
              "outputs=1591 weighted_sum=154287 first=127 last=-85 inputs_padding_guards=pass\n"
              "PASS tiled product=37x43 inner=29 tile=16x16 streams=2 device_reset=pass\n").encode(), mode)
        attempt = (HERE / f"keruba-139-{mode}.txt").read_bytes()
        check(attempt.startswith(b"FAIL cudaEventRecord(r.multiplied, r.compute) returned cudaErrorUnknown ")
              and attempt.endswith(device.encode()) and sha256(attempt).hexdigest() == failure,
              f"original failure {mode}")
        files[key] = (control, attempt)
    return files


def verify_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    src = git("show", "14ee3497:compat/xavier/cuda/runtime/tiled.cu")
    check(sha256(src).hexdigest() == SOURCE, "CUDA source revision")
    for commit, tree, _ in BOOTS.values():
        check(git("rev-parse", commit + "^{tree}").decode().strip() == tree, commit)


def verify_capture(path, files):
    with zipfile.ZipFile(path) as archive:
        tree = archive.read("source-tree").decode().strip()
        boot = next((n for n, record in BOOTS.items() if record[1] == tree), None)
        check(boot in BOOTS, "unrecognized kernel tree")
        with path.open("rb") as f:
            digest = sha256()
            for block in iter(lambda: f.read(1 << 20), b""):
                digest.update(block)
        check(digest.hexdigest() == BOOTS[boot][2], "archive hash")
        check(b"FIEMAP matched all 16386 pages on emmc including both guards" in
              archive.read("postboot-ubuntu.txt"), "eMMC")
        lines = iter(archive.read("first-serial.rx").splitlines())
        for entry in (b"Linux 6.12.121-keruba", b"CUDA_HARDWARE PASS vector_add=257 guard_words=2",
                      APP, LIB):
            check(entry in lines, entry)
        for key, (control, attempt) in files.items():
            check(archive.read(f"linux-{key}139.txt") == control, f"Linux {key}")
            check(archive.read(f"{key}-{boot}.log") == attempt, f"Keruba {key}")
            check(b"Keruba GR GR exception/GPC/class/status=[100, 0, 0, 0]" in lines, "SKED")
            check(f"rt-{key}-exit=1".encode() in lines, key)
        check(b"NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2" in lines,
              "Vulkan after CUDA")
        return boot


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--git", type=Path, metavar="REPO")
    p.add_argument("--raw", type=Path, nargs="+", metavar="ZIP")
    args = p.parse_args()
    try:
        files = receipts()
        if args.git:
            verify_sources(args.git)
        if args.raw:
            boots = [verify_capture(path, files) for path in args.raw]
            check(sorted(boots) == sorted(BOOTS), "supply one ZIP per boot")
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as err:
        p.exit(1, f"FAIL {err}\n")
    print("Verified both Jetson Linux controls and both preserved boot 139 failures.")


if __name__ == "__main__":
    main()
