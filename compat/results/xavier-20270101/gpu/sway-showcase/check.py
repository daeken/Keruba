#!/usr/bin/env python3
"""Replay the packaged Sway showcase and the subsequent direct PRIME run."""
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
KERNEL_TREE = "c15b537427bb80ed5742809e1d156917c4ba189e"
RUNNER_TREE = "c87150797e983740f54b7afbb245a47690f3964a"
KIT = "27410683b0e9f745a6129157e0379eeebf1788cb3eb936e4d4e7c1832f8b3069"
RUNNER = "98d3fccd871916f4ec3a1b6219b9117d7ffd975a90fd16567fbaa8f1fcded1d7"
ZIP = "c41a21d67a58f2937de5ea48859176ccced8365d022a58b328f6e58740fd0998"
BOOT = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
OFF = "01a9988af22177596e69945d003c4383b241c9b3753db2949341c12720f2dd4f"
POSTBOOT = "feb841165e692d6025770dcb2ee8af4d3768bde0cea94d527edd13707814ce03"
ARCHIVES = {
    "logs": "0ab976ad301731703b6b4758a16153aad56bfde19dbcc1a5a37a3ab012f6ba7a",
    "smoke": "e4586ee6bd430f4626b0d86105c19ef1c3a8d21f952f5d22ba52e25b7dc50f71",
    "desk": "51858eec9c9569ae0f9826f6be136dd57397899d2c3aef1e54007391566de30a",
    "kitlogs": "6366a90e1a01265a9cdbf352f7ff3d0dd327b008b7e766cceb185b580ddc4499",
    "idlelogs": "d2d520006755ff04ba98d2fdac648f1b3f75160a1dd23cde9201c92998b9b4fd",
    "cams": "46a4c712f61d23e57545d76f48f59fdfa6b91f1f838a6725457618dca08f74dc",
    "basic": "4df2501467e7f610b8189ce1c0f9a7040459e938f6ffb6086100d35fa6bdeee4",
}
CLIPS = {
    "sh": (
        "b0f76dee23403708b46ea48af5c88e5d2a024869a78f00cbbf4c33eb8af3333f",
        "7250c55f7366f0ab863d96e2201c0acb4a114daa3faea69ed60d2a66110d7e71",
        59, (1, 39, 42, 45), (0, 38, 41, 44), 25,
    ),
    "pk": (
        "7490454b482cc04c41fccfd2b9b04598e794f0764eb931565e362ee5e5bb94ab",
        "71c1b2bccd11a0e5242972525f1f8c04f057e6adf13115dd243cb680f0688336",
        63, (1, 42, 39, 43), (0, 41, 38, 42), 19,
    ),
}
PRIVATE_MEDIA = {
    "sway-keruba-kit.mp4": "3346bebc206ce1e479f8680881dbbb73d8b97a09025adc77dc5e8114565100a7",
    "sway-showcase-on-xavier.png": "756fdddc09f72917779c7e72b33b335329074f25820f686db30c4d6fb75b4e4e",
}
PATCHES = ((160, 120), (1115, 132), (160, 650), (1115, 650))
HEADER = b"YUV4MPEG2 W1920 H1080 F%d:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
WIDTH, LUMA = 1920, 1920 * 1080
SIZE = LUMA * 3 // 2
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
APP_IDS = {
    "org.freedesktop.weston.wayland-terminal": "term",
    "org.keruba.Tide": "tide",
    "com.github.glmark2.glmark2": "jelly",
}
SMOKE = "PASS Sway HDMI-A-1 Zink on NVK GV11B, IPC, Wayland globals and terminal session"
TIDE_HASH = "4cdf3a10ab90e3d9"


PRIME_TREE = "eab38d510fbc3809e799241b2efab26e706348b2"
PRIME_LOGS = {
    "logs": "62084f39ca0ad3106072cb0ec10f007bade13cc7a92f6a88f330a0c687074b60",
    "kitlogs": "19000b58d06661430044360c0f7a965effb6b31f038e736fb9ec291ed05723ec",
    "cams": "e307d2435e21e275cd27394e4d2df8bb66cb68a0f6dac50e170219cbd7a2ec87",
}
PRIME_CLIP = (
    "3e3161888a5d22b8b61ffbd492332f3c632a045d3a528ed6ff699ef8fd1ef141",
    "e0d42157706019261e3abedf0cdb414c391c1a4dcf33f5e2710cc90167d05b55",
    61, (1, 41, 38, 46), (0, 40, 37, 45), 24,
)
PRIME_TIMEOUTS = 6
PRIME_ZIP = "d522d99ae6b6424af08a6fafe144ba9f73cd0feba01a375869a825ffba7f9de3"


