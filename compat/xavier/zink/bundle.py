#!/usr/bin/env python3
"""Assemble the pinned Debian Zink hardware runtime or an isolated software reference."""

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

REPOS = {
    "trixie": ("https://deb.debian.org/debian", "41587F7DB8C774BCCF131416762F67A0B2C39DE4"),
    "trixie-updates": ("https://deb.debian.org/debian", "04B54C3CDCA79751B16BC6B5225629DF75B188BD"),
    "trixie-backports": ("https://deb.debian.org/debian", "04B54C3CDCA79751B16BC6B5225629DF75B188BD"),
    "trixie-security": ("https://deb.debian.org/debian-security", "5E04A1E3223A19A20706E20F9904613D4CCE68C6"),
}

BACKPORT = "26.1.6-1~bpo13+1"
MESA_LIBRARIES = {"libegl-mesa0", "libgbm1", "libgl1-mesa-dri", "mesa-libgallium", "mesa-vulkan-drivers"}


def run(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, "LC_ALL": "C"})


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def fetch(url, dest):
    subprocess.run(["curl", "-fsSL", "--retry", "3", "--proto", "=https",
                    "--proto-redir", "=https", url, "-o", dest], check=True)


def checked(url, dest, size, sha, cached=None):
    if cached is not None and cached.is_file() and digest(cached) == sha:
        shutil.copyfile(cached, dest)
    else:
        fetch(url, dest)
    if dest.stat().st_size != int(size) or digest(dest) != sha:
        raise ValueError(f"repository hash or size mismatch for {dest}")


def fields(stream):
    entry = {}
    for line in stream:
        if line == "\n":
            if entry:
                yield entry
            entry = {}
        elif not line.startswith(" ") and ": " in line:
            name, value = line.rstrip("\n").split(": ", 1)
            entry[name] = value
    if entry:
        yield entry


