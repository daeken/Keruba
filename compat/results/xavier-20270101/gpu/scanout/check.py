#!/usr/bin/env python3
"""Verify the controlled Xavier scanout receipts and replay local raw evidence."""
import argparse
from decimal import Decimal
import gzip
from hashlib import sha256
import io
from pathlib import Path
import re
from statistics import median
import subprocess
import tarfile
import zipfile

HERE = Path(__file__).resolve().parent
BOOTS = {
    149: ("a9e1ef4a", "b3b6ea2077a3bbbe090962638feebab8034e9da1", "prime-128-scalar"),
    150: ("e4a47a74", "7b4cadfcc28c449505236d3d45df0e828f56a0d7", "prime-128-neon"),
    152: ("ec20b2fd", "a3591a2c6b02f28e3c81068ba019f94978b01f4d", "baseline-scalar"),
    169: ("97b79a0f", "61cf9c7875858ed05d5e01ba6a54a2f2287bc7e8", "prime-128-neon"),
    170: ("4af617eb", "77abfcd7fee3f6a1ed9a36f58b8e8eaf6fa3dc97", "prime-128-neon-direct"),
}
REFERENCE = "c9b4807b84ebef898771374bb5320bd1f8866ed4cee1e9088279441c43a70f91"
RESTORED = "eff26bbde1ce9c26abf1721db8d5c1cc740e4316b111dd85065c333bc22f0e32"
RENDERER = "zink Vulkan 1.3(GV11B Tegra (NVK GV11B) (MESA_NVK))"
GLES = "OpenGL ES 3.2 Mesa 26.1.6-1~bpo13+1"
DIRECT = {170}
LONGER_SERIES = {169, 170}
BENCH_TOOLS = {
    "kms115": "bf2ca393a04af315cbfb34ad8a670f8d170e519b772c91d9a4325b44cb78f6fe",
    "hdmi-clip": "a5007a911d26ef7e029cd09835162b9cb99ab1157526828797154c0988a51e02",
    "kms-paced": "097bce52a9452223481b662c49f72ae0a838bb6a5b26616ee9db93cf574b2e24",
    "zink2616.tgz": "e39a1ba4475811e7405b749c8aa55b0b88db4027d84d1bce40e3e6fcf16ad96d",
    "kmsc-gbm.tgz": "dee00ca13fd8a85c9f280ad7829498a78af19681720f2883293c997145228bb5",
    "weston-desk6.tgz": "f0667e0f099238bf9541649e8e9b057a48b5444c3d279611b38ecc233c8c3240",
}
FRAME_SIZE = 1920 * 1080 * 3 // 2
Y4M = b"YUV4MPEG2 W1920 H1080 F%d:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n"
HASH_LINE = re.compile(r"([0-9a-f]{64})  (\S+)")
CLOSE = re.compile(r"Keruba GPU CE2 stream closed=421 fence=0x[0-9a-f]+ data_and_guards=true")
JOB = re.compile(r"Keruba DRM job=(\d+) stage_us=(\d+) submit_us=(\d+)")


def app_runs(boot):
    return ("long", "r1", "r2", "r3") + (("r4", "r5") if boot in LONGER_SERIES else ())


def read_metric(boot):
    return "snapshot_and_color_us" if boot in DIRECT else "snapshot_us"





def require(ok, label):
    if not ok:
        raise ValueError(label)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args])


def check_git(repo):
    for commit, tree, _ in BOOTS.values():
        require(git(repo, "rev-parse", commit + "^{tree}").decode().strip() == tree,
                f"{commit} source tree")
    for commit in (BOOTS[b][0] for b in (149, 150, 169, 170)):
        prime = git(repo, "show", f"{commit}:kernel/linux/src/xavier/storage_window/prime.rs")
        require(b"pub const BATCH: usize = 128;" in prime, f"{commit} PRIME batch")
    for boot in (150, 169, 170):
        commit = BOOTS[boot][0]
        neon = git(repo, "show", f"{commit}:kernel/linux/src/xavier/kms.rs")
        require(b"checked_bytes={BYTES} wrong_pages={wrong_pages}" in neon, "first eligible NEON comparison")
        require((b"wrong_pages={wrong_pages} source=PRIME" in neon) == (boot in DIRECT),
                f"{commit} PRIME conversion path")


