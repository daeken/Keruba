#!/usr/bin/env python3
"""Replay the Boot 155 Sway dual-client run and later stalled capture."""
import argparse
import gzip
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
TREE = "2d185ac24c1aff62573053b0ea9c50082feb9311"
LOGS = "c32c17cd487297cb859a6f46827f9fd455e22637d97f1380af715ca043faf659"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
OFF = "01a9988af22177596e69945d003c4383b241c9b3753db2949341c12720f2dd4f"
STILL = "99fc1baff25d7c46a034a52eee2b0eed29ca4967c4c719b2e8a50b63e952f907"
PREVIEW = "6d1a3c6cc7fb42bbdcd28481d29672d1632105ba28ec9f1f5b7ccece327df68a"
CLIPS = {
    "duo": ("d2768c46b4898558789f6ea938717b1d495c874ea009e16dd409d00019b5143d",
            "ac84aac3c7479bdd0dd186ee33c09aab70559d6d743c650cb622602bf7830726", 63),
    "joint": ("449277ecdf7566a9dfd3fbe15cd8c7504ed5447a066c9a6f73f014b224d94aad",
              "70e6b7e29986f1ffa3504de9207fa5465ef452f602ebccc178b414ddc9ddceba", 1),
}
HEADER = b"YUV4MPEG2 W1920 H1080 F%d:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
LUMA = 1920 * 1080
SIZE = LUMA * 3 // 2
TIDE = "wayland_commits=173 frame_callbacks=172 buffer_releases=171 peak_busy=2 elapsed_ms=30982"
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
IPC_OK = r"^version=0\noutputs=0\ninputs=0\ntree=0$"


def require(ok, label):
    if not ok:
        raise ValueError(label)


def ordered(text, *markers):
    end = 0
    for marker in markers:
        match = re.search(marker, text[end:], re.M)
        require(match, "missing or out-of-order run marker")
        end += match.end()


def logs_from(root, serial):
    archive = (root / "logs-155.tgz").read_bytes()
    require(sha256(archive).hexdigest() == LOGS and f"{LOGS}  logs-155.tgz" in serial, "logs digest")
    names = ("clients", "duotimes", "fr", "gl1", "inputs1", "inputs2", "ipc3", "ipc4", "jointtimes",
             "outputs1", "outputs2", "term", "tiled", "tree1", "tree2", "ui", "uidev", "version1",
             "version2", "vk1")
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as bundle:
        logs = {}
        for name in names:
            with bundle.extractfile(name + ".log") as stream:
                data = stream.read()
            loose = root / f"{name}-155.log"
            require(not loose.exists() or loose.read_bytes() == data, f"{name} loose log")
            logs[name] = data.decode("utf-8", errors="replace")
        return logs


