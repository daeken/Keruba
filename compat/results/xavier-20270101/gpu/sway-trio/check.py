#!/usr/bin/env python3
"""Replay the Boot 157 Sway desktop, syncobj and HDMI results."""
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
TREE = "94f594f5194f6dc1b5ac99be70fef7eebeeadc2a"
OLD_TREE = "2d185ac24c1aff62573053b0ea9c50082feb9311"
ZIP = "26469a660d87a7a4229b1407c0f3ee7a37c908b496cdf41536e6bdc06dd35e2d"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
OFF = "01a9988af22177596e69945d003c4383b241c9b3753db2949341c12720f2dd4f"
ARCHIVES = {
    "logs": "44f25699f6bf0d4b91280a70aa3338d773f12d1e70763c0bfa0d53f55c87f1b5",
    "ipc": "7f4036d99778e4320a29e6cd4c7e8997431fb95ad868a37a14353e69eb4a8c54",
}
MEDIA = {
    "sway-keruba-gpu.mp4": "3e383ecea6268cd41e2d473c267a3892b1505a6f0a99baf47d4e32ffb1743f42",
    "sway-keruba-desktop.png": "f8849a57f436fd153924b6f2029ca2f2279334c219e5caafffcc7eaf8d4a0b87",
}
CLIPS = {
    "duo": (
        "f2f075a4831d13f525b15db860adcf6f2e114786a83d0dac1252d732a39a0556",
        "7c3fda34e6c7972deb35ca1e5f0b6c821489b1e1f83ada1ab71447784a5c0d8e",
        ((160, 120), (1115, 132), (1115, 650)), 64, (1, 63, 59), (0, 62, 58), 57,
    ),
    "joint": (
        "8a012b1ffdc53cde0d85f443910af2497be224e8fcc746987c5a3024b07dba79",
        "95a7c272482eeaf85a5a4f03fc69750230b297672ffba2421b99ac8817ad0325",
        ((160, 120), (1115, 132), (160, 650), (1115, 650)), 63, (1, 41, 46, 50), (0, 40, 44, 49), 26,
    ),
}
HEADER = b"YUV4MPEG2 W1920 H1080 F%d:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
STRIDE, LUMA = 1920, 1920 * 1080
SIZE = LUMA * 3 // 2
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
SYNC = "syncobjs signaled=513 replaced=514 remaining=0"
SYNC_PROBE = "183685b8e031b7504e20cdc4c5ad22e093f572cb72cad19415a87d4a86b69f7f"
TIDE = "wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms=36097"
TIDE_PASS = "PASS tide frames=240 rgba=960x540 elapsed_s=35.266 stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass"
IPC_OK = r"^version=0$\n(?:[^\n]*\n){0,8}?^outputs=0$\n^inputs=0$\n^tree=0$"
APP_IDS = {
    "org.freedesktop.weston.wayland-terminal": "term",
    "org.keruba.Tide": "tide",
    "com.github.glmark2.glmark2": "jelly",
}
WINDOWS = (
    {"term": (8, 37, 1904, 1035)},
    {"term": (8, 37, 949, 1035), "jelly": (963, 37, 949, 500), "cube": (963, 572, 949, 500)},
    {"term": (8, 8, 949, 529), "tide": (963, 37, 949, 500), "cube": (8, 572, 949, 500),
     "jelly": (963, 572, 949, 500)},
    {"term": (8, 8, 1904, 1064)},
)


def require(ok, label):
    if not ok:
        raise ValueError(label)


def ordered(text, *markers):
    end = 0
    for marker in markers:
        match = re.search(marker, text[end:], re.M)
        require(match, f"missing or out-of-order run marker {marker}")
        end += match.end()


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args], text=True)

    for rev, tree in (("8eeeeb80", TREE), ("da744b3f", OLD_TREE)):
        require(git("rev-parse", rev + "^{tree}").strip() == tree, f"{rev} source tree")
    path = "kernel/linux/src/nouveau/syncobj.rs"
    require("const OBJECTS: usize = 64;" in git("show", f"da744b3f:{path}"), "previous 64-object limit")
    source = git("show", f"8eeeeb80:{path}")
    require("objects: Vec<Object>" in source and "self.objects.try_reserve(1)" in source, "growable sync table")
    probe = git("show", "8eeeeb80:compat/xavier/render/render-check.c")
    require("enum { COUNT = 1027 };" in probe, "synthetic probe capacity")


