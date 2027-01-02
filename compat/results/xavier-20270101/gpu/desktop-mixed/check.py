"""Replay Boot 146 mixed Weston, EGL and CUDA results on Xavier."""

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
KERNEL = ("fdec8626", "6827f0c7a502e1bde5ada031d912be7f1046faa8")
CLIENT = ("77d80384", "61e3bb0249bb6cfb9b62ce9eae0c9fe69c004ae9")
SOURCE = "1e0259f736d47fd2482f236bbda334c28bad1a3af9b441da341c22209516d592"
BINARY = "4ce8a8d76ada8f13f50c1f2c5ccea589a1d60e2c16e094ba6b0b73252fe6cce1"
LOG_ARCHIVE = "4fd21da5569d31797c37189c8647bbe1ee873c857d0281a3c8ff7536a32cd95c"
PUBLIC = {
    "board-146.txt": "117bd6a9fc63a5d28466905a03e591f47514996e074f8d73fdd660d5185fdedf",
    "tide-146.txt": "c821154b8b890d2133f50f634cb82c7123223c0299ddc73d4997cdef3d407369",
}
MEDIA = {
    "keruba-desktop-3d.mp4": "4674df1421d6d43acba33c6e3503d294b636c3e7ee07a1410fc69c64f5df8c19",
    "sunrise-146.png": "7bca7bf257b59aa72267d51a890c52fbcbeea308706a4421bbca8129a940c62b",
}
CAPTURES = {
    "mix": ("stamps", "68d29257505effa260d9839d5c60e5d2c38c2fc9de8d92242102ca90e59786b8"),
    "back": ("bt", "590cd71e83ab1e3805bf0a3baecccb427ac84ad3bd9ddfaecfcb0debfdc424b5"),
}
TIDE = {
    "mix": (240, "27.844", 28237, "4cdf3a10ab90e3d9"),
    "back": (240, "28.502", 29141, "4cdf3a10ab90e3d9"),
    "max": (120, "12.764", 13122, "54d911c05c55bbea"),
}
EGL = {"egl": [17, 27, 35, 38, 33, 34, 36], "second": [34, 34, 34, 32, 29],
       "a2": [49, 21, 30, 32, 32], "b2": [20, 30, 32, 32]}
PATCHES = ((80, 100, 241, 238), (135, 520, 916, 479))
HEADER = b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
WIDTH = 1920
SIZE = WIDTH * 1080 * 3 // 2


def check(ok, label):
    if not ok:
        raise ValueError(label)


def digest(data):
    return sha256(data).hexdigest()


def tide_progress(name, rows):
    frames, elapsed, wayland, hash_ = TIDE[name]
    for slot in (0, 1):
        check(f"mapped_slot={slot} bytes=2080768 guard_offset=4096".encode() in rows, name + " registered slot")
    check(f"wayland_commits={frames} frame_callbacks={frames} buffer_releases={frames} "
          f"peak_busy=2 elapsed_ms={wayland}".encode() in rows, name + " Wayland counts")
    check((b"loop=pass unique_phases=120 repeated_frames=120 comparison=bytes" in rows) == (frames == 240),
          name + " loop result")
    check(rows[-1] == (f"PASS tide frames={frames} rgba=960x540 elapsed_s={elapsed} "
                      f"stream_fnv1a64={hash_} guards=pass alpha=pass").encode(), name + " Tide result")


def public():
    for name, expected in PUBLIC.items():
        data = (HERE / name).read_bytes()
        check(data.isascii() and digest(data) == expected, name + " receipt")
    record = (HERE / "tide-146.txt").read_bytes()
    check(len(record.strip().split(b"\n\n")) == len(TIDE), "Tide receipt count")
    for name, part in zip(TIDE, record.strip().split(b"\n\n")):
        title, *rows = part.splitlines()
        check(title == f"[{name}]".encode(), "Tide receipt order")
        tide_progress(name, rows)
    return record


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for commit, tree in (KERNEL, CLIENT):
        check(git("rev-parse", commit + "^{tree}").decode().strip() == tree, commit + " tree")
    check(digest(git("show", CLIENT[0] + ":compat/xavier/cuda/tide/tide.c")) == SOURCE, "Tide source")
    check(b"pub const GR_STREAMS: usize = 12;" in git("show", KERNEL[0] + ":kernel/xavier/gv11b/arena.rs")
          and b"pub const PAIRS: usize = super::arena::GR_STREAMS / 2;" in
          git("show", KERNEL[0] + ":kernel/xavier/gv11b/graphics.rs"), "six logical pairs")


def load_logs(root, serial):
    archive = (root / "logs-146.tgz").read_bytes()
    check(digest(archive) == LOG_ARCHIVE and f"{LOG_ARCHIVE}  logs-146.tgz".encode() in serial,
          "on-board log archive fingerprint")
    names = (*TIDE, *EGL, "full", "drm", "stamps", "bt")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
        logs = {name: tar.extractfile(name + ".log").read() for name in names}
    for name, data in logs.items():
        loose = root / f"{name}-146.log"
        if loose.is_file():
            check(loose.read_bytes() == data, name + " tar and loose receipt")
    return logs