def require(ok, label):
    if not ok:
        raise ValueError(label)


def ordered(text, *markers):
    end = 0
    for marker in markers:
        match = re.search(marker, text[end:], re.M)
        require(match, f"missing or out-of-order marker {marker}")
        end += match.end()


def file_digest(path):
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args])

    for rev, tree in (("25cbeec8", KERNEL_TREE), ("4ba8cd11", RUNNER_TREE), ("e32acf1c", PRIME_TREE)):
        require(git("rev-parse", rev + "^{tree}").decode().strip() == tree, f"{rev} source tree")
    for rev in ("4ba8cd11", "e32acf1c"):
        require(sha256(git("show", f"{rev}:compat/xavier/sway/showcase")).hexdigest() == RUNNER, "runner source")
    require(b"CLOSE_FB =>" in git("show", "25cbeec8:kernel/linux/src/drm/abi.rs"), "kernel CLOSEFB handler")
    recipe = git("show", "4ba8cd11:compat/xavier/sway/bundle.py")
    require(all(name in recipe for name in (b"libc6", b"libdl.so.2", b"libpthread.so.0", b"librt.so.1")),
            "matching libc compatibility DSOs in bundle recipe")


def read_logs(root, serial, boot=160, archives=ARCHIVES, count=80):
    logs = {}
    for stem, digest in archives.items():
        name = f"{stem}-{boot}.tgz"
        packed = (root / name).read_bytes()
        require(sha256(packed).hexdigest() == digest and f"{digest}  {name}" in serial, f"{stem} archive digest")
        with tarfile.open(fileobj=io.BytesIO(packed), mode="r:gz") as bundle:
            for member in bundle.getnames():
                require(re.fullmatch(r"[a-z0-9]+\.log", member) and member[:-4] not in logs,
                        "unique archived log name")
                with bundle.extractfile(member) as stream:
                    data = stream.read()
                tag = member[:-4]
                path = root / f"{tag}-{boot}.log"
                require(not path.exists() or path.read_bytes() == data, f"{tag} loose log")
                logs[tag] = data.decode("utf-8", errors="replace")
    require(len(logs) == count, f"{count} archived logs")
    return logs


def windows(log):
    def visit(node):
        if node.get("pid"):
            label = "cube" if node.get("name") == "vkcube" else APP_IDS.get(node.get("app_id"))
            yield label, tuple(node["rect"][key] for key in ("x", "y", "width", "height"))
        for child in node["nodes"] + node["floating_nodes"]:
            yield from visit(child)

    return dict(visit(json.loads(log)))


def check_desktop(logs, session, timeouts, *, empty=False):
    version, inputs, outputs = (json.loads(logs[session + name + "json"]) for name in ("version", "inputs", "outputs"))
    log = logs[session + "swaylog"]
    info = logs[session + "infoerr"]
    expected = [] if empty else ["keyboard", "pointer"]
    require(version["human_readable"] == "1.10.1" and sorted(i["type"] for i in inputs) == expected,
            f"{session} Sway version and input seat")
    active = [out["current_mode"] for out in outputs if out["active"]]
    require([(m["width"], m["height"], m["refresh"]) for m in active] == [(1920, 1080, 59940)]
            and RENDERER in log and list(windows(logs[session + "treejson"])) == ["term"],
            f"{session} hardware display and terminal IPC")
    require("Failed to close FB" not in log and len(re.findall(r"Transaction .* timed out", log)) == timeouts
            and info.count("Device has no primary node") == 2, f"{session} desktop diagnostics")


def desktop(logs):
    require(SMOKE in logs["strict"].splitlines() and 'set_title("Keruba' in logs["smterminallog"]
            and re.search(r"wl_buffer#\d+\.release\(", logs["smterminallog"]), "input-equipped desktop smoke")
    for session, timeouts in (("sm", 1), ("fg", 7), ("pkdesk", 6), ("em", 6)):
        check_desktop(logs, session, timeouts, empty=session == "em")
    require("PASS drm-clients" in logs["clients"] and "PASS uinput desktop devices=2 destroyed=2" in logs["uidev"]
            and "syncobjs live=1027" in logs["sync"], "DRM, input cleanup and syncobj probes")


