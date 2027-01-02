#!/usr/bin/env python3
"""Package unmodified Debian arm64 Wayland demos for Keruba's Zink and Weston runtimes."""

import argparse
from hashlib import sha256
import json
import lzma
from pathlib import Path
import re
import shutil
import subprocess

REPO = "https://deb.debian.org/debian"
VERSIONS = {
    "glmark2-es2-wayland": ("2023.01+dfsg-2", "arm64"),
    "glmark2-data": ("2023.01+dfsg-2", "all"),
    "vulkan-tools": ("1.4.304.0+dfsg1-1", "arm64"),
}
INDEX = "main/binary-arm64/Packages.xz"
HERE = Path(__file__).resolve().parent
EXTRA_LIBS = ("libEGL.so.1", "libEGL_mesa.so.0", "libGLESv2.so.2", "libvulkan.so.1",
              "libvulkan_nouveau.so", "libwayland-client.so.0", "libwayland-cursor.so.0",
              "libwayland-egl.so.1")


def output(*args):
    return subprocess.check_output(args, text=True, stderr=None)


def sha(path):
    with path.open("rb") as stream:
        return sha256(stream.read()).hexdigest()


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def verify(path, size, checksum):
    require(path.stat().st_size == int(size) and sha(path) == checksum,
            f"size or SHA-256 mismatch for {path}")


def package_index(args):
    home = args.work / "gnupg"
    home.mkdir(mode=0o700)
    release = args.work / "Release"
    signed = args.index_dir / "InRelease"
    key_home = args.keyring.resolve()
    status = output("gpgv", "--homedir", home, "--keyring", key_home, "--status-fd", "1",
                    "--output", release, signed)
    keys = [line.split()[2] for line in status.splitlines()
            if line.startswith("[GNUPG:] VALIDSIG ")]
    text = release.read_text()
    require("Codename: trixie\n" in text and "Origin: Debian\n" in text and keys,
            "expected a verified Debian trixie Release")
    checksums = text.split("\nSHA256:\n", 1)[1]
    checksum, size = next((hash_value, length) for hash_value, length, name in
                          (line.split() for line in checksums.splitlines() if line[:1] == " ")
                          if name == INDEX)
    index = args.index_dir / "Packages.xz"
    verify(index, size, checksum)
    selected = {}
    with lzma.open(index, "rt") as records:
        fields = {}
        for line in records:
            if line == "\n":
                package = fields.get("Package")
                if VERSIONS.get(package) == (fields.get("Version"), fields.get("Architecture")):
                    selected[package] = fields
                fields = {}
            elif not line.startswith((" ", "\t")):
                key, _, value = line.partition(": ")
                fields[key] = value.rstrip("\n")
    require(selected.keys() == VERSIONS.keys(), "pinned stock packages absent from signed index")
    origin = {"url": REPO, "suite": "trixie", "signature_fingerprints": keys,
              "inrelease_sha256": sha(signed), "packages_index_sha256": checksum}
    return origin, selected


def unpack(work, packages, cache):
    downloads = work / "deb"
    downloads.mkdir()
    (work / "packages").mkdir()
    provenance = {}
    for name, fields in packages.items():
        filename = fields["Filename"]
        require(filename.startswith("pool/main/") and ".." not in Path(filename).parts,
                f"unexpected Debian package path {filename}")
        deb = downloads / Path(filename).name
        cached = cache / deb.name if cache else None
        if cached and cached.is_file():
            shutil.copyfile(cached, deb)
        else:
            subprocess.run(("curl", "-fLsS", "--retry", "2", f"{REPO}/{filename}",
                            "--output", deb), check=True)
        verify(deb, fields["Size"], fields["SHA256"])
        subprocess.run(("dpkg-deb", "-x", deb, work / "packages" / name), check=True)
        provenance[name] = {key.lower(): fields[key] for key in
                            ("Version", "Architecture", "Filename", "Size", "SHA256")}
    return provenance