def reference_bytes(path, repo):
    if path:
        packed = path.read_bytes()
    elif repo:
        packed = git(repo, "show", "1657b5e3:compat/results/xavier-20270101/gpu/kms/frames.y4m.gz")
    else:
        packed = (HERE / "../kms/frames.y4m.gz").read_bytes()
    data = gzip.decompress(packed)
    require(sha256(data).hexdigest() == REFERENCE, "published KMS frame reference")
    return data


def serial_hashes(lines):
    hashes = {}
    for line in lines:
        match = HASH_LINE.fullmatch(line)
        if match:
            hashes.setdefault(match[2], set()).add(match[1])
    return hashes


def checked_hash(hashes, name, digest):
    require(hashes.get(name) == {digest}, f"on-board digest for {name}")


def read_logs(root, boot, hashes):
    logs = {}
    names = (*app_runs(boot), "times", "paced", "start")
    path = root / f"logs-{boot}.tgz"
    if path.exists():
        contents = path.read_bytes()
        checked_hash(hashes, path.name, sha256(contents).hexdigest())
        with tarfile.open(fileobj=io.BytesIO(contents), mode="r:gz") as archive:
            for name in names:
                with archive.extractfile(name + ".log") as stream:
                    logs[name] = stream.read()
    for name in names:
        path = root / f"{name}-{boot}.log"
        if path.exists():
            loose = path.read_bytes()
            require(name not in logs or logs[name] == loose, f"{name} loose log agrees with archive")
            logs[name] = loose
        require(name in logs, f"{name} log is available")
        if name != "start":
            filename = "motion.times" if name == "times" else name + ".log"
            checked_hash(hashes, filename, sha256(logs[name]).hexdigest())
    return {name: data.decode("utf-8", errors="replace") for name, data in logs.items()}


def number_group(rows):
    return [tuple(map(int, row.split("/"))) for row in rows.split()]


def monotonic(seq):
    return all(a < b for a, b in zip(seq, seq[1:]))


def valid_samples(runs, boot):
    for kind, width in ((0, 3), (1, 2)):
        merged = []
        for run in runs:
            samples = run[kind]
            require(5 <= len(samples) <= 8 and all(
                len(row) == width and all(value > 0 for value in row) for row in samples
            ), "sample count and values per run")
            counters = [row[0] for row in samples]
            require(counters[0] % 64 == 0 and all(b - a == 64 for a, b in zip(counters, counters[1:])),
                    "continuous 64-count sampling within one run")
            merged.extend(counters)
        expected = 33 if boot in LONGER_SERIES else 20
        require(abs(len(merged) - expected) <= 2 and monotonic(merged), "counter order across runs")


def serial_runs(lines, boot):
    endings = [i for i, line in enumerate(lines) if CLOSE.fullmatch(line)]
    count = len(app_runs(boot))
    flip = re.compile(rf"Keruba DRM flip=(\d+) {read_metric(boot)}=(\d+)")
    require(len(endings) == count, "one CE2 close and guard pass for each cube run")
    starts = [i for i, line in enumerate(lines) if re.fullmatch(r"run=[1-5]", line)]
    stops = [i for i, line in enumerate(lines) if line == "status=0"]
    require(len(starts) == len(stops) == count - 1, "uncaptured run windows")
    require("clip=0" in lines[:starts[0]] and "count=0" in lines[endings[0]:starts[0]]
            and lines.index("clip=0") < lines.index("count=0"),
            "successful HDMI-sampled run before uncaptured runs")
    require("paced=0" in lines[stops[-1]:] and "desktop-exit=0" in lines[stops[-1]:],
            "paced mode and Weston exit status")
    neon = [i for i, line in enumerate(lines) if "Keruba DRM NEON checked_bytes=" in line]
    if boot in DIRECT:
        require(len(neon) == 1 and neon[0] < endings[0] and
                lines[neon[0]] == "Keruba DRM NEON checked_bytes=8294400 wrong_pages=0 source=PRIME",
                "first converted PRIME frame agrees with scalar")
    elif boot in {150, 169}:
        require(len(neon) == 1 and neon[0] < endings[0] and
                lines[neon[0]] == "Keruba DRM NEON checked_bytes=8294400 wrong_pages=0",
                "first eligible NEON frame agrees with scalar")
    else:
        require(not neon, "scalar run has no NEON check")

    runs = []
    last = endings[0]
    for i, (begin, end, closed) in enumerate(zip(starts, stops, endings[1:]), 1):
        require(lines[begin] == f"run={i}" and last < begin < closed < end,
                f"run {i} ordered delimiter and close result")
        jobs, flips = [], []
        for line in lines[begin + 1:end]:
            if match := JOB.fullmatch(line):
                jobs.append(tuple(map(int, match.groups())))
            elif match := flip.fullmatch(line):
                flips.append(tuple(map(int, match.groups())))
            else:
                require("Keruba DRM job=" not in line and "Keruba DRM flip=" not in line,
                        f"run {i} malformed timing sample")
        runs.append((jobs, flips))
        last = end
    valid_samples(runs, boot)
    return runs


