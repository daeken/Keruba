"""Verify the first Xavier hardware orbit and the HDMI still captures."""

import argparse
import gzip
from hashlib import sha256
from pathlib import Path
import re
import struct
import subprocess
import zlib

ROOT = Path(__file__).parent
WIDTH, HEIGHT = 960, 540
HDMI_WIDTH, HDMI_HEIGHT = 1920, 1080
Y4M_HEADER = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
SERIALS = ("first-serial.bin", "first-orbit.bin", "first-orbit-hdmi.bin")
PNGS = ("first-orbit.png", "dawn-hdmi.png")
PASS = "NVIDIA_NVK_HARDWARE PASS"
FRAME = re.compile(
    r"frame=(\d+) rgba_fnv1a64=([0-9a-f]{16}) luma_min=(\d+) luma_max=(\d+)"
    r" bright=(\d+) dark=(\d+) nonopaque=0 guard_errors=0 submit_ms=\d+\.\d{3}"
)


def check(condition, context):
    if not condition:
        raise ValueError(context)


def digest(data):
    return sha256(data).hexdigest()


def rows(data):
    return [line.rstrip() for line in data.decode("utf-8", errors="replace").splitlines()]


def ordered(lines, expected, *, exact=False):
    cursor = iter(lines)
    for word in expected:
        match = any(line == word for line in cursor) if exact else any(
            word in line for line in cursor
        )
        check(match, f"missing or out of order: {word}")