def audit(programs, zink, weston):
    locations = (("zink", zink / "lib"), ("weston", weston / "lib"))
    binaries = {f"bin/{path.name}": path for path in programs}
    dri = zink / "dri" / "zink_dri.so"
    pending = list(binaries.items()) + [("zink/dri/zink_dri.so", dri)]

    def library(name):
        for prefix, directory in locations:
            candidate = directory / name
            if candidate.is_file():
                return f"{prefix}/lib/{name}", candidate
        raise ValueError(f"library missing in Zink and Weston stages: {name}")

    pending.extend(map(library, EXTRA_LIBS))
    found = {}
    while pending:
        name, path = pending.pop()
        if name in found:
            continue
        header = output("readelf", "-h", path)
        require(re.search(r"Machine:\s+AArch64", header), f"expected AArch64 ELF: {path}")
        dynamic = output("readelf", "-d", path)
        needed = re.findall(r"\(NEEDED\).*\[([^\]]+)\]", dynamic)
        pending.extend(map(library, needed))
        found[name] = {"sha256": sha(path), "needed": needed}
    return found


def build(args):
    require(args.work.is_dir() and not any(args.work.iterdir()),
            "--work must be an existing empty directory")
    origin, packages = package_index(args)
    provenance = unpack(args.work, packages, args.cache)
    root = args.work / "packages"
    stage = args.work / "stage"
    add = stage / "opt" / "wayland-demos"
    bin_dir = add / "bin"
    bin_dir.mkdir(parents=True)
    for package, program in (("glmark2-es2-wayland", "glmark2-es2-wayland"),
                             ("vulkan-tools", "vkcube")):
        shutil.copy2(root / package / "usr" / "bin" / program, bin_dir / program)
    shutil.copytree(root / "glmark2-data" / "usr" / "share" / "glmark2", add / "data")
    for package in packages:
        doc = add / "doc" / package
        doc.mkdir(parents=True)
        shutil.copyfile(root / package / "usr" / "share" / "doc" / package / "copyright",
                        doc / "copyright")
    shutil.copy2(HERE / "run.sh", add / "run")
    (add / "run").chmod(0o755)
    elf = audit(sorted(bin_dir.iterdir()), args.zink, args.weston)
    (add / "provenance.json").write_text(
        json.dumps({"archive": origin, "packages": provenance, "elf": elf}, indent=2,
                   sort_keys=True) + "\n"
    )
    (add / "FILES.sha256").write_text(
        "".join(f"{sha(path)}  {path.relative_to(add)}\n"
                for path in sorted(add.rglob("*")) if path.is_file())
    )
    archive = args.work / "wayland-demos-arm64.tgz"
    with archive.open("wb") as dest:
        with subprocess.Popen(("tar", "--sort=name", "--mtime=@0", "--owner=0", "--group=0",
                               "--numeric-owner", "-C", stage, "-cf", "-", "opt/wayland-demos"),
                              stdout=subprocess.PIPE) as tar:
            subprocess.run(("gzip", "-n", "-9"), stdin=tar.stdout, stdout=dest, check=True)
            require(tar.wait() == 0, "tar failed")
    print(f"{sha(archive)}  {archive}")
    print(f"{archive.stat().st_size} bytes")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--index-dir", type=Path, required=True, help="signed trixie arm64 metadata")
    parser.add_argument("--keyring", type=Path, required=True, help="Debian archive keyring")
    parser.add_argument("--work", type=Path, required=True, help="empty working directory")
    parser.add_argument("--zink", type=Path, required=True, help="existing staged /opt/zink")
    parser.add_argument("--weston", type=Path, required=True, help="existing staged /opt/weston")
    parser.add_argument("--cache", type=Path, help="optional read-only directory of .deb files")
    args = parser.parse_args()
    try:
        build(args)
    except (OSError, ValueError, StopIteration, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
