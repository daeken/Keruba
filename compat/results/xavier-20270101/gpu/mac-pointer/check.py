#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the viewer test with events logged by an independent Wayland client."""
import argparse
from hashlib import sha256
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
ACTIONS = "a88fc1089d3271067c5eec9d706512c043e7fc04971529cc504c3dc0bfcb059e"
CLIENT = "ff32d293713e676777eedb09ac648978cb988c004f2c521d519ae046c2be2287"
STILLS = {
    237: ("drag-1500-800", "27ee9e37d87c94c647cd546c2e505c1ab29c35e72b3a3b7114802c5b7f552dc1"),
    298: ("released-1200-400", "b748dc1313ebf5d0189b580f7de193c2a199e938fbc357ec09d0771f09940e28"),
}


def require(ok, label):
    if not ok:
        raise ValueError(label)


def checked(path, digest):
    data = path.read_bytes()
    require(sha256(data).hexdigest() == digest, path.name)
    return data


def expected(actions):
    """Wayland elides repeated positions. This run held at most one button."""
    current, held = None, None
    for line in actions:
        name, *point = line.split()
        if name == "cancel":
            require(held == 272, "focus loss during left drag")
            name = "up"
        else:
            x, y = (min(end, max(0, int(c))) for c, end in zip(point, (1919, 1079)))
            # The client prints both logical pixels and the wl_fixed_t wire values.
            pos = f"x={x}.500 y={y}.500 x256={256*x+128} y256={256*y+128}"
            if current != pos:
                current = pos
                yield f"POINTER_MOTION pressed={int(held is not None)} {current}"
        if name in ("point", "drag"):
            require((name == "drag") == bool(held), name)
        elif name in ("rollup", "rolldown"):
            delta = -1 if name == "rollup" else 1
            yield "POINTER_AXIS_SOURCE source=0"
            yield f"POINTER_AXIS_DISCRETE axis=0 steps={delta}"
            yield f"POINTER_AXIS axis=0 value={15*delta}.000 value256={3840*delta} {current}"
        else:
            button = {"down": 272, "up": 272, "right": 273, "rightup": 273,
                      "middown": 274, "midup": 274}[name]
            up = name.endswith("up")
            require(held == (button if up else None), "button pairing")
            held = None if up else button
            state = "released" if up else "pressed"
            yield f"POINTER_BUTTON button={button} state={state} {current}"
    require(held is None, "unreleased button")


def compare(actions, log):
    lines = log.decode("ascii").splitlines()
    require("CONFIGURE width=1920 height=1080 fullscreen=1" in lines and
            "READY width=1920 height=1080" in lines, "fullscreen canvas")
    got = [line for line in lines if line.startswith("POINTER_") and not line.startswith("POINTER_ENTER ")]
    want = list(expected(actions))
    require(len(got) == len(want), "event count")
    for a, b in zip(got, want):
        require(a == b, f"received {a!r}, expected {b!r}")
    require("KEY code=1 state=pressed" in lines and lines[-1].startswith("SUMMARY reason=escape ")
            and "frames=24 releases=24 " in lines[-1] and
            "motions=16 button_presses=5 button_releases=5 axes=2 " in lines[-1], "completion")


def replay(root, actions, log):
    sys.path.insert(0, str(HERE.parents[3] / "xavier/display"))
    import decode
    ui = checked(root / "ui.log", "b303db9ed57cc747fd4ab5f2d44f5a4024ae3770a86057bcb40489d92fee71ec").decode()
    clicks = re.findall(r"^[0-9.]+ click (.*)$", ui, re.M)
    require(clicks == ["boot", "cal", *actions, "esc", "stop"], "Mac event order")
    serial = (root / "first-serial.bin").read_bytes().replace(b"\r", b"")
    for marker in (b"Keruba virtual pointer ready 1920x1080", b"Keruba SMP online=8",
                   b"Keruba virtual pointer positions=21 press=5 release=5 wheel=2",
                   b"seat-exit=0", b"viewer-exit=0", b"console-restored", b"Keruba power down"):
        require(marker in serial.splitlines(), marker)
    require(b"\nPROBE_START\n" + log + b"PROBE_END\n" + CLIENT.encode() + b"  probe.log\n" in serial,
            "guest log and checksum")
    require(b"\nPOINTER\nREADY\n" in (root / "wire181.peer").read_bytes(), "pointer acknowledged")
    checked(root / "postboot-ubuntu.txt", "bc84979f5a3b32faec55bf72cf093ecbe9b25d5cd42f37ea5c31ce0b6aa3a3ea")
    wire = root / "wire181.y4m.zst"
    checked(wire, "1a433d8ebe230ff061d9ad5c886536deac592308d8dd20421f5e052b906d3290")
    rows = checked(root / "wire181.stats", "7ca1258d45341a34f18dce97f8bc8886d92aab35fc57488ee23143d19e6087e8")
    rows = rows.decode("ascii").splitlines()
    stamps, hashes = [], set()
    with wire.open("rb") as stream:
        for i, frame in enumerate(decode.frames(stream.read, half=True)):
            n, stamp, digest = rows[i].split()
            require(int(n) == i and sha256(frame).hexdigest() == digest, f"frame {i}")
            stamps.append(int(stamp))
            hashes.add(digest)
            if i in STILLS:
                stem, _ = STILLS[i]
                require((root / (stem + ".y4m")).read_bytes() == decode.HALF_HEADER + frame, stem)
    require(len(stamps) == len(rows) == 361 and len(hashes) == 34, "display counts")
    require(stamps == sorted(stamps) and stamps[-1] == 61692338, "arrival times")
    print("Replayed 361 received frames, both HDMI stills, the UI actions and the guest log.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, nargs="?", help="private, extracted boot 181 record")
    args = parser.parse_args()
    actions = checked(HERE / "actions.txt", ACTIONS).decode("ascii").splitlines()
    log = checked(HERE / "wayland.txt", CLIENT)
    compare(actions, log)
    for stem, digest in STILLS.values():
        checked(HERE / (stem + ".png"), digest)
    print("21 actions, 16 distinct motion events, 5 button pairs and both wheel directions match.")
    if args.archive:
        replay(args.archive, actions, log)
