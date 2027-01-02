#!/usr/bin/env python3
"""Build a relocatable Weston add-on for a verified Mesa 26.1.6 Zink bundle."""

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
                        help="verified Mesa 26.1.6 arm64 or x86 reference Zink build")
    parser.add_argument("--reference", action="store_true", help="build an amd64 test add-on")
    parser.add_argument("--desktop", action="store_true",
                        help="include desktop shell, launchers, terminal and DejaVu fonts")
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
    args.arch = "amd64" if args.reference else "arm64"
    triplet = "x86_64-linux-gnu" if args.reference else "aarch64-linux-gnu"
    machine = "Advanced Micro Devices X86-64" if args.reference else "AArch64"
    zlib = stage / "opt" / ("zink-reference" if args.reference else "zink") / "lib"
    inputs = json.loads((base / "provenance.json").read_text())
    if inputs["packages"]["mesa-vulkan-drivers"]["Version"] != "26.1.6-1~bpo13+1":
        raise ValueError("requires the Mesa 26.1.6 trixie-backports runtime")
    verified = {}
    for line in (base / "FILES.sha256").read_text().splitlines():
        sha, name = line.split("  ", 1)
        file = stage / name
        if file.parent == zlib:
            if digest(file) != sha:
                raise ValueError(f"corrupt Zink library {name}")
            verified[file.name] = sha
    if "libwayland-client.so.0" not in verified:
        raise ValueError("missing Wayland client library in the base")
    args.mesa, args.cache = "26.1.6", base
    packages, owners, releases = helper["metadata"](args, triplet)
    used, extracted, edges, inherited = {}, {}, {}, {}
    debs = args.work / "downloads"
    debs.mkdir()

    def package(name):
        if name not in extracted:
            p = packages[name]
            if p["Architecture"] not in (args.arch, "all"):
                raise ValueError(f"wrong architecture for {name}")
            deb = debs / Path(p["Filename"]).name
            url = helper["REPOS"][p["suite"]][0] + "/" + p["Filename"]
            checked(url, deb, p["Size"], p["SHA256"], base/"downloads"/deb.name)
            if run("dpkg-deb", "-f", deb, "Package").strip() != name:
                raise ValueError(f"wrong package name in {deb}")
            dest = args.work / "pkgs" / name
            dest.mkdir(parents=True)
            subprocess.run(["dpkg-deb","-x",deb,dest],check=True)
            used[name], extracted[name] = p, dest
        return extracted[name]

    prefix = "weston-reference" if args.reference else "weston"
    top = args.work / "stage/opt" / prefix
    for sub in ["bin", "lib", "modules", "data"]:
        (top/sub).mkdir(parents=True)
    archlib = Path("usr/lib") / triplet
    pkg_weston = package("weston")
    core = package("libweston-14-0")
    if any(not used[p]["Version"].startswith("14.0.2-1") for p in ["weston","libweston-14-0"]):
        raise ValueError("unexpected Weston source version")

    def install(source, dest):
        shutil.copyfile(source, dest)
        dest.chmod(0o755)

    for name in ["weston","weston-simple-egl","weston-simple-shm"]:
        install(pkg_weston/"usr/bin"/name, top/"bin"/name)
    install(package("wayland-utils")/"usr/bin/wayland-info", top/"bin/wayland-info")
    install(package("seatd")/"usr/sbin/seatd", top/"bin/seatd")
    install(pkg_weston/archlib/"weston/libexec_weston.so.0", top/"lib/libexec_weston.so.0")
    install(pkg_weston/archlib/"weston/kiosk-shell.so",top/"modules/kiosk-shell.so")
    for module in ["headless-backend.so","drm-backend.so","gl-renderer.so"]:
        install(core/archlib/"libweston-14"/module, top/"modules"/module)
    shutil.copytree(package("xkb-data")/"usr/share/X11/xkb",top/"xkb")
    # Kiosk shell has no desktop shell helper, wallpaper, font or theme requirement.
    # Include Weston's own cursor image if present.
    for name in ["icon_window.png"]:
        source = pkg_weston/"usr/share/weston"/name
        if source.is_file():
            shutil.copyfile(source,top/"data"/name)

    if args.desktop:
        install(pkg_weston/archlib/"weston/desktop-shell.so", top/"modules/desktop-shell.so")
        install(pkg_weston/"usr/libexec/weston-desktop-shell", top/"bin/weston-desktop-shell")
        install(pkg_weston/"usr/bin/weston-terminal", top/"bin/weston-terminal")
        # The toy toolkit loads frame buttons as well as the launcher icons.
        data = pkg_weston/"usr/share/weston"
        for name in ("terminal.png", "sign_close.png", "sign_minimize.png", "sign_maximize.png"):
            shutil.copyfile(data/name, top/"data"/name)
        (top/"fonts").mkdir()
        for pkg, family in (("fonts-dejavu-core", "DejaVuSans"), ("fonts-dejavu-mono", "DejaVuSansMono")):
            for suffix in (".ttf", "-Bold.ttf"):
                name = family + suffix
                shutil.copyfile(package(pkg)/"usr/share/fonts/truetype/dejavu"/name, top/"fonts"/name)
        here = Path(__file__).resolve().parent
        shutil.copyfile(here/"fonts.conf", top/"fonts.conf")
        runpy.run_path(str(here/"art.py"))["desktop"](top/"data")
        compose = package("libx11-data")/"usr/share/X11/locale/en_US.UTF-8/Compose"
        shutil.copyfile(compose, top/"Compose")
        shutil.copytree(package("libinput-bin")/"usr/share/libinput", top/"libinput")
        if used["libinput-bin"]["Version"] != packages["libinput10"]["Version"]:
            raise ValueError("mismatched libinput rules and library")
        for script in ("desktop-client", "terminal", "triangle", "session"):
            install(here/script, top/script)
        if not args.reference:
            install(here/"start-desktop", top/"start-desktop")

    def needed(path):
        if not re.search(r"Machine:\s*"+machine+r"\s*$",run("readelf","-hW",path),re.M):
            raise ValueError(f"wrong ELF target {path}")
        deps = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", run("readelf", "-dW",path))
        edges[str(path.relative_to(top))] = deps
        return deps

    queue = deque()
    for sub in ["bin","modules","lib"]:
        for path in (top/sub).iterdir():
            queue.extend(needed(path))
    # Mesa 26 loads its GBM backend even though libgbm has no DT_NEEDED entry for it.
    for pkg in ("libgbm1", "libgl1-mesa-dri"):
        if packages[pkg] != inputs["packages"][pkg]:
            raise ValueError(f"{pkg} does not match the verified Zink runtime")
    archdir = Path("usr/lib") / triplet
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
    for driver in (("zink",) if args.reference else ("nouveau", "tegra", "zink")):
        original = dridir / (driver + "_dri.so")
        if original.readlink() != Path(target.name):
            raise ValueError(f"unexpected DRI alias {original.name}")
        (target.parent / original.name).symlink_to(target.name)
    while queue:
        name = queue.popleft()
        if name in verified:
            inherited[name] = verified[name]
            continue
        dst = top/"lib"/name
        if dst.exists():
            continue
        if Path(name).name != name or len(owners.get(name, [])) != 1:
            raise ValueError(f"unresolved library {name}")
        root = package(owners[name][0])
        src = (root/archlib/name).resolve(strict=True)
        if not src.is_relative_to(root):
            raise ValueError(f"foreign symlink {name}")
        install(src,dst)
        queue.extend(needed(dst))
    shutil.copyfile(Path(__file__).with_name("run.sh"),top/"run")
    (top/"run").chmod(0o755)
    info = {"desktop":args.desktop, "signed_releases":releases, "packages":used, "needed":edges, "zink_dependencies":inherited}
    (args.work/"provenance.json").write_text(json.dumps(info,indent=2,sort_keys=True)+"\n")
    (args.work/"FILES.sha256").write_text("".join(f"{digest(x)}  {x.relative_to(args.work/'stage')}\n"
            for x in sorted(top.rglob("*")) if x.is_file()))
    archive = args.work/(prefix+"-addon.tgz")
    with archive.open("wb") as stream:
        tar = subprocess.Popen(["tar","--sort=name","--mtime=@0","--owner=0","--group=0",
            "--numeric-owner","--mode=u+rwX,go+rX,go-w","-C",args.work/"stage","-cf","-","opt/"+prefix],stdout=subprocess.PIPE)
        subprocess.run(["gzip","-n","-6"],stdin=tar.stdout,stdout=stream,check=True)
        if tar.wait():
            raise ValueError("tar failed")
    (args.work/"SHA256SUMS").write_text(f"{digest(archive)}  {archive.name}\n")
    print(archive,archive.stat().st_size,digest(archive),flush=True)


if __name__ == "__main__":
    main()