def check_clients(logs, name, result, fps, render=None, wayland=None):
    trio = {"term": (8, 8, 949, 529), "tide": (963, 37, 949, 500),
            "cube": (8, 572, 949, 500), "jelly": (963, 572, 949, 500)}
    duo = {**trio, "jelly": (963, 37, 949, 1035)}
    del duo["tide"]
    cuda = name != "du"
    require(windows(logs[name + "before"]) == {"term": (8, 37, 1904, 1035)}
            and windows(logs[name + "together"]) == (trio if cuda else duo)
            and windows(logs[name + "after"]) == {"term": (8, 8, 1904, 1064)},
            f"{name} before, concurrent and restored window trees")
    flags = f"CUDA={int(cuda)} HDMI_capture={int(cuda)}"
    require(f"PASS Sway Vulkan and OpenGL ES, {flags}" in logs[result].splitlines(), f"{name} runner")
    gl, vk = logs[name + "gl"], logs[name + "vk"]
    require(RENDERER in gl and f"[jellyfish] duration=60: FPS: {fps} " in gl
            and gl.rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark"), f"{name} GLES")
    require("Selected GPU 0: GV11B Tegra (NVK GV11B), type: IntegratedGpu" in vk
            and vk.count("wl_surface#3.attach(wl_buffer#") == 420 and vk.count("wl_surface#3.commit(") == 421
            and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), f"{name} hardware Vulkan")
    require(logs[name + "layout"].count('"success": true') == (7 if cuda else 5), f"{name} layout IPC")
    if cuda:
        ordered(logs[name + "tide"], "^wayland_direct_configure=945x1033 destination=944x531$",
                "^wayland_direct_configure=945x498 destination=880x495$",
                f"^wayland_commits=240 frame_callbacks=240 buffer_releases=240 peak_busy=2 elapsed_ms={wayland}$",
                "^loop=pass unique_phases=120 repeated_frames=120 comparison=bytes$",
                f"^PASS tide frames=240 rgba=960x540 elapsed_s={re.escape(render)} "
                f"stream_fnv1a64={TIDE_HASH} guards=pass alpha=pass$")


def showcases(logs):
    check_clients(logs, "sh", "show", 10, "39.790", 40913)
    check_clients(logs, "pk", "kit", 10, "38.305", 39290)
    check_clients(logs, "du", "pair", 12)
    require(logs["absent"].strip() == "showcase: missing /opt/tide/tide-dmabuf", "CUDA opt-in preflight")