def captures(root, serial, logs):
    require(f"{BOOT}  initial.y4m" in serial, "boot frame")
    for name, expected in (("dpoff", OFF), ("dpon", BOOT), ("sway-duo", STILL), ("post", BOOT)):
        data = (root / f"{name}-155.y4m").read_bytes()
        prefix = HEADER % 60 + b"FRAME\n"
        require(data.startswith(prefix) and len(data) == len(prefix) + SIZE
                and sha256(data).hexdigest() == expected and f"{expected}  {name}.y4m" in serial, name)
        if name == "dpoff":
            require(data[len(prefix):] == b"\x11" * LUMA + b"\x80" * (LUMA // 2), "DPMS off")
    require(sha256((root / "sway-duo-155.png").read_bytes()).hexdigest() == PREVIEW, "duo preview digest")

    for name, (packed, original, distinct) in CLIPS.items():
        data = (root / f"{name}-155.y4m.gz").read_bytes()
        require(sha256(data).hexdigest() == packed and f"{packed}  {name}.gz" in serial, f"{name} gzip digest")
        times = logs[name + "times"].splitlines()
        require(len(times) == 9 and times[-1] == "clip frames=64 bytes=199066049", f"{name} sample count")
        arrivals = []
        for i, group in enumerate(times[:8]):
            cols = group.split()
            require(len(cols) == 11 and cols[:3] == ["clip", f"{i * 8:02}", "us"], f"{name} sample group")
            arrivals.extend(map(int, cols[3:]))
        require(arrivals[0] >= 0 and all(a < b for a, b in zip(arrivals, arrivals[1:])), f"{name} time order")
        with gzip.GzipFile(fileobj=io.BytesIO(data)) as stream:
            header = stream.readline()
            require(header == HEADER % 8, f"{name} Y4M header")
            digest, seen = sha256(header), set()
            for _ in arrivals:
                marker, frame = stream.readline(), stream.read(SIZE)
                require(marker == b"FRAME\n" and len(frame) == SIZE, f"{name} sample")
                digest.update(marker)
                digest.update(frame)
                seen.add(sha256(frame).digest())
            require(not stream.read(1) and len(seen) == distinct and digest.hexdigest() == original
                    and f"{original}  {name}.y4m" in serial, f"{name} samples and board digest")


def sessions(serial, logs):
    ordered(logs["clients"], r"^clients opens=3 .*auth=ok", r"^gem arrays=3 .*isolation=ok$",
            r"^dpms off=ok ", r"^dpms on=ok ", r"^PASS drm-clients$")
    require("PASS uinput devices=2 reports=4 events=10 syn=4" in logs["ui"]
            and "PASS uinput desktop devices=2 destroyed=2" in logs["uidev"], "input probes")
    events = re.findall(r"wl_keyboard#\d+\.key\(\d+,\s*\d+,\s*(\d+),\s*([01])\)", logs["term"])
    require(events == [(str(key), state) for key in (22, 49, 30, 50, 18, 57, 12, 30, 28)
                       for state in ("1", "0")], "ordered terminal input")
    require(all(marker in logs["tiled"] for marker in ("Seat opened with backend 'seatd'",
            "libinput successfully initialized", "OpenGL ES 3.2 Mesa 26.1.6", RENDERER)), "Sway hardware backend")
    for n in (1, 2):
        version, outputs, inputs, tree = (json.loads(logs[f"{name}{n}"]) for name in
                                          ("version", "outputs", "inputs", "tree"))
        require(version["human_readable"] == "1.10.1" and tree["type"] == "root"
                and sorted(item["type"] for item in inputs) == ["keyboard", "pointer"]
                and [item["current_mode"]["refresh"] for item in outputs if item["active"]] == [59940],
                "early successful Sway IPC requests")
    gl, vk = logs["gl1"], logs["vk1"]
    require(RENDERER in gl and "[jellyfish] duration=70: FPS: 14 FrameTime: 73.777 ms" in gl
            and gl.rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark")
            and "importing the supplied dmabufs failed" not in gl, "successful glmark dual-client run")
    require("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu" in vk
            and vk.count("wl_surface#3.attach(wl_buffer#") == 190 and vk.count("wl_surface#3.commit(") == 191
            and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), "successful Vulkan dual-client run")

    ordered(serial, r"^dp=0$", IPC_OK, r"^terminal-status=0$", IPC_OK, r"^clip=0$", r"^cube=0$", r"^glmark=0$",
            r"  duo\.y4m$", r"^apps \d+ \d+ \d+$", r"^tree=1$", r"^clip=0$", r"^cube=143$",
            r"^glmark=143$", r"^tide=1$", r"  joint\.y4m$", r"^ipc4=1$", r"^tiled-exit=137$",
            r"^seat-exit=0$", r"^ui-exit=0$", r"  post\.y4m$",
            r"^Keruba eMMC root reads=\d+ writes=\d+ flushes=\d+ stop=Ok\(\(\)\)$",
            r"^Keruba power down$")
    duo = serial.split("terminal-status=0", 1)[1].split("  duo.y4m", 1)[0]
    require(sorted(map(int, re.findall(r"^Keruba render closed slot=\d+ completions=(\d+)$", duo, re.M)))
            == [194, 955], "both initial GPU render files closed")
    require(re.search(r"Keruba PRIME render=Some\((\d+)\) ioctl=0xc00c642e result=Ok\(0\)\n"
                      r"Keruba render ofd=\1 ioctl=0x40086409 result=Ok\(0\)", duo),
            "successful PRIME import and GEM close on the same file")
    failures = re.findall(r"^Keruba render ofd=(\d+) ioctl=0xc00864bf result=Err\(28\)$", serial, re.M)
    joint = serial.split("  duo.y4m", 1)[1].split("  joint.y4m", 1)[0]
    require(len(failures) == 5 and len(set(failures)) == 1 and
            joint.count("ioctl=0xc00864bf result=Err(28)") == 5, "five joint-run SYNCOBJ_CREATE ENOSPC results")
    for n, elapsed in ((3, "03.009"), (4, "03.005")):
        require(logs[f"ipc{n}"].startswith(f"00:00:{elapsed} ")
                and "Unable to receive IPC response" in logs[f"ipc{n}"], f"IPC attempt {n} receive failure")
    require(TIDE in joint and logs["fr"].rstrip().endswith(TIDE) and "PASS tide" not in logs["fr"],
            "partial Tide run")


def raw(root):
    require((root / "source-tree").read_text().strip() == TREE, "boot source tree")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    logs = logs_from(root, serial)
    sessions(serial, logs)
    captures(root, serial, logs)


def receipt():
    return (
        "boot=155 kernel=da744b3f sway=1.10.1 Mesa=26.1.6 renderer=Zink/NVK-GV11B\n"
        "probes drm_opens=3 gem_isolation=pass dpms=pass evdev_reports=4 terminal_keys=18\n"
        "duo glmark2_jellyfish_fps=14 glmark_exit=0 vkcube_attaches=190 cube_exit=0 render_files_closed=2\n"
        "duo prime_import=pass gem_close=pass swaymsg=version,outputs,inputs,tree hdmi_samples=64 distinct=63\n"
        "joint_attempt clients=CUDA,Vulkan,OpenGL syncobj_create_ENOSPC=5\n"
        "joint_attempt tide_commits=173 tide_callbacks=172 tide_releases=171 elapsed_ms=30982\n"
        "joint_attempt ipc_receive_failures=2 hdmi_samples=64 distinct=1\n"
        "stops cube=143 glmark=143 tide=1 sway_forced=137 seatd=0 input_fixture=0 emmc=ok\n"
        f"boot_dpms_on_post sha256={BOOT}\n"
        f"duo_y4m sha256={CLIPS['duo'][1]}\n"
        f"joint_y4m sha256={CLIPS['joint'][1]}\n"
        f"duo_preview_png sha256={PREVIEW}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "board-155.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        require(sha256((HERE / "sway-duo-155.png").read_bytes()).hexdigest() == PREVIEW, "published HDMI still")
        if args.git:
            tree = subprocess.check_output(["git", "-C", args.git, "rev-parse", "da744b3f^{tree}"], text=True)
            require(tree.strip() == TREE, "Git source tree")
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 155 Sway dual-client run and later stall receipt")


if __name__ == "__main__":
    main()
