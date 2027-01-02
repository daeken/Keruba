#!/usr/bin/env python3
"""Check the public input receipt and optionally replay the private evidence."""
import argparse
import hashlib
import io
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
TREES = {
    "748e667c": "502f0c0987061fbf239874fd5efac7863c87ac7a",
    "9b97f505": "4b79955cfd418509251b9d9de2c3f53c91738d60",
    "2cf33f29": "2ddd6d0825eb3563d5ae3554811889d87f880480",
    "53c76202": "667202190d37382f19a161bc39df1412840ef469",
}
BUNDLES = {
    "logs-147.tgz": "e364d76a8bb81b519fbad98ee192f1bbfb8eb3f4e391271502b9d1188ee22d7b",
    "strict-147.tgz": "d32e6cbf888bd76ce25315af133701f21e3c3dd2ac4e41ad1f1b0fb6c43f382a",
    "checked-147.tgz": "a781edb2cd173c5f63657bdf2b6e26ca87b0ebbb4599e0aef3f460a2a47384b8",
}
MEDIA = {
    "first-keys-147.png": "cd294be7900231dbe9d5daf71b4ee84bfe1716d00db21329ebd5f06e0f6495a4",
    "keruba-input.mp4": "f16e350951c55b033be677244aef3e29bf77f243b05f964215bf51bbcbffdb0a",
}
# Linux input-event key codes in the US layout for "uname -a" and Return.
KEYS = (22, 49, 30, 50, 18, 57, 12, 30, 28)
EVENTS = [(code, down) for code in KEYS for down in (1, 0)]
KEY_EVENT = re.compile(r"wl_keyboard[#@]\d+\.key\(\d+,\s*\d+,\s*(\d+),\s*([01])\)")
CAPS = re.compile(r"wl_seat[#@]\d+\.capabilities\((\d+)\)")
DRM_START = re.compile(r"loading.*drm-backend", re.I)
COMPOSE = re.compile(r"couldn't find a Compose file|could not create XKB compose table")
DESKTOP_READY = "READY uinput devices=2 desktop=1 waiting=SIGUSR1"
DESKTOP_DONE = "COMPLETED uinput desktop=1 mouse_reports=2 keys=9 keyboard_reports=18"
DESKTOP_PASS = "PASS uinput desktop devices=2 destroyed=2"
EVDEV = ("devices=2 reports=4 events=10 syn=4 nonblocking=pass dup=pass "
         "epoll=pass timestamps=monotonic destroyed=2")


def require(condition, label):
    if not condition:
        raise ValueError(label)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def ordered(text, *markers):
    pos = 0
    for marker in markers:
        pos = text.find(marker, pos)
        require(pos >= 0, f"missing or out-of-order marker {marker}")
        pos += len(marker)


def receipt():
    keys = ",".join(f"{code}{'d' if down else 'u'}" for code, down in EVENTS)
    return (
        "boot=147 kernel=748e667c fixture=9b97f505\n"
        f"evdev {EVDEV}\n"
        "desktop seat_caps=2,3 keyboard_enter=1 pointer_enter=1 pointer_motion=1 "
        "compose_warning=1 destroyed=2\n"
        "strict launcher=2cf33f29 empty_exit=139 seat_caps=2,3 keyboard_enter=1 "
        "pointer_enter=1 pointer_motion=1 compose_warning=0 lag_warnings=1 lag_ms=33 destroyed=2\n"
        f"keys in each desktop run={keys}\n"
        "guard launcher=53c76202 empty_exit=69 drm_on_empty=0 keyboard_found=1 "
        "pointer_found=1 keys_emitted=0 destroyed=2\n"
    ).encode("ascii")


def git(repo):
    for rev, expected in TREES.items():
        tree = subprocess.check_output(
            ["git", "-C", repo, "rev-parse", f"{rev}^{{tree}}"], text=True
        ).strip()
        require(tree == expected, f"source tree mismatch for {rev}")
    launcher = subprocess.check_output(
        ["git", "-C", repo, "show", "53c76202:compat/xavier/weston/run.sh"], text=True
    )
    ordered(launcher, "Weston needs an input device.", "exit 69", "launch weston --backend=drm")