def serial_checks(serial):
    ordered(serial, "^strict=0$", f"^{re.escape(SMOKE)}$", "^show-exit=0$", r"  sh\.y4m$",
            "^interactive-exit=143$", f"^{KIT}  sway-desk160b\\.tgz$", f"^{RUNNER}  .*sway/showcase$",
            "^isolated$", "^kit-exit=0$", r"  pk\.y4m$", "^final-exit=143$", "^ui-exit=0$",
            "^independent$", "^absent-cuda=1$", "^pair-exit=0$", "Unable to receive IPC response",
            "^empty-exit=0$", r"  post\.y4m$", r"^Keruba HDMI frames=\d+ .* stop=Ok\(\(\)\)$",
            "^Keruba SMP outstanding_at_stop=0$", "^Keruba SMP parked=7 ",
            r"^Keruba eMMC root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    installed = serial.split(f"{KIT}  sway-desk160b.tgz", 1)[1].split("\nisolated\n", 1)[0]
    require(all(f"sway/lib/{name}.so" in installed for name in ("libdl", "libpthread", "librt")),
            "final installed Debian compatibility DSOs")
    require("[ ! -e tide/lib ]" in installed and "[ ! -e wl-client ]" in installed, "prior DSOs moved away")
    require(len(re.findall(r"Unable to receive IPC response", serial)) == 1, "only the shutdown IPC warning")


def video_metrics(stream, frames):
    seen, regions, transitions = set(), [set() for _ in PATCHES], []
    previous = None
    header = stream.readline()
    require(header == HEADER % 8, "capture header")
    digest = sha256(header)
    for _ in range(frames):
        marker, frame = stream.readline(), stream.read(SIZE)
        require(marker == b"FRAME\n" and len(frame) == SIZE, "complete HDMI frame")
        digest.update(marker)
        digest.update(frame)
        seen.add(sha256(frame).digest())
        # The same sampling and thresholds as the Boot 157 four-window analysis.
        now = [b"".join(frame[row * WIDTH + x:row * WIDTH + x + 640:8]
                        for row in range(y, y + 320, 8)) for x, y in PATCHES]
        for history, sample in zip(regions, now):
            history.add(sample)
        if previous is not None:
            transitions.append([sum(abs(a - b) >= 4 for a, b in zip(p, q)) for p, q in zip(previous, now)])
        previous = now
    require(not stream.read(1), "HDMI stream ends at expected frame count")
    changes = tuple(sum(n >= 35 for n in region) for region in zip(*transitions))
    together = sum(row[0] == 0 and min(row[1:]) >= 35 for row in transitions)
    return digest.hexdigest(), len(seen), tuple(map(len, regions)), changes, together


def check_capture(root, serial, logs, name, boot, expected):
    packed, original, distinct, region, moving, together = expected
    path = root / f"{name}-{boot}.y4m.gz"
    require(file_digest(path) == packed and f"{packed}  {name}.gz" in serial, f"{name} compressed transfer")
    rows = logs[name + "times"].splitlines()
    require(len(rows) == 9 and rows[-1] == "clip frames=64 bytes=199066049", f"{name} clip count")
    arrivals = []
    for i, row in enumerate(rows[:8]):
        fields = row.split()
        require(len(fields) == 11 and fields[:3] == ["clip", f"{i * 8:02}", "us"], f"{name} clip timings")
        arrivals.extend(map(int, fields[3:]))
    require(0 <= arrivals[0] < arrivals[-1] < 8_100_000 and all(a < b for a, b in zip(arrivals, arrivals[1:])),
            f"{name} arrival order")
    with path.open("rb") as source, gzip.GzipFile(fileobj=source) as stream:
        require(video_metrics(stream, len(arrivals)) == (original, distinct, region, moving, together)
                and f"{original}  {name}.y4m" in serial, f"{name} full-frame digest and motion")


def captures(root, serial, logs):
    for name, expected in CLIPS.items():
        check_capture(root, serial, logs, name, 160, expected)
    require(f"{BOOT}  initial.y4m" in serial, "original display digest")
    for name, digest in (("dpoff", OFF), ("dpon", BOOT), ("post", BOOT)):
        path = root / f"{name}-160.y4m"
        require(file_digest(path) == digest and f"{digest}  {name}.y4m" in serial, f"{name} display digest")
        if name == "dpoff":
            require(path.read_bytes() == HEADER % 60 + b"FRAME\n" + b"\x11" * LUMA + b"\x80" * (LUMA // 2),
                    "DPMS off pixels")
    for name, digest in PRIVATE_MEDIA.items():
        require(file_digest(root / name) == digest, f"{name} private preview digest")


def raw(root):
    require((root / "source-tree").read_text().strip() == KERNEL_TREE, "boot source tree")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    logs = read_logs(root, serial)
    serial_checks(serial)
    desktop(logs)
    showcases(logs)
    captures(root, serial, logs)
    post = root / "postboot-ubuntu.txt"
    require(file_digest(post) == POSTBOOT
            and "FIEMAP matched all 16386 pages on emmc including both guards" in post.read_text()
            and "Pass 5: Checking group summary information" in post.read_text(), "Ubuntu eMMC verification")


def raw_prime(root):
    require((root / "source-tree").read_text().strip() == PRIME_TREE, "Boot 171 source tree")
    serial = (root / "first-serial.bin").read_bytes().decode("utf8", errors="replace").replace("\r", "")
    logs = read_logs(root, serial, 171, PRIME_LOGS, 27)
    ordered(serial, "^PASS Xavier eMMC write 8389156 bytes$", f"^{KIT}  sway-desk160b\\.tgz$",
            f"^{RUNNER}  .*sway/showcase$", "^CUDA-KIT-READY$",
            "^Keruba DRM NEON checked_bytes=8294400 wrong_pages=0 source=PRIME$",
            "^Keruba DRM first blit checked_bytes=8294400 wrong_u64=0$",
            "^Sway desktop ready on wayland-1 with Zink on NVK GV11B$",
            "^COMPLETED uinput desktop=1 mouse_reports=2 keys=9 keyboard_reports=18$",
            "^kit-exit=0$", "^desk-up$", r"  pk\.y4m$",
            r"^Keruba GPU CE2 stream closed=956 .*data_and_guards=true$", "^final-exit=143$", "^ui-exit=0$",
            f"^{BOOT}  post\\.y4m$", r"^Keruba HDMI frames=67 slots=0xf late=0 stop=Ok\(\(\)\)$",
            "^Keruba SMP outstanding_at_stop=0$", "^Keruba SMP parked=7 ",
            r"^Keruba eMMC root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    require(f"{BOOT}  initial.y4m" in serial and file_digest(root / "post-171.y4m") == BOOT,
            "Boot 171 HDMI restoration")
    require("PASS uinput desktop devices=2 destroyed=2" in logs["uidev"], "input cleanup")
    check_desktop(logs, "pkdesk", PRIME_TIMEOUTS)
    log = logs["pkdeskswaylog"]
    require(log.count("event processing lagging behind by 44ms") == 1
            and log.count("Failed to parse EDID") == 1 and log.count("EGL_BAD_PARAMETER") == 2,
            "Boot 171 input and display diagnostics")
    check_clients(logs, "pk", "kit", 10, "38.648", 39584)
    check_capture(root, serial, logs, "pk", 171, PRIME_CLIP)


def prime_receipt():
    return (
        "boot=171 kernel=e32acf1c sway=1.10.1 renderer=Zink/NVK-GV11B mode=1920x1080@59.940\n"
        "seat=virtual keyboard_reports=18 mouse_reports=2 input_delay_ms=44\n"
        "upload=PRIME neon_checked_bytes=8294400 wrong_pages=0 blit_checked_bytes=8294400 wrong_u64=0\n"
        "cube_attaches=420 gles_reported_fps=10 cuda_commits=240 callbacks=240 releases=240\n"
        f"tide_stream_fnv1a64={TIDE_HASH} phases=120 repeats=120 comparison=bytes render_s=38.648 wayland_ms=39584\n"
        f"hdmi samples=64 distinct={PRIME_CLIP[2]} roi_distinct=1,41,38,46 joint_motion={PRIME_CLIP[5]}/63\n"
        f"transaction_timeouts={PRIME_TIMEOUTS} framebuffer_close_errors=0 primary_node_diagnostics=2 "
        "edid_parse_diagnostics=1 egl_query_errors=2\n"
        "hdmi_late=0 shutdown_outstanding=0 secondaries_parked=7 emmc_stop=ok\n"
        f"recording_sha256={PRIME_CLIP[1]}\nrestored_sha256={BOOT}\n"
    )


def receipt():
    return (
        "boot=160 kernel=25cbeec8 runners=4ba8cd11 sway=1.10.1 Mesa=26.1.6 renderer=Zink/NVK-GV11B\n"
        f"final_arm64_sway_bundle_sha256={KIT}\n"
        "smoke input=keyboard,pointer session=pass ipc=pass terminal_buffer_release=pass exit=0\n"
        "prior_trio cube_attaches=420 gles_reported_fps=10 cuda_commits=240 callbacks=240 releases=240\n"
        "final_trio cube_attaches=420 gles_reported_fps=10 cuda_commits=240 callbacks=240 releases=240\n"
        "tide_stream_fnv1a64=4cdf3a10ab90e3d9 phases=120 repeats=120 comparison=bytes\n"
        "prior_tide render_s=39.790 wayland_ms=40913 final_tide render_s=38.305 wayland_ms=39290\n"
        "prior_hdmi samples=64 distinct=59 roi_distinct=1,39,42,45 joint_motion=25/63\n"
        "final_hdmi samples=64 distinct=63 roi_distinct=1,42,39,43 joint_motion=19/63\n"
        "empty_seat input=none CUDA_opt_in_without_dependencies=exit1 default_duo=pass cube_attaches=420 gles_reported_fps=12\n"
        "final_sway transaction_timeouts=6 framebuffer_close_errors=0 primary_node_diagnostics=2\n"
        "empty_seat exit_ipc_response_warning=1 launcher_exit=0\n"
        "dpms_off=Y17/U128/V128 dpms_on=boot post=boot hdmi_stop=ok emmc_stop=ok ubuntu_fiemap_pages=16386\n"
        f"boot_dpms_on_and_restored_sha256={BOOT}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, metavar="CAPTURE")
    parser.add_argument("--prime", type=Path, metavar="CAPTURE", help="replay Boot 171")
    args = parser.parse_args()
    try:
        require((HERE / "board-160.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        require((HERE / "board-171.txt").read_bytes() == prime_receipt().encode("ascii"), "Boot 171 receipt")
        if args.git:
            git_sources(args.git)
        if args.raw and args.raw.is_dir():
            raw(args.raw)
        elif args.raw:
            require(file_digest(args.raw) == ZIP, "sealed Boot 160 ZIP digest")
            with zipfile.ZipFile(args.raw) as archive:
                raw(zipfile.Path(archive))
        if args.prime and args.prime.is_dir():
            raw_prime(args.prime)
        elif args.prime:
            require(file_digest(args.prime) == PRIME_ZIP, "sealed Boot 171 ZIP digest")
            with zipfile.ZipFile(args.prime) as archive:
                raw_prime(zipfile.Path(archive))
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS packaged Sway showcase receipts for boots 160 and 171")


if __name__ == "__main__":
    main()
