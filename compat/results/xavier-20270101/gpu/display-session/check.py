#!/usr/bin/env python3
"""Replay the Xavier display controller's recovery and live-session receipts."""
import argparse
from hashlib import sha256
import importlib.util
from pathlib import Path
import re
from statistics import median
import sys
import zipfile

HERE = Path(__file__).resolve().parent
KERNEL_TREE = "eab38d510fbc3809e799241b2efab26e706348b2"
CONSOLE_TREE = "cb800d561dea451e269709c48a41077b67c34870"
GUARDS = "6281cb04de177fa38665c74ccbd6a38528bd570f20b53faaf4e69443e570090d"
BOOT_RECORDS = {
    178: (
        "fb8d310baef02d429ed13625eaa775dc1b9a3a9c330ae52a6d1963c442e3471d",
        "817747cff915d8f1fcd75c8d4c62efb990993f5d",
        "127bcaba29178b16b54e98d5ff31bee4a4de0198ba06f27429d5eee7871278ad",
    ),
    179: (
        "49a5ad62da041eadfe787adacebdd25f74e159c59eec99ba96e02203564a6556",
        "68443b7d588c891b41c38303a5dd7a4d99ab8e44",
        "105bf3b18b294503bb8102476b112f86b3df69e252422b2b479bb854bbf454b4",
    ),
    180: (
        "a32ca7552fa1733465d131f6ee6cba99ee229211c383d65bd76bf800a8b197d0",
        "0d914e284c3d8476ad05562e23d46285bbe8fbf2",
        "30a0322ed7134a8600f05d4366990fa8310a7f4bf012174840c82dd2c3f67c61",
    ),
}
INSTALLED = {
    "/usr/local/bin/keruba-desktop": "b3595b555825a240ffcc7186101b568f95172f19c8d19d38142b4ae6aa5cf034",
    "/usr/local/share/keruba-desktop/SHA256SUMS": "aa87eaddbaf53e339a2aaa80f8baa284f1c8f03774772e6b9f1c8036b7953888",
    "/usr/local/share/keruba-desktop/keruba-seat": "938544557bbe11da00427605a5d4c0dd866969ea5bd6df7d0328d1f92908ba31",
    "/usr/local/share/keruba-desktop/coldplug.sh": "17eed97a98763119d674733150d4f5b4484e7f59e7a255a1261e49cc348cc17f",
}
WIRE_179 = "389a6adb822ab7d40aaafec0ce00070c9ead6bf7b3e1761f03f4347b9a458302"
STATS_179 = "b8b23956e7edb30bb0450d34805e30b9a8c6e0abb791e1ac9e312c4e5d146636"
STILLS_179 = {
    305: ("check-trio", "c4c248664f8e1a5f650fb6ac2cad23a046101fa307422e4f2313336c6ff95302"),
    701: ("client-results", "f20eedb0d24de9d5c48c4c0ad32a9be9c644c0e66e2133c572a1d826eff144c1"),
    858: ("terminals-live", "27c0fc0b143fb183e475ab6679110c8721ee76481fdca1b1bd01602c03a2b29a"),
}
WIRE_180 = "ada7886c52b70378679d25a13a0c9a0176f45eeab2367fefa425d083a7de2294"
STATS_180 = "693fdaa4e1f595624aa0b9432f51dc05526fa3f3f56c5a54b5f13bd7a183120a"
UI_180 = "8afe751a4f9126e28a474dcb0b31601bd076df7ed0716d80cee4fb8a06a0ad6a"
APP_STILL = "6a81f7d73a1d44a2cadfd2d94ec34ab4db4d56b03d5104ac6dc401e176069686"
STILLS_180 = {
    186: ("desktop-180", "cd1c162d8018f2c095c313054197fdf541046119996940c4f642e545ba8af6be"),
    189: ("live-wayland", "6713da53c98eaf573d0af37ce7ecbf70664248199fa69fb3fa7ac8bd0f3aed22"),
    191: ("app-preview", "dcb1b9cc12cd5de2e7df3d4a9694bc04596ccaba917e1bb431fb42c4fa7f17b1"),
    496: ("all-three-pass", "a8ddf47e1215415dda2cb004ce646ec26c02031d1b067ea2318e14ee3cb0c29a"),
    540: ("second-terminal", "4bbc516b192e30fefcf50c83ba06482c19e5a2fd34a107ecbe99f400feb06088"),
}
PATCHES = ((160, 120), (1115, 132), (160, 650), (1115, 650))
IP_LEASE = r"(?m)^\s+inet [\d.]+/\d+ .*\beth0\b"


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