def read_archives(root, serial):
    logs = {}
    for stem, digest in ARCHIVES.items():
        name = f"{stem}-157.tgz"
        payload = (root / name).read_bytes()
        require(sha256(payload).hexdigest() == digest and f"{digest}  {name}" in serial, f"{stem} archive digest")
        with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as bundle:
            for member in bundle.getnames():
                require(re.fullmatch(r"[a-z0-9]+\.log", member), f"{stem} member name")
                with bundle.extractfile(member) as stream:
                    data = stream.read()
                tag = member[:-4]
                require(tag not in logs, f"{stem} duplicate log")
                loose = root / f"{tag}-157.log"
                require(not loose.exists() or loose.read_bytes() == data, f"{tag} loose log")
                logs[tag] = data.decode("utf-8", errors="replace")
    return logs


def desktop_windows(node):
    if node.get("pid"):
        label = "cube" if node.get("name") == "vkcube" else APP_IDS.get(node.get("app_id"))
        yield label, tuple(node["rect"][key] for key in ("x", "y", "width", "height"))
    for child in node["nodes"] + node["floating_nodes"]:
        yield from desktop_windows(child)


def ipc(logs):
    for i, expected in enumerate(WINDOWS, 1):
        tree = json.loads(logs[f"tree{i}"])
        windows = list(desktop_windows(tree))
        require(tree["type"] == "root" and len(windows) == len(expected) and dict(windows) == expected,
                f"Sway tree {i} window geometry")
    for i in (1, 2, 4):
        version, outputs, inputs = (json.loads(logs[f"{name}{i}"]) for name in ("version", "outputs", "inputs"))
        require(version["human_readable"] == "1.10.1"
                and sorted(item["type"] for item in inputs) == ["keyboard", "pointer"], f"Sway IPC set {i}")
        active = [out["current_mode"] for out in outputs if out["active"]]
        require([(m["width"], m["height"], m["refresh"]) for m in active] == [(1920, 1080, 59940)],
                f"Sway active mode {i}")
    require(logs["layout"].count('"success": true') == 7, "successful tile layout commands")


def applications(logs):
    ordered(logs["clients"], r"^clients opens=3 .*auth=ok", r"^gem arrays=3 .*isolation=ok$",
            r"^dpms off=ok ", r"^dpms on=ok ", r"^PASS drm-clients$")
    require("PASS uinput devices=2 reports=4 events=10 syn=4" in logs["ui"]
            and "PASS uinput desktop devices=2 destroyed=2" in logs["uidev"], "input probes and cleanup")
    events = re.findall(r"wl_keyboard#\d+\.key\(\d+,\s*\d+,\s*(\d+),\s*([01])\)", logs["term"])
    require(events == [(str(code), state) for code in (22, 49, 30, 50, 18, 57, 12, 30, 28)
                       for state in ("1", "0")], "ordered terminal key events")
    for name, expected in (("counts", 36), ("joint", 38)):
        tasks = re.findall(r"^Threads:[ \t]+(\d+)$", logs[name], re.M)
        require(sum(map(int, tasks)) == expected, f"{name} task snapshot")
    tiled = logs["tiled"]
    require(all(marker in tiled for marker in ("Seat opened with backend 'seatd'", "libinput successfully initialized",
                                               "OpenGL ES 3.2 Mesa 26.1.6", RENDERER)), "Sway hardware renderer")
    require(len(re.findall(r"Transaction .+ timed out", tiled)) == 10 and tiled.count("Failed to close FB:") == 2,
            "Sway residual diagnostics")
    for suffix, frames, duration, fps in (("1", 190, 70, 15), ("", 420, 60, 10)):
        gl, vk = logs["gl" + suffix], logs["vk" + suffix]
        require(RENDERER in gl and f"[jellyfish] duration={duration}: FPS: {fps} " in gl
                and gl.rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark")
                and not re.search(r"importing the supplied dmabufs failed|protocol error", gl, re.I),
                f"glmark {duration}-second run")
        require("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu" in vk
                and vk.count("wl_surface#3.attach(wl_buffer#") == frames
                and vk.count("wl_surface#3.commit(") == frames + 1
                and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), f"NVK cube {frames} frames")
    require(logs["sync"].splitlines() == ["syncobjs live=64", "syncobjs live=1027", SYNC, "render-check PASS"],
            "synthetic syncobj allocation, replacement and cleanup")
    tide = logs["fr"]
    for slot in (0, 1):
        require(f"mapped_slot={slot} bytes=2080768 guard_offset=4096" in tide, f"Tide registered slot {slot}")
    require(tide.count("wayland_dmabuf format=AB24 modifier=0 width=960 height=540") == 2, "linear Tide buffers")
    ordered(tide, "^wayland_direct_configure=945x1033 destination=944x531$",
            "^wayland_direct_configure=945x498 destination=880x495$", f"^{TIDE}$",
            "^loop=pass unique_phases=120 repeated_frames=120 comparison=bytes$", f"^{re.escape(TIDE_PASS)}$")