def valid_fps(seconds, fps):
    require(seconds > 0 and fps > 0 and abs(419 / seconds - fps) <= Decimal("0.000010"),
            "cube elapsed time agrees with reported average")


def cube(data):
    require(f'  version: "{GLES}"' in data and f'  renderer: "{RENDERER}"' in data,
            "hardware cube renderer")
    lines = data.splitlines()
    require(lines[-1] == "PASS GV11B_HARDWARE_KMSCUBE", "cube completion")
    counts = re.findall(r"^Rendered (\d+) frames in (\d+\.\d{6}) sec \((\d+\.\d{6}) fps\)$", data, re.M)
    require(counts and counts[-1][0] == "419"
            and monotonic([int(row[0]) for row in counts]), "cube progress and final frame count")
    values = tuple(map(Decimal, counts[-1][1:]))
    valid_fps(*values)
    return values


def paced(data):
    lines = iter(data.splitlines())
    previous, trials = (-1, Decimal(-1)), []
    for trial in (1, 2):
        head = re.fullmatch(
            rf"pass={trial} connector=\d+ crtc=\d+ mode=1920x1080@60 clock_khz=148351 "
            r"saved_active=1 saved_fb=\d+ buffers=(\d+),(\d+)", next(lines, "")
        )
        require(head and head[1] != head[2], f"paced pass {trial} mode and buffers")
        for i in range(1, 121):
            edge = re.fullmatch(rf"pass={trial} stage={i} vblank=(\d+) edge=(\d+\.\d{{6}})", next(lines, ""))
            flip = re.fullmatch(
                rf"pass={trial} flip={i} fb={head[1 + i % 2]} sequence=(\d+) event=(\d+\.\d{{6}})",
                next(lines, ""),
            )
            require(edge and flip, f"paced pass {trial} event {i}")
            start, end = [(int(match[1]), Decimal(match[2])) for match in (edge, flip)]
            require(previous[0] < start[0] < end[0] and previous[1] < start[1] < end[1],
                    f"paced pass {trial} monotonic sequence and time")
            if i == 1:
                first = start
            previous = end
        trials.append((end[0] - first[0], int((end[1] - first[1]) * 1_000_000)))
        require(next(lines, "") == f"pass={trial} restored=active"
                and next(lines, "") == f"pass={trial} closed=ok", f"paced pass {trial} clean restore")
    require(list(lines) == ["kms-demo ok"], "paced fixture completion")
    return trials


def stages(root, boot, hashes, reference):
    path = root / f"stages-{boot}.tgz"
    contents = path.read_bytes()
    checked_hash(hashes, path.name, sha256(contents).hexdigest())
    header = Y4M % 60 + b"FRAME\n"
    size = len(header) + FRAME_SIZE
    with tarfile.open(fileobj=io.BytesIO(contents), mode="r:gz") as archive:
        names = [f"stage{i}.y4m" for i in range(7)]
        require(archive.getnames() == names, "seven ordered stage files")
        for i, name in enumerate(names):
            with archive.extractfile(name) as stream:
                data = stream.read()
            require(data.startswith(header) and data == reference[i * size:(i + 1) * size],
                    f"{name} exactly matches published KMS frame")
            checked_hash(hashes, name, sha256(data).hexdigest())
    require(len(reference) == 7 * size, "seven complete reference Y4M files")
    restored = (root / f"post-{boot}.y4m").read_bytes()
    require(sha256(restored).hexdigest() == RESTORED, "restored display frame digest")
    checked_hash(hashes, "post.y4m", RESTORED)


def valid_times(samples):
    require(len(samples) == 64 and 0 <= samples[0] < samples[-1] < 8_100_000
            and monotonic(samples), "64 ordered HDMI sample times")


