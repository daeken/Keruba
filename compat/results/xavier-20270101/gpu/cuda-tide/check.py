#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the public Tide records and optionally the private boot 138 archive."""
import argparse
import csv
import gzip
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
RECORD = "61be84b02a68df103c194280f5ff45e59138e39c685f5ad4f4feae80391214e3"
SIZE = 1920 * 1080 * 3 // 2
FIRST = "bad7d95c43bd7945856595ffc821c3e65f1fcc362b6175123e7c1f55980583b0"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
STREAM = "e935e810daf07acac56204407d90f63241f2403b13ebebdfdb5f2b8939c16e42  -"
RAW_TO_PUBLIC = {
    "td-138.log": "wayland-138.txt", "wl-138.log": "pipe-client-138.txt",
    "live-138.log": "pipe-138.txt", "tide-138.log": "keruba-138.txt",
    "digest-138.log": "digest-138.txt", "linux-tide.txt": "linux-tide.txt",
    "linux-stream.txt": "linux-stream.txt", "first-tide.png": "first-tide.png",
    "cuda-tide.mp4": "cuda-tide.mp4", "cuda-tide.png": "cuda-tide.png",
}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as f:
        h = sha256()
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
        return h.hexdigest()


def ordered(lines, expected):
    it = iter(lines)
    for marker in expected:
        check(any(line.strip() == marker for line in it), "missing or out of order: " + marker)


def verify_record(record):
    check(record["boot"] == 138, "boot number")
    for name, sha in record["public"].items():
        check(digest(HERE / name) == sha, name)
    texts = {k: (HERE / k).read_text() for k in record["public"] if k.endswith(".txt")}
    reference = [s for s in texts["linux-tide.txt"].splitlines() if s.startswith("frame=")]
    check([int(s.split()[0][6:]) for s in reference] == [1, *range(30, 241, 30)], "phase samples")
    for name in ("linux-tide.txt", "linux-stream.txt", "keruba-138.txt",
                 "pipe-138.txt", "wayland-138.txt", "digest-138.txt"):
        lines = texts[name].splitlines()
        check(lines[0] == 'CUDA driver_api=10020 device=0 name="Xavier" target=sm_72 integrated=1', name)
        check([s for s in lines if s.startswith("frame=")] == reference, name + " phase agreement")
        check("loop=pass unique_phases=120 repeated_frames=120 comparison=bytes" in lines, name)
        summaries = [s for s in lines if s.startswith("PASS tide ")]
        check(len(summaries) == 1 and re.fullmatch(
            r"PASS tide frames=240 rgba=960x540 elapsed_s=\d+\.\d{3} "
            r"stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass", summaries[0]), name)
    check(texts["linux-stream.txt"].splitlines()[-1] == STREAM, "Ubuntu stream")
    serial, weston, ubuntu = (part.splitlines()[1:] for part in texts["board-138.txt"].strip().split("\n\n"))
    ordered(serial, [BOOT + "  initial.y4m", "Linux 6.12.121-keruba", "tide-exit=0",
                     FIRST + "  first.rgba", "loop-exit=0", "egl=0", "wl-exit=0", "clip=0",
                     "stream=0", "td-exit=0", "cap=direct:0", "tide=td:0", "weston-exit=0",
                     "stop=0", BOOT + "  post-drm.y4m", "framedigest=0", STREAM, "Keruba power down"])
    for s in ("--backend=drm --renderer=gl", "OpenGL ES 3.2 Mesa 26.1.6",
              "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))", "Output 'HDMI-A-1' enabled"):
        check(any(s in line for line in weston), s)
    check("FIEMAP matched all 16386 pages on emmc including both guards" in ubuntu, "root check")
    for name in ("pipe-client-138.txt", "wayland-138.txt"):
        check("wayland_xdg_shell=configured width=1920 height=1080" in texts[name], name + " window")
        check("wayland_commits=240 frame_callbacks=240 buffer_releases=240" in texts[name], name)
    with (HERE / "frames.tsv").open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    check([int(r["sample"]) for r in rows] == list(range(64)), "sample indices")
    for key, distinct in (("direct", 63), ("pipe", 13)):
        times = [int(r[key + "_us"]) for r in rows]
        ids = [r[key + "_i420_sha256"] for r in rows]
        check(times[0] >= 0 and times[-1] < 8_100_000 and
              all(a < b for a, b in zip(times, times[1:])), key + " timestamps")
        check(len(set(ids)) == distinct and all(re.fullmatch("[0-9a-f]{64}", h) for h in ids), key)
    return rows, (serial, weston, ubuntu)


def sources(record, repo):
    for project in record["sources"].values():
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=repo)
        commit = project["commit"]
        check(git("rev-parse", commit + "^{tree}").decode().strip() == project["tree"], commit)
        for name, sha in project["files"].items():
            check(sha256(git("show", commit + ":" + name)).hexdigest() == sha, name)