def read_record(git):
    tree, *lines = (ROOT / "board-109.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), "kernel tree ID")
    if git:
        rev = subprocess.check_output(
            ["git", "rev-parse", "97ff3a9^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {rev}", "kernel tree for 97ff3a9")

    fingerprints = {}
    for name in (*SERIALS, *PNGS):
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", lines.pop(0))
        check(match, f"digest of {name}")
        fingerprints[name] = match[1]
    guest = {}
    for line in lines:
        match = re.fullmatch(r"([0-9a-f]{64})  (\S+)", line)
        if match:
            guest[match[2]] = match[1]
    return tree, lines, fingerprints, guest


def paeth(left, above, diagonal):
    value = left + above - diagonal
    a, b, c = abs(value - left), abs(value - above), abs(value - diagonal)
    return left if a <= b and a <= c else above if b <= c else diagonal


def rgb_png(name, fingerprint):
    png = (ROOT / name).read_bytes()
    check(digest(png) == fingerprint and png.startswith(b"\x89PNG\r\n\x1a\n"), name)
    compressed = bytearray()
    pos = 8
    while pos < len(png):
        length, kind = struct.unpack_from(">I4s", png, pos)
        chunk = png[pos + 8:pos + 8 + length]
        crc, = struct.unpack_from(">I", png, pos + 8 + length)
        check(zlib.crc32(kind + chunk) == crc, f"{name} chunk CRC")
        if pos == 8:
            check(kind == b"IHDR" and struct.unpack(">IIBBBBB", chunk)
                  == (WIDTH, HEIGHT, 8, 2, 0, 0, 0), f"{name} format")
        if kind == b"IDAT":
            compressed.extend(chunk)
        pos += length + 12
        if kind == b"IEND":
            check(length == 0 and pos == len(png), f"{name} end")
            break
    else:
        raise ValueError(f"{name} missing IEND")

    raw = zlib.decompress(compressed)
    stride = WIDTH * 3
    check(len(raw) == (stride + 1) * HEIGHT, f"{name} raster")
    image = bytearray()
    previous = bytes(stride)
    for y in range(HEIGHT):
        offset = y * (stride + 1)
        kind = raw[offset]
        check(kind <= 4, f"{name} row filter")
        row = bytearray(raw[offset + 1:offset + 1 + stride])
        if kind:
            for i, delta in enumerate(row):
                left = row[i - 3] if i >= 3 else 0
                above = previous[i]
                if kind == 1:
                    predictor = left
                elif kind == 2:
                    predictor = above
                elif kind == 3:
                    predictor = (left + above) // 2
                else:
                    predictor = paeth(left, above, previous[i - 3] if i >= 3 else 0)
                row[i] = (delta + predictor) & 255
        image.extend(row)
        previous = row
    return image


def check_log(log, frames):
    lines = rows(log)
    check(len(lines) == frames + 6 and lines[-1] == PASS, f"{frames}-frame orbit summary")
    ordered(lines[:5], (
        "mode=NVIDIA_NVK_HARDWARE scene=orbital-dawn width=960 height=540 period=120",
        "WARNING: NVK is not a conformant Vulkan implementation, testing use only.",
        'name="GV11B Tegra (NVK GV11B)"',
        "selected=0 graphics_queue_family=0 depth_format=126 api=1.3.305",
        "geometry vertices=3576 mountain_triangles=440 spacecraft_triangles=1028",
    ))
    poses = []
    for frame, line in enumerate(lines[5:-1]):
        match = FRAME.fullmatch(line)
        check(match and int(match[1]) == frame, f"frame {frame} order and guards")
        poses.append(match.groups()[1:])
    check(len(set(pose[0] for pose in poses[:120])) == 120, "120 distinct poses")
    check(all(pose == poses[i % 120] for i, pose in enumerate(poses)), "repeated poses")
    return poses


def check_still(image, pose, guest):
    ppm = b"P6\n960 540\n255\n" + image
    check(digest(ppm) == guest["dawn.ppm"] == guest["cycle.ppm"] == guest["double.ppm"],
          "first and final original GPU readback PPMs")
    hash_value = 14695981039346656037
    minimum, maximum, bright, dark = 255, 0, 0, 0
    for r, g, b in zip(image[::3], image[1::3], image[2::3]):
        for component in (r, g, b, 255):
            hash_value = ((hash_value ^ component) * 1099511628211) & ((1 << 64) - 1)
        luma = (54 * r + 183 * g + 19 * b) >> 8
        minimum, maximum = min(minimum, luma), max(maximum, luma)
        bright += luma > 170
        dark += luma < 59
    check((f"{hash_value:016x}", *map(str, (minimum, maximum, bright, dark))) == pose,
          "RGB still matches opaque RGBA frame zero")
    return ppm


def capture(name, fingerprint):
    data = gzip.decompress((ROOT / (name + ".y4m.gz")).read_bytes())
    check(digest(data) == fingerprint and data.startswith(Y4M_HEADER), f"{name} capture")
    image = memoryview(data)[len(Y4M_HEADER):]
    size = HDMI_WIDTH * HDMI_HEIGHT
    check(len(image) == 3 * size // 2, f"{name} single I420 frame")
    return image[:size], image[size:5 * size // 4], image[5 * size // 4:]


def check_capture(label, image, w, h, planes):
    luma, cb, cr = planes
    scale = min(HDMI_WIDTH // w, HDMI_HEIGHT // h)
    ox, oy = (HDMI_WIDTH - w * scale) // 2, (HDMI_HEIGHT - h * scale) // 2
    total, worst = [0, 0, 0], [0, 0, 0]
    for y in range(h):
        sy = y * scale + oy + scale // 2
        for x in range(w):
            sx = x * scale + ox + scale // 2
            i = 3 * (y * w + x)
            r, g, b = image[i:i + 3]
            y709 = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255
            want = (round(16 + 219 * y709),
                    round(128 + 112 * (b / 255 - y709) / 0.9278),
                    round(128 + 112 * (r / 255 - y709) / 0.7874))
            chroma = sy // 2 * (HDMI_WIDTH // 2) + sx // 2
            got = (luma[sy * HDMI_WIDTH + sx], cb[chroma], cr[chroma])
            for c, (a, b) in enumerate(zip(got, want)):
                error = abs(a - b)
                total[c] += error
                worst[c] = max(worst[c], error)
    mean = tuple(round(error / (w * h), 3) for error in total)
    check(max(worst) <= 6 and all(error <= 3 * w * h for error in total),
          f"{label} capture YCbCr match, mean {mean}, peak {worst}")
    # Sample outside the centered triangle, clear of the scaled image boundary.
    if ox:
        for index, (plane, black) in enumerate(zip(planes, (16, 128, 128))):
            unit = 2 if index else 1
            pw, ph = HDMI_WIDTH // unit, HDMI_HEIGHT // unit
            for y in range(8, ph - 8, 8):
                for x in range(8, pw - 8, 8):
                    if x < ox // unit - 8 or x >= pw - ox // unit + 8 or (
                        y < oy // unit - 8 or y >= ph - oy // unit + 8
                    ):
                        check(abs(plane[y * pw + x] - black) <= 2, f"black margin in {label}")
    print(f"{label} HDMI Y/Cb/Cr mean {mean}, peak {tuple(worst)}.")


def check_preview(rgb, planes):
    luma, cb, cr = planes
    total = [0, 0, 0]
    for y in range(HEIGHT):
        for x in range(WIDTH):
            i = y * WIDTH + x
            j = 2 * y * HDMI_WIDTH + 2 * x
            area = (luma[j] + luma[j + 1] + luma[j + HDMI_WIDTH] + luma[j + HDMI_WIDTH + 1]) / 4
            yf, uf, vf = (area - 16) / 219, (cb[i] - 128) / 224, (cr[i] - 128) / 224
            red, blue = yf + 1.5748 * vf, yf + 1.8556 * uf
            green = (yf - 0.2126 * red - 0.0722 * blue) / 0.7152
            for c, value in enumerate((red, green, blue)):
                expect = max(0, min(255, round(value * 255)))
                total[c] += abs(expect - rgb[3 * i + c])
    check(all(error <= 3.5 * WIDTH * HEIGHT for error in total), "HDMI RGB preview")


def check_execs(lines, start, end, count):
    initial = next(i for i, line in enumerate(lines) if re.fullmatch(start, line))
    final = lines.index(end, initial)
    done = [int(match[1]) for line in lines[initial:final]
            if (match := re.match(r"Keruba render EXEC done=(\d+) channel=", line))]
    check(done == list(range(1, count + 1)), f"{end} has {count} consecutive EXEC completions")


def check_raw(source, tree, excerpt, fingerprints, guest, ppm, poses):
    check(tree == "tree " + (source / "source-tree").read_text().strip(), "original kernel tree")
    originals = {}
    for name, expected in fingerprints.items():
        raw = (source / name).read_bytes()
        check(digest(raw) == expected, f"original {name} digest")
        originals[name] = raw
    serial, dawn, hdmi = (originals[name] for name in SERIALS)
    check(hdmi.startswith(dawn) and serial.startswith(hdmi)
          and serial in (source / "live-first.rx").read_bytes(), "successive live serial prefixes")
    check(dawn.rstrip().endswith(f'{guest["dawn.ppm"]}  dawn.ppm'.encode()), "first still milestone")
    check(hdmi.rstrip().endswith(f'{guest["dawn.y4m"]}  dawn.y4m'.encode()), "HDMI still milestone")
    lines = rows(serial)
    ordered(lines, excerpt, exact=True)
    check_execs(lines, r"[0-9a-f]{64}  orbit109", "orbit-dawn-exit=0", 4)
    check_execs(lines, r"[0-9a-f]{64}  restored.y4m", "orbit-cycle-exit=0", 124)
    check_execs(lines, r"[0-9a-f]{64}  cycle.log", "orbit-double-exit=0", 244)

    for local, remote in (("cycle-109.log", "cycle.log"), ("double-109.log", "double.log"),
                          ("tri-109.y4m", "tri.y4m"), ("dawn-109.y4m", "dawn.y4m")):
        check(digest((source / local).read_bytes()) == guest[remote], f"original {local} digest")
    check((source / "orbit-109.ppm").read_bytes() == ppm, "pixel-identical original PPM")
    check(check_log((source / "cycle-109.log").read_bytes(), 121) == poses[:121],
          "independent 121-frame orbit matches")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify the committed kernel tree")
    parser.add_argument("--raw", type=Path, metavar="BOOT109", help="verify original captures")
    args = parser.parse_args()
    tree, lines, fingerprints, guest = read_record(args.git)
    ordered(lines, (
        "  orbit109", "orbit-dawn-exit=0", "mode=NVIDIA_NVK_HARDWARE scene=orbital-dawn",
        'name="GV11B Tegra (NVK GV11B)"', "frame=0 rgba_fnv1a64=", PASS, "  dawn.ppm",
        "  kms-present", "first blit checked_bytes=8294400 wrong_u64=0",
        "tri-present=0", "displayed 64x64", "HDMI restored", "  tri.y4m",
        "dawn-present=0", "displayed 960x540", "HDMI restored", "  dawn.y4m", "  restored.y4m",
        "EXEC done=124 ", "orbit-cycle-exit=0", "frame=120 rgba_fnv1a64=", PASS, "  cycle.ppm",
        "EXEC done=244 ", "orbit-double-exit=0", "frame=240 rgba_fnv1a64=", PASS, "  double.ppm",
    ))
    check(guest["restored.y4m"] == guest["/dev/hdmi-boot.y4m"], "boot HDMI restored")
    check(guest["orbit109"] == "da28bba96700f2330193c5174112897aed4f1009eefbc71e6adf8ab11bc30fb0"
          and guest["kms-present"] == "f4505c327b730bab0e16626662e8871a35db7cb7908729053c72d6aa6e9d1c60",
          "tested arm64 executable digests")
    log = (ROOT / "double-109.log").read_bytes()
    check(digest(log) == guest["double.log"], "241-frame log digest")
    poses = check_log(log, 241)
    still = rgb_png(PNGS[0], fingerprints[PNGS[0]])
    ppm = check_still(still, poses[0], guest)
    dawn = capture("dawn-109", guest["dawn.y4m"])
    check_capture("Orbital Dawn", still, WIDTH, HEIGHT, dawn)
    check_preview(rgb_png(PNGS[1], fingerprints[PNGS[1]]), dawn)
    triangle = (ROOT / "../nvk/triangle-109.ppm").read_bytes()
    header = b"P6\n64 64\n255\n"
    check(triangle.startswith(header) and digest(triangle) == guest["tri.ppm"], "original triangle image")
    check_capture("Triangle", triangle[len(header):], 64, 64, capture("tri-109", guest["tri.y4m"]))
    if args.raw:
        check_raw(args.raw, tree, lines, fingerprints, guest, ppm, poses)
    print("120 distinct poses, 241 successful frames, exact PPM and HDMI restoration checked.")


if __name__ == "__main__":
    main()
