#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare registered CUDA memory and display paths on physical Xavier boot 143."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import zipfile

from tide_capture import HERE, check, check_archive, check_video, digest, media, replay, samples

RECORD = "a962edfbdcef8075a07e07726052766e77a0504aa4a617d90dad80392da42cf2"
FIRST = "bad7d95c43bd7945856595ffc821c3e65f1fcc362b6175123e7c1f55980583b0"
STREAM = "e935e810daf07acac56204407d90f63241f2403b13ebebdfdb5f2b8939c16e42"
MODES = {
    "mapped": ("shared", "wlmap", "dtime", 2076672, 16, 23956, "23.835"),
    "dmabuf": ("dma", "dbfull", "dbtime", 2080768, 4096, 23630, "23.476"),
}


def public(record):
    check(record["boot"] == 143, "boot")
    for name, expected in record["public"].items():
        check(digest(HERE / name) == expected, name)
    reference = (HERE / "linux-stream.txt").read_text().splitlines()
    check(reference[-1] == STREAM + "  -", "Linux full stream")
    rows = {}
    for mode, (_, _, _, size, offset, ms, seconds) in MODES.items():
        log = (HERE / f"{mode}-143.txt").read_text().splitlines()
        check("wayland_xdg_shell=configured width=1920 height=1080" in log, "display extent")
        check([s for s in log if s.startswith("frame=")] ==
              [s for s in reference if s.startswith("frame=")], "sampled source pixels")
        for i in range(2):
            check(log.count(f"mapped_slot={i} bytes={size} guard_offset={offset}") == 1, "one registration per slot")
        if mode == "mapped":
            check(log.count("wayland_shm width=960 height=540 stride=3840 bytes=2076672 seals=0x7") == 2,
                  "shared buffers")
        else:
            check(not any(s.startswith("wayland_shm") for s in log), "no SHM fallback")
            check(log.count("wayland_dmabuf format=AB24 modifier=0 width=960 height=540 stride=3840 "
                            "mapping_bytes=2080768 pixel_offset=4096") == 2, "explicit linear imports")
            check([s for s in log if s.startswith("nvmap_export")] ==
                  [f"nvmap_export slot={i} plane_bytes=2076672 offset=0" for i in range(2)], "planes")
        peak = 1 if mode == "mapped" else 2
        check(f"wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy={peak} elapsed_ms={ms}"
              in log, "Wayland counts")
        check(log[-2] == "loop=pass unique_phases=120 repeated_frames=120 comparison=bytes"
              and log[-1] == f"PASS tide frames=240 rgba=960x540 elapsed_s={seconds} "
              "stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass", "stream and loop checks")
        rows[mode] = samples(f"frames-{mode}-143.tsv", 63)
    shared, dma = ({row["i420_sha256"] for row in rows[key]} for key in MODES)
    check(len(shared & dma) == 38, "matching HDMI frames across modes")
    return rows


def protocol(text):
    check("wl_shm_pool" not in text and "wl_shm#" not in text, "DMA-BUF transport")
    for pattern in (r"zwp_linux_buffer_params_v1#\d+\.add\(fd \d+, 0, 0, 3840, 0, 0\)",
                    r"zwp_linux_buffer_params_v1#\d+\.create\(960, 540, 875708993, 0\)",
                    r"zwp_linux_buffer_params_v1#\d+\.created\(new id wl_buffer#\d+\)"):
        check(len(re.findall(pattern, text)) == 2, "two asynchronous imports")
    slots = re.findall(r"\.created\(new id wl_buffer#(\d+)\)", text)
    check(len(set(slots)) == 2, "two buffer objects")
    busy = set()
    attached = 0
    for line in text.splitlines():
        attach = re.search(r"\.attach\(wl_buffer#(\d+), 0, 0\)", line)
        release = re.search(r"wl_buffer#(\d+)\.release\(\)", line)
        if attach:
            slot = attach.group(1)
            check(slot in slots and slot not in busy, "available slot on attach")
            busy.add(slot)
            attached += 1
        if release:
            check(release.group(1) in busy, "release follows attach")
            busy.remove(release.group(1))
    check(attached == 12 and not busy, "diagnostic presentation and release")
    surface = re.search(r"wl_surface#\d+\.destroy\(\)", text)
    retire = re.search(r"wl_buffer#\d+\.destroy\(\)", text)
    check(surface and retire and surface.start() < text.rindex(".release()") < retire.start(),
          "final release before buffer cleanup")


