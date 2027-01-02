"""Check physical Xavier NVK serial excerpts and exact triangle image data."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import struct
import subprocess
import zlib

ROOT = Path(__file__).parent
REVISIONS = {108: "962c61d", 109: "97ff3a9"}
PPM = "triangle-109.ppm"
PNG = "first-nvk-triangle.png"
RECORDINGS = {
    108: ("first-serial.bin",),
    109: ("first-three-triangles.bin", "first-nvk-pixels.bin", PPM, PNG),
}
SIDE = 64
SCALE = 8
CLEAR = bytes.fromhex("09111d")
WARM = bytes.fromhex("e1573b")
COOL = bytes.fromhex("38b2c8")
PASS = "NVIDIA_NVK_HARDWARE PASS"
COUNTS = "triangle_pixels=864 clear_pixels=3232 pixel_mismatches=0 guard_bytes=1152 guard_errors=0"
WARNING = "WARNING: NVK is not a conformant Vulkan implementation, testing use only."


def check(ok, name):
    if not ok:
        raise ValueError(name)


def ordered(lines, expected, *, exact=False):
    rows = iter(lines)
    for pattern in expected:
        found = any(row == pattern for row in rows) if exact else any(
            pattern in row for row in rows
        )
        check(found, f"missing or out of order: {pattern}")


def read(boot, git, original):
    tree, *rows = (ROOT / f"board-{boot}.txt").read_text().splitlines()
    check(re.fullmatch(r"tree [0-9a-f]{40}", tree), "source tree")
    if git:
        target = subprocess.check_output(
            ["git", "rev-parse", REVISIONS[boot] + "^{tree}"], cwd=ROOT, text=True
        ).strip()
        check(tree == f"tree {target}", f"revision {boot}")
    if original:
        check(tree == "tree " + (original / "source-tree").read_text().strip(),
              f"original source tree for boot {boot}")

    fingerprints, recordings = {}, {}
    for name in RECORDINGS[boot]:
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", rows.pop(0))
        check(match, f"SHA-256 of {name}")
        fingerprints[name] = match[1]
        if original:
            raw = (original / name).read_bytes()
            check(sha256(raw).hexdigest() == match[1], f"original digest of {name}")
            recordings[name] = raw
    if original:
        serial = recordings[RECORDINGS[boot][0]]
        ordered([line.rstrip() for line in serial.decode("utf-8", errors="replace").splitlines()],
                rows, exact=True)
        if boot == 109:
            initial = recordings["first-nvk-pixels.bin"]
            check(serial.startswith(initial) and initial.rstrip().endswith(PASS.encode()),
                  "first successful draw serial prefix")
            end = b"same-as-first\r\n"
            check(serial.endswith(end) and serial.count(b"\r\n" + end) == 2,
                  "three-run serial recording ends after the second comparison")
            check(serial in (original / "live-first.rx").read_bytes(), "live serial bytes")
    return rows, fingerprints


def check_ppm(ppm):
    header = b"P6\n64 64\n255\n"
    check(ppm.startswith(header) and len(ppm) == len(header) + SIDE * SIDE * 3, "PPM layout")
    image = ppm[len(header):]
    covered = 0
    for y in range(SIDE):
        for x in range(SIDE):
            # Pixel centers in half-pixel units relative to vertex (8, 8).
            dx, dy = 2 * x - 15, 2 * y - 15
            inside = dx > 0 and dy > 0 and 3 * dx + 4 * dy < 288
            covered += inside
            color = (WARM if (x // 8 + y // 8) % 2 == 0 else COOL) if inside else CLEAR
            offset = 3 * (y * SIDE + x)
            check(image[offset:offset + 3] == color, f"RGB at ({x}, {y})")
    check(covered == 864 and SIDE * SIDE - covered == 3232, "triangle coverage")
    return image


def paeth(left, above, diagonal):
    value = left + above - diagonal
    return min((left, above, diagonal), key=lambda a: abs(value - a))


def check_png(png, image):
    signature = b"\x89PNG\r\n\x1a\n"
    check(png.startswith(signature), "PNG signature")
    size = SIDE * SCALE
    pos = len(signature)
    compressed = bytearray()
    while pos < len(png):
        length, kind = struct.unpack_from(">I4s", png, pos)
        data = png[pos + 8:pos + 8 + length]
        checksum, = struct.unpack_from(">I", png, pos + 8 + length)
        check(zlib.crc32(kind + data) == checksum, f"PNG chunk CRC {kind!r}")
        if pos == len(signature):
            check(kind == b"IHDR" and struct.unpack(">IIBBBBB", data)
                  == (size, size, 8, 2, 0, 0, 0), "PNG layout")
        if kind == b"IDAT":
            compressed.extend(data)
        pos += length + 12
        if kind == b"IEND":
            check(length == 0 and pos == len(png), "PNG end")
            break
    else:
        raise ValueError("PNG IEND missing")

    raster = zlib.decompress(compressed)
    stride = size * 3
    check(len(raster) == size * (stride + 1), "PNG raster size")
    previous = bytes(stride)
    for y in range(size):
        offset = y * (stride + 1)
        filter_type = raster[offset]
        check(filter_type <= 4, f"PNG filter {filter_type}")
        row = bytearray(raster[offset + 1:offset + 1 + stride])
        for i, delta in enumerate(row):
            left = row[i - 3] if i >= 3 else 0
            above = previous[i]
            if filter_type == 1:
                predictor = left
            elif filter_type == 2:
                predictor = above
            elif filter_type == 3:
                predictor = (left + above) // 2
            elif filter_type == 4:
                predictor = paeth(left, above, previous[i - 3] if i >= 3 else 0)
            else:
                predictor = 0
            row[i] = (delta + predictor) & 255
        start = y // SCALE * SIDE * 3
        expected = b"".join(image[i:i + 3] * SCALE for i in range(start, start + SIDE * 3, 3))
        check(row == expected, f"PNG nearest-neighbor row {y}")
        previous = row


def check_108(rows):
    ordered(rows, (
        "EXEC channel=2 pushes=1 first=0x3ffffc4000/7436",
        "GR EXEC FIFO/GR/channel/engine fault=[0, 80000,",
        "GR method/lo/hi/MME=[102310, 419ea8, 0, 35c]",
        "FECS host/status/current/new=[20000, 140,",
        "EXEC failed Execute(Fault)",
        "ioctl=0xc0286452 result=Err(5)",
        "nvk-status=2",
        WARNING,
        "vkCreateDevice(gpu->physical, &info, NULL, &gpu->dev) failed (VkResult -4)",
        "EXEC done=1 channel=2", "draw 1 PASS",
        "EXEC done=2 channel=1", "draw 2 PASS",
        "EXEC done=3 channel=2", "draw 3 PASS",
        "render-check PASS", "switched=0",
    ))
    check(PASS not in rows, "no boot 108 NVK pass")


def check_109(rows, image, ppm_digest):
    attempts = []
    for run, (status, guest_file) in enumerate(
        (("nvk-status=0", "tri.ppm"), ("repeat=2 rc=0", "tri2.ppm"),
         ("repeat=3 rc=0", "tri3.ppm")), 1
    ):
        for done, (channel, push) in enumerate(
            ((2, "0x3ffffc4000/7436"), (2, "0x3ffff18000/172"),
             (1, "0x3ffffc6000/48"), (2, "0x3ffff99000/1300")), 1
        ):
            attempts.extend((f"EXEC channel={channel} pushes=1 first={push}",
                             f"EXEC done={done} channel={channel} token="))
        attempts.append(status)
        if run == 1:
            attempts.extend(("mode=NVIDIA_NVK_HARDWARE", WARNING, "selected=0 graphics_queue_family=0"))
            for x, y in ((12, 12), (20, 12), (55, 8), (32, 32), (63, 63)):
                offset = 3 * (y * SIDE + x)
                attempts.append(f"pixel=({x},{y}) rgba={image[offset:offset + 3].hex()}ff")
        attempts.extend((COUNTS, PASS, f"{ppm_digest}  {guest_file}"))
        if run > 1:
            attempts.append("same-as-first")
    ordered(rows, attempts)
    check(rows.count(PASS) == 3 and rows.count(COUNTS) == 3 and rows.count("same-as-first") == 2,
          "three complete passes with two matching repeats")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify both committed source trees")
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT108", "BOOT109"),
                        help="verify the excerpts against the original boot directories")
    args = parser.parse_args()
    old, new = [read(boot, args.git, raw)
                for boot, raw in zip(REVISIONS, args.raw or (None, None))]
    old_rows, _ = old
    new_rows, digests = new

    for suffix in ("  nvk-runtime.tgz", "  nvk/bin/nvk-triangle"):
        old_line, = [line for line in old_rows if line.endswith(suffix)]
        check(old_line in new_rows, f"same {suffix.strip()}")
    old_candidate, = [line for line in old_rows if line.startswith("candidate=0")]
    check(old_candidate in new_rows and 'driver_id=24 driver="NVK"' in old_candidate
          and 'info="Mesa 25.0.7-2+deb13u1"' in old_candidate, "same Debian NVK driver and GV11B")

    ppm = (ROOT / PPM).read_bytes()
    png = (ROOT / PNG).read_bytes()
    check(sha256(ppm).hexdigest() == digests[PPM], "original PPM checksum")
    check(sha256(png).hexdigest() == digests[PNG], "PNG checksum")
    image = check_ppm(ppm)
    check_png(png, image)
    check_108(old_rows)
    check_109(new_rows, image, digests[PPM])
    print("Boot 108 diagnostics and three boot 109 hardware passes checked.")
    print("All 4,096 PPM pixels and the 8× nearest-neighbor PNG verified.")


if __name__ == "__main__":
    main()
