#!/usr/bin/env python3
"""Verify the Xavier serial desktop receipts and replay their sealed captures."""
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
CONSOLE = "cb800d561dea451e269709c48a41077b67c34870"
ZIPS = {
    175: "0a999da772c0d07955d616e33b24a4a5ab026fd8c3cd1fda4d02d1e4d4c09b83",
    176: "1fa2ca995e1e980cc2ba160ddd880b8ad62e1e94952b156cd2ff3c898aae9c1e",
}
POSTBOOT = {
    175: "ac0241ef122e323a6b9f9217d43d12865079dc60f9ed29734cf212b51a852bba",
    176: "c3652a8ac09254f0c9b2d703f576551c35bb988ea4d472124dae8933469775d2",
}
ARCHIVES_175 = {
    "logs": "5402bb32d171de7e0d8d89cebfd98ded3fcc04c94e86ae9af8aecea1a0751bc8",
    "desklogs": "238952b2e5f821109576c850040e072a46efa43a575b8b0297dba6c328ee1a74",
    "kitlogs": "d8591294519751642ea77ca9e19dad1a7e7ed8d88061ab2fb722502c349d8e4f",
    "installed": "79276a18f75d99b6acc5e9c26b7f65a57f92621d3e0503fd51c39eeb32e8b467",
}
ARCHIVES_176 = {
    "logs": "fc48d688542c6563f7587d1e0bdaf9acc54205e9fd080457fa905bce8f9c3ba5",
    "desklogs": "b450887f1c36376352b3fdf718a65f1fca3065f77caa22bb6efd9ef65a679749",
}
INSTALLED = {
    "/usr/local/bin/keruba-desktop": "b3595b555825a240ffcc7186101b568f95172f19c8d19d38142b4ae6aa5cf034",
    "/usr/local/share/keruba-desktop/SHA256SUMS": "aa87eaddbaf53e339a2aaa80f8baa284f1c8f03774772e6b9f1c8036b7953888",
    "/usr/local/share/keruba-desktop/keruba-seat": "938544557bbe11da00427605a5d4c0dd866969ea5bd6df7d0328d1f92908ba31",
    "/usr/local/share/keruba-desktop/coldplug.sh": "17eed97a98763119d674733150d4f5b4484e7f59e7a255a1261e49cc348cc17f",
}
SNAPS_175 = (
    "6cf80fee971cd54142b72e517840cb293ba73d6ef08f514bcb3085355ceacdef",
    "dcf4d4d41e368d037eebd89456adc4099eba1d1501e325d67ab28172ec243f28",
    "24b7306a45f73139dc3e4c8d447a9c2be60f6eb60e952eb1a7359de06ba24be1",
    "09c2b6f871e1e23ea9dcd6503cc1ec6153be830371a83d134010075fc66ee8ae",
    "5f5b80df8038931aeed51e14ed353e58ae0e1595952b59a4b103705db6e538d6",
)
SNAPS_176 = (
    "1ed57e51216bd008e6e9a79fde279b3c15a7090c868afa03b06c72db22a64bfa",
    "996cd94c0abcb4130ccad76c0bb0e1fb94d9a30966a5e0943a3b35c82250fa80",
    "38088bde487bdbf1d10d59f5fd2f000c3b07d62e8557578aed25784385d2a218",
    "9509e4599babe97ad8dd071252db1a6aec033ddb20c7fc24d5316645f4e8b7e4",
    "cbb0e3c3b02bcead173c61138df602a72e00477313f340d26a611ca089fb15e1",
    "8ada24d3d2ce6b64c065ca78aa1214583ee2b1670f439b02d672757902e29165",
    "b133418f2545ed71f829c69cf071939e56e7d2483f3cccdb769c14da6729fa84",
    "9f57e7def6608dd04a9fc896834dc92c50016325bf4fd19863ec33d94b4b9148",
)
VK_STILL = "624210e03e7a4fb9c274a1c749de9b83b83b49581bca022b4a6a5786931633bc"
LIVE_STILL = "f21abdb2bc170900adc0f303f221e1f4ea36171e064adab5b752ea382fd5a94f"
PREPARED_QEMU = "61dd196f78a83eaa73f2fe3c27aebb99e9385728ce1914378573c275921f3628"
UPDATED_ROOT = "c4ccd973d25deedb89e45b9785d3e7830c9670052d886305ded3b530696cc7f9"


def require(ok, label):
    if not ok:
        raise ValueError(label)


