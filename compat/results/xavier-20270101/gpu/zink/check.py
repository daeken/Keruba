"""Verify Xavier's first Mesa 26.1.6 and Zink GLES hardware results."""

import argparse
from collections import Counter
import gzip
from pathlib import Path
import re
import runpy
import struct
import subprocess
import zlib

ROOT = Path(__file__).parent
ORBIT = runpy.run_path(str(ROOT / "../orbit/check.py"))
check, digest, ordered, rows = (ORBIT[name] for name in ("check", "digest", "ordered", "rows"))
REVISIONS = {109: "97ff3a9", 110: "b5a7b6e"}
FIRST_GLES = "first-gles3.bin"
ORIGINAL = "light-110.png"
PREVIEW = "first-gles3.png"
MESA = {25: "Mesa 25.0.7-2+deb13u1", 26: "Mesa 26.1.6-1~bpo13+1"}
GLES_PASS = "PASS GV11B_HARDWARE"
GL_STATS = ("readback=192x128 guard=2496 guard_errors=0 moon=709 lamp=80 "
            "water_crests=232 pixel_errors=0 rgba_crc32=6127a990")
VK_STATS = "triangle_pixels=864 clear_pixels=3232 pixel_mismatches=0 guard_bytes=1152 guard_errors=0"
POSES = {6: (14, "B", 115, 114), 77: (3, "R", 206, 205)}
PPM_HEADER = b"P6\n960 540\n255\n"


