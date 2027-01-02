#!/usr/bin/env python3
"""Replay the Boot 177 live HDMI transfer, including its rejected tail."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import re
from statistics import median
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
ZIP = "e2ecf1cc38baa9a8dfb2119911ed367c8a5a1016681112cd4cb27136288a0758"
TREES = {
    "source-tree": "eab38d510fbc3809e799241b2efab26e706348b2",
    "desktop-tree": "0ac58fcf5635b3b68dd5b87a0346524897529b20",
    "console-tree": "cb800d561dea451e269709c48a41077b67c34870",
    "display-tree": "a11c493254afb22a002f7b92672e80d54adae379",
}
ARCHIVES = {
    "logs": "c55c4fc4e214f6db8dc65890133c9f708b600e168f2115f63fd79b29bbe9fe65",
    "desklogs": "516a8b4d3aaf347b2c703b5f2537d720faf267a38cf7c07b65172654538275af",
    "showcase": "f383aaa961d6bc326f79f9eb65cf23af43c37a5cd9f4ad143811a5184aadedbc",
}
WIRE = "741a6d83713b61951d5dc82c8fea2eafc1df839a0552cf039d1c1df5267c6178"
STATS = "2469dece4a3ac460b879fd0816c60fc5718f27554df70052ce9b35d2625869fc"
SENDER = "e9eb258cf23fdea45b658948c7a5e03544999dd2d245d900e9ebbe72bab55fd6"
STOP = "ERROR Display stream ended: incomplete or trailing display data"
STILL = "5040201cede062e93dd2e8586a664ee68adf7d141e46b99f1e664da541927653"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
POSTBOOT = "befd481746b897b51c906ee437a2b580e34fcb2d4bdb033b25b20098a710149b"
GUARDS = "6281cb04de177fa38665c74ccbd6a38528bd570f20b53faaf4e69443e570090d"
HEADER = b"YUV4MPEG2 W1920 H1080 F%d:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
FRAME = 6 + 1920 * 1080 * 3 // 2
PATCHES = ((160, 120), (1115, 132), (160, 650), (1115, 650))
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
TIDE_HASH = "4cdf3a10ab90e3d9"
APP_IDS = {
    "org.freedesktop.weston.wayland-terminal": "term",
    "org.keruba.Tide": "tide",
    "com.github.glmark2.glmark2": "jelly",
}


class TruncatedStream(Exception):
    """A valid Zstandard prefix ended before the stream end marker."""


def require(ok, label):
    if not ok:
        raise ValueError(label)


def digest_file(path):
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def ordered(text, *markers):
    end = 0
    for marker in markers:
        match = re.search(marker, text[end:], re.M)
        require(match, f"missing or out-of-order marker {marker}")
        end += match.end()


def y4m_frames(stream):
    from compression.zstd import ZstdDecompressor

    decoder = ZstdDecompressor()
    buf = bytearray()
    header = HEADER % 8
    needs_header = True
    for chunk in iter(lambda: stream.read(65536), b""):
        require(not decoder.eof, "data after the Zstandard stream")
        while True:
            buf.extend(decoder.decompress(chunk, 256 * 1024))
            chunk = b""
            if needs_header and len(buf) >= len(header):
                require(buf.startswith(header), "wire Y4M header")
                del buf[:len(header)]
                needs_header = False
            while not needs_header and len(buf) >= FRAME:
                require(buf.startswith(b"FRAME\n"), "wire frame marker")
                yield bytes(buf[:FRAME])
                del buf[:FRAME]
            if decoder.needs_input or decoder.eof:
                require(not decoder.unused_data, "unconsumed compressed input")
                break
    require(not needs_header, "missing wire header")
    if not decoder.eof:
        require(b"FRAME\n".startswith(buf[:6]), "invalid final partial frame marker")
        raise TruncatedStream(len(buf))
    require(not buf, "unconsumed Y4M data at end of a complete Zstandard stream")


def receiver_stats(root):
    data = (root / "wire177.stats").read_bytes()
    require(sha256(data).hexdigest() == STATS, "receiver stats digest")
    lines = data.decode("ascii").splitlines()
    require(len(lines) == 497 and lines[-1] == STOP, "496 delivered frames and terminal receiver error")
    arrivals, hashes = [], []
    for i, line in enumerate(lines[:-1]):
        m = re.fullmatch(r"(\d+) (\d+) ([0-9a-f]{64})", line)
        require(m and int(m[1]) == i, "contiguous receiver frame indices")
        arrivals.append(int(m[2]))
        hashes.append(m[3])
    gaps = [b - a for a, b in zip(arrivals, arrivals[1:])]
    require(arrivals[0] == 13 and arrivals[-1] - arrivals[0] == 118381149 and
            (min(gaps), median(gaps), max(gaps)) == (3909, 153155, 2818293), "receiver arrival timings")
    return hashes


def wire_checks(root):
    path = root / "wire177.y4m.zst"
    require(digest_file(path) == WIRE, "wire capture digest")
    expected = receiver_stats(root)
    seen, regions, changes, still_terminal = set(), [set() for _ in PATCHES], [], []
    previous = None
    count = 0
    with path.open("rb") as stream:
        try:
            for count, frame in enumerate(y4m_frames(stream), 1):
                digest = sha256(frame).hexdigest()
                require(count <= len(expected) and digest == expected[count - 1], f"wire frame {count - 1} SHA-256")
                seen.add(digest)
                y = frame[6:]
                # Sample every eighth luma row and column in each 640 x 320 region.
                now = [b"".join(y[row * 1920 + x:row * 1920 + x + 640:8]
                                for row in range(top, top + 320, 8)) for x, top in PATCHES]
                for region, sample in zip(regions, now):
                    region.add(sample)
                if previous is not None:
                    changes.append([sum(abs(a - b) >= 4 for a, b in zip(p, q)) for p, q in zip(previous, now)])
                    still_terminal.append(previous[0] == now[0])
                previous = now
        except TruncatedStream as error:
            require(error.args == (2752512,) and count == len(expected), "expected truncated tail after frame 495")
        else:
            raise ValueError("decoder accepted a stream recorded as truncated")
    require(len(seen) == 233 and [len(region) for region in regions] == [12, 199, 99, 34],
            "distinct wire frames and luma samples")
    require([sum(n >= 35 for n in values) for values in zip(*changes)] == [3, 198, 160, 34],
            "per-region motion transitions")
    together = [i for i, row in enumerate(changes, 1) if row[0] == 0 and min(row[1:]) >= 35]
    require(len(together) == 18 and together[0] == 336 and together[-1] == 354
            and all(still_terminal[i - 1] for i in together), "overlapping client motion")
    for i, name in ((341, "wayland-on-the-wire.y4m"), (495, "three-live.y4m")):
        with (root / name).open("rb") as still:
            require(still.readline() == HEADER % 8 and sha256(still.read(FRAME + 1)).hexdigest() == expected[i],
                    f"archived preview matches frame {i}")


def read_logs(root, serial):
    logs = {}
    for label, digest in ARCHIVES.items():
        name = f"{label}-177.tgz"
        packed = (root / name).read_bytes()
        require(sha256(packed).hexdigest() == digest and f"{digest}  {name}" in serial, f"{label} archive digest")
        with tarfile.open(fileobj=io.BytesIO(packed), mode="r:gz") as archive:
            for member in archive.getnames():
                require(re.fullmatch(r"[a-z0-9]+\.log", member) and member[:-4] not in logs, "unique log names")
                with archive.extractfile(member) as stream:
                    data = stream.read()
                tag = member[:-4]
                loose = root / f"{tag}-177.log"
                require(not loose.exists() or loose.read_bytes() == data, f"{tag} loose log")
                logs[tag] = data.decode("utf-8", errors="replace")
    require(len(logs) == 23, "23 archived logs")
    return logs


def windows(log):
    def visit(node):
        if node.get("pid"):
            label = "cube" if node.get("name") == "vkcube" else APP_IDS.get(node.get("app_id"))
            yield label, tuple(node["rect"][key] for key in ("x", "y", "width", "height"))
        for child in node["nodes"] + node["floating_nodes"]:
            yield from visit(child)

    return dict(visit(json.loads(log)))


def clients(logs):
    require(logs["trio"].rstrip().endswith("PASS Sway Vulkan and OpenGL ES, CUDA=1 HDMI_capture=0"),
            "all three showcase clients finished")
    require(RENDERER in logs["gpugl"] and "[jellyfish] duration=60: FPS: 9 " in logs["gpugl"]
            and logs["gpugl"].rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark"), "hardware GLES completion")
    vk = logs["gpuvk"]
    require("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu" in vk
            and vk.count("wl_surface#3.attach(wl_buffer#") == 420 and vk.count("wl_surface#3.commit(") == 421
            and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), "hardware Vulkan completion")
    ordered(logs["gputide"], "^wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms=41769$",
            "^loop=pass unique_phases=120 repeated_frames=120 comparison=bytes$",
            rf"^PASS tide frames=240 rgba=960x540 elapsed_s=40\.730 stream_fnv1a64={TIDE_HASH} guards=pass alpha=pass$")
    require(windows(logs["gpubefore"]) == {"term": (8, 37, 1904, 1035)}
            and windows(logs["gputogether"]) == {"term": (8, 8, 949, 529), "cube": (8, 572, 949, 500),
                                                 "tide": (963, 37, 949, 500), "jelly": (963, 572, 949, 500)}
            and windows(logs["gpuafter"]) == {"term": (8, 8, 1904, 1064)}, "showcase IPC window geometry")
    sway = logs["liveswaylog"]
    require(json.loads(logs["liveversionjson"])["human_readable"] == "1.10.1" and RENDERER in sway
            and sorted(i["type"] for i in json.loads(logs["liveinputsjson"])) == ["keyboard", "pointer"],
            "hardware Sway session and serial input seat")
    require(len(re.findall(r"Transaction .* timed out", sway)) == 6
            and re.findall(r"event processing lagging behind by (\d+)ms", sway) == ["73"],
            "recorded Sway and input warnings")


def raw(root):
    for name, expected in TREES.items():
        require((root / name).read_text().strip() == expected, name)
    for kind, menu in (("in", 8), ("out", 1)):
        text = (root / f"menu177-{kind}.txt").read_text()
        require(re.search(rf"^selected {menu} after matching both entries ", text, re.M)
                and re.search(rf"^confirmed {menu} at \d+ ns$", text, re.M), "CBoot selection and confirmation")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    about = (root / "ABOUT.txt").read_text()
    require(f"{SENDER}  display-capture" in serial and "Display binaries built from e3db700c." in about,
            "recorded capture binary and display source")
    require("120 second Dropbear limit" in about and "still over serial after the timeout" in about,
            "recorded session limit and serial still order")
    logs = read_logs(root, serial)
    clients(logs)
    require(logs["stop"].splitlines() == ["Max duration reached"], "Dropbear session limit")
    require(logs["beforetty"].strip() and logs["beforetty"] == logs["aftertty"], "serial terminal settings restored")
    ordered(serial, "^Keruba vda NVMe guarded blocks=31744 read_only=false$", "^Keruba console ready$",
            "^Saved HDMI still ", "^Keruba console keys=124 pointer=0 stills=1$",
            "^seat-exit=0$", "Max duration reached", "^tty-restored$", rf"^{BOOT}  post\.y4m$",
            "^Keruba HDMI frames=500 .* late=1 stop=Ok\\(\\(\\)\\)$", "^Keruba SMP outstanding_at_stop=0$",
            "^Keruba SMP parked=7 ", r"^Keruba NVMe root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    for name, expected in (("snap1", STILL), ("post", BOOT)):
        frame = (root / f"{name}-177.y4m").read_bytes()
        require(frame.startswith(HEADER % 60 + b"FRAME\n") and
                len(frame) == len(HEADER % 60) + FRAME and sha256(frame).hexdigest() == expected
                and f"{expected}  {name}.y4m" in serial, f"{name} exact HDMI still")
    require(f"{BOOT}  /dev/hdmi-boot.y4m" in serial, "post still equals boot picture")
    post = (root / "postboot-ubuntu.txt").read_bytes()
    require(sha256(post).hexdigest() == POSTBOOT and f"guard_sha256={GUARDS}".encode() in post
            and b"FIEMAP matched all 31746 pages on nvme including both guards" in post
            and b"Pass 5: Checking group summary information" in post, "Ubuntu extent, guards and ext4 check")
    wire_checks(root)


def receipt():
    return (
        "boot=177 kernel=e32acf1c display=e3db700c desktop=b341e9d2 console=dc0a3d3f menu_in=8 menu_out=1\n"
        "live_loopback=1920x1080_I420_BT709 nominal_hz=8 transport=SSH compression=Zstandard\n"
        "connection_limit_s=120 receiver_frames=496 all_frame_hashes_match=yes decoder_rejects_truncated_tail=yes\n"
        "wire_elapsed_us=118381149 arrival_gap_median_us=153155 arrival_gap_max_us=2818293 partial_frame_bytes=2752512\n"
        "wire_unique_frames=233 roi_distinct=12,199,99,34 roi_motion_transitions=3,198,160,34\n"
        "joint_motion_transitions=18/495 terminal_roi_stable=yes first_end_index=336 last_end_index=354\n"
        "trio cuda=1 showcase_capture=0 cube_attaches=420 gles_reported_fps=9 client_completion=pass\n"
        "tide_frames=240 commits=240 callbacks=240 releases=240 render_s=40.730 wayland_ms=41769\n"
        f"tide_stream_fnv1a64={TIDE_HASH} phases=120 repeats=120 comparison=bytes\n"
        "console_serial_stills=1 keys=124 pointer=0 exit=0 tty_restored=yes\n"
        "sway_transaction_timeouts=6 libinput_delays=1 maximum_delay_ms=73 hdmi_kernel_late=1\n"
        "post_HDMI=boot nvme_stop=ok ubuntu_fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"wire_zstd_sha256={WIRE}\nreceiver_stats_sha256={STATS}\npost_serial_still_sha256={STILL}\nrestored_sha256={BOOT}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "receipt.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            require(digest_file(args.raw) == ZIP, "sealed Boot 177 ZIP digest")
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    except (OSError, ValueError, ImportError, KeyError, EOFError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 177 live display receipt" + (" and all 496 frame hashes" if args.raw else ""))


if __name__ == "__main__":
    main()