def offline_checks():
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("keruba_offline_checks", HERE / "../offline-desktop/check.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git_sources(repo, offline):
    offline.git_sources(repo)

    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args])

    require(git("rev-parse", "dc0a3d3f^{tree}").decode().strip() == CONSOLE, "console source tree")
    for source, dest in (("sway/keruba-desktop", "/usr/local/bin/keruba-desktop"),
                         ("input/coldplug.sh", "/usr/local/share/keruba-desktop/coldplug.sh")):
        require(sha256(git("show", f"dc0a3d3f:compat/xavier/{source}")).hexdigest() == INSTALLED[dest],
                f"{source} matches installed payload")
    source = git("show", "dc0a3d3f:compat/xavier/input/keruba-seat.c")
    require(b"write_all(fd, pixels, bytes)" in source and b"remaining -= (size_t)n;" in source,
            "serial HDMI still writer handles short writes")


def common(root, offline, shared, boot):
    offline.menu(root, boot)
    trees = {"source-tree": offline.KERNEL, "desktop-tree": offline.DESKTOP, "console-tree": CONSOLE}
    for file, expected in trees.items():
        require((root / file).read_text().strip() == expected, f"Boot {boot} {file}")
    serial = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").replace("\r", "")
    boot_frame = offline.BOOT_FRAME
    shared.ordered(serial, r"^Keruba vda NVMe guarded blocks=31744 read_only=false$",
                   "^Keruba SMP online=8$", "^xavier-ext4: marker persisted$", re.escape(offline.PROFILE),
                   rf"^{boot_frame}  post\.y4m$", r"^Keruba HDMI frames=\d+ .* late=0 stop=Ok\(\(\)\)$",
                   "^Keruba SMP outstanding_at_stop=0$", "^Keruba SMP parked=7 ",
                   r"^Keruba NVMe root .* stop=Ok\(\(\)\)$", "^Keruba power down$")
    require(f"{boot_frame}  /dev/hdmi-boot.y4m" in serial
            and shared.file_digest(root / f"post-{boot}.y4m") == boot_frame, f"Boot {boot} restored HDMI")
    post = (root / "postboot-ubuntu.txt").read_bytes()
    require(sha256(post).hexdigest() == POSTBOOT[boot], f"Boot {boot} Ubuntu evidence digest")
    post = post.decode("utf-8", errors="replace")
    require(f"guard_sha256={offline.GUARDS}" in post
            and "FIEMAP matched all 31746 pages on nvme including both guards" in post
            and "Pass 5: Checking group summary information" in post and "desktop root checked" in post,
            f"Boot {boot} Ubuntu guard and ext4 checks")
    for path, digest in INSTALLED.items():
        require(f"exact {path} {digest}" in post, f"Boot {boot} installed payload readback")
    require(len(re.findall(r"Type: regular +Mode: +0755", post)) == 2, f"Boot {boot} executable modes")
    return serial, post


def check_stills(root, shared, serial, boot, stills):
    header = shared.HEADER % 60 + b"FRAME\n"
    for i, expected in enumerate(stills):
        path = root / f"snap{i}-{boot}.y4m"
        with path.open("rb") as stream:
            require(stream.read(len(header)) == header, f"Boot {boot} still {i} Y4M header")
            require(len(stream.read(shared.SIZE)) == shared.SIZE and not stream.read(1),
                    f"Boot {boot} still {i} complete frame")
        require(shared.file_digest(path) == expected and f"{expected}  snap{i}.y4m" in serial,
                f"Boot {boot} still {i} transfer digest")


def sway_bindings(log):
    commands = re.findall(r"running command for binding: (.*)$", log, re.M)
    return ["terminal" if c.startswith("exec /opt/weston/run terminal ") else c for c in commands]