def motion(root, boot, timing, hashes):
    rows = timing.splitlines()
    require(len(rows) == 9 and rows[-1] == "clip frames=64 bytes=199066049", "HDMI clip count")
    samples = []
    for pos, line in enumerate(rows[:8]):
        columns = line.split()
        require(len(columns) == 11 and columns[:3] == ["clip", f"{pos * 8:02}", "us"],
                "HDMI sample time group")
        samples.extend(map(int, columns[3:]))
    valid_times(samples)
    data = (root / f"motion-{boot}.y4m.gz").read_bytes()
    checked_hash(hashes, "motion.gz", sha256(data).hexdigest())
    seen = set()
    with gzip.GzipFile(fileobj=io.BytesIO(data)) as stream:
        header = stream.readline()
        require(header == Y4M % 8, "HDMI clip header")
        digest = sha256(header)
        for _ in samples:
            marker, frame = stream.readline(), stream.read(FRAME_SIZE)
            require(marker == b"FRAME\n" and len(frame) == FRAME_SIZE, "HDMI Y4M frame")
            digest.update(marker)
            digest.update(frame)
            seen.add(sha256(frame).digest())
        require(not stream.read(1), "no extra HDMI samples")
    checked_hash(hashes, "motion.y4m", digest.hexdigest())
    return samples, len(seen)


def summary(boot, cubes, runs):
    result = []
    def span(label, values):
        return f"{label} n={len(values)} min={min(values)} median={median(values):g} max={max(values)}"

    result.append(span("no_capture_seconds", [entry[0] for entry in cubes[1:]]))
    result.append(span("no_capture_fps", [entry[1] for entry in cubes[1:]]))
    for label, kind, col in (("stage_us", 0, 1), ("submit_us", 0, 2), (read_metric(boot), 1, 1)):
        result.append(span(label, [row[col] for run in runs for row in run[kind]]))
    return result


def receipt(boot, cubes, runs, trials, samples, distinct):
    commit, tree, variant = BOOTS[boot]
    lines = [
        f"boot={boot} kernel={commit} scanout={variant}",
        f"source_tree={tree}",
        f"renderer={RENDERER} Mesa=26.1.6",
        "weston_start=pass terminal_session=pass",
        f"cube_reported_frames=419 ce2_closed=421 data_and_guards=pass runs={len(cubes)}",
    ]
    if boot in DIRECT:
        lines.append("first_eligible_neon compared_bytes=8294400 wrong_pages=0 source=PRIME")
    elif boot in {150, 169}:
        lines.append("first_eligible_neon compared_bytes=8294400 wrong_pages=0")
    if boot in LONGER_SERIES:
        lines.append("first_blit compared_bytes=8294400 wrong_u64=0")
    for name, (seconds, fps) in zip(app_runs(boot), cubes):
        capture = "hdmi" if name == "long" else "off"
        lines.append(f"{name} capture={capture} seconds={seconds:.6f} fps={fps:.6f}")
    lines += [
        f"stages exact_frames=7 sha256={REFERENCE}",
        f"restored sha256={RESTORED}",
        "paced trials=2 vblank_edges=240 flip_events=240 ordered=pass restore=active close=ok",
    ]
    for n, (sequence, us) in enumerate(trials, 1):
        lines.append(f"paced{n} sequence_delta={sequence} edge_to_last_flip_us={us}")
    lines.append(f"hdmi samples=64 distinct={distinct} nominal_hz=8")
    for n in range(0, len(samples), 8):
        lines.append(f"clip_us[{n:02}] " + " ".join(map(str, samples[n:n + 8])))
    lines.append(f"timing job=counter/stage_us/submit_us flip=counter/{read_metric(boot)}")
    for i, (jobs, flips) in enumerate(runs, 1):
        for kind, rows in (("jobs", jobs), ("flips", flips)):
            lines.append(f"r{i} {kind} " + " ".join("/".join(map(str, row)) for row in rows))
    return "\n".join(lines + summary(boot, cubes, runs)) + "\n"


