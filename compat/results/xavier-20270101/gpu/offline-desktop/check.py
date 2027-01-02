#!/usr/bin/env python3
"""Verify the offline NVMe desktop hardware receipts and replay sealed captures."""
import argparse
from hashlib import sha256
import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
KERNEL = "eab38d510fbc3809e799241b2efab26e706348b2"
DESKTOP = "0ac58fcf5635b3b68dd5b87a0346524897529b20"
LAUNCHER = "ebee23e7b5393c8f347e21884f1f9febdf78979108a394ea69efce49d0ee9665"
MANIFEST = "4f34d38be5f28d353ed10a092d19368cbce5ca74154a9df4c47e066fa158d1d0"
BOOT_FRAME = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
GUARDS = "6281cb04de177fa38665c74ccbd6a38528bd570f20b53faaf4e69443e570090d"
ZIPS = {
    173: "7907c150affce27e83f8cbdc857ca3dbb6b276cb81274cdf2dd6412049109a85",
    174: "1277e3576dc5146de78d2e17d3eee33497493ed7af0b18e2c88c00c5352b943c",
}
POSTBOOT = {
    173: "8313d2bd289a5ee22f47aa05a97e9db3d1bd361123cd9b67caf6092dc8a891df",
    174: "2311355a60ae702ac89bf2ac5d64a6f5389cf4b014e673f585bcbc285fbeb48b",
}
ARCHIVES_173 = {
    "logs": "e78c5f61a6d45b80c86d058b82eb6501d913a8eeec7888ab2f669d8fa5cd666b",
    "kitlogs": "05486f34a2493b654d5366a67b2c0980c25b0f25a683832afec3004679e7bfc0",
    "cams": "501b42d3584e26225dcfa8ae64071cb7b067c3e445423d798806a4663f78127a",
}
ARCHIVES_174 = {
    "logs": "43eee6a88e23f7d8213dae22ee1d409fbbee4a9cc075bf226b767fce99e54e1f",
    "kitlogs": "3fa77a8fb66305ab2945c9f25fe2d68be1236bb7c835de9e3cb6effe6f389bbe",
    "desklogs": "adb0c221faf818c53f466b942f7d70854a83b6d9e55970152c5cd66d68f5de93",
    "showcase": "be5987dcc233e384c0b7bb282a967f57af8576826c07a3258de07d1dfab93738",
}
CLIP_173 = (
    "59f6bf06469128bd1fa56df917ed269318579d2e2fb41212473be14870ba4a32",
    "1ef59d04ef01145d3e130f54f83a9fd5347320ea40e6fd85e0142d1ece66d7ef",
    64, (1, 41, 44, 45), (0, 40, 43, 44), 26,
)
PROFILE = "Try keruba-desktop demo --cuda --capture on Xavier. See keruba-desktop --help."


def require(ok, label):
    if not ok:
        raise ValueError(label)


def shared_checks():
    # The common parser lives with the earlier packaged showcase receipts.
    sys.dont_write_bytecode = True
    path = HERE / "../sway-showcase/check.py"
    spec = importlib.util.spec_from_file_location("keruba_sway_showcase_checks", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args])

    for rev, tree in (("e32acf1c", KERNEL), ("b341e9d2", DESKTOP)):
        require(git("rev-parse", rev + "^{tree}").decode().strip() == tree, f"{rev} source tree")
    require(sha256(git("show", "b341e9d2:compat/xavier/sway/keruba-desktop")).hexdigest() == LAUNCHER,
            "offline launcher source")
    require(b"IMAGE_MIB = 124" in git("show", "b341e9d2:compat/xavier/sway/image.py"), "desktop extent size")


def menu(root, boot):
    for direction, expected in (("in", 8), ("out", 1)):
        log = (root / f"menu{boot}-{direction}.txt").read_text()
        require(re.fullmatch(
            r"waiting for one CBoot menu at offset \d+\n"
            rf"selected {expected} after matching both entries \d+ at \d+ ns\n"
            rf"confirmed {expected} at \d+ ns\n?", log
        ), f"Boot {boot} confirmed CBoot {direction} entry {expected}")


