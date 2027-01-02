"""Replay the first Xavier CUDA compute run, optionally against private captures."""
from argparse import ArgumentParser
from hashlib import sha256
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
KERNEL = "93e78dddef62d7bbbbfd9f0cac29f0e24a50a68c"
TREE = "5aa54e66e2320dce7946e85d51fac178b013a8b1"
IMAGE = "c04e5352187029798050e8da5c6f04017f7e3dafd195963d40f98e6a726b5404"
SOURCE = "377d4d58611d8d62cc75f7f1b0f833dd2fcdf0d4d407577ff9f343f310b0bb42"
RECORDS = {
    "linux-vector.txt": "f983f10a38467ea50be84dd093d6ec0ca79535ff4849cfe9bd004ef8fbd48109",
    "keruba-112.txt": "31a0d13d107294febec29c35293ded965388a1deda24c4d35fcf5c73d3ccaca1",
    "keruba-127.txt": "4485da2223c0959eece64ee83fa28f66b6b5cec61e66f50dd306a39ed2995031",
    "keruba-137.txt": "ff140546b5cbb9199e315a9793d9dd506504068e24252654301e5feaf012562f",
}


def check(ok, subject):
    if not ok:
        raise ValueError(subject)


def check_raw(root, expected):
    check((root / "source-tree").read_text().strip() == TREE, "source tree")
    check(sha256((root / "KerubaHD137.Image").read_bytes()).hexdigest() == IMAGE, "boot image")
    capture = (root / "first-serial.rx").read_bytes().replace(b"\r", b"")
    check(b"CUDA-KIT-READY\n" in capture, "on-board library and executable checks")
    for name in ("vector", "vector2", "vector3", "vector4"):
        output = (root / f"{name}-137.log").read_bytes()
        check(output == expected, f"{name} bytes")
        command = b"/opt/cuda/run >" + name.encode() + b".log"
        check(capture.count(command) == 1, f"{name} command")
        _, _, capture = capture.partition(command)
        # Only this process and its workers ran CUDA during this interval.
        section, found, capture = capture.partition(b"keruba-alpine$ ")
        check(found and b"\ncuda-exit=0\n" + output in section, f"{name} clean exit")
        check(section.count(b"submit count=1 flags=0x34\n") == 373, f"{name} work")
        check(section.count(b"submit count=0 flags=0x36\n") == 5, f"{name} counters")
        channels = re.findall(rb"Channel\((\d+)\) ioctl=0xc018486b result=Ok\(0\)", section)
        check(len(channels) == 378 and len(set(channels)) == 5, f"{name} submissions")
        completed = re.findall(rb"render closed slot=\d+ completions=(\d+)", section)
        check(sorted(map(int, completed)) == [4, 7, 367], f"{name} completions")
    check(b"NVK_COMPUTE_HARDWARE PASS vector_add=257" in
          (root / "compute-137.log").read_bytes(), "Mesa control")


def main():
    p = ArgumentParser(description=__doc__)
    p.add_argument("--raw", type=Path, help="extracted private boot 137 archive")
    p.add_argument("--git", type=Path, help="repository containing the original kernel")
    args = p.parse_args()
    try:
        for name, digest in RECORDS.items():
            check(sha256((HERE / name).read_bytes()).hexdigest() == digest, name)
        first = (HERE / "keruba-137.txt").read_bytes()
        linux = (HERE / "linux-vector.txt").read_bytes()
        # Library paths and reported memory reflect different system images.
        for text in (first, linux):
            lines = text.splitlines()
            check(lines[1] == b"driver_api=10.2 raw=10020 devices=1", "driver")
            check(lines[2].startswith(b'device=0 name="Xavier" compute=7.2 integrated=1 '), "device")
            check(lines[3:] == [b"selected=0 target=sm_72",
                               b"CUDA_HARDWARE PASS vector_add=257 guard_words=2"], "execution")
        if args.git:
            def git(*argv):
                return subprocess.check_output(["git", *argv], cwd=args.git)
            check(git("rev-parse", KERNEL + "^{tree}").decode().strip() == TREE, "kernel tree")
            src = git("show", KERNEL + ":compat/xavier/cuda/cuda-check.c")
            check(sha256(src).hexdigest() == SOURCE, "CUDA probe source")
        if args.raw:
            check_raw(args.raw, first)
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        p.exit(1, f"FAIL {e}\n")
    print("PASS Xavier CUDA discovery and vector records")


if __name__ == "__main__":
    main()
