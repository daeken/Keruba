#!/usr/bin/env python3
"""Replay the Boot 148 Xavier task, Weston and HDMI receipt."""
import argparse
import gzip
from hashlib import sha256
import io
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
TREES = {
    "ec20b2fd": "a3591a2c6b02f28e3c81068ba019f94978b01f4d",
    "dde69509": "1f8a2a8796a01224efd1c3267883aab9f485870d",
}
FIXTURE = "eaf07efcf61a532fd1a39db61d8610f382931273a918263afdea96aa389b4e4b"
ARCHIVE = "463a7090917fbe7de598dbb461b639832aa6c458d668816bef2a506ebba4c2f4"
RECEIPT = "6e6066fbf6958d3e85eaa4fdb6c0df7c74e37bb3b5b5e0e94034685fc04110e7"
MEDIA = {
    "keruba-gpu-trio.png": "aa64132c53dc62e4816b26f72a8becacecb22ffcf12deddeb5bdfd77ee399553",
    "keruba-gpu-trio.mp4": "4d4cb4a052871052fa8633936d6f40e57aa7d2546e53c944de1db8dd764460f8",
    "keruba-multitasking.mp4": "394246a9f74510bdadb3330bc4cfaaca32d1d1e4c2f7376bc6b4e2795f81c862",
}
CAPTURES = {
    "all": ("alltimes", "3a4653b15a9c07d35a3c81c016966534acf87abe2229519be6210bc0f74bb2db"),
    "trio": ("trtimes", "4896daa8272e4eadedb1e56f080f5636f39dc8a644411de525b581c03bf336e8"),
    "joint": ("jtimes", "36fa365d6665d371cd6c99513bdb0b5e193aa1ebd630174af1cfb1d080397f1f"),
}
PATCHES = (
    (392, 331, 410, 193),
    (601, 534, 498, 369),
    (1122, 505, 556, 361),
    (12, 400, 288, 229),
)
TIDE = {"full": (50990, "50.331"), "fr": (52151, "51.563"), "t2": (51788, "50.881")}
KEYS = (22, 49, 30, 50, 18, 57, 12, 30, 28)
HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
STRIDE, HEIGHT = 1920, 1080
FRAME_SIZE = STRIDE * HEIGHT * 3 // 2


def require(ok, label):
    if not ok:
        raise ValueError(label)


def ordered(lines, *patterns):
    pending = iter(lines)
    for pattern in patterns:
        require(any(re.search(pattern, line) for line in pending), "missing ordered run marker")


def git_sources(repo):
    for commit, tree in TREES.items():
        actual = subprocess.check_output(["git", "-C", repo, "rev-parse", commit + "^{tree}"])
        require(actual.decode().strip() == tree, f"{commit} source tree")
    source = subprocess.check_output([
        "git", "-C", repo, "show", "dde69509:compat/xavier/threads/pthread-slots.c",
    ])
    require(sha256(source).hexdigest() == FIXTURE, "pthread fixture source")


def read_logs(root, serial):
    data = (root / "logs-148.tgz").read_bytes()
    require(sha256(data).hexdigest() == ARCHIVE
            and f"{ARCHIVE}  logs-148.tgz" in serial, "log archive digest")
    names = ("tasks", "counts", "ui", "uidev", "drm", "term", "wl", "both", "a", "b",
             "gl", "vk", "g2", "v2", *TIDE, *(timing for timing, _ in CAPTURES.values()))
    logs = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as bundle:
        for name in names:
            with bundle.extractfile(name + ".log") as stream:
                contents = stream.read()
            loose = root / f"{name}-148.log"
            if loose.exists():
                require(contents == loose.read_bytes(), f"{name} archive and loose log")
            logs[name] = contents.decode("utf-8", errors="replace")
    return logs


def task_checks(logs, serial):
    lines = ["pthread-slots limit=64 baseline=5 stack=131072"]
    for i in (1, 2):
        lines.extend((
            f"round={i} parked=59 task_count=64 create=EAGAIN errno=11 unique_proc_tids=ok",
            f"round={i} joined=59 task_count=5 self_single=ok",
        ))
    lines.append("PASS pthread-slots")
    require(logs["tasks"].splitlines() == lines, "two task saturation and reap rounds")
    counts = [int(n) for n in re.findall(r"^Threads:[ \t]+(\d+)$", logs["counts"], re.M)]
    require(len(counts) == 14 and min(counts) > 0 and sum(counts) == 38, "task sample")
    ordered(serial, r"^PASS pthread-slots$", r"^terminal-status=0$", r"^glthread=$",
            r"^cap=0$", r"^tide=0$", r"^a=0$", r"^b=0$", r"^alive$")


