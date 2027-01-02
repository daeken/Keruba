"""Replay the original Xavier CUDA Runtime test, including its first failures."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
SOURCE = "8ea52cfe610aeecbf1253ff5eb186871fae8715ba0b2f082d19e4e07d4922921"
APP = b"2f9fb984b3f111fc089ac66078b884a6bcdf3f8d289a1ee060a06779bad0f76e  rt/tiled"
LIB = b"7179ac0a54081ae2ae5a926c9436e82d019dc3fd6ef8f6c07dd271d73fb5ca0b  rt/lib/libcudart.so.10.2"
DIAGNOSTIC = "8831a0b2d91d173fb1c3f9f893e7aa80582a733c17fa86635816824466b0f830"
PROBE = b"bbea6c21153930ed6701757cecbdf7380de7cb9b1f12ff2cbe5f513605fe3b92  dispatch140"
OUT = b"outputs=1591 weighted_sum=154287 first=127 last=-85 inputs_padding_guards=pass"
BOOTS = {
    139: ("89e9ebf3", "4ccb817c17f280ed39a70777bd325d449c4b2d5f",
          "a00d6f1d1d567d639c7d86f4109430143b1aa89f9f0dc4aa3908795dc2943a46"),
    140: ("4a173f59", "a6ff5f8ca85a7e42f56e5d7c76401edfbf3d5def",
          "62979f8e3194ff282783f8547b358ae5f2b80cf6c15d98335ef0252784dd776a"),
    141: ("cc4a8f30", "479764113e6e5d14b871e4f5b4f8a685e63452b6",
          "a6bb80b5416e39c79a06308a19d961be28c8b2da2d83239bb28406a1e97b3783"),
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
        check((HERE / f"keruba-141-{mode}.txt").read_bytes() == control, f"first pass {mode}")
        files[key] = (control, attempt)
    for name, expected in (
        ("board-141.txt", "0885fdc7f32fe2dcc8f048adf2c73a36c4ad9d4430465cfbf6c06cf79d334043"),
        ("board-140.txt", "975c64d49de7761a754676f53e0707a56c3cd3b7f891f6cf932944103a750cee"),
        ("keruba-140-default.txt", "857f5d37d3272fad70577cb8ae0f96ce1cd8f80ae684825cde50af8598141e91"),
        ("vulkan-140.txt", "108b6c141ee70f62db21f47b5e694d84b50c94851ed9e48b2ba66e3f3871fca8"),
        ("dispatch140.patch", "6aed89c5ce71fb84e944f5a1cfeb8bc49ce0936b44fa3be414a646b04c112052"),
    ):
        check(sha256((HERE / name).read_bytes()).hexdigest() == expected, name)
    for name in ("keruba-140-default.txt", "vulkan-140.txt"):
        check(OUT in (HERE / name).read_bytes().splitlines(), name)
    return files


def verify_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    src = git("show", "14ee3497:compat/xavier/cuda/runtime/tiled.cu")
    check(sha256(src).hexdigest() == SOURCE, "CUDA source revision")
    with tempfile.TemporaryDirectory() as tmp:
        copy = Path(tmp) / "dispatch140.cu"
        copy.write_bytes(src)
        subprocess.run(["git", "apply", "-"], input=(HERE / "dispatch140.patch").read_bytes(),
                       cwd=tmp, check=True)
        check(sha256(copy.read_bytes()).hexdigest() == DIAGNOSTIC, "diagnostic source")
    for commit, tree, _ in BOOTS.values():
        check(git("rev-parse", commit + "^{tree}").decode().strip() == tree, commit)


def diagnostics(archive, boot, lines):
    check(sha256(archive.read("dispatch140.cu")).hexdigest() == DIAGNOSTIC, "diagnostic")
    check(PROBE in lines, "diagnostic executable")
    for i in (1, 3, 2, 0, 4, 5):
        control = archive.read(f"control140/base140-{i}.log")
        check(OUT in control.splitlines() and b"diagnostic device_reset=pass" in control, i)
        observed = archive.read(f"d{i}-{boot}.log")
        passed = boot > 140 or bool(i & 1)
        check(f"diagnostic-{i}={int(not passed)}".encode() in lines, f"diagnostic {i}")
        if passed:
            check(observed == control, f"diagnostic match {i}")
        else:
            check(b"FAIL cudaEventRecord(" in observed, f"channel two {i}")
    check(archive.read(f"nvkmtiled-{boot}.log") == (HERE / "vulkan-140.txt").read_bytes(), "NVK")
    check(archive.read(f"nvkmplain-{boot}.log") == archive.read(f"compute-{boot}.log"), "vector")
    if boot == 140:
        check(archive.read("d1-140.log") == (HERE / "keruba-140-default.txt").read_bytes(), "first")
        check(b"FAIL cudaGetLastError()" in archive.read("blocking-140.log"), "blocking launch")
    else:
        check(archive.read("blocking-141.log") == archive.read("linux-rt139.txt"), "launch blocking")
        check(sha256(archive.read("mode-141.log")).hexdigest() ==
              "c6c32f5129fbad910fa6db929f79e38a934e070443943d1ff84e2b279afcc116", "preemption")
    actual = iter(archive.read("first-serial.rx").splitlines())
    for row in (HERE / f"board-{boot}.txt").read_bytes().splitlines():
        check(row in actual, row)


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
            if boot == 141:
                for name in (key, key + "2"):
                    check(archive.read(f"{name}-{boot}.log") == control, f"two-stream {name}")
                check(f"rt-{key}-exit=0".encode() in lines, key)
            else:
                check(archive.read(f"{key}-{boot}.log") == attempt, f"Keruba {key}")
                check(b"Keruba GR GR exception/GPC/class/status=[100, 0, 0, 0]" in lines, "SKED")
                check(f"rt-{key}-exit=1".encode() in lines, key)
        check(b"NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2" in lines,
              "Vulkan after CUDA")
        if boot >= 140:
            diagnostics(archive, boot, lines)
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
    print("Verified Linux controls, preserved failures, CUDA default stream, two streams and Vulkan.")


if __name__ == "__main__":
    main()
