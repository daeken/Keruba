#!/usr/bin/env python3
"""Build an /opt/nvk runtime with signed Debian 13 arm64 package metadata.

Usage: python3 bundle.py --triangle ./nvk-triangle --work ./nvk-bundle
Requires Python 3, curl, dpkg, dpkg-deb, readelf, gpgv, GNU tar and gzip.
The work directory must be new. On Debian the installed archive keyring is used.
"""

import argparse
import collections
import datetime
import email.utils
import gzip
import hashlib
import json
import lzma
import os
from pathlib import Path
import re
import shutil
import subprocess

ARCH = "aarch64-linux-gnu"
LIBDIR = "usr/lib/" + ARCH
LOADER = "ld-linux-aarch64.so.1"
DRIVER = "libvulkan_nouveau.so"
REPOS = {
    "trixie": "https://deb.debian.org/debian",
    "trixie-updates": "https://deb.debian.org/debian",
    "trixie-security": "https://deb.debian.org/debian-security",
}
SIGNERS = {
    "trixie": "41587F7DB8C774BCCF131416762F67A0B2C39DE4",
    "trixie-updates": "04B54C3CDCA79751B16BC6B5225629DF75B188BD",
    "trixie-security": "5E04A1E3223A19A20706E20F9904613D4CCE68C6",
}


def output(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, "LC_ALL": "C"})