def archive(root, record, rows, decode):
    check_archive(root, record)
    lines = (root / "first-serial.rx").read_bytes().splitlines()
    for status in ("import-exit=0", "seal-exit=0", "plain-exit=0", "map-exit=0",
                   "mapall-exit=0", "cap=shared:0", "tide=wlmap:0", "dbprobe-exit=0",
                   "dbdone-exit=1", "dbend-exit=0", "cap=dma:0", "tide=dbfull:0",
                   "rt-rt-exit=0", "rt-page-exit=0", "blas-blas-exit=0", "blas-batch-exit=0",
                   "orig-exit=0", "reg-exit=0", "last-exit=0", "weston-exit=0", "stop=0"):
        check(status.encode() in lines, status)
    for name, tag in record["programs"].items():
        check(f"{tag}  {name}".encode() in lines, "board executable " + name)
    for log, control in (("blas", "cuda-blas/single-142.txt"), ("batch", "cuda-blas/strided-batched-142.txt"),
                         ("rt", "cuda-runtime/linux-pinned.txt"), ("page", "cuda-runtime/linux-pageable.txt")):
        check((root / f"{log}-143.log").read_bytes() == (HERE.parent / control).read_bytes(), control)
    check((root / "import-143.log").read_bytes() == (root / "linux-import143.txt").read_bytes(),
          "subrange lifecycle compared to Linux")
    check("seal_write=tested" in (root / "seal-143.log").read_text(), "last writer")
    check(digest(root / "first-143.rgba") == FIRST and (FIRST + "  plain.rgba").encode() in lines
          and (FIRST + "  map.rgba").encode() in lines, "CUDA image bytes")
    check((root / "pixels-143.log").read_text().strip() == STREAM + "  -", "complete offscreen stream")
    check("buffer_releases=11" in (root / "dbprobe-143.log").read_text()
          and "Release last Wayland buffer failed" in (root / "dbdone-143.log").read_text(), "early teardown cases")
    protocol((root / "dbend-143.log").read_text())
    for name in ("orig", "reg", "last"):
        check("wayland_commits=12 frame_callbacks=12 buffer_releases=12" in (root / f"{name}-143.log").read_text(),
              "post-compute run " + name)
    check("GL renderer: zink Vulkan 1.3(GV11B Tegra (NVK GV11B)" in (root / "drm-143.log").read_text(),
          "native GPU compositor")
    check((digest(root / "post-drm-143.y4m") + "  /dev/hdmi-boot.y4m").encode() in lines,
          "firmware picture restored")
    for mode, (stream, log, timing, *_) in MODES.items():
        check((root / f"{log}-143.log").read_bytes() == (HERE / f"{mode}-143.txt").read_bytes(),
              "Wayland " + mode)
        check_video(root, rows[mode], decode, "cuda-" + mode, stream + "-143.y4m.gz", timing + "-143.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=Path, help="checkout containing all four source revisions")
    parser.add_argument("--media", action="store_true", help="decode both videos and previews with FFmpeg")
    parser.add_argument("--raw", type=Path, help="private boot 143 ZIP or capture directory")
    args = parser.parse_args()
    try:
        path = HERE / "record-143.json"
        check(digest(path) == RECORD, "record fingerprint")
        record = json.loads(path.read_text())
        rows = public(record)
        if args.media:
            for mode in MODES:
                media("cuda-" + mode)
        replay(args, record, rows, archive)
    except (OSError, ValueError, KeyError, IndexError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 143 registered CUDA buffers, 2 × 240 commits, 38 matching HDMI frames")


if __name__ == "__main__":
    main()