def common(root, shared, boot):
    menu(root, boot)
    require((root / "source-tree").read_text().strip() == KERNEL
            and (root / "desktop-tree").read_text().strip() == DESKTOP, f"Boot {boot} source trees")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    require(PROFILE in serial and re.search(
        rf"^{LAUNCHER}  .*/keruba-desktop$", serial, re.M), f"Boot {boot} offline image profile and launcher")
    marker = "written and synced" if boot == 173 else "persisted"
    shared.ordered(serial, r"^Keruba vda NVMe guarded blocks=31744 read_only=false$",
                   "^Keruba SMP online=8$", f"^xavier-ext4: marker {marker}$", re.escape(PROFILE),
                   f"^{MANIFEST}  /usr/local/share/keruba-desktop/SHA256SUMS$",
                   rf"^{BOOT_FRAME}  post\.y4m$", r"^Keruba HDMI frames=\d+ .* late=0 stop=Ok\(\(\)\)$",
                   "^Keruba SMP outstanding_at_stop=0$", "^Keruba SMP parked=7 ",
                   r"^Keruba NVMe root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    require(f"{BOOT_FRAME}  /dev/hdmi-boot.y4m" in serial
            and shared.file_digest(root / f"post-{boot}.y4m") == BOOT_FRAME, f"Boot {boot} restored HDMI")
    post = (root / "postboot-ubuntu.txt").read_bytes()
    require(sha256(post).hexdigest() == POSTBOOT[boot], f"Boot {boot} post-boot evidence digest")
    post = post.decode("utf-8", errors="replace")
    require(f"guard_sha256={GUARDS}" in post
            and "FIEMAP matched all 31746 pages on nvme including both guards" in post
            and "Pass 5: Checking group summary information" in post and "desktop root checked" in post
            and f"exact /usr/local/bin/keruba-desktop {LAUNCHER}" in post
            and f"exact /usr/local/share/keruba-desktop/SHA256SUMS {MANIFEST}" in post,
            f"Boot {boot} Ubuntu guard, ext4, launcher and manifest checks")
    return serial


def replay_173(root, shared, serial):
    logs = shared.read_logs(root, serial, 173, ARCHIVES_173, 22)
    shared.ordered(serial, r"keruba-desktop demo --cuda --capture;rc=\$\?",
                   r"^zink\.tgz: OK$", r"^weston\.tgz: OK$", r"^sway\.tgz: OK$", r"^demos\.tgz: OK$",
                   "^run-demos: OK$", r"^cuda\.tgz: OK$", "^hdmi-clip: OK$",
                   "^Keruba DRM NEON checked_bytes=8294400 wrong_pages=0 source=PRIME$",
                   "^Keruba DRM first blit checked_bytes=8294400 wrong_u64=0$",
                   r"^Keruba GPU CE2 stream closed=936 .*data_and_guards=true$", "^desktop-demo-exit=0$",
                   r"  pk\.y4m$", rf"^{BOOT_FRAME}  post\.y4m$")
    shared.check_desktop(logs, "pkdesk", 7, empty=True)
    shared.check_clients(logs, "pk", "kit", 10, "38.653", 39185)
    shared.check_capture(root, serial, logs, "pk", 173, CLIP_173)
    compositor = logs["pkdeskswaylog"]
    require(compositor.count("EGL_BAD_PARAMETER") == 2 and compositor.count("Failed to parse EDID") == 1,
            "Boot 173 remaining EGL and EDID diagnostics")


def replay_174(root, shared, serial):
    logs = shared.read_logs(root, serial, 174, ARCHIVES_174, 35)
    weston = "PASS Weston HDMI, NVK GV11B, Wayland globals and terminal session"
    shared.ordered(serial, r"keruba-desktop check;echo swaycheck=",
                   r"^zink\.tgz: OK$", r"^weston\.tgz: OK$", r"^sway\.tgz: OK$",
                   r"^demos\.tgz: OK$", "^run-demos: OK$",
                   "^Keruba DRM NEON checked_bytes=8294400 wrong_pages=0 source=PRIME$",
                   "^Keruba DRM first blit checked_bytes=8294400 wrong_u64=0$",
                   f"^{re.escape(shared.SMOKE)}$", "^swaycheck=0$",
                   "^base-only$", f"^{weston}$", "^weston-check=0$", "^pair-exit=0$",
                   "^PASS Sway Vulkan and OpenGL ES, CUDA=0 HDMI_capture=0$", "^base-only$",
                   rf"^{BOOT_FRAME}  post\.y4m$", r"^Keruba HDMI frames=2 .* late=0 stop=Ok\(\(\)\)$")
    require(serial.splitlines().count("base-only") == 2
            and "cuda.tgz: OK" not in serial and "hdmi-clip: OK" not in serial,
            "Boot 174 optional packages stayed unstaged")
    for session, timeouts in (("ec", 1), ("dd", 6)):
        shared.check_desktop(logs, session, timeouts, empty=True)
        compositor = logs[session + "swaylog"]
        require(compositor.count("EGL_BAD_PARAMETER") == 2 and compositor.count("Failed to parse EDID") == 1,
                f"Boot 174 {session} EGL and EDID diagnostics")
    for terminal in ("ecterminallog", "wcterminallog"):
        shared.ordered(logs[terminal], r'set_title\("Keruba', r"wl_buffer#\d+\.release\(")
    require(weston in logs["west"].splitlines() and shared.RENDERER in logs["wcwestonlog"]
            and "no input devices found, but none required" in logs["wcwestonlog"]
            and logs["wcinfoerr"].count("Device has no primary node") == 2,
            "Boot 174 Weston hardware display, empty seat and diagnostics")
    require("PASS Sway Vulkan and OpenGL ES, CUDA=0 HDMI_capture=0" in logs["pair"].splitlines(),
            "Boot 174 outer demo runner")
    shared.check_clients(logs, "du", "duo", 13)