def read_bundle(root, name, members):
    contents = (root / name).read_bytes()
    require(digest(contents) == BUNDLES[name], f"archive digest mismatch for {name}")
    logs = []
    with tarfile.open(fileobj=io.BytesIO(contents), mode="r:gz") as bundle:
        for member in members:
            with bundle.extractfile(f"{member}.log") as stream:
                data = stream.read()
            loose = root / f"{member}-147.log"
            if loose.exists():
                require(data == loose.read_bytes(), f"loose {member} log differs from archive")
            logs.append(data.decode("utf-8", errors="replace"))
    return logs


def desktop(term, weston, fixture, strict):
    require(CAPS.findall(term) == CAPS.findall(weston) == ["2", "3"], "seat capability order")
    enter = re.search(r"wl_keyboard[#@]\d+\.enter\(", term)
    first_key = KEY_EVENT.search(term)
    require(enter and first_key and enter.start() < first_key.start(), "keyboard focus before keys")
    require(len(re.findall(r"wl_keyboard[#@]\d+\.key\(", term)) == len(EVENTS)
            and [tuple(map(int, pair)) for pair in KEY_EVENT.findall(term)] == EVENTS,
            "ordered keyboard reports")
    pointer = re.findall(r"wl_pointer[#@]\d+\.(enter|motion)\(", weston)
    require(pointer == ["enter", "motion"], "pointer entry and motion")
    require(len(COMPOSE.findall(term)) == (0 if strict else 2), "terminal Compose diagnostics")
    lag = re.findall(r"event processing lagging behind by (\d+)ms", weston)
    require(lag == (["33"] if strict else []), "Weston input lag diagnostics")
    ordered(fixture, DESKTOP_READY, DESKTOP_DONE, DESKTOP_PASS)


def raw(root):
    require((root / "source-tree").read_text().strip() == TREES["748e667c"], "boot source tree")
    serial_path = root / "first-serial.bin"
    serial = "\n" + "\n".join(serial_path.read_bytes().decode("utf-8", errors="replace").splitlines()) + "\n"
    uploads = [f"\n{value}  {name}\n" for name, value in BUNDLES.items()]
    ordered(serial, "\nuinput=0\n", uploads[0], "\nabsent-exit=139\n", uploads[1],
            "\nguard-exit=69\n", uploads[2])

    evdev, term, weston, fixture = read_bundle(root, "logs-147.tgz", ("ui", "term", "drm", "uidev"))
    require(f"PASS uinput {EVDEV}" in evdev.splitlines(), "evdev fixture result")
    desktop(term, weston, fixture, strict=False)

    empty, term, weston, fixture = read_bundle(
        root, "strict-147.tgz", ("empty", "typing", "real", "uidev2")
    )
    ordered(empty, "no input devices", "Segmentation fault")
    require(DRM_START.search(empty), "empty strict run reached the DRM backend")
    desktop(term, weston, fixture, strict=True)

    guard, hold, seat, unattached = read_bundle(
        root, "checked-147.tgz", ("guard", "hold", "seatok", "wl2")
    )
    require("Weston needs an input device." in guard and not DRM_START.search(guard),
            "launcher refused empty seat before DRM")
    require("failed to create display" in unattached, "empty guarded run did not create display")
    require(DRM_START.search(seat) and "device is a keyboard" in seat
            and "device is a pointer" in seat, "guarded run found both devices")
    require(not re.search(r"wl_keyboard[#@]\d+\.key\(", seat), "unexpected idle key event")
    ordered(hold, "READY uinput devices=2 hold=1 emitting=0",
            "PASS uinput hold devices=2 emitted=0 destroyed=2")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    parser.add_argument("--media", action="store_true")
    parser.add_argument("--media-dir", type=Path, default=HERE)
    args = parser.parse_args()
    require((HERE / "board-147.txt").read_bytes() == receipt(), "public receipt mismatch")
    if args.git:
        git(args.git)
    if args.raw:
        if args.raw.is_dir():
            raw(args.raw)
        else:
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    if args.media:
        for name, expected in MEDIA.items():
            require(digest((args.media_dir / name).read_bytes()) == expected, f"media digest for {name}")
    print("PASS Xavier boot 147 input receipt")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        raise SystemExit(f"FAIL Xavier boot 147 input receipt ({error})") from None