def replay_175(root, offline, shared, serial, post):
    logs = shared.read_logs(root, serial, 175, ARCHIVES_175, 28)
    shared.check_desktop(logs, "old", 2)
    shared.check_desktop(logs, "ok", 6)
    require(sway_bindings(logs["oldswaylog"]) == ["terminal", "focus left"], "initial serial shortcuts")
    shared.ordered(serial, rf"^{offline.LAUNCHER}  /usr/local/bin/keruba-desktop$",
                   "^prepare-exit=0$", "^Keruba console ready$", "^incomplete HDMI still$",
                   "^Keruba console keys=124 pointer=2 stills=0$", "^seat-exit=0$", "^tty-restored$",
                   "^Hello from Keruba!$", "^938544557bbe11da00427605a5d4c0dd866969ea5bd6df7d0328d1f92908ba31  seat175c$",
                   "^Keruba console ready$", *(r"^Saved HDMI still " for _ in SNAPS_175),
                   "^Keruba console keys=292 pointer=4 stills=5$", "^seat-exit=0$", "^tty-restored$",
                   "^GV11B_NVK_WAYLAND_PASS glmark$", "^GV11B_NVK_WAYLAND_PASS vkcube$",
                   rf"^{offline.BOOT_FRAME}  post\.y4m$",
                   rf"^{offline.MANIFEST}  /usr/local/share/keruba-desktop/SHA256SUMS$",
                   rf"^{offline.LAUNCHER}  /usr/local/bin/keruba-desktop$",
                   "^PASS console installed$", "^install-exit=0$")
    require(serial.count("Saved HDMI still ") == 5 and serial.splitlines().count("incomplete HDMI still") == 1,
            "exactly one rejected still followed by five complete ones")
    require(logs["greet"] == "Hello from Keruba!\n", "exact typed greeting")
    terminals = [logs[name].strip() for name in ("ttyone", "ttytwo")]
    require(all(re.fullmatch(r"/dev/pts/\d+", tty) for tty in terminals) and len(set(terminals)) == 2,
            "two distinct graphical terminal PTYs")
    for before, after in (("original", "restored"), ("beforetty", "aftertty")):
        require(logs[before].strip() and logs[before] == logs[after], "serial terminal settings restored")
    gl, vk = logs["livegl"], logs["livecube"]
    require(shared.RENDERER in gl and "[jellyfish] duration=55: FPS: 14 " in gl
            and gl.rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark")
            and "Selected GPU 0: GV11B Tegra (NVK GV11B)" in vk
            and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), "completed graphical clients")
    check_stills(root, shared, serial, 175, SNAPS_175)
    require(shared.file_digest(root / "keruba-interactive-vk.png") == VK_STILL, "public still fingerprint")
    for path, digest in INSTALLED.items():
        require(f"{digest}  {path}" in logs["install"] and f"{digest}  {path}" in serial,
                "four payloads checked during Keruba installation")
    require(f"inner_sha256={UPDATED_ROOT}" in post, "Ubuntu readback of updated root")


def replay_176(root, offline, shared, serial, post):
    logs = shared.read_logs(root, serial, 176, ARCHIVES_176, 19)
    shared.check_desktop(logs, "ins", 10)
    launcher = INSTALLED["/usr/local/bin/keruba-desktop"]
    shared.ordered(serial, rf"^{launcher}  /usr/local/bin/keruba-desktop$", r"keruba-desktop console;",
                   r"^keruba-seat: OK$", r"^coldplug\.sh: OK$", r"^zink\.tgz: OK$", r"^weston\.tgz: OK$",
                   r"^sway\.tgz: OK$", r"^demos\.tgz: OK$", r"^run-demos: OK$", "^Keruba console ready$",
                   *(r"^Saved HDMI still " for _ in SNAPS_176), "^Keruba console keys=465 pointer=4 stills=8$",
                   "^seat-exit=0$", "^tty-restored$", "^Keruba$", "^A23$", "^Linux 6.12.121-keruba aarch64 Linux$",
                   "^GV11B_NVK_WAYLAND_PASS glmark$", "^GV11B_NVK_WAYLAND_PASS vkcube$",
                   rf"^{offline.BOOT_FRAME}  post\.y4m$")
    session = serial.split("\nseat-exit=0\n", 1)[0]
    require(not re.search(r"\b(?:wget|curl|scp|nc)\s|(?:cuda\.tgz|hdmi-clip): OK", session),
            "on-SSD console used its staged base packages")
    require(logs["text"] == "Keruba\nA23\nLinux 6.12.121-keruba aarch64 Linux\n", "edited text and uname result")
    terminals = [logs[name].strip() for name in ("one", "two", "third")]
    require(len(set(terminals)) == 3 and all(re.fullmatch(r"/dev/pts/\d+", tty) for tty in terminals)
            and [logs[name].strip() for name in ("left", "right")] == terminals[:2], "three PTYs and left/right focus")
    require(sway_bindings(logs["insswaylog"]) == ["terminal", "focus left", "fullscreen toggle",
            "fullscreen toggle", "focus right", "split v", "focus left", "split v", "terminal", "kill", "split h"],
            "observed terminal, focus, fullscreen, split and close shortcuts")
    require(logs["beforetty"].strip() and logs["beforetty"] == logs["aftertty"], "serial terminal settings restored")
    gl, vk = logs["gl"], logs["cube"]
    require(shared.RENDERER in gl and "[jellyfish] duration=42: FPS: 12 " in gl
            and gl.rstrip().endswith("GV11B_NVK_WAYLAND_PASS glmark")
            and "Selected GPU 0: GV11B Tegra (NVK GV11B)" in vk
            and vk.rstrip().endswith("GV11B_NVK_WAYLAND_PASS vkcube"), "completed on-SSD graphical clients")
    require(serial.count("Saved HDMI still ") == len(SNAPS_176), "eight recorded still actions")
    check_stills(root, shared, serial, 176, SNAPS_176)
    require(shared.file_digest(root / "keruba-sway-live.png") == LIVE_STILL, "joint public still fingerprint")
    lags = list(map(int, re.findall(r"event processing lagging behind by (\d+)ms", logs["insswaylog"])))
    require(len(lags) == 6 and max(lags) == 81, "recorded libinput delays")
    qemu = (root / "prepared-qemu.bin").read_bytes()
    require(sha256(qemu).hexdigest() == PREPARED_QEMU, "QEMU preparation result")
    qemu = qemu.decode("utf-8", errors="replace").replace("\r", "")
    shared.ordered(qemu, "^keyhelp=0$", "^prep=0$", "^again=0$")
    for path, digest in INSTALLED.items():
        name = path if path.endswith("/bin/keruba-desktop") else Path(path).name
        require(f"{digest}  {name}" in qemu and f"{digest}  {name}" in serial,
                "same four payload hashes on QEMU and the physical boot")