REPLAY = {173: replay_173, 174: replay_174}


def replay(path, shared):
    if path.is_dir():
        boots = [boot for boot in REPLAY if (path / f"menu{boot}-in.txt").exists()]
        require(len(boots) == 1, "one known boot in raw directory")
        boot = boots[0]
        REPLAY[boot](path, shared, common(path, shared, boot))
    else:
        digest = shared.file_digest(path)
        boots = [boot for boot, expected in ZIPS.items() if digest == expected]
        require(len(boots) == 1, "one known sealed ZIP fingerprint")
        boot = boots[0]
        with zipfile.ZipFile(path) as archive:
            root = zipfile.Path(archive)
            REPLAY[boot](root, shared, common(root, shared, boot))
    print(f"PASS Boot {boot} raw offline desktop evidence")


def receipt():
    return (
        "boot=173 kernel=e32acf1c desktop=b341e9d2 menu_in=8 menu_out=1\n"
        "alpine_root=guarded-NVMe-ext4 root_mib=124 blocks_4k=31744 profile=ok manifest=ok\n"
        "command=keruba-desktop_demo_--cuda_--capture exit=0 seat=empty Sway=1.10.1 renderer=Zink/NVK-GV11B\n"
        "prime_neon_bytes=8294400 wrong_pages=0 first_blit_wrong_u64=0\n"
        "vulkan_attaches=420 gles_reported_fps=10 tide_frames=240 commits=240 callbacks=240 releases=240\n"
        "tide_stream_fnv1a64=4cdf3a10ab90e3d9 phases=120 repeats=120 comparison=bytes render_s=38.653 wayland_ms=39185\n"
        "hdmi samples=64 distinct=64 roi_distinct=1,41,44,45 joint_motion=26/63\n"
        "sway transaction_timeouts=7 framebuffer_close_errors=0 primary_node_diagnostics=2 egl_query_errors=2 edid_diagnostics=1\n"
        "hdmi_late=0 secondary_cpus_parked=7 nvme_stop=ok ubuntu_fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"restored_sha256={BOOT_FRAME}\n"
        f"clip_sha256={CLIP_173[1]}\n"
        "\n"
        "boot=174 kernel=e32acf1c desktop=b341e9d2 menu_in=8 menu_out=1\n"
        "alpine_root=guarded-NVMe-ext4 root_mib=124 profile=ok seat=empty base_only_checks=2\n"
        "sway_check=0 weston_check=0 default_demo=0 CUDA=0 HDMI_capture=0\n"
        "vulkan_attaches=420 gles_reported_fps=13 desktop_ipc=pass terminal_buffer_release=pass\n"
        "prime_neon_bytes=8294400 wrong_pages=0 first_blit_wrong_u64=0\n"
        "sway_check_transaction_timeouts=1 duo_transaction_timeouts=6 framebuffer_close_errors=0\n"
        "primary_node_diagnostics_per_check=2 sway_egl_query_errors_per_session=2 sway_edid_diagnostics_per_session=1\n"
        "hdmi_late=0 secondary_cpus_parked=7 nvme_stop=ok ubuntu_fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"restored_sha256={BOOT_FRAME}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, nargs="+", action="extend", default=[], metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "receipt.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        if args.git:
            git_sources(args.git)
        if args.raw:
            shared = shared_checks()
            for path in args.raw:
                replay(path, shared)
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS public offline desktop receipt")


if __name__ == "__main__":
    main()