def capture(root, stem, timing, expected):
    rows = timing.splitlines()
    check(len(rows) == 9 and rows[-1] == b"clip frames=64 bytes=199066049", stem + " count")
    times = []
    for i, row in enumerate(rows[:-1]):
        cols = row.split()
        check(len(cols) == 11 and cols[:3] == [b"clip", f"{i * 8:02}".encode(), b"us"], stem + " timing group")
        times.extend(int(x) for x in cols[3:])
    check(0 <= times[0] < times[-1] < 8_100_000 and all(a < b for a, b in zip(times, times[1:])),
          stem + " timestamps")
    patches = ([], [])
    distinct = set()
    with (root / f"{stem}-146.y4m.gz").open("rb") as data, gzip.GzipFile(fileobj=data) as stream:
        header = stream.readline()
        check(header == HEADER, stem + " Y4M header")
        file_hash = sha256(header)
        for _ in times:
            marker, pixels = stream.readline(), stream.read(SIZE)
            check(marker == b"FRAME\n" and len(pixels) == SIZE, stem + " Y4M frame")
            file_hash.update(marker)
            file_hash.update(pixels)
            distinct.add(digest(pixels))
            if stem == "back":
                for (x, y, w, h), samples in zip(PATCHES, patches):
                    samples.append(digest(b"".join(pixels[r * WIDTH + x:r * WIDTH + x + w] for r in range(y, y + h))))
        check(not stream.read(1) and len(distinct) == 62 and file_hash.hexdigest() == expected, stem + " I420 data")
    if stem == "back":
        measured = [(len(set(p)), sum(a != b for a, b in zip(p, p[1:]))) for p in patches]
        check(measured == [(41, 45), (54, 53)], "both windows' luma patch counts")


def indices(lines, *markers):
    found = []
    for marker in markers:
        start = found[-1] + 1 if found else 0
        match = next((i for i in range(start, len(lines)) if re.search(marker, lines[i])), None)
        check(match is not None, "missing ordered serial result")
        found.append(match)
    return found


def slots(lines, graphics, tegra):
    owners = {}
    for line in lines:
        m = re.search(rb"Keruba render EXEC .*? slot=(\d+) ofd=(\d+) runlist=(Graphics|Copy)", line)
        if m:
            owners.setdefault(int(m[1]), set()).add((m[2], m[3]))
    check(set(owners) == set(graphics) | set(tegra) and all(len(v) == 1 for v in owners.values()),
          "observed logical slot set")
    owners = {slot: next(iter(values)) for slot, values in owners.items()}
    check({slot for slot, (_, engine) in owners.items() if engine == b"Copy"} == {4}, "copy runlist pair")
    clients = {owners[slot][0] for slot in graphics}
    cuda = {owners[slot][0] for slot in tegra}
    check(len(clients) == len(graphics) and len(cuda) == 1 and not clients & cuda, "logical owner grouping")


def raw(root, receipt):
    check((root / "source-tree").read_text().strip() == KERNEL[1], "kernel source tree")
    serial = (root / "first-serial.rx").read_bytes().splitlines()
    check(f"{BINARY}  tide/tide-dmabuf".encode() in serial, "on-board Tide build fingerprint")
    logs = load_logs(root, serial)
    check(all(s in logs["drm"] for s in (b"desktop-shell.so", b"OpenGL ES 3.2 Mesa 26.1.6", b"NVK GV11B")),
          "Weston desktop renderer")
    prefix = (b"mapped_slot=", b"wayland_commits=", b"loop=", b"PASS tide ")
    selected = []
    for name in TIDE:
        rows = logs[name].splitlines()
        tide_progress(name, rows)
        selected.append(f"[{name}]\n".encode() + b"\n".join(s for s in rows if s.startswith(prefix)))
    check(b"\n\n".join(selected) + b"\n" == receipt, "published Tide excerpts")
    for name, expected in EGL.items():
        counts = [int(n) for n in re.findall(rb"^(\d+) frames in 5 seconds: ", logs[name], re.M)]
        check(counts == expected and b"mode=GV11B_HARDWARE" in logs[name], name + " EGL counts")
    check(logs["full"].strip() == b"timeout: vfork: Resource temporarily unavailable", "first full launch")
    for name in ("a2", "b2"):
        check(b"mesa_glthread overridden by environment" in logs[name], "retry EGL environment")

    first, _, _, _, end = indices(serial, rb">egl\.log", rb">mix\.log", rb"^cap=0$", rb"^tide=0$", rb"^egl=0$")
    slots(serial[first:end], (0, 1), (2, 4, 5))
    first, _, _, _, end = indices(serial, rb">back\.log", rb">second\.log", rb"^cap=0$", rb"^tide=0$", rb"^egl=0$")
    slots(serial[first:end], (0, 2), (1, 4, 5))
    marks = indices(serial, rb">full\.log", rb"^tide=1$", rb"^a=0$", rb"^b=130$", rb"^timeout: vfork:",
                    rb"^term-exit=143$", rb"mesa_glthread=false.*>a2\.log", rb">b2\.log.*>max\.log",
                    rb"^tide=0$", rb"^a=0$", rb"^b=0$")
    slots(serial[marks[6]:marks[-1]], (0, 1, 2), (3, 4, 5))
    for name, (timing, expected) in CAPTURES.items():
        check(f"{expected}  {name}.y4m".encode() in serial, name + " on-board capture fingerprint")
        capture(root, name, logs[timing], expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="BOOT146")
    parser.add_argument("--media", action="store_true", help="verify the public MP4 and PNG")
    args = parser.parse_args()
    try:
        receipt = public()
        if args.git:
            git_sources(args.git)
        if args.media:
            for name, expected in MEDIA.items():
                check(digest((HERE / name).read_bytes()) == expected, name + " public media fingerprint")
        if args.raw and args.raw.is_file():
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive), receipt)
        elif args.raw:
            raw(args.raw, receipt)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile, tarfile.TarError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 146 both launch orders, six logical pairs and HDMI window motion")


if __name__ == "__main__":
    main()