def serial_checks(serial):
    ordered(serial, r"^sync=0$", r"^syncobjs live=1027$", f"^{SYNC}$", r"^render-check PASS$",
            r"^dp=0$", r"^terminal-status=0$", IPC_OK, IPC_OK,
            r"^clip=0$", r"^cube=0$", r"^glmark=0$", r"  duo\.y4m$", r"^trio$", r"^tree=0$",
            r"^0 ipc3\.log$", r"^all-running$", r"^clip=0$", r"^cube=0$", r"^glmark=0$", r"^tide=0$",
            f"^{TIDE}$", f"^{re.escape(TIDE_PASS)}$", r"  joint\.y4m$", IPC_OK, r"^\s*0 ipc4\.log$",
            r"^term-exit=143$", r"^tiled-exit=0$", r"^seat-exit=0$", r"^ui-exit=0$", r"  post\.y4m$",
            r"^Keruba HDMI frames=\d+ .* stop=Ok\(\(\)\)$", r"^Keruba SMP outstanding_at_stop=0$",
            r"^Keruba SMP parked=7 ", r"^Keruba eMMC root .* stop=Ok\(\(\)\)$", r"^Keruba power down$")
    start, session = serial.split("\nsync=0\n", 1)
    trace = r"^Keruba render syncobjs ofd=(\d+) live=(\d+) peak=(\d+)$"
    require(f"{SYNC_PROBE}  render-sync157b" in start, "synthetic probe fingerprint")
    synthetic = re.findall(trace, start, re.M)
    require(synthetic and max(int(row[2]) for row in synthetic) == 1027, "synthetic trace peak")
    sway = re.search(r"^Keruba render opened ofd=(\d+) slot=0 mapped=\d+$", session, re.M)
    workload = re.findall(trace, session, re.M)
    require(sway and workload and {row[0] for row in workload} == {sway[1]}
            and max(int(row[1]) for row in workload) == max(int(row[2]) for row in workload) == 75,
            "Sway render-file peak")
    require(not re.search(r"ioctl=0xc00864bf result=Err\(28\)", session), "no SYNCOBJ_CREATE ENOSPC")


def capture(root, serial, logs, name):
    packed, original, patches, distinct, roi_distinct, moving, together = CLIPS[name]
    contents = (root / f"{name}-157.y4m.gz").read_bytes()
    require(sha256(contents).hexdigest() == packed and f"{packed}  {name}.gz" in serial,
            f"{name} compressed transfer")
    timing = logs[name + "times"].splitlines()
    require(len(timing) == 9 and timing[-1] == "clip frames=64 bytes=199066049", f"{name} clip count")
    arrivals = []
    for i, row in enumerate(timing[:8]):
        cols = row.split()
        require(len(cols) == 11 and cols[:3] == ["clip", f"{i * 8:02}", "us"], f"{name} clip times")
        arrivals.extend(map(int, cols[3:]))
    require(0 <= arrivals[0] < arrivals[-1] < 8_100_000 and all(a < b for a, b in zip(arrivals, arrivals[1:])),
            f"{name} ordered arrivals")
    seen, rois, changes = set(), [set() for _ in patches], []
    previous = None
    with gzip.GzipFile(fileobj=io.BytesIO(contents)) as stream:
        header = stream.readline()
        require(header == HEADER % 8, f"{name} HDMI header")
        digest = sha256(header)
        for _ in arrivals:
            marker, frame = stream.readline(), stream.read(SIZE)
            require(marker == b"FRAME\n" and len(frame) == SIZE, f"{name} HDMI sample")
            digest.update(marker)
            digest.update(frame)
            seen.add(sha256(frame).digest())
            # Sample every eighth pixel and row in each 640 x 320 luma patch.
            now = [b"".join(frame[row * STRIDE + x:row * STRIDE + x + 640:8]
                            for row in range(y, y + 320, 8)) for x, y in patches]
            for samples, roi in zip(rois, now):
                samples.add(roi)
            if previous is not None:
                changes.append([sum(abs(a - b) >= 4 for a, b in zip(p, q)) for p, q in zip(previous, now)])
            previous = now
        require(not stream.read(1) and digest.hexdigest() == original and f"{original}  {name}.y4m" in serial,
                f"{name} original capture digest")
    require(len(seen) == distinct and tuple(map(len, rois)) == roi_distinct, f"{name} distinct luma samples")
    require(tuple(sum(n >= 35 for n in patch) for patch in zip(*changes)) == moving
            and sum(row[0] == 0 and min(row[1:]) >= 35 for row in changes) == together,
            f"{name} overlapping motion")


