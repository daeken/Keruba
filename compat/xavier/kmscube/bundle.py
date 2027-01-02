#!/usr/bin/env python3
"""Package Debian's unmodified arm64 kmscube for the companion Zink 26 runtime."""

import argparse
from collections import deque
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--zink-work", type=Path, required=True,
                        help="verified Mesa 26.1.6 arm64 bundle build with stage/opt/zink")
    parser.add_argument("--zink-builder", type=Path,
                        default=Path(__file__).resolve().parents[1] / "zink/bundle.py")
    parser.add_argument("--keyring", type=Path, default=Path("/usr/share/keyrings/debian-archive-keyring.gpg"))
    args = parser.parse_args()
    helper = runpy.run_path(str(args.zink_builder))
    run, digest, checked = (helper[name] for name in ("run", "digest", "checked"))
    args.work = args.work.resolve()
    args.work.mkdir(mode=0o700)
    (args.work / "gnupg").mkdir(mode=0o700)
    base = args.zink_work.resolve()
    stage = base / "stage"
    zlib = stage / "opt/zink/lib"
    inputs = json.loads((base / "provenance.json").read_text())
    if inputs["packages"]["mesa-vulkan-drivers"]["Version"] != "26.1.6-1~bpo13+1":
        raise ValueError("requires the Mesa 26.1.6 trixie-backports runtime")
    verified = {}
    for line in (base / "FILES.sha256").read_text().splitlines():
        sha, name = line.split("  ", 1)
        path = stage / name
        if path.parent == zlib:
            if digest(path) != sha:
                raise ValueError(f"corrupt Zink library {name}")
            verified[path.name] = sha
    args.arch, args.mesa, args.cache = "arm64", "26.1.6", base
    packages, owners, releases = helper["metadata"](args, "aarch64-linux-gnu")
    used, extracted, edges, inherited = {}, {}, {}, {}
    debs = args.work / "downloads"
    debs.mkdir()

    def package(name):
        if name not in extracted:
            p = packages[name]
            if p["Architecture"] not in ("arm64", "all"):
                raise ValueError(f"wrong architecture for {name}")
            deb = debs / Path(p["Filename"]).name
            url = helper["REPOS"][p["suite"]][0] + "/" + p["Filename"]
            checked(url, deb, p["Size"], p["SHA256"], base/"downloads"/deb.name)
            if run("dpkg-deb", "-f", deb, "Package").strip() != name:
                raise ValueError(f"wrong package name in {deb}")
            dest = args.work / "pkgs" / name
            dest.mkdir(parents=True)
            subprocess.run(["dpkg-deb", "-x", deb, dest], check=True)
            used[name], extracted[name] = p, dest
        return extracted[name]

    top = args.work / "stage/opt/kmsc"
    lib = top / "lib"
    lib.mkdir(parents=True)
    (top / "bin").mkdir()
    exe = top / "bin/kmscube"
    if packages["kmscube"]["Version"] != "0.0.0~git20210103-1+b3":
        raise ValueError(f"unexpected Debian kmscube version {packages['kmscube']['Version']}")
    shutil.copyfile(package("kmscube")/"usr/bin/kmscube", exe)
    exe.chmod(0o755)

    def needed(path):
        if not re.search(r"Machine:\s*AArch64\s*$", run("readelf", "-hW", path), re.M):
            raise ValueError(f"wrong ELF target {path}")
        deps = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", run("readelf", "-dW", path))
        edges[str(path.relative_to(top))] = deps
        return deps

    queue = deque(needed(exe))
    # Mesa 26 loads its GBM backend even though libgbm has no DT_NEEDED entry for it.
    for pkg in ("libgbm1", "libgl1-mesa-dri"):
        if packages[pkg] != inputs["packages"][pkg]:
            raise ValueError(f"{pkg} does not match the verified Zink runtime")
    archdir = Path("usr/lib") / "aarch64-linux-gnu"
    gbm = top / "gbm/dri_gbm.so"
    gbm.parent.mkdir()
    shutil.copyfile(package("libgbm1") / archdir / "gbm/dri_gbm.so", gbm)
    queue.extend(needed(gbm))
    # Preserve the distribution's loader targets for the Xavier render and display devices.
    dridir = package("libgl1-mesa-dri") / archdir / "dri"
    target = top / "dri/libdril_dri.so"
    target.parent.mkdir()
    shutil.copyfile(dridir / target.name, target)
    queue.extend(needed(target))
    for driver in ("nouveau", "tegra", "zink"):
        original = dridir / (driver + "_dri.so")
        if original.readlink() != Path(target.name):
            raise ValueError(f"unexpected DRI alias {original.name}")
        (target.parent / original.name).symlink_to(target.name)
    while queue:
        name = queue.popleft()
        if name in verified:
            inherited[name] = verified[name]
            continue
        dst = lib / name
        if dst.exists():
            continue
        if Path(name).name != name or len(owners.get(name, [])) != 1:
            raise ValueError(f"unresolved library {name}")
        root = package(owners[name][0])
        src = (root / "usr/lib/aarch64-linux-gnu" / name).resolve(strict=True)
        if not src.is_relative_to(root):
            raise ValueError(f"foreign symlink {name}")
        shutil.copyfile(src, dst)
        dst.chmod(0o755)
        queue.extend(needed(dst))

    shutil.copyfile(Path(__file__).with_name("run.sh"), top / "run")
    (top / "run").chmod(0o755)
    info = {"signed_releases": releases, "packages": used, "needed": edges,
            "zink_dependencies": inherited, "kmscube_sha256": digest(exe)}
    (args.work/"provenance.json").write_text(json.dumps(info, indent=2, sort_keys=True)+"\n")
    files = sorted(x for x in top.rglob("*") if x.is_file())
    (args.work/"FILES.sha256").write_text("".join(
        f"{digest(x)}  {x.relative_to(args.work/'stage')}\n" for x in files))
    output = args.work / "kmscube-addon.tgz"
    with output.open("wb") as stream:
        tar = subprocess.Popen(["tar", "--sort=name", "--mtime=@0", "--owner=0", "--group=0",
                               "--numeric-owner", "--mode=u+rwX,go+rX,go-w",
                               "-C", args.work/"stage", "-cf", "-", "opt/kmsc"], stdout=subprocess.PIPE)
        subprocess.run(["gzip", "-n", "-6"], stdin=tar.stdout, stdout=stream, check=True)
        if tar.wait():
            raise ValueError("tar failed")
    (args.work/"SHA256SUMS").write_text(f"{digest(output)}  {output.name}\n")
    print(output, output.stat().st_size, digest(output))


if __name__ == "__main__":
    main()