def desktop_checks(logs, serial):
    renderer = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
    require(all(marker in logs["drm"] for marker in
                ("desktop-shell.so", "OpenGL ES 3.2 Mesa 26.1.6", renderer)), "Weston hardware renderer")
    require("capabilities: keyboard" in logs["wl"] and
            "capabilities: pointer keyboard" in logs["both"], "Wayland seat capabilities")
    events = re.findall(r"wl_keyboard#\d+\.key\(\d+,\s*\d+,\s*(\d+),\s*([01])\)", logs["term"])
    require(events == [(str(key), state) for key in KEYS for state in ("1", "0")],
            "terminal keyboard reports")
    require(re.search(r"wl_keyboard#\d+\.enter\(", logs["term"]) and
            "PASS uinput devices=2 reports=4 events=10 syn=4" in logs["ui"], "focus and evdev")
    ordered(logs["uidev"].splitlines(), r"^READY uinput devices=2 desktop=1 waiting=SIGUSR1$",
            r"^COMPLETED uinput desktop=1 mouse_reports=2 keys=9 keyboard_reports=18$",
            r"^PASS uinput desktop devices=2 destroyed=2$")
    for name, entries in (("a", 13), ("b", 10)):
        counts = re.findall(r"^(\d+) frames in 5 seconds:", logs[name], re.M)
        require(len(counts) == entries and all(int(n) > 0 for n in counts)
                and "mode=GV11B_HARDWARE" in logs[name], f"EGL client {name}")
    for name, (wayland_ms, seconds) in TIDE.items():
        ordered(logs[name].splitlines(),
                rf"^wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms={wayland_ms}$",
                r"^loop=pass unique_phases=120 repeated_frames=120 comparison=bytes$",
                rf"^PASS tide frames=240 rgba=960x540 elapsed_s={re.escape(seconds)} "
                r"stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass$")
    for gl, vk, frames, duration in (("gl", "vk", 144, 52), ("g2", "v2", 172, 57)):
        require(renderer in logs[gl] and f"[jellyfish] duration={duration}:" in logs[gl]
                and "GV11B_NVK_WAYLAND_PASS glmark" in logs[gl], f"{gl} jellyfish rendering")
        cube = logs[vk]
        require("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu" in cube
                and "GV11B_NVK_WAYLAND_PASS vkcube" in cube, f"{vk} Vulkan rendering")
        require(cube.count("wl_surface#3.commit(") == frames + 1
                and cube.count("wl_surface#3.attach(wl_buffer#") == frames,
                f"{vk} rendered frames plus an initial commit")
    good = (r"^clip=0$", r"^cube=0$", r"^glmark=0$", r"^tide=0$")
    ordered(serial, r"^cap=0$", r"^a=0$", r"^b=0$", r"^alive$",
            r"--c 144 >vk\.log", *good, r"--c 172 >v2\.log", *good,
            r"^live$", r"^term-exit=143$", r"^weston-exit=0$", r"^ui-exit=0$")


def capture(root, stem, timings, digest):
    rows = timings.splitlines()
    require(len(rows) == 9 and rows[-1] == "clip frames=64 bytes=199066049", f"{stem} sample count")
    times = []
    for i, line in enumerate(rows[:8]):
        cols = line.split()
        require(len(cols) == 11 and cols[:3] == ["clip", f"{8 * i:02}", "us"], f"{stem} timing group")
        times.extend(map(int, cols[3:]))
    require(0 <= times[0] < times[-1] < 8_100_000 and all(a < b for a, b in zip(times, times[1:])),
            f"{stem} sample timestamps")
    seen, patches = set(), []
    with (root / f"{stem}-148.y4m.gz").open("rb") as data, gzip.GzipFile(fileobj=data) as stream:
        header = stream.readline()
        require(header == HEADER, f"{stem} Y4M header")
        capture_hash = sha256(header)
        for _ in times:
            marker, frame = stream.readline(), stream.read(FRAME_SIZE)
            require(marker == b"FRAME\n" and len(frame) == FRAME_SIZE, f"{stem} Y4M frame")
            capture_hash.update(marker)
            capture_hash.update(frame)
            if stem == "joint":
                seen.add(sha256(frame).digest())
                patches.append(tuple(sha256(b"".join(
                    frame[y * STRIDE + x:y * STRIDE + x + w] for y in range(top, top + h)
                )).digest() for x, top, w, h in PATCHES))
        require(not stream.read(1) and capture_hash.hexdigest() == digest, f"{stem} capture fingerprint")
    if stem == "joint":
        require(len(seen) == 57, "57 distinct HDMI samples")
        require([len(set(values)) for values in zip(*patches)] == [57, 35, 35, 1],
                "distinct luma patterns in the four disjoint regions")
        changes = [tuple(a != b for a, b in zip(prev, curr)) for prev, curr in zip(patches, patches[1:])]
        require([sum(values) for values in zip(*changes)] == [56, 34, 34, 0]
                and sum(all(change[:3]) for change in changes) == 34,
                "same-sample motion across all three windows and stable wallpaper")


def raw(root):
    require((root / "source-tree").read_text().strip() == TREES["ec20b2fd"], "boot source tree")
    path = root / "first-serial.bin"
    if not path.exists():
        path = root / "live-first.rx"
    serial = path.read_bytes().decode("utf-8", errors="replace").splitlines()
    logs = read_logs(root, serial)
    task_checks(logs, serial)
    desktop_checks(logs, serial)
    for stem, (name, expected) in CAPTURES.items():
        require(f"{expected}  {stem}.y4m" in serial, f"{stem} on-board capture fingerprint")
        capture(root, stem, logs[name], expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    parser.add_argument("--media", action="store_true")
    parser.add_argument("--media-dir", type=Path, default=HERE)
    args = parser.parse_args()
    try:
        receipt = (HERE / "board-148.txt").read_bytes()
        require(receipt.isascii() and sha256(receipt).hexdigest() == RECEIPT, "public receipt")
        if args.git:
            git_sources(args.git)
        if args.media:
            for name, expected in MEDIA.items():
                require(sha256((args.media_dir / name).read_bytes()).hexdigest() == expected,
                        f"{name} media fingerprint")
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 148 task capacity, desktop clients and HDMI motion")


if __name__ == "__main__":
    main()
