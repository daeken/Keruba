"""Replay the Xavier cuBLAS SGEMM evidence for boot 142."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
KERNEL = ("b28a94ce", "fefee9dbbc0b2b4ad95257be295ef3c8607d9d98")
PROBE = ("e8922793", "362b0d804699a3b7e1bc3a2e477d5696c2d1d344")
SOURCE = "56108f6e73a74e5c137e334ccf4692df76c302f633f51bffbb10364c9fbf3aa0"
APP = b"8e2cd2f9c7d540db9abfe662b62d3cf3f1cd17bd427037f69c202c41e2cc8ab9  blas/sgemm"
LIBS = (
    b"39643ae2925d6cc5066a3cbd05640dd8cdf24f0746113b4c0dab6db6a998883b  blas/lib/libcublas.so.10",
    b"9bbf09384e85af1c62ba2cf222acad48359073c23be9f38a63dd59ec2810d40c  blas/lib/libcublasLt.so.10",
)
MODES = (("blas", "single", 1), ("batch", "strided-batched", 3))


def check(ok, label):
    if not ok:
        raise ValueError(label)


def expected(mode, batches):
    m, n, k = 17, 13, 11
    values = []
    for batch in range(batches):
        a = [[(3 * batch + 7 * row + 3 * inner + 2) % 13 - 6 for inner in range(k)] for row in range(m)]
        b = [[(5 * batch + 5 * inner + 11 * col + 1) % 17 - 8 for inner in range(k)] for col in range(n)]
        for col, column in enumerate(b):
            for row, vector in enumerate(a):
                c = (7 * batch + 3 * row + 5 * col + 4) % 11 - 5
                values.append(3 * c - 2 * sum(x * y for x, y in zip(vector, column)))
    weighted = sum(i * value for i, value in enumerate(values, 1))
    return (f"device=0 name=Xavier sm=7.2 runtime=10020 driver=10020 cublas=10203 batches={batches}\n"
            f"outputs={len(values)} weighted_sum={weighted} first={values[0]} last={values[-1]} "
            "inputs_padding_guards=pass\n"
            f"PASS sgemm mode={mode} product={m}x{n} inner={k} batches={batches} device_reset=pass\n").encode("ascii")


def public():
    receipts = {}
    for key, mode, batches in MODES:
        data = (HERE / f"{mode}-142.txt").read_bytes()
        check(data == expected(mode, batches), f"{mode} CPU reference and receipt")
        receipts[key] = data
    return receipts


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for revision, tree in (KERNEL, PROBE):
        check(git("rev-parse", revision + "^{tree}").decode().strip() == tree, revision + " tree")
    source = git("show", PROBE[0] + ":compat/xavier/cuda/blas/sgemm.cpp")
    check(sha256(source).hexdigest() == SOURCE, "probe source fingerprint")


def raw(root, receipts):
    serial = root / "first-serial.rx"
    if not serial.is_file():
        serial = root / "live-first.rx"
    lines = serial.read_bytes().splitlines()
    for file in (APP, *LIBS):
        check(file in lines, f"file fingerprint for {file.split()[-1]!r}")
    for key, data in receipts.items():
        check((root / f"linux-{key}142.txt").read_bytes() == data, f"Linux {key}")
        digest = sha256(data).hexdigest()
        for attempt in (key, key + "2"):
            check((root / f"{attempt}-142.log").read_bytes() == data, f"Keruba {attempt}")
            check(f"blas-{attempt}-exit=0".encode("ascii") in lines, f"{attempt} exit status")
            check(f"{digest}  {attempt}.log".encode("ascii") in lines, f"recorded {attempt} receipt fingerprint")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, metavar="REPO", help="local checkout with the kernel and probe revisions")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE", help="private boot 142 ZIP or capture directory")
    args = parser.parse_args()
    try:
        receipts = public()
        if args.git:
            git_sources(args.git)
        if args.raw and args.raw.is_file():
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive), receipts)
        elif args.raw:
            raw(args.raw, receipts)
    except (OSError, ValueError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 142 Xavier cuBLAS SGEMM, 221 single and 663 strided-batched outputs")


if __name__ == "__main__":
    main()