def raw(root):
    require((root / "source-tree").read_text().strip() == TREE, "boot source tree")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    logs = read_archives(root, serial)
    ipc(logs)
    applications(logs)
    serial_checks(serial)
    for name in CLIPS:
        capture(root, serial, logs, name)
    require(f"{BOOT}  initial.y4m" in serial, "original boot frame")
    for name, digest in (("dpoff", OFF), ("dpon", BOOT), ("post", BOOT)):
        data = (root / f"{name}-157.y4m").read_bytes()
        header = HEADER % 60 + b"FRAME\n"
        require(data.startswith(header) and len(data) == len(header) + SIZE
                and sha256(data).hexdigest() == digest and f"{digest}  {name}.y4m" in serial, name)
        if name == "dpoff":
            require(data[len(header):] == b"\x11" * LUMA + b"\x80" * (LUMA // 2), "DPMS off pixels")


def receipt():
    return (
        "boot=157 kernel=8eeeeb80 sway=1.10.1 Mesa=26.1.6 renderer=Zink/NVK-GV11B\n"
        "syncobj old_per_file_limit=64 synthetic_peak=1027 signaled=513 replaced=514 remaining=0 sway_peak=75\n"
        "duo cube_attaches=190 jellyfish_duration_s=70 glmark_reported_fps=15 both_exit=0 task_sample=36\n"
        "trio cube_attaches=420 jellyfish_duration_s=60 glmark_reported_fps=10 all_exit=0 task_sample=38\n"
        "tide rendered=240 commits=240 callbacks=240 releases=240 phases=120 repeats=120 comparison=bytes\n"
        "tide render=960x540 destination=944x531,880x495 stream_fnv1a64=4cdf3a10ab90e3d9 guards=pass alpha=pass\n"
        "ipc snapshots=4 windows=terminal_then_duo_then_trio_then_terminal status=ok\n"
        "probes drm_opens=3 gem_isolation=pass evdev_reports=4 terminal_keys=18\n"
        "duo hdmi_samples=64 distinct=64 roi_distinct=1,63,59 joint_motion_transitions=57/63\n"
        "trio hdmi_samples=64 distinct=63 roi_distinct=1,41,46,50 joint_motion_transitions=26/63\n"
        "sway transaction_timeouts=10 framebuffer_close_warnings=2 exit=0 seatd_exit=0 input_fixture_exit=0\n"
        "dpms_off=Y17/U128/V128 dpms_on=boot post=boot hdmi_stop=ok emmc_stop=ok secondary_cpus_parked=7\n"
        f"boot_sha256={BOOT}\n"
        + "".join(f"{name}_y4m_sha256={values[1]}\n" for name, values in CLIPS.items())
        + "".join(f"{name} sha256={digest}\n" for name, digest in MEDIA.items())
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    parser.add_argument("--media", action="store_true")
    parser.add_argument("--media-dir", type=Path, default=HERE)
    args = parser.parse_args()
    try:
        require((HERE / "board-157.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        if args.git:
            git_sources(args.git)
        if args.media:
            for name, digest in MEDIA.items():
                require(sha256((args.media_dir / name).read_bytes()).hexdigest() == digest, f"{name} digest")
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            digest = sha256()
            with args.raw.open("rb") as stream:
                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                    digest.update(chunk)
            require(digest.hexdigest() == ZIP, "sealed Boot 157 ZIP digest")
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 157 Sway, syncobj, IPC and HDMI motion receipt")


if __name__ == "__main__":
    main()