def decoder():
    sys.dont_write_bytecode = True
    source = HERE.parents[3] / "xavier/display/decode.py"
    spec = importlib.util.spec_from_file_location("keruba_display_decode", source)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def boot_record(root, boot):
    _, source, post_digest = BOOT_RECORDS[boot]
    for name, expected in (("source-tree", KERNEL_TREE), ("console-tree", CONSOLE_TREE), ("display-tree", source)):
        require((root / name).read_text().strip() == expected, f"Boot {boot} {name}")
    initial = (root / "first-serial.rx").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    ordered(initial, r'\[1\]: "primary kernel"', r'\[8\]: "Keruba desktop"', "Selected option: 8")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    ordered(serial, "^Keruba vda NVMe guarded blocks=31744 read_only=false$", "^Keruba eth0 DHCPv4 started$",
            "^Keruba SMP online=8$", "^xavier-ext4: marker persisted$",
            r"^Keruba HDMI frames=\d+ .*stop=Ok\(\(\)\)$", "^Keruba SMP outstanding_at_stop=0$",
            "^Keruba SMP parked=7 ", r"^Keruba NVMe root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    post = (root / "postboot-ubuntu.txt").read_bytes()
    require(sha256(post).hexdigest() == post_digest, f"Boot {boot} Ubuntu readback digest")
    post = post.decode("utf-8", errors="replace")
    require(f"guard_sha256={GUARDS}" in post
            and "FIEMAP matched all 31746 pages on nvme including both guards" in post
            and "Pass 5: Checking group summary information" in post and "desktop root checked" in post
            and all(f"exact {path} {digest}" in post for path, digest in INSTALLED.items()),
            f"Boot {boot} Ubuntu extent, guards, ext4 and payload readback")
    return serial, (root / f"wire{boot}.peer").read_text()


def replay_178(root):
    serial, peer = boot_record(root, 178)
    ordered(peer, "^STATUS Booting Alpine on eight cores", "^STATUS Checking the desktop, network and SSH tools",
            "^STATUS Closing Wayland and restoring HDMI", "^STATUS Returning the Xavier to Ubuntu",
            "^STATUS Ubuntu is back online$", r"^ERROR Unexpected kernel or Xavier address\.$")
    ordered(serial, r"uname -a;ip -4 addr;sha256sum", r"^Linux keruba 6\.12\.121-keruba ",
            r"^Keruba HDMI frames=1 .* late=0 stop=Ok\(\(\)\)$", "^Keruba power down$")
    require(not re.search(IP_LEASE, serial) and "Keruba console ready" not in serial
            and "STATUS Connecting the HDMI feed" not in peer and "READY" not in peer.splitlines(),
            "preflight stopped before a leased address, viewer or keyboard")
    wire = root / "wire178.y4m.zst"
    if wire.exists():
        with wire.open("rb") as stream:
            require(not stream.read(1), "empty attempted Boot 178 wire capture")
    stats = root / "wire178.stats"
    if stats.exists():
        require(stats.read_text().splitlines() == ["ERROR Display stream ended: incomplete or trailing display data"],
                "loose receiver record has no frames")


def arrivals(root, boot, digest, frames, gaps):
    raw = (root / f"wire{boot}.stats").read_bytes()
    require(sha256(raw).hexdigest() == digest, "receiver metrics digest")
    rows = raw.decode("ascii").splitlines()
    require(len(rows) == frames, "complete receiver frame count")
    times, hashes = [], []
    for i, row in enumerate(rows):
        match = re.fullmatch(r"(\d+) (\d+) ([0-9a-f]{64})", row)
        require(match and int(match[1]) == i, f"receiver frame index {i}")
        times.append(int(match[2]))
        hashes.append(match[3])
    deltas = [b - a for a, b in zip(times, times[1:])]
    require((times[-1] - times[0], min(deltas), median(deltas), max(deltas)) == gaps,
            "received elapsed time and frame gaps")
    return hashes


def video(root, boot, *, half, wire, stats, timing, frames, distinct, region, movement, together, stills):
    decode = decoder()
    width, scale = (960, 2) if half else (1920, 1)
    stride = 8 // scale
    patch_w, patch_h = 640 // scale, 320 // scale
    expected = arrivals(root, boot, stats, frames, timing)
    path = root / f"wire{boot}.y4m.zst"
    require(digest_file(path) == wire, "wire SHA-256")
    seen, rois, moves = set(), [set() for _ in PATCHES], [0] * len(PATCHES)
    overlaps, previous, count = [], None, 0
    with path.open("rb") as stream:
        for count, frame in enumerate(decode.frames(stream.read, half=half), 1):
            digest = sha256(frame).hexdigest()
            require(count <= len(expected) and digest == expected[count - 1], f"frame {count - 1} SHA-256")
            seen.add(digest)
            pixels = frame[6:]
            now = [b"".join(pixels[row * width + x:row * width + x + patch_w:stride]
                            for row in range(y, y + patch_h, stride))
                   for x, y in ((x // scale, y // scale) for x, y in PATCHES)]
            for values, patch in zip(rois, now):
                values.add(patch)
            if previous is not None:
                changes = [sum(abs(a - b) >= 4 for a, b in zip(old, new)) for old, new in zip(previous, now)]
                moves = [total + (n >= 35) for total, n in zip(moves, changes)]
                if changes[0] == 0 and all(n >= 35 for n in changes[1:]):
                    require(previous[0] == now[0], "terminal ROI did not match exactly")
                    overlaps.append(count - 1)
            previous = now
    require(count == frames and len(seen) == distinct and list(map(len, rois)) == region and moves == movement,
            "complete checksummed stream and motion counts")
    require(overlaps and (len(overlaps), overlaps[0], overlaps[-1]) == together, "simultaneous motion")
    for i, (name, image) in stills.items():
        with (root / f"{name}.y4m").open("rb") as stream:
            require(stream.readline() == (decode.HALF_HEADER if half else decode.HEADER)
                    and sha256(stream.read()).hexdigest() == expected[i], f"selected wire frame {i}")
        require(digest_file(root / f"{name}.png") == image, f"frame {i} PNG digest")


def connected(serial, peer):
    ordered(peer, "^STATUS Checking the desktop and SSH tools", "^STATUS Unpacking Mesa, Sway and CUDA into RAM",
            "^STATUS Waiting for the Xavier Ethernet lease", "^STATUS Connecting the HDMI feed",
            "^STATUS Starting the GPU and Wayland keyboard", "^STATUS Connected to Keruba$", "^READY$",
            "^STATUS Closing Wayland and restoring HDMI", "^STATUS Returning the Xavier to Ubuntu",
            "^STATUS Ubuntu is back online$")
    require(re.search(IP_LEASE, serial) and "ERROR " not in peer, "lease and successful controller session")


def replay_179(root):
    serial, peer = boot_record(root, 179)
    connected(serial, peer)
    ordered(serial, "^Keruba console ready$", "^Keruba console keys=57 pointer=4 stills=0$",
            r"^Keruba GPU CE2 stream closed=960 .*data_and_guards=true$", "^seat-exit=0$", "^viewer-exit=0$",
            r"^Keruba HDMI frames=912 .* late=9 stop=Ok\(\(\)\)$")
    video(root, 179, half=True, wire=WIRE_179, stats=STATS_179,
          timing=(154504666, 1012, 147043.5, 3259435), frames=911, distinct=496, region=[19, 396, 119, 121],
          movement=[8, 398, 301, 108], together=(54, 291, 352), stills=STILLS_179)


def replay_180(root):
    serial, peer = boot_record(root, 180)
    connected(serial, peer)
    ordered(serial, "^Keruba console ready$", "^Keruba console keys=28 pointer=0 stills=0$",
            r"^Keruba GPU CE2 stream closed=949 .*data_and_guards=true$", "^seat-exit=0$", "^viewer-exit=0$",
            r"^Keruba HDMI frames=604 .* late=4 stop=Ok\(\(\)\)$")
    details = (root / "ABOUT.txt").read_text()
    require("UI source ff7a6535, display and controller at ccac000f" in details
            and "Instrumented test build" in details and "offscreen" in details, "AppKit test provenance")
    ui = root / "ui.log"
    require(digest_file(ui) == UI_180 and (root / "ui.err").read_bytes() == b"", "AppKit UI event log")
    ordered(ui.read_text(), r"^0\.492 view offline Offline ", r"^0\.493 click boot$",
            "status Waiting for the Xavier Ethernet lease", "status Receiving video · Waiting for keyboard",
            r"^91\.013 status Live$", r"^94\.263 click demo$",
            r"^137\.901 view 9 Live 1920 × 1080", r"^196\.280 click terminal$", r"^204\.126 click full$",
            r"^210\.079 click stop$", "status Returning the Xavier to Ubuntu",
            r"^248\.520 status Stopped$", r"^248\.612 relay exited$")
    for i, command in ((4, "demo"), (13, "terminal"), (16, "full"), (18, "stop")):
        require((root / f"action-{i}").read_text().strip() == command, "archived AppKit button action")
    require(digest_file(root / "display-9.png") == APP_STILL, "instrumented AppKit window capture")
    video(root, 180, half=False, wire=WIRE_180, stats=STATS_180,
          timing=(134525254, 8330, 153550, 2125914), frames=603, distinct=311, region=[18, 237, 107, 52],
          movement=[7, 238, 209, 41], together=(20, 182, 203), stills=STILLS_180)


REPLAY = {178: replay_178, 179: replay_179, 180: replay_180}


def replay(path):
    if path.is_dir():
        roots = [boot for boot in REPLAY if (path / f"wire{boot}.peer").exists()]
        require(len(roots) == 1, "one recognized capture directory")
        boot = roots[0]
        REPLAY[boot](path)
    else:
        digest = digest_file(path)
        roots = [boot for boot, record in BOOT_RECORDS.items() if record[0] == digest]
        require(len(roots) == 1, "one known sealed ZIP fingerprint")
        boot = roots[0]
        with zipfile.ZipFile(path) as archive:
            REPLAY[boot](zipfile.Path(archive))
    print(f"PASS Boot {boot} raw display session evidence")


def receipt():
    return (
        "boot=178 kernel=e32acf1c display=ea6eb272 console=dc0a3d3f boot_entry=8 recovery_entry=1\n"
        "preflight=failed shell=ready ethernet_lease=absent receiver_frames=0 viewer=unstarted keyboard=unstarted\n"
        "recovery=Ubuntu hdmi_stop=ok nvme_stop=ok secondaries_parked=7 fiemap_pages=31746 guards=ok ext4_check=ok\n"
        "\n"
        "boot=179 kernel=e32acf1c display=ccac000f console=dc0a3d3f boot_entry=8 recovery_entry=1\n"
        "preflight=pass ethernet_lease=ready controller=complete wire=SSH/Zstandard format=960x540_I420_BT709 nominal_hz=8\n"
        "wire_frames=911 frame_hashes_match=911 distinct=496 checksum_verified=yes\n"
        "elapsed_us=154504666 gap_min_us=1012 gap_median_us=147043.5 gap_max_us=3259435\n"
        "roi_distinct=19,396,119,121 roi_motion=8,398,301,108 joint_motion=54/910 indices=291..352 terminal_roi=identical\n"
        "frame_701=client_results frame_858=two_terminals console_keys=57 pointer_actions=4\n"
        "kernel_HDMI_frames=912 kernel_HDMI_late=9 hdmi_stop=ok nvme_stop=ok secondaries_parked=7\n"
        "recovery=Ubuntu fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"wire179_zstd_sha256={WIRE_179}\nwire179_stats_sha256={STATS_179}\n"
        "\n"
        "boot=180 kernel=e32acf1c display=ccac000f appkit=ff7a6535 console=dc0a3d3f boot_entry=8 recovery_entry=1\n"
        "appkit=instrumented_offscreen_test_build buttons=boot,demo,new_terminal,fullscreen,stop\n"
        "ui_live_s=91.013 demo_click_s=94.263 stop_click_s=210.079 ui_stopped_s=248.520\n"
        "wire=SSH/Zstandard format=1920x1080_I420_BT709 nominal_hz=8 frames=603 hashes_match=603 distinct=311 checksum_verified=yes\n"
        "elapsed_us=134525254 gap_min_us=8330 gap_median_us=153550 gap_max_us=2125914\n"
        "roi_distinct=18,237,107,52 roi_motion=7,238,209,41 joint_motion=20/602 indices=182..203 terminal_roi=identical\n"
        "frame_496=client_results frame_540=second_terminal console_keys=28 console_exit=0 viewer_exit=0\n"
        "kernel_HDMI_frames=604 kernel_HDMI_late=4 hdmi_stop=ok nvme_stop=ok secondaries_parked=7\n"
        "recovery=Ubuntu fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"wire180_zstd_sha256={WIRE_180}\nwire180_stats_sha256={STATS_180}\napp_window_png_sha256={APP_STILL}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs="+", action="extend", default=[], metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "receipt.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        for path in args.raw:
            replay(path)
    except (OSError, ValueError, ImportError, KeyError, EOFError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS public Xavier display session receipt")


if __name__ == "__main__":
    main()
