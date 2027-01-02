#!/usr/bin/env python3
"""Replay the Boot 153 Sway, DRM and input receipt."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
TREES = {
    "8f3dfe40": "cc057405e9e7e55d0405f251243ae518b8b53dbb",
    "445187c6": "9ad8c4c944566772db5c3d8dee2f41b0faacbb45",
    "da230601": "7dfc9d77212aa16aaea53592c173f1523ad0e57d",
}
LOGS = "79ad66b05ba00b5f8d1d6f68218664ad61dcbd982134356eb5c55154c1ed3322"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
FRAMES = {
    "dpoff": "01a9988af22177596e69945d003c4383b241c9b3753db2949341c12720f2dd4f",
    "dpon": BOOT,
    "first": "f4a23eb94547bfa309c89d3c2d1c1de115134cf53aab2a7dcf2c478976301c48",
    "sway-term": "049c833ff1c1a69478c501b3c5e6dfcac888ae0d47f065493d7f32a791bbdf3c",
    "sway-pair": "3c6d16821d46db59ce9b9f1713c10efa0e806b1948b4e234e51678ffd36d9207",
    "post": BOOT,
}
HEADER = b"YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
AREA = 1920 * 1080
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
KEYS = [(str(code), state) for code in (22, 49, 30, 50, 18, 57, 12, 30, 28) for state in ("1", "0")]
TERM, SHM = ("org.freedesktop.weston." + app for app in ("wayland-terminal", "simple-shm"))


def require(ok, label):
    if not ok:
        raise ValueError(label)


def ordered(text, *markers):
    pos = 0
    for marker in markers:
        found = re.search(marker, text[pos:], re.M)
        require(found, "missing or out-of-order receipt marker")
        pos += found.end()


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args], text=True)

    for rev, tree in TREES.items():
        require(git("rev-parse", rev + "^{tree}").strip() == tree, f"{rev} source tree")
    ordered(git("show", "445187c6:compat/xavier/wayland-demos/run.sh"),
            "importing the supplied dmabufs failed", r"exit 2", "GV11B_NVK_WAYLAND_PASS")
    require("call.request != gem::CLOSE && c.device.vm().is_none()" in
            git("show", "da230601:kernel/linux/src/nouveau.rs"), "GEM close fix")


def read_logs(root, serial):
    data = (root / "logs-153.tgz").read_bytes()
    require(sha256(data).hexdigest() == LOGS and f"{LOGS}  logs-153.tgz" in serial, "log archive digest")
    names = ("clients", "seat", "val", "sway", "tiled", "vers", "version", "version2", "outputs",
             "outputs2", "inputs", "inputs2", "tree1", "tree2", "term", "uidev", "shm", "gl1")
    logs = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for name in names:
            with archive.extractfile(name + ".log") as stream:
                payload = stream.read()
            loose = root / f"{name}-153.log"
            require(not loose.exists() or loose.read_bytes() == payload, f"{name} archived log")
            logs[name] = payload.decode("utf-8", errors="replace")
    return logs


def frame_checks(root, serial):
    require(f"{BOOT}  initial.y4m" in serial, "original boot frame digest")
    for name, expected in FRAMES.items():
        frame = (root / f"{name}-153.y4m").read_bytes()
        require(frame.startswith(HEADER) and len(frame) == len(HEADER) + AREA * 3 // 2
                and sha256(frame).hexdigest() == expected and f"{expected}  {name}.y4m" in serial,
                f"{name} single-frame capture")
        if name == "dpoff":
            require(frame[len(HEADER):] == b"\x11" * AREA + b"\x80" * (AREA // 2), "DPMS off pixels")


def json_log(log):
    start = re.search(r"^(?:\{|\[)", log, re.M)
    require(start, "swaymsg JSON")
    return json.loads(log[start.start():])


def descendants(node):
    yield node
    for child in node["nodes"]:
        yield from descendants(child)


def desktop(logs, serial):
    ordered(serial, r"^validate=1$", r"^dp=0$", "seatd started", r"^sway-exit=0$",
            r"^tmpfs /dev/shm tmpfs ", r"^terminal-status=0$", r"^c.*\btty\s+136,\s+0 .*\s0$",
            r"^COMPLETED uinput desktop=1 mouse_reports=2 keys=9 keyboard_reports=18$",
            r"  sway-term\.y4m$", r"  sway-pair\.y4m$", r"^tiled-exit=0$", r"^seat-exit=0$", r"^ui-exit=0$")
    require("Backend 'seatd' failed to open seat" in logs["val"], "pre-seat validation failure")
    require(logs["vers"].strip() == "sway version 1.10.1"
            and len(re.findall(r"Opened client \d+ on seat0", logs["seat"])) == 2, "two Sway seat sessions")
    for name, suffix in (("sway", ""), ("tiled", "2")):
        log = logs[name]
        require(all(mark in log for mark in ("WLR_BACKENDS: drm,libinput", "Seat opened with backend 'seatd'",
                                             "libinput successfully initialized",
                                             "OpenGL ES 3.2 Mesa 26.1.6", RENDERER)), f"{name} display backend")
        for failure in ("Failed to allocate shm file for format table", "Failed to allocate shm file for keymap"):
            require((failure in log) == (name == "sway"), f"{name} shared memory startup")
        require(json_log(logs["version" + suffix])["human_readable"] == "1.10.1", "swaymsg version")
        outputs = json_log(logs["outputs" + suffix])
        require([(out["current_mode"]["width"], out["current_mode"]["height"], out["current_mode"]["refresh"])
                 for out in outputs if out["active"]] == [(1920, 1080, 59940)], "swaymsg active mode")
        require(sorted(x["type"] for x in json_log(logs["inputs" + suffix])) == ["keyboard", "pointer"],
                "swaymsg input types")
    ordered(logs["term"], r"wl_keyboard#\d+\.keymap\(", r"wl_keyboard#\d+\.enter\(", r"wl_keyboard#\d+\.key\(")
    require(re.findall(r"wl_keyboard#\d+\.key\(\d+,\s*\d+,\s*(\d+),\s*([01])\)", logs["term"]) == KEYS,
            "exact terminal key events")
    require("PASS uinput desktop devices=2 destroyed=2" in logs["uidev"], "fixture teardown")
    tree1, tree2 = (list(descendants(json_log(logs[f"tree{i}"]))) for i in (1, 2))
    require([x["app_id"] for x in tree1 if x.get("app_id")] == [TERM], "terminal-only Sway tree")
    workspace = next(x for x in tree2 if x["type"] == "workspace" and x["nodes"])
    windows = workspace["nodes"]
    require(workspace["layout"] == "splith" and [x["app_id"] for x in windows] == [TERM, SHM]
            and [(x["rect"]["x"], x["rect"]["width"]) for x in windows] == [(8, 949), (963, 949)],
            "swaymsg tiled terminal and shared memory client")
    ordered(logs["shm"], r"wl_shm#\d+\.create_pool\(", r"wl_surface#\d+\.attach\(wl_buffer#")


def raw(root):
    require((root / "source-tree").read_text().strip() == TREES["8f3dfe40"], "boot source tree")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    logs = read_logs(root, serial)
    frame_checks(root, serial)
    ordered(logs["clients"], r"^clients opens=3 .*auth=ok", r"^gem arrays=3 .*isolation=ok$",
            r"^dpms off=ok ", r"^dpms on=ok ", r"^PASS drm-clients$")
    desktop(logs, serial)
    ordered(logs["gl1"], "importing the supplied dmabufs failed", "^GV11B_NVK_WAYLAND_PASS glmark$")
    gl_run = serial.split(f"{FRAMES['sway-term']}  sway-term.y4m", 1)[1]
    gl_run = gl_run.split(f"{FRAMES['sway-pair']}  sway-pair.y4m", 1)[0]
    require("Failed to close buffer handle: Invalid argument" in logs["tiled"] and re.search(
        r"Keruba PRIME render=Some\((\d+)\) ioctl=0xc00c642e result=Ok\(0\)\n"
        r"Keruba render ofd=\1 ioctl=0x40086409 result=Err\(22\)", gl_run), "PRIME import and GEM_CLOSE failure")


def receipt():
    return (
        "boot=153 kernel=8f3dfe40 sway=1.10.1 Mesa=26.1.6 renderer=Zink/NVK-GV11B\n"
        "drm card_opens=3 auth=pass gem_isolation=pass dpms_off=Y17/U128/V128 dpms_on=boot post=boot\n"
        "validation before_seat=failed sessions=2 backend=seatd/libinput mode=1920x1080@59.940\n"
        "first_session missing_shm=format_table,keymap\n"
        "second_session shm=tmpfs terminal=PTY tiling=terminal,simple-shm fixture_destroyed=2\n"
        'keyboard command="uname -a" return=1 events=18\n'
        "swaymsg version=pass inputs=keyboard,pointer outputs=pass get_tree=terminal_then_pair\n"
        "glmark client=failed dmabuf_protocol_error=7 misleading_pass=1 prime_import=ok gem_close=EINVAL\n"
        "followups wrapper=445187c6 kernel=da230601\n"
        + "".join(f"{name}.y4m sha256={digest}\n" for name, digest in FRAMES.items())
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "board-153.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        require(sha256((HERE / "sway-pair-153.png").read_bytes()).hexdigest() ==
                "61a13ede23511526426e64640468a8b9056b13b3aedf268422d97d3b7d91aa05", "published HDMI still")
        if args.git:
            git_sources(args.git)
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    except (OSError, ValueError, KeyError, StopIteration, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 153 Sway and DRM receipt")


if __name__ == "__main__":
    main()
