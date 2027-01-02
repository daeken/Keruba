#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Add the offline desktop kit to a copy of a clean Xavier Alpine root."""

import argparse
import gzip
from hashlib import sha256
import os
from pathlib import Path, PurePosixPath
import posixpath
import shutil
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
DEST = "/usr/local/share/keruba-desktop"
ENTRY = "/usr/local/bin/keruba-desktop"
PROFILE = "/etc/profile.d/keruba-desktop.sh"
MIB = 1024 * 1024
# Leave room for the outer guard pages within a 128 MiB allocation.
IMAGE_MIB = 124
KITS = {
    "zink": ("zink", ("lib/ld-linux-aarch64.so.1", "lib/libvulkan_nouveau.so", "vulkan.json")),
    "weston": ("weston", ("run", "start-desktop", "session")),
    "sway": ("sway", ("run", "start-desktop", "config", "showcase", "bin/sway", "bin/swaymsg")),
    "demos": ("wayland-demos", ("run", "bin/glmark2-es2-wayland", "bin/vkcube")),
}
# R32.6.1 user driver dependencies. glibc comes from the existing Debian kits.
DRIVER = (
    "libcuda.so.1", "libnvrm.so", "libnvrm_gpu.so", "libnvrm_graphics.so", "libnvos.so",
    "libnvidia-ptxjitcompiler.so.1", "libnvidia-fatbinaryloader.so.440.18",
)


def require(ok, why):
    if not ok:
        raise ValueError(why)


def digest(path):
    value = sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(MIB), b""):
            value.update(chunk)
    return value.hexdigest()


def check_kit(path, key):
    """Check the layout the guest launcher extracts over an empty /opt."""
    folder, required = KITS[key]
    prefix = "opt/" + folder
    files, links = set(), set()
    with tarfile.open(path, "r:gz") as archive:
        for entry in archive:
            name = entry.name
            require(name == prefix or name.startswith(prefix + "/"), f"{path}: wrong component {name}")
            require(posixpath.normpath(name) == name and name not in files, f"{path}: bad path {name}")
            if entry.issym():
                target = posixpath.normpath(posixpath.join(posixpath.dirname(name), entry.linkname))
                require(not entry.linkname.startswith("/") and target.startswith(prefix + "/"),
                        f"{path}: link outside component {name}")
                links.add(name)
            else:
                require(entry.isdir() or entry.isfile(), f"{path}: unsupported member {name}")
            files.add(name)
        for name in files:
            require(all(str(p) not in links for p in PurePosixPath(name).parents),
                    f"{path}: path through symlink {name}")
        for rel in required:
            name = prefix + "/" + rel
            require(name in files and archive.getmember(name).isfile()
                    and archive.getmember(name).size, f"{path}: missing {name}")


def cuda_kit(path, lib, client, ptx):
    inputs = [("opt/cuda/lib/" + name, lib / name) for name in DRIVER]
    inputs.extend([("opt/tide/tide-dmabuf", client), ("opt/tide/tide.ptx", ptx)])
    with path.open("xb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", mtime=0) as zipped:
        with tarfile.open(mode="w|", fileobj=zipped) as bundle:
            for name, source in inputs:
                require(source.is_file() and source.stat().st_size, f"missing CUDA input {source}")
                member = tarfile.TarInfo(name)
                member.size = source.stat().st_size
                member.mode = 0o755 if source == client else 0o644
                with source.open("rb") as stream:
                    bundle.addfile(member, stream)


def stage(args, work):
    for key in KITS:
        target = work / (key + ".tgz")
        shutil.copyfile(getattr(args, key), target)
        check_kit(target, key)
    shutil.copyfile(HERE.parent / "wayland-demos/run.sh", work / "run-demos")
    if args.seat:
        shutil.copyfile(args.seat, work / "keruba-seat")
        shutil.copyfile(HERE.parent / "input/coldplug.sh", work / "coldplug.sh")
    if args.hdmi_clip:
        shutil.copyfile(args.hdmi_clip, work / "hdmi-clip")
    if args.cuda_lib:
        cuda_kit(work / "cuda.tgz", args.cuda_lib, args.tide, args.ptx)
    files = sorted(work.iterdir())
    manifest = work / "SHA256SUMS"
    manifest.write_text("".join(f"{digest(p)}  {p.name}\n" for p in files), encoding="ascii")
    return files + [manifest]