def raw(root, reference):
    tree = (root / "source-tree").read_text().strip()
    boots = [n for n, (_, actual, _) in BOOTS.items() if actual == tree]
    require(len(boots) == 1, "known raw kernel source tree")
    boot = boots[0]
    lines = (root / "first-serial.bin").read_bytes().decode("utf-8", errors="replace").splitlines()
    hashes = serial_hashes(lines)
    for name, digest in BENCH_TOOLS.items():
        checked_hash(hashes, name, digest)
    if boot in LONGER_SERIES:
        blits = [line for line in lines if "Keruba DRM first blit checked_bytes=" in line]
        require(blits == ["Keruba DRM first blit checked_bytes=8294400 wrong_u64=0"],
                "first full copy agrees with upload")
        checked_hash(hashes, "post.y4m", RESTORED)
    logs = read_logs(root, boot, hashes)
    require("PASS Weston HDMI, NVK GV11B, Wayland globals and terminal session"
            in logs["start"].splitlines(), "Weston start and focused terminal")
    runs = serial_runs(lines, boot)
    cubes = [cube(logs[name]) for name in app_runs(boot)]
    trials = paced(logs["paced"])
    stages(root, boot, hashes, reference)
    samples, distinct = motion(root, boot, logs["times"], hashes)
    return boot, receipt(boot, cubes, runs, trials, samples, distinct)


def read_raw(path, reference):
    if path.is_dir():
        return raw(path, reference)
    with zipfile.ZipFile(path) as archive:
        return raw(zipfile.Path(archive), reference)


def public(boot):
    data = (HERE / f"board-{boot}.txt").read_bytes().decode("ascii")
    cubes, runs, trials, samples, distinct = [], [], [], [], None
    for line in data.splitlines():
        if match := re.fullmatch(r"(?:long|r[1-5]) capture=(?:hdmi|off) seconds=(\d+\.\d{6}) fps=(\d+\.\d{6})", line):
            values = tuple(map(Decimal, match.groups()))
            valid_fps(*values)
            cubes.append(values)
        elif match := re.fullmatch(r"paced[12] sequence_delta=(\d+) edge_to_last_flip_us=(\d+)", line):
            trials.append(tuple(map(int, match.groups())))
        elif match := re.fullmatch(r"hdmi samples=64 distinct=(\d+) nominal_hz=8", line):
            distinct = int(match[1])
        elif match := re.fullmatch(r"clip_us\[\d{2}\] ([\d ]+)", line):
            samples.extend(map(int, match[1].split()))
        elif match := re.fullmatch(r"r[1-5] jobs ([\d/ ]+)", line):
            runs.append([number_group(match[1]), []])
        elif match := re.fullmatch(r"r[1-5] flips ([\d/ ]+)", line):
            require(runs and not runs[-1][1], "paired receipt sample rows")
            runs[-1][1] = number_group(match[1])
    require(len(cubes) == len(app_runs(boot)) and len(runs) == len(cubes) - 1 and len(trials) == 2
            and all(a >= 239 and b > 0 for a, b in trials)
            and distinct is not None and 0 < distinct <= 64, "complete scanout receipt")
    valid_samples(runs, boot)
    valid_times(samples)
    require(data == receipt(boot, cubes, runs, trials, samples, distinct), f"Boot {boot} canonical receipt")
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", metavar="REPO")
    parser.add_argument("--raw", type=Path, action="append", default=[], metavar="CAPTURE")
    parser.add_argument("--frames", type=Path, metavar="FRAMES.Y4M.GZ")
    parser.add_argument("--emit", type=Path, metavar="CAPTURE",
                        help="replay one capture and print its complete public receipt")
    args = parser.parse_args()
    if args.emit and args.raw:
        parser.error("use either --emit or --raw")
    try:
        if args.git:
            check_git(args.git)
        if args.emit or args.raw:
            reference = reference_bytes(args.frames, args.git)
        if args.emit:
            _, text = read_raw(args.emit, reference)
            print(text, end="")
            return
        if args.raw:
            results = [read_raw(path, reference) for path in args.raw]
            for boot, recorded in results:
                require(recorded == public(boot), f"Boot {boot} raw evidence matches receipt")
        else:
            results = [(boot, public(boot)) for boot in BOOTS]
        for boot, text in results:
            print(f"PASS Boot {boot} scanout receipt")
            lines = text.splitlines()
            for line in lines:
                if re.match(r"r[1-5] capture=off ", line):
                    print(f"  {line}")
            for line in lines[-5:]:
                print(f"  {line}")
    except (OSError, ValueError, KeyError, TypeError, EOFError, subprocess.CalledProcessError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        parser.exit(1, f"FAIL {error}\n")


if __name__ == "__main__":
    main()
