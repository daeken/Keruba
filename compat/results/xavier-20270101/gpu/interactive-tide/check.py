#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the two boot 182 Tide logs. Optionally replay the private HDMI record."""
import argparse
from hashlib import sha256
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
RUN = "b616cb00ac9433259c62c0dcb19fb2c1907b1c0c9f6860471b717204db85d509"
BASE = "d07b6eba6791b8cfee22c5bfb96a3e0228f7db333021f9f127cece5fc454604e"
STILLS = {168: "first", 190: "paused", 218: "drag", 237: "zoom", 255: "reset", 375: "exit", 608: "recheck"}


def require(ok, what):
    if not ok:
        raise ValueError(what)


def checked(path, digest):
    data = path.read_bytes()
    require(sha256(data).hexdigest() == digest, path.name)
    return data


def logs():
    captures = []
    for stem, digest, frames in [("interactive", RUN, 183), ("reference", BASE, 240)]:
        data = checked(HERE / f"tide-{stem}.txt", digest)
        text = data.decode("ascii")
        require('name="Xavier" target=sm_72 integrated=1' in text, "device")
        require(text.count("wayland_dmabuf format=AB24 modifier=0 width=960 height=540") == 2, "two planes")
        require(f"wayland_commits={frames} frame_callbacks={frames} buffer_releases={frames} " in text, stem)
        require(text.splitlines()[-1].startswith(f"PASS tide frames={frames} rgba=960x540 ") and
                text.endswith(" guards=pass alpha=pass\n"), f"{stem} completion")
        captures.append(data)
    live, loop = (capture.decode("ascii") for capture in captures)
    require("wayland_direct_configure=1920x1080 destination=1920x1080" in live, "fullscreen")
    views = {int(i): (pose, digest) for i, pose, digest in
             re.findall(r"^view frame=(\d+) (.+) fnv1a64=([0-9a-f]{16})$", live, re.M)}
    require(views[82] == views[93] == views[98] and
            views[82][0] == "phase=80 yaw=0 pitch=0 zoom=100 state=paused", "reset pose and pixels")
    require(views[89][0] == "phase=80 yaw=1783 pitch=888 zoom=100 state=drag" and
            views[92][0] == "phase=80 yaw=1783 pitch=888 zoom=120 state=paused" and
            views[97][0] == "phase=80 yaw=-524 pitch=0 zoom=80 state=paused", "transforms")
    require(len({views[i][1] for i in range(82, 93)}) == 11, "distinct transformed frames")
    require(live.count("view_reset phase=80 bytes=2073600 match=yes\n") == 2, "CUDA readback")
    require("controls drags=2 scrolls=2 toggles=2 resets=2 nudges=4 restored=2 exit=escape" in live, "control counts")
    require("loop=pass unique_phases=120 repeated_frames=120 comparison=bytes" in loop and
            "stream_fnv1a64=4cdf3a10ab90e3d9 " in loop, "reference scene")
    checked(HERE / "tide-on-mac.png", "5cf96385b362a97dbbc9e310abbde158c75cb9d1f399f269b712271a1d34ed74")
    checked(HERE / "keruba-interactive-tide.mp4", "f92b3c8e5db8e3775e09dc4610f3b509ab4a61634e686a01b6fd428bcf3b7cb8")
    print("Tide passed both paused resets, all 423 buffer releases and the 240-frame reference test.")
    return captures


def replay(root, logs):
    sys.path.insert(0, str(HERE.parents[3] / "xavier/display"))
    import decode
    serial = (root / "first-serial.bin").read_bytes().replace(b"\r", b"")
    for log in logs:
        require(b"\n" + log + b"TIDE_END\n" + sha256(log).hexdigest().encode() + b"  tide-live." in serial,
                "guest log and guest checksum")
    for marker in (b"Keruba SMP online=8", b"seat-exit=0", b"viewer-exit=0", b"console-restored",
                   b"Keruba power down", b"Keruba virtual pointer positions=21 press=4 release=4 wheel=2"):
        require(marker in serial.splitlines(), marker)
    checked(root / "postboot-ubuntu.txt", "e8022585fedc76d1405f237cb59ea6bc51073c3eab7094ce81c94f268fb396f1")
    ui = checked(root / "ui.log", "4bea79303f52c922307613b65b3d82b99edb5b670712c0ec8973eeaddd8fae27").decode()
    require(re.search(r"click tide.*click pause.*click reset.*click esc.*click check.*status Stopped", ui, re.S),
            "Mac actions")
    require(b"\nPOINTER\nTIDE\nREADY\n" in (root / "wire182.peer").read_bytes(), "capabilities")
    rows = checked(root / "wire182.stats", "44698e66bd3c70de6021f7513fe293e52c27773d86f13b7b001e5f128ffd39af")
    rows = rows.decode("ascii").splitlines()
    wire = root / "wire182.y4m.zst"
    checked(wire, "dd66048be0943ffec0779e6abb4fbb63ae3160ba495b314c765273ff5c300021")
    times, hashes = [], []
    with wire.open("rb") as stream:
        for i, frame in enumerate(decode.frames(stream.read, half=True)):
            n, stamp, digest = rows[i].split()
            require(int(n) == i and sha256(frame).hexdigest() == digest, f"frame {i}")
            times.append(int(stamp))
            hashes.append(digest)
            if i in STILLS:
                still = root / f"tide-{STILLS[i]}.y4m"
                require(still.read_bytes() == decode.HALF_HEADER + frame, still.name)
    require(len(times) == len(rows) == 657 and times == sorted(times) and len(set(hashes)) == 142, "HDMI timeline")
    require(hashes[190] == hashes[255] and len({hashes[i] for i in (190, 218, 237)}) == 3, "HDMI reset")
    require((times[168], times[255]) == (35322958, 60610711), "clip endpoints")
    print("Replayed all 657 HDMI frames. Frame 255 exactly matches frame 190.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("record", nargs="?", type=Path, help="extracted private boot 182 archive")
    args = parser.parse_args()
    captures = logs()
    if args.record:
        replay(args.record, captures)
