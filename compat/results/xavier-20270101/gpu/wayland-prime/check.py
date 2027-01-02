"""Verify Boot 114 PRIME probes, native Wayland traces and HDMI stills."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, LAUNCHER = "d106bfa", "33b105d"
SERIAL = "first-serial.rx scoped"
LOGS = ("pr-114.log", "dma-114.log", "bridge-114.log", "egl-114.log", "kg-114.log",
        "d1-114.log", "bd-114.log", "clear-114.log", "jelly-114.log", "cube-114.log")
PRIME, DMA, BRIDGE, EGL, KMSCUBE, DRM, DEMOS, CLEAR, JELLY, CUBE = LOGS
COPIES = (PRIME, DMA, BRIDGE, DEMOS, CLEAR, JELLY)
TRACES = (EGL, CUBE)
STILLS = {"egl": (752, 424), "jelly": (912, 514), "cube": (824, 464)}
MEDIA = tuple(f"{case}-114.{ext}" for case in STILLS for ext in ("y4m", "png"))
HEADER = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
END = re.compile(rb"(?m)^([a-f0-9]{64})  post-bd\.y4m\r\n\1  /dev/hdmi-boot\.y4m\r\n")
GL = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
VERSION = "OpenGL ES 3.2 Mesa 26.1.6-1~bpo13+1"


def digest(data):
    return sha256(data).hexdigest()


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def ordered(lines, markers, *, exact=False):
    cursor = iter(lines)
    for marker in markers:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-114.txt").read_text().strip().split("\n\n")
    boot, kernel, launcher, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel, launcher) == ("boot 114", f"kernel {KERNEL}",
                                       f"stock demo launcher {LAUNCHER}"), "boot and revisions")
    tree = re.fullmatch(r"tree ([0-9a-f]{40})", tree_row)
    names = (SERIAL, *LOGS, *MEDIA)
    check(tree and len(fingerprints) == len(names), "kernel tree and fingerprint count")
    digests = {}
    for name, line in zip(names, fingerprints):
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", line)
        check(match, f"{name} SHA-256")
        digests[name] = match[1]
    sections = {block.splitlines()[0][1:-1]: block.splitlines()[1:] for block in blocks}
    check(set(sections) == {"serial", BRIDGE, DEMOS, KMSCUBE, DRM}, "excerpt sections")
    return tree[1], digests, sections


def trace(lines, attach_count, release_count, attached_ids, width, height, fourcc):
    text = "\n".join(lines)
    buffers = re.findall(r"\.create_immed\(new id wl_buffer#(\d+), "
                         rf"{width}, {height}, {fourcc}, 0\)", text)
    attached = re.findall(r"wl_surface#\d+\.attach\(wl_buffer#(\d+)", text)
    results = (len(buffers), len(set(buffers)), len(attached), len(set(attached)),
               len(re.findall(r"wl_surface#\d+\.commit\(", text)),
               len(re.findall(r"wl_buffer#\d+\.release\(", text)))
    check(results == (4, 4, attach_count, attached_ids, attach_count + 1, release_count)
          and set(attached) <= set(buffers), "DMA-BUF creates, attaches, commits and releases")
    check(len(re.findall(r"zwp_linux_buffer_params_v1#\d+\.add\(fd ", text)) == 4,
          "four DMA-BUF file descriptors")


def check_public(digests, sections):
    for name in (*COPIES, *(f"{case}-114.png" for case in STILLS)):
        check(digest((ROOT / name).read_bytes()) == digests[name], f"published {name} SHA-256")
    prime = (ROOT / PRIME).read_text()
    dma = (ROOT / DMA).read_text()
    for name, count, text in ((PRIME, 8, prime), (DMA, 10, dma)):
        results = re.findall(r"verified_bytes=(\d+) mismatches=(\d+)", text)
        check(len(results) == count and {size for size, _ in results} == {"8294400", "12288"}
              and all(errors == "0" for _, errors in results), f"{name} pattern checks")
    ordered(prime.splitlines(), ("PASS kms-to-render fd-only-reimport and VMA-only-read",
                                 "PASS render-to-render fd-only-reimport and VMA-only-read"))
    ordered(dma.splitlines(), ("completed_sync_file_roundtrip=pass",
                               "PASS dma-buf kms-to-render SCM_RIGHTS and shared data",
                               "completed_sync_file_roundtrip=pass", "imported_kms_map_dumb=pass",
                               "PASS dma-buf render-to-kms SCM_RIGHTS and shared data"))
    for name, count in ((BRIDGE, "36 changed=35 presented=35"),
                        (DEMOS, "103 changed=93 presented=93")):
        ordered(sections[name], ("--backend=headless --renderer=gl", VERSION, GL,
                                  "weston-hdmi mode=GV11B_HDMI", "capture_buffer=1920x1080",
                                  f"summary captures={count} restore=ok"))
    for name, scene, duration in ((CLEAR, "clear", 3), (JELLY, "jellyfish", 12)):
        ordered((ROOT / name).read_text().splitlines(), (GL, VERSION, "960x540 windowed",
               f"[{scene}] duration={duration}:", "GV11B_NVK_WAYLAND_PASS glmark"))
    trace((ROOT / EGL).read_text().splitlines(), 34, 32, 4, 1920, 1080, 875713089)
    cube = (ROOT / CUBE).read_text().splitlines()
    trace(cube, 60, 58, 3, 960, 540, 1211384408)
    ordered(cube, ("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu",
                    "GV11B_NVK_WAYLAND_PASS vkcube"))
    ordered(sections[KMSCUBE], ('renderer: "llvmpipe',))
    ordered(sections[DRM], ("--backend=drm --renderer=gl", "GL renderer: llvmpipe",
                             "Segmentation fault"))
    serial = sections["serial"]
    ordered(serial, ("prime-exit=0", "egl=0", "restore=ok", "cube=139",
                      "drmexit=139", "dma=0", "wayland-demos-arm64.tgz",
                      "mkfifo: /opt/checkfifo: Function not implemented",
                      "7d65ed6c126a2a269645bd0d4fba7565b156fd8508e587db1295413b485874a2",
                      "clear.log", "jelly.log", "GV11B_NVK_WAYLAND_PASS vkcube", "restore=ok"))
    fingerprints = {m[2]: m[1] for line in serial
                    if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    check(fingerprints["post-bridge.y4m"] == fingerprints["post-bd.y4m"]
          == fingerprints["/dev/hdmi-boot.y4m"], "restored boot HDMI frame in both runs")
    for case in STILLS:
        check(fingerprints[f"{case}.y4m"] == digests[f"{case}-114.y4m"], f"{case} capture transfer")
    return fingerprints["/opt/wayland-demos/run"]


def pixels(path, *args):
    return subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-i", str(path),
                                    *args, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])


def verify_raw(source, tree, digests, sections):
    check((source / "source-tree").read_text().strip() == tree, "archived kernel tree")
    serial = (source / "first-serial.rx").read_bytes()
    start = serial.find(b"\x1b[6n$pr  > pr.log")
    check(start >= 0, "PRIME probe start")
    end = END.search(serial, start)
    check(end, "post-stock-demo restoration boundary")
    scoped = serial[serial.rfind(b"\n", 0, start) + 1:end.end()]
    check(digest(scoped) == digests[SERIAL], "bounded serial digest")
    lines = scoped.decode(errors="replace").splitlines()
    ordered((line.strip() for line in lines), sections["serial"], exact=True)
    for begin, finish, client in ((b"timeout -s INT -k 3 14 $w egl", b"\negl=0", 31),
                                  (b"timeout -k 3 82 $d vkcube", b"\nGV11B_NVK_WAYLAND_PASS vkcube", 32)):
        window = scoped[scoped.index(begin):]
        window = window[:window.index(finish)]
        check(window.count(b"Keruba PRIME render=Some(16) ioctl=0xc00c642e result=Ok(0)") == 4
              and window.count(f"Keruba PRIME render=Some({client}) ioctl=0xc00c642d result=Ok(0)".encode()) >= 4,
              f"client OFD {client} exported four or more DMA-BUFs and Weston imported four")
    for name in (*LOGS, *MEDIA):
        data = (source / name).read_bytes()
        check(digest(data) == digests[name], f"raw {name} SHA-256")
        if name in sections:
            ordered((line.strip() for line in data.decode().splitlines()), sections[name], exact=True)
        if name in TRACES:
            ordered(data.decode().splitlines(), (ROOT / name).read_text().splitlines()[1:], exact=True)
    trace((source / EGL).read_text().splitlines(), 34, 32, 4, 1920, 1080, 875713089)
    trace((source / CUBE).read_text().splitlines(), 60, 58, 3, 960, 540, 1211384408)
    for case, (width, height) in STILLS.items():
        y4m = source / f"{case}-114.y4m"
        with y4m.open("rb") as stream:
            check(stream.read(len(HEADER)) == HEADER and y4m.stat().st_size == len(HEADER) + 3110400,
                  f"{case} one full 1080p I420 frame")
        scale = f"scale={width}:{height}:in_color_matrix=bt709:flags=area"
        preview = pixels(ROOT / f"{case}-114.png")
        check(len(preview) == width * height * 3 and preview == pixels(y4m, "-vf", scale),
              f"{case} exact HDMI preview pixels")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify originals with FFmpeg")
    parser.add_argument("--git", action="store_true", help="verify revisions in local history")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        launcher_hash = check_public(digests, sections)
        if args.raw:
            verify_raw(args.raw, tree, digests, sections)
        if args.git:
            rev = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"], cwd=ROOT)
            launcher = subprocess.check_output(
                ["git", "show", f"{LAUNCHER}:compat/xavier/wayland-demos/run.sh"], cwd=ROOT
            )
            check(rev.decode().strip() == tree and digest(launcher) == launcher_hash,
                  "kernel tree and stock demo launcher revision")
    except (OSError, KeyError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 114 PRIME probes, native Wayland traces and still fingerprints verified")
    if args.raw:
        print("Bounded serial, four DMA-BUF imports per traced client, and exact HDMI preview pixels verified")
    if args.git:
        print("Kernel tree and stock demo launcher revision verified")


if __name__ == "__main__":
    main()