def populate(args, work, files):
    # The tools see only fixed relative names in a fresh private directory.
    def run(*cmd):
        completed = subprocess.run(cmd, cwd=work, stdout=subprocess.PIPE,
                                   env=dict(os.environ, LC_ALL="C"))
        if completed.returncode:
            raise ValueError(f"{cmd[0]} exited {completed.returncode}\n"
                             + completed.stdout.decode("utf8", errors="replace")[-1500:])
        return completed.stdout

    def read(name):
        return run("debugfs", "-R", "cat " + name, "root.ext4")

    image = work / "root.ext4"
    shutil.copyfile(args.base, image)
    image.chmod(0o600)
    run("e2fsck", "-fn", image.name)
    require(read("/usr/local/share/xavier-ext4-marker") == b"keruba-xavier-ext4-persistence-v1\n",
            "expected a Keruba Alpine test root")
    for parent in ("/usr/local/bin", "/usr/local/share"):
        require(b"/keruba-desktop/" not in run("debugfs", "-R", "ls -p " + parent, image.name),
                "base already contains a desktop kit")
    require(b"/keruba-desktop.sh/" not in run("debugfs", "-R", "ls -p /etc/profile.d", image.name),
            "base already contains a desktop profile")
    with image.open("r+b") as output:
        output.truncate(IMAGE_MIB * MIB)
    run("resize2fs", image.name, f"{IMAGE_MIB}M")
    sources = {DEST + "/" + p.name: p for p in files}
    sources[ENTRY] = work / "keruba-desktop"
    shutil.copyfile(HERE / "keruba-desktop", sources[ENTRY])
    sources[PROFILE] = work / "keruba-desktop.sh"
    demo = "keruba-desktop demo"
    if args.cuda_lib:
        demo += " --cuda"
    if args.hdmi_clip:
        demo += " --capture"
    sources[PROFILE].write_text(
        'if [ -t 0 ] && [ -z "${WAYLAND_DISPLAY:-}" ]; then\n'
        f"    echo 'Try {demo} on Xavier. See keruba-desktop --help.'\n"
        "fi\n", encoding="ascii")
    programs = {ENTRY, DEST + "/keruba-seat"}
    lines = ["mkdir " + DEST]
    for dest, source in sources.items():
        # debugfs 1.45 writes a literal basename in its current directory.
        parent, basename = posixpath.split(dest)
        lines.extend([f"cd {parent}", f"write {source.name} {basename}",
                      f"set_inode_field {dest} uid 0", f"set_inode_field {dest} gid 0",
                      f"set_inode_field {dest} mode " + ("0100755" if dest in programs else "0100644")])
    (work / "commands").write_text("\n".join(lines) + "\n", encoding="ascii")
    run("debugfs", "-w", "-f", "commands", image.name)
    # debugfs can exit successfully even if an individual command failed.
    run("e2fsck", "-fn", image.name)
    for dest, source in sources.items():
        require(sha256(read(dest)).hexdigest() == digest(source), f"incomplete image file {dest}")
    require(b"/100755/0/0/keruba-desktop/" in run("debugfs", "-R", "ls -p /usr/local/bin", image.name),
            "launcher missing or not executable")
    if args.seat:
        require(b"/100755/0/0/keruba-seat/" in run("debugfs", "-R", "ls -p " + DEST, image.name),
                "console missing or not executable")
    return image


def create(args):
    require(args.base.is_file() and args.base.stat().st_size == 64 * MIB,
            "use the clean 64 MiB image from alpine_ext4.py")
    require(not os.path.lexists(args.output), f"output exists: {args.output}")
    with tempfile.TemporaryDirectory(prefix=".keruba-desktop-", dir=args.output.parent) as tmp:
        work = Path(tmp).resolve()
        image = populate(args, work, stage(args, work))
        result = digest(image)
        os.link(image, args.output)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path, help="fresh 64 MiB Xavier Alpine image")
    parser.add_argument("output", type=Path, help="new private image file")
    for name in KITS:
        parser.add_argument("--" + name, type=Path, required=True, metavar="KIT.tgz")
    parser.add_argument("--seat", type=Path, help="optional static arm64 keruba-seat for local tty input")
    parser.add_argument("--hdmi-clip", type=Path, help="optional arm64 HDMI recorder")
    parser.add_argument("--cuda-lib", type=Path, help="local R32.6.1 NVIDIA library directory")
    parser.add_argument("--tide", type=Path, help="arm64 Tide DMA-BUF executable")
    parser.add_argument("--ptx", type=Path, help="compiled Tide shader")
    args = parser.parse_args()
    cuda = (args.cuda_lib, args.tide, args.ptx)
    if any(cuda) and not all(cuda):
        parser.error("supply --cuda-lib, --tide and --ptx together")
    try:
        print(f"{create(args)}  {args.output}")
    except (OSError, ValueError, EOFError, subprocess.CalledProcessError, tarfile.TarError) as error:
        parser.exit(1, f"desktop image: {error}\n")


if __name__ == "__main__":
    main()
