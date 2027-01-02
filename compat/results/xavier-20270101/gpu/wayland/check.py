"""Verify the Boot 111 headless Wayland excerpts and optional raw captures."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "1044dd4"
USERSPACE = "c0641c8"
SERIAL = "first-serial.rx"
LOGS = ("wh2-111.log", "info-111.log", "wh2shm-111.log", "wh2egl-111.log",
        "pix-111.log", "wl25pix-111.log")
GL, INFO, SHM, EGL, PIXMAN, ORBIT = LOGS
GL_SERIAL, PIXMAN_SERIAL = "serial GL", "serial Pixman"
SHM_COUNTS = "SHM protocol counts"
COUNTS = "commits=128 attaches=127 frame_requests=127 frame_done=126 releases=126"
FRAME = re.compile(r"frame=(\d+) rgba_fnv1a64=([0-9a-f]{16}) ")
PASS = "NVIDIA_NVK_HARDWARE PASS"
ORBIT_SUMMARY = "wayland_commits=12 frame_callbacks=12 buffer_releases=11 peak_busy=2 elapsed_ms=2617"
ORBIT_FAILED = "wayland_commits=0 frame_callbacks=0 buffer_releases=0 peak_busy=0 elapsed_ms=179"
PACKAGE_LINE = re.compile(r"[0-9a-f]{64}  (\S+\.tgz)")


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def ordered(lines, markers, *, exact=False):
    cursor = iter(lines)
    for marker in markers:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-111.txt").read_text().strip().split("\n\n")
    boot, kernel, userspace, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel, userspace) == ("boot 111", f"kernel {KERNEL}",
                                       f"userspace {USERSPACE}"), "revisions")
    tree = re.fullmatch(r"tree ([0-9a-f]{40})", tree_row)
    check(tree, "kernel tree")
    check(len(fingerprints) == len(LOGS) + 1, "raw fingerprint count")
    digests = {}
    for name, row in zip((SERIAL, *LOGS), fingerprints):
        match = re.fullmatch(re.escape(name) + r" sha256 ([0-9a-f]{64})", row)
        check(match, f"fingerprint of {name}")
        digests[name] = match[1]
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == (GL_SERIAL, PIXMAN_SERIAL, SHM_COUNTS, *LOGS),
          "excerpt sections")
    return tree[1], digests, sections


def frame_rows(lines):
    return [FRAME.match(line).groups() for line in lines if FRAME.match(line)]


def verify_excerpts(sections):
    ordered(sections[GL], ("Build: 14.0.2", "--backend=headless --renderer=gl",
                           "failed to initialize allocator", "Mesa 26.1.6-1~bpo13+1",
                           "GL renderer: zink Vulkan 1.3(GV11B Tegra (NVK GV11B)",
                           "Using GL renderer", "Output 'headless' enabled"))
    ordered(sections[INFO], ("'wl_compositor'", "'wl_shm'", "'zwp_linux_dmabuf_v1'",
                             "'wl_output'", "width: 640 px, height: 480 px",
                             "'xdg_wm_base'"))
    ordered(sections[GL_SERIAL], ("weston-addon.tgz", "info-exit=0", "rc=0",
                                  "simple-shm exiting", "128", "alive=0", "rc=134",
                                  "failed mremap", "Aborted", "0", "alive=0",
                                  "wl-client-arm64.tgz", "ioctl=0xc0586442 result=Err(16)",
                                  "wl-exit=2", "vkEnumeratePhysicalDevices",
                                  ORBIT_FAILED, "weston-exit=0"))
    ordered(sections[EGL], ("create_pool", ".resize(8832)", ".resize(18624)",
                            ".resize(38272)", "error 2: failed mremap",
                            "EGL_NOT_INITIALIZED", "Aborted"))
    check(sections[SHM] == ["simple-shm exiting"], "SHM exit")
    check(sections[SHM_COUNTS] == [COUNTS], "SHM protocol counts")
    ordered(sections[PIXMAN], ("Build: 14.0.2", "--backend=headless --renderer=pixman",
                               "Using Pixman renderer", "Output 'headless' enabled"))
    ordered(sections[PIXMAN_SERIAL], ("weston-gbm.tgz", "wl-exit=0", PASS,
                                     ORBIT_SUMMARY, "weston-exit=0"))
    check([PACKAGE_LINE.fullmatch(line)[1]
           for group in (GL_SERIAL, PIXMAN_SERIAL)
           for line in sections[group] if PACKAGE_LINE.fullmatch(line)] ==
          ["weston-addon.tgz", "wl-client-arm64.tgz", "weston-gbm.tgz"], "bundle digests")
    ordered(sections[ORBIT], ("wayland_xdg_shell=configured width=640 height=480",
                             "wayland_shm width=640 height=480 stride=2560 bytes=1228800 seals=0x7",
                             "wayland_shm width=640 height=480 stride=2560 bytes=1228800 seals=0x7",
                             "mode=NVIDIA_NVK_HARDWARE scene=orbital-dawn width=960 height=540",
                             'name="GV11B Tegra (NVK GV11B)" vendor=0x10de',
                             "PASS", ORBIT_SUMMARY))
    ordered(sections[ORBIT], ('driver_id=24 driver="NVK" info="Mesa 25.0.7-2+deb13u1"',))
    frames = frame_rows(sections[ORBIT])
    check([int(num) for num, _ in frames] == list(range(12)), "12 ordered NVK frames")
    check(len({digest for _, digest in frames}) == 12, "12 distinct readbacks")
    check(all("nonopaque=0 guard_errors=0" in line for line in sections[ORBIT]
              if line.startswith("frame=")), "frame guards and opacity")
    earlier = ROOT.parent / "orbit" / "double-109.log"
    check(frames == frame_rows(earlier.read_text().splitlines())[:12],
          "Boot 109 readback hash comparison")


def check_shm(raw, expected):
    names = ("commits", "attaches", "frame_requests", "frame_done", "releases")
    requests = re.findall(r"wl_surface#\d+\.frame\(new id (wl_callback#\d+)\)", raw)
    done = re.findall(r"(wl_callback#\d+)\.done\(", raw)
    frame_callbacks = set(requests)
    counts = (len(re.findall(r"wl_surface#\d+\.commit\(", raw)),
              len(re.findall(r"wl_surface#\d+\.attach\(", raw)), len(requests),
              sum(callback in frame_callbacks for callback in done),
              len(re.findall(r"wl_buffer#\d+\.release\(", raw)))
    check(" ".join(f"{name}={count}" for name, count in zip(names, counts)) == expected,
          "raw SHM protocol counts")


def verify_raw(directory, digests, sections):
    raw = {}
    for name, digest in digests.items():
        data = (directory / name).read_bytes()
        check(sha256(data).hexdigest() == digest, f"{name} SHA-256")
        raw[name] = data.decode("utf-8", errors="replace")
    for name in LOGS:
        ordered((line.strip() for line in raw[name].splitlines()), sections[name], exact=True)
    check_shm(raw[SHM], sections[SHM_COUNTS][0])
    check(not re.search(r"wl_surface#\d+\.commit\(", raw[EGL]), "raw EGL commits")
    gl_package, *gl = sections[GL_SERIAL]
    pixman_package, *pixman = sections[PIXMAN_SERIAL]
    client_package = next(line for line in gl if line.endswith("  wl-client-arm64.tgz"))
    serial = raw[SERIAL].splitlines()
    ordered(serial, (gl_package, "export XDG_RUNTIME_DIR=/opt/xdg;  $w headless >wh2.log",
                     "$w info > info.log", *gl[:1],
                     "$w shm > wh2shm.log", *gl[1:5],
                     "$w egl", *gl[5:10], client_package,
                     "$wcg --frames 5 --hold-ms 200 >firstwl.log", *gl[11:],
                     pixman_package, "s/--renderer=gl/--renderer=pixman/g",
                     "export XDG_RUNTIME_DIR=/opt/xdg;  $w headless >pix.log",
                     "$wcg --frames 12 --hold-ms 200 >wl25pix.log", *pixman))


def verify_git(tree):
    def run(*args):
        return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()

    check(run("rev-parse", f"{KERNEL}^{{tree}}") == tree, "kernel Git tree")
    for name in ("client.c", "Makefile", "run.sh"):
        run("cat-file", "-e", f"{USERSPACE}:compat/xavier/wayland-client/{name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, metavar="DIR", help="verify original serial and logs")
    parser.add_argument("--git", action="store_true", help="verify revisions in local Git history")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        verify_excerpts(sections)
        if args.raw:
            verify_raw(args.raw, digests, sections)
        if args.git:
            verify_git(tree)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 111 headless Wayland excerpts and all 12 Boot 109 readback hashes verified")
    if args.raw:
        print("Original serial, logs and protocol counts verified")
    if args.git:
        print("Kernel tree and userspace revision verified")


if __name__ == "__main__":
    main()