REPLAY = {175: replay_175, 176: replay_176}


def replay(path, offline, shared):
    if path.is_dir():
        known = [boot for boot in REPLAY if (path / f"menu{boot}-in.txt").exists()]
        require(len(known) == 1, "one known boot in raw directory")
        boot = known[0]
        REPLAY[boot](path, offline, shared, *common(path, offline, shared, boot))
    else:
        digest = shared.file_digest(path)
        known = [boot for boot, expected in ZIPS.items() if digest == expected]
        require(len(known) == 1, "one known sealed ZIP fingerprint")
        boot = known[0]
        with zipfile.ZipFile(path) as archive:
            root = zipfile.Path(archive)
            REPLAY[boot](root, offline, shared, *common(root, offline, shared, boot))
    print(f"PASS Boot {boot} raw serial desktop evidence")


def receipt():
    return (
        "boot=175 kernel=e32acf1c desktop=b341e9d2 console=dc0a3d3f menu_in=8 menu_out=1\n"
        "first_session ptys=2 greeting=match keys=124 pointer=2 incomplete_still=rejected saved=0 exit=0 tty_restored=yes\n"
        "fixed_session keys=292 pointer=4 complete_HDMI_stills=5 exit=0 tty_restored=yes\n"
        "glmark_jellyfish_duration_s=55 reported_fps=14 Vulkan_cube_requested_frames=240 both_clients=pass\n"
        "prior_launcher_and_manifest=verified installed_payloads=4 ubuntu_byte_matches=4 executable_modes=0755\n"
        "post_HDMI=boot root=guarded_NVMe nvme_stop=ok ubuntu_fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"vulkan_still_y4m_sha256={SNAPS_175[-1]}\n"
        f"vulkan_still_png_sha256={VK_STILL}\n"
        "\n"
        "boot=176 kernel=e32acf1c desktop=b341e9d2 console=dc0a3d3f menu_in=8 menu_out=1\n"
        "on_ssd_launch=keruba-desktop_console manifest=ok ptys=3 keys=465 pointer=4 complete_HDMI_stills=8\n"
        "text_edits=Keruba,A23 uname=pass focus=left,right fullscreen_toggles=2 vertical_and_horizontal_splits=pass close=pass\n"
        "glmark_jellyfish_duration_s=42 reported_fps=12 Vulkan_cube_requested_frames=210 both_clients=pass\n"
        "sway_transaction_timeouts=10 libinput_delays=6 maximum_delay_ms=81 qemu_and_board_payload_matches=4\n"
        "console_exit=0 tty_restored=yes post_HDMI=boot nvme_stop=ok ubuntu_fiemap_pages=31746 guards=ok ext4_check=ok\n"
        f"joint_still_y4m_sha256={SNAPS_176[5]}\n"
        f"joint_still_png_sha256={LIVE_STILL}\n"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, nargs="+", action="extend", default=[], metavar="CAPTURE")
    args = parser.parse_args()
    try:
        require((HERE / "receipt.txt").read_bytes() == receipt().encode("ascii"), "public receipt")
        for filename, fingerprint in (("keruba-interactive-vk.png", VK_STILL),
                                      ("keruba-sway-live.png", LIVE_STILL)):
            require(sha256((HERE / filename).read_bytes()).hexdigest() == fingerprint, filename)
        offline = offline_checks() if args.git or args.raw else None
        if args.git:
            git_sources(args.git, offline)
        if args.raw:
            shared = offline.shared_checks()
            for path in args.raw:
                replay(path, offline, shared)
    except (OSError, ValueError, KeyError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS public serial desktop receipt")


if __name__ == "__main__":
    main()