def metadata(a, triplet):
    packages, owners, releases = {}, {}, {}
    for suite, (url, signer) in REPOS.items():
        backports = suite == "trixie-backports"
        if backports and a.mesa != "26.1.6":
            continue
        d = a.work / suite
        d.mkdir()
        base = f"{url}/dists/{suite}"
        signed = d / "InRelease"
        fetch(base + "/InRelease", signed)
        status = run("gpgv", "--homedir", a.work / "gnupg", "--keyring", a.keyring.resolve(),
                     "--status-fd", "1", "--output", d / "Release", signed)
        if signer not in [line.split()[-1] for line in status.splitlines() if line.startswith("[GNUPG:] VALIDSIG ")]:
            raise ValueError(f"unexpected signer for {suite}")
        release = (d / "Release").read_text()
        hdr = next(fields(release.splitlines(keepends=True)))
        now = datetime.datetime.now(datetime.timezone.utc)
        if hdr["Codename"] != suite or a.arch not in hdr["Architectures"].split():
            raise ValueError("wrong release")
        if email.utils.parsedate_to_datetime(hdr["Date"]) > now + datetime.timedelta(minutes=10):
            raise ValueError("future release")
        if "Valid-Until" in hdr and now >= email.utils.parsedate_to_datetime(hdr["Valid-Until"]):
            raise ValueError("expired release")
        sums = {}
        for line in release.split("\nSHA256:\n", 1)[1].splitlines():
            if not line.startswith(" "):
                break
            sha, size, name = line.split()
            sums[name] = size, sha
        for name in [f"main/binary-{a.arch}/Packages.xz", f"main/Contents-{a.arch}.gz"]:
            size, sha = sums[name]
            dst = d / Path(name).name
            cache = a.cache / suite / dst.name if a.cache else None
            checked(f"{base}/{name.rsplit('/',1)[0]}/by-hash/SHA256/{sha}", dst, size, sha, cache)
        with lzma.open(d / "Packages.xz", "rt") as f:
            for p in fields(f):
                name = p["Package"]
                if backports and (name not in MESA_LIBRARIES or p["Version"] != BACKPORT):
                    continue
                if name in packages and subprocess.run(["dpkg", "--compare-versions", p["Version"],
                                                        "gt", packages[name]["Version"]]).returncode:
                    continue
                packages[name] = {k: p[k] for k in ["Version", "Filename", "SHA256", "Size", "Architecture"]}
                packages[name]["suite"] = suite
        prefix = f"usr/lib/{triplet}/"
        with gzip.open(d / f"Contents-{a.arch}.gz", "rt") as f:
            for line in f:
                if line.startswith(prefix):
                    name, found = line.rsplit(None, 1)
                    lib = name[len(prefix):]
                    if "/" not in lib and ".so" in lib:
                        candidates = [s.rsplit("/", 1)[-1] for s in found.split(",")]
                        if backports:
                            candidates = [name for name in candidates if name in MESA_LIBRARIES]
                        if candidates:
                            owners[lib] = candidates
        releases[suite] = {"date": hdr["Date"], "signer": signer, "sha256": digest(signed)}
    return packages, owners, releases


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--arch", choices=["arm64","amd64"], default="arm64")
    ap.add_argument("--mesa", choices=["25.0.7", "26.1.6"], default="26.1.6",
                    help="Mesa family from trixie or the exact 26.1.6 trixie backport")
    ap.add_argument("--reference", action="store_true")
    ap.add_argument("--work", type=Path, required=True)
    ap.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    ap.add_argument("--cache", type=Path, help="existing signed Debian package/index cache")
    ap.add_argument("--cc", required=True, help="compiler or cross-compiler wrapper")
    a = ap.parse_args()
    if a.arch == "amd64" and not a.reference:
        ap.error("amd64 is supported only with --reference")
    a.work = a.work.resolve()
    a.work.mkdir(mode=0o700)
    (a.work / "gnupg").mkdir(mode=0o700)
    triplet, machine, loader = {
        "arm64": ("aarch64-linux-gnu", "AArch64", "ld-linux-aarch64.so.1"),
        "amd64": ("x86_64-linux-gnu", "Advanced Micro Devices X86-64", "ld-linux-x86-64.so.2"),
    }[a.arch]
    pkg, owners, releases = metadata(a,triplet)
    used, edges = {}, {}
    dirs = {}
    downloads = a.work / "downloads"
    downloads.mkdir()
    libdir = Path("usr/lib") / triplet

    def package(name):
        if name not in dirs:
            p = pkg[name]
            if p["Architecture"] not in [a.arch, "all"]:
                raise ValueError(f"wrong architecture for {name}")
            deb = downloads / Path(p["Filename"]).name
            cache = a.cache / "downloads" / deb.name if a.cache else None
            checked(REPOS[p["suite"]][0]+"/"+p["Filename"], deb,p["Size"],p["SHA256"],cache)
            if run("dpkg-deb", "-f", deb,"Package").strip() != name:
                raise ValueError(f"wrong package for {name}")
            dest = a.work / "pkgs" / name
            dest.mkdir(parents=True)
            subprocess.run(["dpkg-deb","-x",deb,dest],check=True)
            dirs[name], used[name] = dest,p
            print("verified",name,p["Version"],flush=True)
        return dirs[name]

    mesa = pkg["mesa-vulkan-drivers"]["Version"]
    expected = mesa.startswith("25.0.7-") if a.mesa == "25.0.7" else mesa == BACKPORT
    if not expected or any(pkg[name]["Version"] != mesa for name in MESA_LIBRARIES):
        raise ValueError("Mesa package family mismatch")
    if not pkg["libdrm2"]["Version"].startswith("2.4.124-"):
        raise ValueError("libdrm package family mismatch")
    driver = "lvp" if a.reference else "nouveau"
    libdriver = "libvulkan_"+driver+".so"
    prefix = "zink-reference" if a.reference else "zink"
    top = a.work / "stage" / "opt" / prefix
    lib = top / "lib"
    for sub in [lib,top/"bin",top/"dri"]:
        sub.mkdir(parents=True,exist_ok=True)

    def needed(path):
        hdr = run("readelf","-hW",path)
        if not re.search(r"Machine:\s*"+machine+r"\s*$",hdr,re.M) or not re.search(r"Class:\s*ELF64", hdr):
            raise ValueError(f"wrong ELF architecture for {path}")
        deps = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]",run("readelf","-dW",path))
        edges[str(path.relative_to(top))] = deps
        return deps

    roots = ["libEGL.so.1", "libGLESv2.so.2", "libEGL_mesa.so.0", "libvulkan.so.1", libdriver, loader, "libz.so.1"]
    zink = package("libgl1-mesa-dri") / libdir / "dri/zink_dri.so"
    shutil.copyfile(zink,top/"dri/zink_dri.so")
    pending = collections.deque(roots + needed(top/"dri/zink_dri.so"))
    while pending:
        name = pending.popleft()
        dst = lib / name
        if dst.exists():
            continue
        if Path(name).name != name or len(owners.get(name, [])) != 1:
            raise ValueError(f"unresolved SONAME {name} {owners.get(name)}")
        pkgroot = package(owners[name][0])
        src = (pkgroot/libdir/name).resolve(strict=True)
        if not src.is_relative_to(pkgroot):
            raise ValueError(f"foreign symlink for {name}")
        shutil.copyfile(src,dst)
        dst.chmod(0o755)
        pending.extend(needed(dst))

    include = [package(x)/"usr/include" for x in ["libegl-dev","libgles-dev","libgl-dev","zlib1g-dev"]]
    exe = top/"bin/zink-scene"
    source = Path(__file__).resolve().with_name("scene.c")
    cmd = [a.cc,"-std=c11","-O2","-Wall","-Wextra","-Werror",*["-I"+str(x) for x in include],
           "-I"+str(include[-1]/triplet),str(source),"-L"+str(lib),"-Wl,-rpath-link,"+str(lib),
           "-l:libEGL.so.1","-l:libGLESv2.so.2","-l:libz.so.1","-o",str(exe)]
    subprocess.run(cmd,check=True)
    if loader not in run("readelf","-lW",exe) or any(not (lib/d).is_file() for d in needed(exe)):
        raise ValueError("probe loader or dependency mismatch")
    egl_json = package("libegl-mesa0")/"usr/share/glvnd/egl_vendor.d/50_mesa.json"
    egl = json.loads(egl_json.read_text())
    if egl["ICD"]["library_path"] != "libEGL_mesa.so.0":
        raise ValueError("unexpected EGL vendor")
    (top/"mesa-egl.json").write_text(json.dumps(egl,indent=2)+"\n")
    icds = list((package("mesa-vulkan-drivers")/"usr/share/vulkan/icd.d").glob(driver+"_icd*.json"))
    if len(icds)!=1:
        raise ValueError("missing ICD manifest")
    icd = json.loads(icds[0].read_text())
    if Path(icd["ICD"]["library_path"]).name != libdriver:
        raise ValueError("unexpected Vulkan ICD library")
    icd["ICD"]["library_path"] = libdriver
    (top/"vulkan.json").write_text(json.dumps(icd,indent=2)+"\n")
    shutil.copyfile(Path(__file__).with_name("run.sh"),top/"run")
    (top/"run").chmod(0o755)
    sums = "".join(f"{digest(x)}  {x.relative_to(a.work/'stage')}\n" for x in sorted(top.rglob("*")) if x.is_file())
    (a.work/"FILES.sha256").write_text(sums)
    (a.work/"provenance.json").write_text(json.dumps({"signed_releases":releases,"packages":used,"needed":edges},indent=2,sort_keys=True)+"\n")
    archive = a.work/(prefix+"-runtime.tgz")
    with archive.open("wb") as out:
        proc = subprocess.Popen(["tar","--sort=name","--mtime=@0","--owner=0","--group=0","--numeric-owner",
                                 "--mode=u+rwX,go+rX,go-w","-C",a.work/"stage","-cf","-","opt/"+prefix],stdout=subprocess.PIPE)
        subprocess.run(["gzip","-n","-6"],stdin=proc.stdout,stdout=out,check=True)
        if proc.wait():
            raise ValueError("tar failed")
    (a.work/"SHA256SUMS").write_text(digest(archive)+"  "+archive.name+"\n")
    print(archive, archive.stat().st_size, digest(archive), flush=True)


if __name__ == "__main__":
    main()