def video():
    probe = subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-of", "default=nw=1",
        "-show_entries", "stream=codec_name,width,height,avg_frame_rate,duration,nb_frames",
        str(HERE / "cuda-tide.mp4")], text=True)
    check(set(probe.splitlines()) == {"codec_name=h264", "width=1920", "height=1080",
          "avg_frame_rate=8/1", "duration=8.000000", "nb_frames=64"}, "HDMI media")
    pixels = subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-i",
        str(HERE / "first-tide.png"), "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
    check(len(pixels) == 960 * 540 * 4 and sha256(pixels).hexdigest() == FIRST, "first PNG pixels")


def capture(root, key, rows, serial, media):
    direct = key == "direct"
    stem, date = ("direct", "dtime") if direct else ("motion", "times")
    times = (root / (date + "-138.log")).read_text().splitlines()
    check(times[-1] == "clip frames=64 bytes=199066049" and len(times) == 9, "capture count")
    for i in range(0, 64, 8):
        expected = [row[key + "_us"] for row in rows[i:i + 8]]
        check(times[i // 8].split() == ["clip", f"{i:02}", "us", *expected], key + " timing")
    proc = None
    if direct and media:
        proc = subprocess.Popen(["ffmpeg", "-v", "error", "-nostdin", "-i", str(HERE / "cuda-tide.mp4"),
                                 "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    try:
        with (root / (stem + "-138.y4m.gz")).open("rb") as compressed, \
                gzip.GzipFile(fileobj=compressed) as f:
            header = f.readline()
            check(header == b"YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n",
                  key + " header")
            h = sha256(header)
            for row in rows:
                marker, pixels = f.readline(), f.read(SIZE)
                check(marker == b"FRAME\n" and len(pixels) == SIZE, key + " I420")
                check(sha256(pixels).hexdigest() == row[key + "_i420_sha256"], key + " sample")
                h.update(marker)
                h.update(pixels)
                if proc:
                    frame = proc.stdout.read(SIZE)
                    check(len(frame) == SIZE, "short MP4")
                    # Sample each plane in raster order, allowing for H.264 quantization.
                    a, b = pixels[::101], frame[::101]
                    check(sum(abs(x - y) for x, y in zip(a, b)) < 4 * len(a), "MP4 sample error")
            check(not f.read(1) and h.hexdigest() + "  " + stem + ".y4m" in serial, key + " checksum")
        if proc:
            check(not proc.stdout.read(1) and proc.wait() == 0, "MP4 decode")
    finally:
        if proc:
            proc.stdout.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def archive(root, record, rows, excerpts, media):
    for name, sha in record["raw"].items():
        check(digest(root / name) == sha, name)
    for private, public in RAW_TO_PUBLIC.items():
        check((root / private).read_bytes() == (HERE / public).read_bytes(), public + " archive")
    check((root / "source-tree").read_text().strip() == record["sources"]["kernel"]["tree"], "tree")
    check((root / "frame-138.rgba").read_bytes() == (root / "linux-frame.rgba").read_bytes(), "frame")
    check((root / "frames-138.log").read_text().strip() == STREAM, "stream agreement")
    for name, lines in zip(("first-serial.rx", "drm-138.log", "postboot-ubuntu.txt"), excerpts):
        ordered((root / name).read_bytes().decode(errors="replace").splitlines(), lines)
    for before, after in (("vector", "vector2"), ("compute", "finalvk")):
        check((root / (before + "-138.log")).read_bytes() ==
              (root / (after + "-138.log")).read_bytes(), "compute before and after")
    egl = (root / "egl-138.log").read_text()
    check(len(re.findall(r"wl_surface#\d+\.commit\(", egl)) == 66 and
          egl.count("create_immed(new id wl_buffer") == 4, "EGL DMA-BUF control")
    for key in ("direct", "pipe"):
        capture(root, key, rows, excerpts[0], media)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--git", type=Path, help="local Keruba checkout with both revisions")
    p.add_argument("--media", action="store_true", help="decode the PNG and check MP4 with FFmpeg")
    p.add_argument("--raw", type=Path, help="original private ZIP or its extracted directory")
    args = p.parse_args()
    try:
        path = HERE / "record.json"
        check(digest(path) == RECORD, "record")
        record = json.loads(path.read_text())
        rows, excerpts = verify_record(record)
        if args.git:
            sources(record, args.git)
        if args.media:
            video()
        if args.raw and args.raw.is_file():
            check(digest(args.raw) == record["private_zip"], "private ZIP")
            with zipfile.ZipFile(args.raw) as f:
                archive(zipfile.Path(f), record, rows, excerpts, args.media)
        elif args.raw:
            archive(args.raw, record, rows, excerpts, args.media)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as e:
        p.exit(1, f"FAIL {e}\n")
    print("PASS Tide on Xavier, 240 CUDA frames, 240 Weston callbacks, 63 distinct HDMI samples")


if __name__ == "__main__":
    main()
