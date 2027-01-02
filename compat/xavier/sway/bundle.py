#!/usr/bin/env python3
"""Build a Debian trixie Sway add-on for the verified Weston desktop and Mesa 26 bundles."""

import argparse
from collections import deque
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("work", "zink-work", "weston-work"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--reference", action="store_true", help="build the amd64 reference add-on")
    p.add_argument("--zink-builder", type=Path,
                   default=Path(__file__).resolve().parents[1] / "zink/bundle.py")
    p.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    a = p.parse_args()
    a.work = a.work.resolve()
    a.work.mkdir(mode=0o700)
    (a.work / "gnupg").mkdir(mode=0o700)
    a.arch = "amd64" if a.reference else "arm64"
    triplet = "x86_64-linux-gnu" if a.reference else "aarch64-linux-gnu"
    machine = "Advanced Micro Devices X86-64" if a.reference else "AArch64"
    loader = "ld-linux-x86-64.so.2" if a.reference else "ld-linux-aarch64.so.1"
    suffix = "-reference" if a.reference else ""
    prefix = "sway" + suffix
    zink, weston = a.zink_work.resolve(), a.weston_work.resolve()
    helper = runpy.run_path(str(a.zink_builder))
    run, digest = helper["run"], helper["digest"]

    def provenance(work):
        return json.loads((work / "provenance.json").read_text())

    zinfo, winfo = provenance(zink), provenance(weston)
    if zinfo["packages"]["mesa-vulkan-drivers"]["Version"] != "26.1.6-1~bpo13+1":
        raise ValueError("requires the Mesa 26.1.6 trixie-backports runtime")
    if winfo["desktop"] is not True or not winfo["packages"]["weston"]["Version"].startswith("14.0.2-1"):
        raise ValueError("requires the verified Weston 14 desktop bundle")

    # FILES.sha256 in each trusted build directory names paths relative to stage.
    # Keep the selected prefix explicit so an amd64/arm64 base mixup fails.
    bases = {}
    for kind, work in (("zink", zink), ("weston", weston)):
        libdir = Path("opt") / (kind + suffix) / "lib"
        for line in (work / "FILES.sha256").read_text().splitlines():
            sha, name = line.split("  ", 1)
            rel = Path(name)
            if rel.parent != libdir:
                continue
            path = work / "stage" / rel
            if not path.resolve(strict=True).is_relative_to((work / "stage" / libdir).resolve()):
                raise ValueError(f"foreign base library {path}")
            if digest(path) != sha:
                raise ValueError(f"base checksum mismatch for {path}")
            if rel.name in bases and bases[rel.name][2] != sha:
                raise ValueError(f"conflicting base libraries for {rel.name}")
            bases.setdefault(rel.name, (kind, path, sha))
    for lib, kind in ((loader, "zink"), ("libweston-14.so.0", "weston")):
        if lib not in bases or bases[lib][0] != kind:
            raise ValueError(f"{kind} runtime missing the expected {lib}")
    for name, sha in winfo["zink_dependencies"].items():
        if name not in bases or bases[name][0] != "zink" or sha != bases[name][2]:
            raise ValueError(f"Weston was built against a different Mesa runtime: {name}")

    a.mesa, a.cache = "26.1.6", zink
    packages, owners, releases = helper["metadata"](a, triplet)
    for name, version in (("sway", "1.10.1-2"), ("libwlroots-0.18", "0.18.2-3")):
        if packages[name]["Version"] != version:
            raise ValueError(f"expected Debian trixie {name} {version}")
    downloads = a.work / "downloads"
    downloads.mkdir()
    used = {}

    def package(name):
        root = a.work / "pkgs" / name
        if name not in used:
            pkg = packages[name]
            if pkg["Architecture"] not in (a.arch, "all"):
                raise ValueError(f"wrong architecture for {name}")
            deb = downloads / Path(pkg["Filename"]).name
            cached = next((w / "downloads" / deb.name for w in (weston, zink)
                           if (w / "downloads" / deb.name).is_file()), None)
            helper["checked"](helper["REPOS"][pkg["suite"]][0] + "/" + pkg["Filename"],
                              deb, pkg["Size"], pkg["SHA256"], cached)
            if run("dpkg-deb", "-f", deb, "Package").strip() != name:
                raise ValueError(f"unexpected package in {deb}")
            root.mkdir(parents=True)
            subprocess.run(["dpkg-deb", "-x", deb, root], check=True)
            used[name] = pkg
        return root

    stage = a.work / "stage"
    top = stage / "opt" / prefix
    for sub in ("bin", "lib"):
        (top / sub).mkdir(parents=True)
    edges, inherited, links = {}, {}, {}
    pending = deque()

    def scan(path, label):
        header = run("readelf", "-hW", path)
        if not re.search(r"Machine:\s*" + machine + r"\s*$", header, re.M) or "ELF64" not in header:
            raise ValueError(f"wrong ELF target {path}")
        deps = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", run("readelf", "-dW", path))
        edges[label] = deps
        pending.extend(deps)

    for name in ("sway", "swaymsg"):
        dest = top / "bin" / name
        shutil.copyfile(package("sway") / "usr/bin" / name, dest)
        dest.chmod(0o755)
        if f"/{loader}]" not in run("readelf", "-lW", dest):
            raise ValueError(f"unexpected interpreter for {name}")
        scan(dest, "bin/" + name)

    # Package the same launcher with either ABI. Only the explicitly
    # selected reference run may use a software backend.
    scripts = ["config", "run", "start-desktop"]
    if not a.reference:
        scripts.append("showcase")
        # The optional R32 driver is loaded with dlopen. Include its
        # glibc compatibility DSOs from the very same build as the loader.
        libc = package("libc6") / "usr/lib" / triplet
        for name in (loader, "libc.so.6"):
            if name not in bases or digest(libc / name) != bases[name][2]:
                raise ValueError(f"graphics runtime and libc6 disagree on {name}")
        pending.extend(("libdl.so.2", "libpthread.so.0", "librt.so.1",
                        "libwayland-client.so.0", "libffi.so.8"))
    for name in scripts:
        dest = top / name
        shutil.copyfile(Path(__file__).with_name(name), dest)
        dest.chmod(0o644 if name == "config" else 0o755)

    visited = set()
    while pending:
        name = pending.popleft()
        if name in visited:
            continue
        visited.add(name)
        if Path(name).name != name or name in (".", "..", ""):
            raise ValueError(f"invalid ELF dependency {name}")
        if name in bases:
            kind, path, sha = bases[name]
            inherited[name] = {"runtime": kind, "sha256": sha}
            scan(path, kind + "/lib/" + name)
            continue
        if len(owners.get(name, ())) != 1:
            raise ValueError(f"unresolved SONAME {name}: {owners.get(name)}")
        root = package(owners[name][0])
        path = root / "usr/lib" / triplet / name
        if not path.resolve(strict=True).is_relative_to(path.parent):
            raise ValueError(f"foreign library link {path}")
        while path.is_symlink():
            target = path.readlink()
            if len(target.parts) != 1 or target.is_absolute() or target.name in (".", ".."):
                raise ValueError(f"non-local Debian library alias {path} -> {target}")
            alias = top / "lib" / path.name
            if alias.is_symlink():
                if alias.readlink() != target:
                    raise ValueError(f"conflicting Debian aliases for {path.name}")
            else:
                alias.symlink_to(target)
            links[path.name] = str(target)
            path = path.parent / target
        dest = top / "lib" / path.name
        if not dest.exists():
            shutil.copyfile(path, dest)
            dest.chmod(0o644)
        elif digest(dest) != digest(path):
            raise ValueError(f"conflicting Debian files for {path.name}")
        scan(dest, "lib/" + name)

    manifest = {"arch": a.arch, "signed_releases": releases, "packages": used,
                "needed": edges, "inherited": inherited, "symlinks": links,
                "base_manifests": {k: digest(w / "FILES.sha256") for k, w in (("zink", zink), ("weston", weston))}}
    (a.work / "provenance.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    (a.work / "FILES.sha256").write_text("".join(f"{digest(f)}  {f.relative_to(stage)}\n"
                                                 for f in sorted(top.rglob("*")) if f.is_file()))
    archive = a.work / (prefix + "-addon.tgz")
    with archive.open("wb") as stream:
        tar = subprocess.Popen(["tar", "--sort=name", "--mtime=@0", "--owner=0", "--group=0",
                                "--numeric-owner", "--mode=u+rwX,go+rX,go-w", "-C", stage,
                                "-cf", "-", "opt/" + prefix], stdout=subprocess.PIPE)
        subprocess.run(["gzip", "-n", "-6"], stdin=tar.stdout, stdout=stream, check=True)
        if tar.wait():
            raise ValueError("tar failed")
    sha = digest(archive)
    (a.work / "SHA256SUMS").write_text(f"{sha}  {archive.name}\n")
    print(archive, archive.stat().st_size, sha)


if __name__ == "__main__":
    main()