def sha256(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def get(url, path):
    subprocess.run(["curl", "-fsSL", "--retry", "3", "--proto", "=https",
                    "--proto-redir", "=https", url, "-o", path], check=True)


def checked_get(url, path, size, digest):
    get(url, path)
    if path.stat().st_size != int(size) or sha256(path) != digest:
        raise ValueError(f"SHA-256 or size mismatch for {url}")


def records(stream):
    fields = {}
    for line in stream:
        if line == "\n":
            if fields:
                yield fields
            fields = {}
        elif line[0] != " " and ": " in line:
            name, value = line.rstrip("\n").split(": ", 1)
            fields[name] = value
    if fields:
        yield fields


def metadata(work, keyring):
    packages, owners, releases = {}, {}, {}
    for suite, repo in REPOS.items():
        dest = work / suite
        dest.mkdir()
        base = f"{repo}/dists/{suite}"
        signed, release = dest / "InRelease", dest / "Release"
        get(base + "/InRelease", signed)
        status = output("gpgv", "--homedir", str(work / "gnupg"), "--keyring",
                        str(keyring), "--status-fd", "1", "--output", str(release), str(signed))
        signers = [line.split()[-1] for line in status.splitlines() if line.startswith("[GNUPG:] VALIDSIG ")]
        if SIGNERS[suite] not in signers:
            raise ValueError(f"unexpected signing keys for {suite}: {signers}")
        plain = release.read_text()
        headers = next(records(plain.splitlines(keepends=True)))
        if headers["Codename"] != suite or "arm64" not in headers["Architectures"].split():
            raise ValueError(f"wrong distribution or architecture in {suite}")
        now = datetime.datetime.now(datetime.timezone.utc)
        if email.utils.parsedate_to_datetime(headers["Date"]) > now + datetime.timedelta(minutes=10):
            raise ValueError(f"future Release for {suite}")
        if "Valid-Until" in headers and email.utils.parsedate_to_datetime(headers["Valid-Until"]) < now:
            raise ValueError(f"expired Release for {suite}")
        digest_section = plain.split("\nSHA256:\n", 1)[1]
        sums = {}
        for line in digest_section.splitlines():
            if not line.startswith(" "):
                break
            digest, size, filename = line.split()
            sums[filename] = (size, digest)
        for filename in ["main/binary-arm64/Packages.xz", "main/Contents-arm64.gz"]:
            path = dest / Path(filename).name
            size, digest = sums[filename]
            parent = filename.rsplit("/", 1)[0]
            checked_get(f"{base}/{parent}/by-hash/SHA256/{digest}", path, size, digest)
        with lzma.open(dest / "Packages.xz", "rt") as stream:
            for fields in records(stream):
                name, version = fields["Package"], fields["Version"]
                prev = packages.get(name)
                if prev and subprocess.run(["dpkg", "--compare-versions", version, "gt", prev["Version"]]).returncode:
                    continue
                packages[name] = {k: fields[k] for k in ("Version", "Filename", "SHA256", "Size", "Architecture")}
                packages[name]["suite"] = suite
        with gzip.open(dest / "Contents-arm64.gz", "rt") as stream:
            for line in stream:
                if not line.startswith(LIBDIR + "/"):
                    continue
                filename, found = line.rsplit(None, 1)
                lib = filename[len(LIBDIR) + 1:]
                if "/" not in lib and ".so" in lib:
                    owners[lib] = [pkg.split("/")[-1] for pkg in found.split(",")]
        releases[suite] = {"date": headers["Date"], "inrelease_sha256": sha256(signed), "signers": signers}
    return packages, owners, releases


def inspect(path):
    headers = output("readelf", "-hW", str(path))
    if not re.search(r"Machine:\s*AArch64\b", headers) or not re.search(r"Class:\s*ELF64\b", headers):
        raise ValueError(f"{path} is not an AArch64 ELF64")
    dynamic = output("readelf", "-dW", str(path))
    return re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", dynamic)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--triangle", required=True, type=Path)
    p.add_argument("--work", required=True, type=Path)
    p.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    args = p.parse_args()
    triangle, work, keyring = args.triangle.resolve(), args.work.resolve(), args.keyring.resolve()
    first = inspect(triangle)
    if "libvulkan.so.1" not in first or LOADER not in output("readelf", "-lW", str(triangle)):
        raise ValueError("expected an aarch64 glibc executable using the Vulkan loader")
    work.mkdir(mode=0o700)
    (work / "gnupg").mkdir(mode=0o700)
    packages, owners, releases = metadata(work, keyring)
    for pkg, upstream in [("mesa-vulkan-drivers", "25.0.7"), ("libdrm2", "2.4.124")]:
        if packages[pkg]["Version"].split(":")[-1].split("-")[0] != upstream:
            raise ValueError(f"{pkg} is outside the requested {upstream} family: {packages[pkg]}")
    extracted, used, edges = {}, {}, {}
    downloads = work / "downloads"
    downloads.mkdir()

    def package(name):
        if name not in extracted:
            entry = packages[name]
            if entry["Architecture"] not in ("arm64", "all"):
                raise ValueError(f"wrong package architecture for {name}")
            path = downloads / Path(entry["Filename"]).name
            url = REPOS[entry["suite"]] + "/" + entry["Filename"]
            checked_get(url, path, entry["Size"], entry["SHA256"])
            if output("dpkg-deb", "-f", str(path), "Package").strip() != name:
                raise ValueError(f"unexpected package identity in {path}")
            root = work / "packages" / name
            root.mkdir(parents=True)
            subprocess.run(["dpkg-deb", "-x", path, root], check=True)
            extracted[name] = root
            used[name] = entry
            print("verified", name, entry["Version"], flush=True)
        return extracted[name]

    stage = work / "stage"
    opt = stage / "opt/nvk"
    lib, binary = opt / "lib", opt / "bin"
    lib.mkdir(parents=True)
    binary.mkdir()
    shutil.copyfile(triangle, binary / "nvk-triangle")
    (binary / "nvk-triangle").chmod(0o755)
    edges["bin/nvk-triangle"] = first

    mesa = package("mesa-vulkan-drivers")
    manifests = list((mesa / "usr/share/vulkan/icd.d").glob("nouveau_icd*.json"))
    if len(manifests) != 1:
        raise ValueError("missing or ambiguous Nouveau ICD manifest")
    icd = json.loads(manifests[0].read_text())
    if Path(icd["ICD"]["library_path"]).name != DRIVER:
        raise ValueError("unexpected driver library in manifest")
    icd["ICD"]["library_path"] = "/opt/nvk/lib/" + DRIVER
    (opt / "nouveau_icd.json").write_text(json.dumps(icd, indent=2) + "\n")

    pending = collections.deque([DRIVER, LOADER, *first])
    while pending:
        name = pending.popleft()
        dst = lib / name
        if dst.exists():
            continue
        if Path(name).name != name or len(owners.get(name, [])) != 1:
            raise ValueError(f"ambiguous or missing owner for {name}: {owners.get(name)}")
        root = package(owners[name][0])
        src = (root / LIBDIR / name).resolve(strict=True)
        if not src.is_relative_to(root):
            raise ValueError(f"library path escaped extracted package for {name}")
        deps = inspect(src)
        shutil.copyfile(src, dst)
        dst.chmod(0o755)
        edges["lib/" + name] = deps
        pending.extend(deps)

    files = sorted(x for x in opt.rglob("*") if x.is_file())
    sums = "".join(f"{sha256(x)}  {x.relative_to(stage)}\n" for x in files)
    (work / "FILES.sha256").write_text(sums)
    (work / "provenance.json").write_text(json.dumps({"signed_releases": releases, "packages": used,
                                                      "needed": edges}, indent=2, sort_keys=True) + "\n")
    tarfile = work / "nvk-runtime.tar"
    subprocess.run(["tar", "--sort=name", "--mtime=@0", "--owner=0", "--group=0", "--numeric-owner",
                    "--mode=u+rwX,go+rX,go-w", "-C", stage, "-cf", tarfile, "opt/nvk"], check=True)
    bundle = work / "nvk-runtime.tgz"
    with bundle.open("wb") as out:
        subprocess.run(["gzip", "-n", "-9", "-c", tarfile], check=True, stdout=out)
    tarfile.unlink()
    (work / "SHA256SUMS").write_text(f"{sha256(bundle)}  {bundle.name}\n")
    print(f"{bundle}: {bundle.stat().st_size} bytes, {len(files)} files, SHA256 {sha256(bundle)}")


if __name__ == "__main__":
    main()