def record(boot, git, raw):
    tree, *lines = (ROOT / f"board-{boot}.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), f"boot {boot} tree")
    if git:
        expected = subprocess.check_output(
            ["git", "rev-parse", REVISIONS[boot] + "^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {expected}", f"boot {boot} committed tree")
    names = ("first-serial.bin", FIRST_GLES, ORIGINAL, PREVIEW) if boot == 110 else ("first-serial.bin",)
    fingerprints = {}
    for name in names:
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", lines.pop(0))
        check(match, f"boot {boot} {name} digest")
        fingerprints[name] = match[1]
    hashes = {}
    for line in lines:
        if match := re.fullmatch(r"([0-9a-f]{64})  (\S+)", line):
            check(hashes.setdefault(match[2], match[1]) == match[1], f"stable {match[2]} digest")
    if raw:
        check(tree == "tree " + (raw / "source-tree").read_text().strip(), "original source tree")
        originals = {}
        for name, value in fingerprints.items():
            data = (raw / name).read_bytes()
            check(digest(data) == value, f"original boot {boot} {name}")
            originals[name] = data
        serial = originals["first-serial.bin"]
        ordered(rows(serial), lines, exact=True)
        if boot == 110:
            first = originals[FIRST_GLES]
            check(serial.startswith(first) and first.rstrip().endswith(GLES_PASS.encode())
                  and serial in (raw / "live-first.rx").read_bytes(), "first GLES milestone in live record")
    return lines, hashes, fingerprints


def check_boots(old, new):
    ordered(old, (
        "zink-exit=1", "EGL_BAD_ALLOC", "surfaceless GLES3 context failed 0x3003",
        "vk-25-exit=0", MESA[25], VK_STATS, "NVIDIA_NVK_HARDWARE PASS", "  vulkan25.ppm",
        "vk-26-exit=132", "Illegal instruction", "zink-exit=132", "Illegal instruction",
        "cache-ops CTR_EL0", "Illegal instruction", "geometry-rc=132",
        "cache-ops DC CVAC", "Illegal instruction", "sync-rc=132",
    ))
    ordered(new, (
        "cache-ops CTR_EL0", "geometry PASS ctr=0x8444c004 dminline=64 cwg=64", "geometry-rc=0",
        "cache-ops DC CVAC", "cache-ops DC CIVAC", "sync PASS checked=4096", "sync-rc=0",
        "vk-25-exit=0", MESA[25], VK_STATS, "NVIDIA_NVK_HARDWARE PASS", "  vulkan25.ppm",
        "vk-26-exit=0", MESA[26], VK_STATS, "NVIDIA_NVK_HARDWARE PASS", "  vulkan26.ppm",
        *(("zink-exit=0", "mode=GV11B_HARDWARE", "NVK is not a conformant Vulkan implementation",
           "EGL=1.5", GL_STATS, GLES_PASS) * 2),
    ))
    check(GLES_PASS not in old and new.count(GLES_PASS) == 2 and new.count(GL_STATS) == 2,
          "two GLES hardware passes")
    gl_identity = [line for line in new if line.startswith("EGL=1.5 ")]
    check(len(gl_identity) == 2 and gl_identity[0] == gl_identity[1]
          and f"GL_version=OpenGL ES 3.2 {MESA[26]}" in gl_identity[0]
          and "GL_renderer=zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))" in gl_identity[0],
          "EGL, GLES and Zink/NVK identity")


def png_image(name, width, height, expected):
    blob = (ROOT / name).read_bytes()
    check(digest(blob) == expected and blob.startswith(b"\x89PNG\r\n\x1a\n"), name)
    pos, compressed = 8, bytearray()
    while pos < len(blob):
        length, kind = struct.unpack_from(">I4s", blob, pos)
        data = blob[pos + 8:pos + 8 + length]
        if pos == 8:
            check(kind == b"IHDR" and struct.unpack(">IIBBBBB", data)
                  == (width, height, 8, 2, 0, 0, 0), f"{name} RGB format")
        if kind == b"IDAT":
            compressed.extend(data)
        pos += 12 + length
    raw = zlib.decompress(compressed)
    stride = width * 3
    check(len(raw) == (stride + 1) * height, f"{name} raster")
    picture, previous = [], bytes(stride)
    for offset in range(0, len(raw), stride + 1):
        kind = raw[offset]
        row = bytearray(raw[offset + 1:offset + 1 + stride])
        check(kind in (0, 1, 4), f"{name} PNG encoding")
        if kind:
            for i, value in enumerate(row):
                left = row[i - 3] if i >= 3 else 0
                if kind == 4:
                    left = ORBIT["paeth"](left, previous[i], previous[i - 3] if i >= 3 else 0)
                row[i] = (value + left) & 255
        picture.append(row)
        previous = row
    return picture


def check_images(fingerprints, guest):
    check(fingerprints[ORIGINAL] == guest["light.png"] == guest["again.png"],
          "identical GLES PNGs from both runs")
    original = png_image(ORIGINAL, 192, 128, fingerprints[ORIGINAL])
    preview = png_image(PREVIEW, 768, 512, fingerprints[PREVIEW])
    crc, counts = 0, Counter()
    # OpenGL logs RGBA in lower-left order. PNG carries top-first RGB.
    for y, row in enumerate(reversed(original)):
        rgba = bytearray()
        for i in range(0, len(row), 3):
            pixel = bytes(row[i:i + 3])
            rgba.extend(pixel + b"\xff")
            counts[pixel.hex()] += 1
            if i < 12 or i >= 188 * 3 or y < 4 or y >= 124:
                check(pixel == bytes.fromhex("39243b"), "four-pixel scissor border")
        crc = zlib.crc32(rgba, crc)
    check(crc == 0x6127a990 and len(counts) == 14 and
          [counts[color] for color in ("39243b", "eee3b2", "e7ad64", "599196")]
          == [2496, 709, 80, 232], "GPU readback CRC and palette counts")
    for y, row in enumerate(original):
        scaled = b"".join(row[i:i + 3] * 4 for i in range(0, len(row), 3))
        check(all(preview[y * 4 + dy] == scaled for dy in range(4)), "4× nearest preview")


def cycle(log, boot):
    lines = rows(log)
    check(len(lines) == 127 and lines[-1] == "NVIDIA_NVK_HARDWARE PASS", f"boot {boot} orbit")
    driver, api = (25, "1.3.305") if boot == 109 else (26, "1.3.354")
    ordered(lines[:5], (
        "mode=NVIDIA_NVK_HARDWARE scene=orbital-dawn width=960 height=540 period=120",
        MESA[driver], f"selected=0 graphics_queue_family=0 depth_format=126 api={api}",
        "geometry vertices=3576 mountain_triangles=440 spacecraft_triangles=1028",
    ))
    fingerprints = []
    for index, line in enumerate(lines[5:-1]):
        match = ORBIT["FRAME"].fullmatch(line)
        check(match and int(match[1]) == index, f"boot {boot} frame {index} order and guards")
        fingerprints.append(match[2])
    check(len(set(fingerprints[:120])) == 120 and fingerprints[0] == fingerprints[-1],
          f"boot {boot} full orbit period")
    return fingerprints


def comparison(old, new, lines, raw):
    logs = []
    for boot, guest in ((109, old["cycle.log"]), (110, new["sky.log"])):
        filename = f"cycle-{boot}.log"
        log = gzip.decompress((ROOT / (filename + ".gz")).read_bytes())
        check(digest(log) == guest, f"{filename} digest")
        if raw:
            check(log == (raw[boot - 109] / filename).read_bytes(), f"original {filename}")
        logs.append(cycle(log, boot))
    check([i for i, (a, b) in enumerate(zip(*logs)) if a != b] == list(POSES),
          "119/121 cross-driver frame hashes match except poses 6 and 77")
    check(old["cycle.ppm"] == new["sky.ppm"], "the same final RGB frame")

    header, *patch = (ROOT / "pose-differences.tsv").read_text().splitlines()
    check(header == "pose\tx\ty\tchannel\tmesa25\tmesa26", "sparse difference columns")
    count, identities = Counter(), set()
    for line in patch:
        p, x, y, channel, a, b = line.split("\t")
        p, x, y, a, b = map(int, (p, x, y, a, b))
        check(p in POSES and 0 <= x < 960 and 0 <= y < 540
              and (channel, a, b) == POSES[p][1:] and (p, x, y) not in identities,
              f"single-channel one-code difference at ({x}, {y})")
        count[p] += 1
        identities.add((p, x, y))
    check(count == {p: expected[0] for p, expected in POSES.items()}, "17 differing pixels")

    actual = []
    for pose in POSES:
        fingerprints = []
        for index, driver in enumerate((25, 26)):
            stem = f"pose{pose}m{driver}"
            ordered(lines, (
                MESA[driver], f"frame={pose} rgba_fnv1a64={logs[index][pose]}",
                "NVIDIA_NVK_HARDWARE PASS", f'  {stem}.ppm',
            ))
            if raw:
                ppm = (raw[1] / (stem + "-110.ppm")).read_bytes()
                check(ppm.startswith(PPM_HEADER) and len(ppm) == len(PPM_HEADER) + 960 * 540 * 3
                      and digest(ppm) == new[stem + ".ppm"], f"original {stem} readback")
                fingerprints.append(ppm[len(PPM_HEADER):])
        if raw:
            for index, (a, b) in enumerate(zip(*fingerprints)):
                if a != b:
                    y, x = divmod(index // 3, 960)
                    actual.append(f"{pose}\t{x}\t{y}\t{'RGB'[index % 3]}\t{a}\t{b}")
    if raw:
        check(actual == patch, "complete list of original pose differences")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify committed kernel trees")
    parser.add_argument("--raw", nargs=2, type=Path, metavar=("BOOT109", "BOOT110"),
                        help="verify serial recordings and original pose images")
    args = parser.parse_args()
    old, new = [record(boot, args.git, raw)
                for boot, raw in zip(REVISIONS, args.raw or (None, None))]
    old_lines, old_hashes, _ = old
    new_lines, new_hashes, fingerprints = new
    check_boots(old_lines, new_lines)
    for filename in ("zink/bin/zink-scene", "zink2616.tgz", "cache109", "mem109", "orbit109"):
        check(old_hashes[filename] == new_hashes[filename], f"same {filename} binary or bundle")
    triangle = (ROOT / "../nvk/triangle-109.ppm").read_bytes()
    check(old_hashes["vulkan25.ppm"] == new_hashes["vulkan25.ppm"] == new_hashes["vulkan26.ppm"]
          == digest(triangle), "byte-identical Vulkan triangle")
    check_images(fingerprints, new_hashes)
    comparison(old_hashes, new_hashes, new_lines, args.raw)
    print("Cache probes, both Vulkan drivers and two GLES hardware passes verified.")
    print("119/121 orbit hashes matched; the two other poses differed in 14 and 3 pixels.")


if __name__ == "__main__":
    main()
