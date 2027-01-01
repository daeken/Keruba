#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recheck a successful local --network run, including any requested stress checks."""
import argparse
from dataclasses import dataclass
from functools import partial
import hashlib
import json
from pathlib import Path
import re
import runpy
import shutil
from subprocess import CompletedProcess

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE.parent / "scripts/linux_check.py"))
SMP = runpy.run_path(str(HERE.parent / "scripts/linux_smp.py"))
M4 = runpy.run_path(str(HERE / "run-busybox-reference.py"))
SSH = runpy.run_path(str(HERE / "dropbear/run-ssh-pair.py"))
SERIES = runpy.run_path(str(HERE / "dropbear/run-ssh-series.py"))
META = runpy.run_path(str(HERE / "shell/test_metadata.py"))
CPIO = runpy.run_path(str(HERE / "shell/test_cpio.py"))
SMOKE = CPIO["SMOKE"]
SHELL = runpy.run_path(str(HERE.parent / "scripts/linux_shell.py"))
CONCURRENT = runpy.run_path(str(HERE / "dropbear/test_concurrent.py"))
IMMEDIATE = runpy.run_path(str(HERE / "shell/test_immediate.py"))
SHA = CHECK["sha"]


@dataclass(frozen=True)
class X86Run:
    """Bind the x86 captures to their original paths, even after moving a run."""
    out: Path
    origin: Path
    accel: str
    qemu: dict
    native_helper: bool

    def recorded(self, path):
        return self.origin / path.relative_to(self.out)


def read(path):
    return json.loads(path.read_bytes())


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_files(directory, files):
    for name, digest in files.items():
        require(Path(name).name == name and SHA(directory / name) == digest, f"changed {directory}/{name}")


def observed(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def busybox(out, root, cpus=1):
    suffix = f"-{cpus}cpu" if cpus > 1 else ""
    baseline = out / ("linux" + suffix) / "manifest.json"
    paired = out / ("paired" + suffix)
    # The baseline reader invokes QEMU --version. Only use our installed emulator.
    installed = shutil.which("qemu-system-aarch64")
    require(installed and read(baseline)["qemu"]["path"] == str(Path(installed).resolve()), "unexpected QEMU path")
    linux, expected, initial = M4["reviewed_baseline"](baseline, cpus=cpus)
    archive = read(out / "archive/archive.json")
    require(not initial and linux["archive"]["expectation_format"] == M4["ACK_FORMAT"], "need full echo-ack corpus")
    require(linux["archive"]["path"] == str(out / "archive/initramfs.cpio")
            and archive["archive"] == observed((out / "archive/initramfs.cpio").read_bytes()), "different CPIO")
    pair = read(paired / "manifest.json")
    require(pair["cpus"] == cpus, "wrong BusyBox CPU count")
    require(pair["linux_manifest"] == {"path": str(baseline), "sha256": SHA(baseline)}, "wrong Linux baseline")
    require(pair["keruba"] == {"image": str(out / "image.Image"), "sha256": root["kernels"]["image.Image"],
                               "revision": "source-" + root["inputs_sha256"]}, "wrong image")
    command = linux["qemu_argv"].copy()
    command[command.index("-kernel") + 1] = pair["keruba"]["image"]
    require(pair["qemu_argv"] == command and pair["linux_qemu_argv"] == linux["qemu_argv"], "launch changed")
    for key in ("archive", "qemu", "host_env", "runner_sha256", "interrupt_pause_ns"):
        require(pair[key] == linux[key], f"different {key}")
    for index, (boot, oracle) in enumerate(zip(pair["observations"], expected, strict=True), 1):
        directory = paired / f"boot-{index}"
        require(boot["run"] == directory.name and boot["result"] == "pass", "unaccepted Keruba boot")
        require(set(boot["logs"]) == set(linux["observations"][index-1]["logs"]), "missing logs")
        check_files(directory, boot["logs"])
        require(not (directory / "qemu-stderr.log").read_bytes(), "unexpected guest transport error")
        raw = (directory / "serial.log").read_bytes()
        M4["check_keruba_transport"](raw, boot["qemu_status"], cpus=cpus)
        M4["validate_timings"](read(directory / "serial-timing.json"))
        require(read(directory / "serial-input.json") == [cmd.hex() for _, cmd in M4["DRIVE"]], "different drive")
        actual = M4["parse_serial"](raw)
        require(actual == read(directory / "result.json"), "Keruba transcript disagrees with result")
        policy = M4["compare"](oracle, actual)
        require(policy == boot["policy_rejections"] == [], "unexpected policy rejection")
    common = expected[0]["cases"].copy()
    return {
        "linux": {k: v for k, v in linux["linux"].items() if k not in ("image", "config")},
        "qemu": {k: linux["qemu"][k] for k in ("version", "sha256")},
        "boots_per_kernel": len(expected), "archive": archive["archive"], "busybox": archive["busybox"],
        "binaries": {k: v["sha256"] for k, v in archive["binaries"].items()},
        "tools": {k: v["version"] for k, v in archive["toolchain"].items()}, "seeds": archive["seeds"],
        "runner_sha256": linux["runner_sha256"], "interrupt_pause_ns": linux["interrupt_pause_ns"],
        "matched_cases": common, "policy": {}, "interactive": expected[0]["interactive"],
    }


def batch(driver, folder, case, status):
    stem = driver["output_stem"](case)
    streams = [(folder / f"{stem}-{which}.bin").read_bytes() for which in ("stdout", "stderr")]
    driver["compare"](CompletedProcess([], status, *streams), case)


def concurrent(out, pair, cpus, *, x86=None):
    prefix = "concurrent" if cpus == 1 else "concurrent-smp"
    expected_files = {"qemu-stderr.log", "serial.log", "ssh-pty-transcript.bin", "ssh-pty-stderr.bin",
                      "ssh-poweroff-stdout.bin", "ssh-poweroff-stderr.bin", "ssh-concurrent-stdin.bin",
                      "ssh-concurrent-stdout.bin", "ssh-concurrent-stderr.bin"}
    for guest in ("linux", "keruba"):
        folder = out / f"{prefix}-{guest}"
        evidence = read(folder / "manifest.json")
        require(evidence["result"] == "pass" and evidence["kernel"] == pair["kernels"][guest]
                and evidence["credential_scratch_removed"] and evidence["poweroff"]["graceful"]
                and evidence["qemu_exit_before_cleanup"] == 0 and evidence["qemu_exit"] == 0, "overlapping sessions")
        require(evidence["cpus"] == cpus and evidence["binaries"] == pair["binaries"]
                and evidence["source_sha256"] == SHA(HERE / "dropbear/test_concurrent.py")
                and evidence["driver_sha256"] == SHA(SSH["REFERENCE"])
                and all(evidence[k] == pair["boots"][0][k] for k in ("ssh", "qemu", "dropbearkey_container")),
                "concurrent SSH inputs")
        ssh_commands(evidence, folder, pair["kernels"][guest]["path"], cpus, x86=x86)
        require(set(evidence["evidence_sha256"]) == expected_files and not (folder / "qemu-stderr.log").read_bytes()
                and (folder / "ssh-concurrent-stdin.bin").read_bytes() == CONCURRENT["INPUT"],
                "concurrent SSH captures")
        check_files(folder, evidence["evidence_sha256"])
        session, = evidence["sessions"]
        require(session["result"] == "pass" and evidence["pty_status"] == 23, "concurrent SSH exits")
        batch(CONCURRENT["DRIVER"], folder, CONCURRENT["CASE"], session["status"])
        require((folder / "ssh-pty-transcript.bin").read_bytes() == CONCURRENT["expected_pty"](cpus)
                and not (folder / "ssh-pty-stderr.bin").read_bytes(), "concurrent PTY transcript")
    return {"cpus": cpus, "command_exit": session["status"], "pty_exit": evidence["pty_status"]}


def ssh_inputs(out, root, pair, *, x86=None):
    """Bind the paired runs to the tools and artifacts used by linux_check."""
    driver = SSH["DRIVER"]
    require(pair["schema"] == "keruba-dropbear-pair/1"
            and pair["source_sha256"] == SHA(HERE / "dropbear/run-ssh-pair.py")
            and pair["driver_sha256"] == SHA(SSH["REFERENCE"])
            and pair["init_sha256"] == SHA(HERE / "dropbear/init.sh")
            and pair["newc_builder_sha256"] == SHA(driver["M4_RUNNER"])
            and pair["linux_release"] == M4["LINUX_VERSION"]
            and pair["linux_commit"] == M4["LINUX_COMMIT"], "SSH inputs")
    parser = argparse.ArgumentParser(add_help=False)
    driver["add_tool_args"](parser)
    tools = parser.parse_args([])
    tools.x86_64 = bool(x86)
    driver["resolve_tools"](parser, tools)
    for name in ("busybox", "dropbear", "dropbearkey"):
        setattr(tools, name, out / "guestbin" / name if x86 else getattr(tools, name).resolve())
    binaries = driver["checked_artifacts"](tools)
    if x86:
        for item in binaries.values():
            item["path"] = str(x86.recorded(Path(item["path"])))
        linux = {"path": str(x86.origin / "guestbin/bzImage"), "sha256": driver["X86"]["LINUX_SHA"]}
        origin, qemu = x86.origin, x86.qemu
    else:
        reference = read(out / "linux/manifest.json")
        linux = {"path": reference["linux"]["image"], "sha256": reference["linux"]["image_sha256"]}
        origin, qemu = out, reference["qemu"]
    require(pair["binaries"] == binaries, "SSH binaries")
    require(pair["kernels"] == {
        "linux": linux,
        "keruba": {"path": str(origin / "network.Image"), "sha256": root["kernels"]["network.Image"]},
    }, "different SSH kernel")
    control = pair["boots"][0]
    client = driver["tool"](tools.ssh)
    container = None if x86 and x86.native_helper else driver["CONTAINER"]
    require(control["qemu"] == qemu and control["dropbearkey_container"] == container
            and control["ssh"]["path"] == client and control["ssh"]["sha256"] == SHA(Path(client)),
            "SSH tools")


def ssh_commands(boot, folder, kernel, cpus, *, x86=None):
    """Check each launch against the requested machine and CPU count."""
    driver = SSH["DRIVER"]
    argv = boot["qemu_argv"]
    forward = SSH["FORWARD"].fullmatch(argv[argv.index("-netdev") + 1])
    require(forward and 1 <= int(forward[1]) <= 65535, "SSH loopback forward")
    port = int(forward[1])
    common = (boot["qemu"]["path"], kernel, "<private-temp>/initramfs.cpio")
    if x86:
        expected = driver["X86"]["qemu_command"](*common, cpus=cpus, accel=x86.accel, network=True,
                                                serial=x86.recorded(folder) / "serial.log", port=port)
    else:
        expected = driver["qemu_command"](*common, folder / "serial.log", port, cpus=cpus)
    require(argv == expected, "SSH QEMU command")
    require(boot["ssh_argv"] == driver["ssh_command"](boot["ssh"]["path"], port, "<private-temp>/client",
                                                      f"<private-temp>/known_hosts-{port}"), "SSH client command")


def ssh_launch(boot, folder, kernel, *, x86=None):
    driver = SSH["DRIVER"]
    ssh_commands(boot, folder, kernel, 1, x86=x86)
    expected = {*SSH["COMPARE_FILES"], "qemu-stderr.log", "serial.log",
                "ssh-poweroff-stdout.bin", "ssh-poweroff-stderr.bin"}
    require(set(boot["evidence_sha256"]) == expected and not (folder / "qemu-stderr.log").read_bytes()
            and boot["ssh_status"] == driver["EXIT"] and boot["qemu_exit"] == 0, "SSH boot evidence")


def dropbear(out, root, corpus, *, x86=None):
    pair = read(out / "ssh/manifest.json")
    require(pair["result"] == "pass" and len(pair["boots"]) == 4, "SSH result")
    ssh_inputs(out, root, pair, x86=x86)
    control = pair["boots"][0]
    driver = SSH["DRIVER"]
    for boot, name in zip(pair["boots"], ("linux-1", "linux-2", "keruba-1", "keruba-2"), strict=True):
        guest, folder = name.split("-")[0], out / "ssh" / name
        require(boot["guest"] == guest and boot["boot"] == name and boot["result"] == "pass", name)
        ssh_launch(boot, folder, pair["kernels"][guest]["path"], x86=x86)
        argv = boot["qemu_argv"]
        SSH["launch_differences"](control["qemu_argv"], argv)
        for key in ("archive", "qemu", "ssh", "dropbearkey_container"):
            require(boot[key] == control[key], f"SSH {key}")
        require(boot["archive"] == pair["archive"] and boot["qemu"]["sha256"] == corpus["qemu"]["sha256"],
                "unbound SSH fixture")
        check_files(folder, boot["evidence_sha256"])
        raw = SSH["check_boot"](boot, folder, guest)
        if name == "linux-1":
            reference = raw
        require(not SSH["compare_raw"](reference, raw), "different SSH bytes")
        for case, session in zip(("DENIED", "COMMAND", "LARGE"), boot["sessions"][:3], strict=True):
            batch(driver, folder, driver[case], session["status"])
        require(raw["ssh-pty-transcript.bin"] == driver["PTY_EXPECTED"].replace(b"\n", b"\r\n")
                and not raw["ssh-pty-stderr.bin"], "PTY output")
    if root["stress"]:
        folder = out / "ssh-series"
        series = read(folder / "manifest.json")
        cpus = 4 if root["smp"] else 1
        require(series["result"] == "pass" and series["credential_scratch_removed"]
                and series["qemu_exit_before_cleanup"] == 0 and series["poweroff"]["graceful"]
                and series["kernel"] == pair["kernels"]["keruba"] and len(series["sessions"]) == 25
                and series["cpus"] == cpus and series["binaries"] == pair["binaries"]
                and all(series[k] == control[k] for k in ("ssh", "qemu", "dropbearkey_container")), "SSH series")
        ssh_commands(series, folder, series["kernel"]["path"], cpus, x86=x86)
        check_files(folder, series["evidence_sha256"])
        SERIES["check_children"](folder / "serial.log", 25)
        for i, session in enumerate(series["sessions"], 1):
            require(session["result"] == "pass", "incomplete reuse run")
            batch(driver, folder, SERIES["command_case"](i, 64), session["status"])
    return {"boots_per_kernel": 2, "archive": pair["archive"],
            "binaries": {k: v["sha256"] for k, v in pair["binaries"].items()},
            "client": control["ssh"]["version"], "statuses": dict(SSH["SESSION_STATUS"]),
            "matched_streams": {k: observed(v) for k, v in reference.items()},
            "pty_transcript": reference["ssh-pty-transcript.bin"].decode("ascii"),
            "consecutive_logins": 25 if root["stress"] else None,
            "consecutive_login_cpus": cpus if root["stress"] else None,
            "concurrent_sessions": concurrent(out, pair, 1, x86=x86),
            **({"concurrent_smp": concurrent(out, pair, 4, x86=x86)} if root["smp"] else {})}


def shell_boots(out, corpus, kind, *, x86=None):
    busybox = out / "guestbin/busybox" if x86 else SHELL["DEFAULT_BUSYBOX"]
    busybox_hash = CPIO["X86"]["BUSYBOX_SHA"] if x86 else M4["BUSYBOX_SHA"]
    folder = out / kind
    record = read(folder / "manifest.json")
    archive = folder / "initramfs.cpio"
    require(record["result"] == "pass" and record["archive_sha256"] == SHA(archive)
            and record["busybox_sha256"] == busybox_hash
            and record["qemu"]["sha256"] == corpus["qemu"]["sha256"], "shell boot inputs")
    summary = {"boots_per_kernel": 2, "archive_sha256": record["archive_sha256"]}
    if kind in ("busybox-init", "shell-metadata"):
        if kind == "busybox-init":
            schema = "keruba-busybox-init/1"
            commands, expected, validate = CPIO["INIT_COMMAND"], CPIO["INIT_EXPECTED"], CPIO["check_init"]
            if x86:
                expected = expected.replace(b"ttyAMA0", b"ttyS0")
                validate = partial(validate, expected=expected)
        else:
            schema = "keruba-shell-metadata/2"
            commands, expected, validate = META["COMMANDS"], META["EXPECTED"], META["check"]
        require(record["schema"] == schema
                and record["launcher_sha256"] == SHA(HERE.parent / "scripts/linux_shell.py")
                and record["command_hex"] == commands.hex() and (folder / "commands.ash").read_bytes() == commands
                and record["expected_hex"] == expected.hex() and (folder / "expected.bin").read_bytes() == expected
                and record["profile_sha256"] == SHA(HERE / "shell/profile")
                and record["inittab_sha256"] == SHA(HERE / "shell/inittab")
                and archive.read_bytes() == SHELL["archive"](busybox.read_bytes(), x86=bool(x86)),
                "BusyBox PID 1 inputs")
        summary.update(inittab_sha256=record["inittab_sha256"], profile_sha256=record["profile_sha256"],
                       output_hex=record["expected_hex"])
        if kind == "busybox-init":
            summary["command_hex"] = record["command_hex"]
        else:
            summary.update(commands_sha256=SHA(folder / "commands.ash"), exit_status=0)
    elif kind == "task-names":
        probes = out / ("guest/probes" if x86 else "guest")
        require(record["schema"] == "keruba-task-names/1"
                and record["init_sha256"] == SHA(CPIO["NAME_SCRIPT"])
                and record["expected_hex"] == CPIO["NAME_EXPECTED"].hex()
                and record["programs"] == {k: SHA(probes / (k + ".elf"))
                                            for k in CPIO["NAME_PROGRAMS"].values()}
                and archive.read_bytes() == CPIO["task_archive"](probes, busybox),
                "task name program inputs")
        summary.update(init_sha256=record["init_sha256"], programs=record["programs"],
                       output_hex=record["expected_hex"])
        validate = partial(CPIO["check_names"], x86=bool(x86))
    else:
        require(record["schema"] == "keruba-system-cpio/1" and record["init_sha256"] == SHA(CPIO["INIT"]),
                "system cpio inputs")
        summary.update(init_sha256=record["init_sha256"], packer=record["cpio"]["version"],
                       script_output_hex=CPIO["EXPECTED"].hex())
        validate = partial(CPIO["check"], x86=bool(x86))
    if x86:
        require(record["qemu"] == x86.qemu, "shell emulator identity")
        linux = out / "guestbin/bzImage"
    else:
        reference = read(out / "linux/manifest.json")
        linux = Path(reference["linux"]["image"])
    require(len(record["boots"]) == 4, f"incomplete {kind} boots")
    for boot, name in zip(record["boots"], ("linux-1", "linux-2", "keruba-1", "keruba-2"), strict=True):
        guest = name.split("-")[0]
        raw = folder / name / "serial.bin"
        kernel = linux if guest == "linux" else out / "image.Image"
        if x86:
            cmd = CPIO["X86"]["qemu_command"](x86.qemu["path"], x86.recorded(kernel),
                                              x86.recorded(archive), accel=x86.accel)
            cmd[-1] = cmd[-1].replace(" quiet ", " ")
        else:
            cmd = M4["qemu_command"](reference["qemu"]["path"], kernel, archive)
        require(boot["name"] == name and boot["result"] == "pass" and boot["qemu_status"] == 0
                and boot["serial_sha256"] == SHA(raw) and boot["kernel_sha256"] == SHA(kernel)
                and boot["qemu_argv"] == cmd
                and not (raw.parent / "qemu-stderr.bin").read_bytes(), name)
        validate(guest, raw.read_bytes())
    return summary


def guest_probes(folder, digest, network, cpus=1):
    guest = read(folder / "results.json")
    image = folder / "kernel.Image"
    require(guest["kernel_sha256"] == digest == SHA(image) and guest["network"] is network
            and guest["cpus"] == cpus, "guest profile")
    programs = {}
    for name, source, suffix in SMOKE["probe_sources"](True):
        elf = folder / (name + ".elf")
        meta = guest["probes"][name]
        require(SHA(source / (name + suffix)) == meta["source_sha256"]
                and SHA(elf) == meta["elf_sha256"], "guest probe inputs")
        if suffix == ".c":
            require(SHA(source / "guest-start.S") == meta["startup_sha256"]
                    and SHA(source / "raw-call.h") == meta["raw_call_sha256"], "probe support inputs")
        programs[name] = elf.read_bytes()
    require(programs.keys() == guest["probes"].keys(), "extra guest probes")
    cases = SMOKE["guest_cases"](programs)
    require(list(guest["cases"]) == [c[0] for c in cases], "different guest cases")
    qemu = SMOKE["executable"]("qemu-system-aarch64")
    for name, archive, ram, expected in cases:
        case = guest["cases"][name]
        path = folder / name
        cpio = path / "initramfs.cpio"
        if archive is None:
            require(not cpio.exists() and case["archive_sha256"] is None, "unexpected archive")
        else:
            require(archive == cpio.read_bytes() and SHA(cpio) == case["archive_sha256"], "changed initrd")
        cmd, drive = SMOKE["guest_command"](SSH["DRIVER"] if network else None, qemu, image, name, cpio,
                                            archive, ram, cpus=cpus)
        raw = (path / "serial.bin").read_bytes()
        require(case["result"] == "pass" and case["command"] == cmd
                and case.get("serial_input_hex", []) == [data.hex() for _, data in drive]
                and case["stderr_bytes"] == 0 and not (path / "qemu-stderr.bin").read_bytes()
                and case["serial_bytes"] == len(raw) and case["serial_sha256"] == observed(raw)["sha256"],
                f"unexpected guest log or command for {name}")
        SMOKE["check_guest"](folder, name, expected, raw, case["qemu_status"], cpus=cpus)
    return list(guest["cases"])


def smp_probes(folder, root, corpus):
    """Check the complete paired six-program archive on both machine profiles."""
    data = read(folder / "results.json")
    kernels = {"keruba.Image": root["kernels"]["image.Image"],
               "network.Image": root["kernels"]["network.Image"],
               "linux.Image": corpus["linux"]["image_sha256"]}
    require(data["kernels"] == kernels, "wrong SMP kernel")
    check_files(folder, kernels)
    qemu = SMOKE["executable"]("qemu-system-aarch64")
    require(data["qemu_sha256"] == SHA(Path(qemu)) == corpus["qemu"]["sha256"]
            and data["qemu"] == corpus["qemu"]["version"]
            and data["runner_sha256"] == SHA(HERE.parent / "scripts/linux_smp.py"),
            "wrong SMP launcher or emulator")
    archive = folder / "initramfs.cpio"
    require(SHA(folder / "busybox") == data["busybox_sha256"] == M4["BUSYBOX_SHA"]
            and data["probes"] == {name: SHA(folder / (name + ".elf")) for name in SMP["PROBES"]}
            and SHA(archive) == data["archive_sha256"] and archive.read_bytes() == SMP["archive"](folder),
            "wrong SMP archive")
    cases = list(SMP["cases"](True, True))
    require(set(data["cases"]) == {c[0] for c in cases}, "incomplete SMP boot set")
    observations = {}
    for name, image, linux, net, cpus in cases:
        evidence = data["cases"][name]
        raw = (folder / name / "serial.bin").read_bytes()
        err = (folder / name / "qemu-stderr.bin").read_bytes()
        require(evidence["command"] == SMP["qemu_command"](qemu, folder / image, archive, cpus, net)
                and evidence["result"] == "pass" and evidence["serial_sha256"] == observed(raw)["sha256"],
                f"wrong SMP boot command or capture for {name}")
        try:
            parsed = SMP["check_result"](raw, err, evidence["qemu_status"], cpus, linux)
        except SMP["smoke"].SmokeError as error:
            raise ValueError(f"SMP transcript for {name}: {error}") from error
        require(parsed == evidence["observed"], "wrong SMP observation")
        observations[name] = parsed
    for prefix in ("keruba", "keruba-network"):
        require(any(observations[f"{prefix}-{n}"]["outstanding_at_stop"] for n in SMP["COUNTS"]),
                "no in-flight shutdown observed")
    return {"archive_sha256": data["archive_sha256"], "probes": data["probes"], "boots": observations}


def smp_boots(out, root, corpus):
    result = smp_probes(out / "smp", root, corpus)
    for name in ("linux", "keruba"):
        require(b"PASS 4-CPU serial shell affinity, CPU reporting, and shutdown" in
                (out / f"shell-{name}.log").read_bytes().splitlines(), "missing SMP serial session")
    require(re.search(rb"(?m)^test_live_shell_smp_affinity .* \.\.\. ok$",
                      (out / "ssh-shell.log").read_bytes()), "missing SMP SSH session")
    return {**result, "interactive_cpus": 4}


def standalone_smp(folder, baseline):
    """Bind a separate 12-boot run to the images in a fully reviewed network run."""
    corpus = baseline["corpus"]
    probes = smp_probes(folder, baseline, corpus)
    return {"schema": "keruba-arm64-smp-probes/1", "local_run": folder.name,
            "results_sha256": SHA(folder / "results.json"),
            "network_run": baseline["local_run"],
            "network_manifest_sha256": baseline["manifests_sha256"]["manifest.json"],
            "inputs_sha256": baseline["inputs_sha256"], "kernels": baseline["kernels"],
            "linux": corpus["linux"], "qemu": corpus["qemu"],
            "busybox_sha256": M4["BUSYBOX_SHA"], "runner_sha256": SHA(HERE.parent / "scripts/linux_smp.py"),
            **probes}


def immediate(out, root, corpus, *, x86=None):
    archive = SHA(out / "busybox-init/initramfs.cpio")
    cpus = 4 if root["smp"] else 1
    for name, kernel in (("linux", corpus["linux"]["image_sha256"]), ("keruba", root["kernels"]["image.Image"])):
        if not root["stress"]:
            continue
        direct = out / f"immediate-{name}"
        event = read(direct / "events.json")
        flag = "--linux-image" if name == "linux" else "--kernel"
        original = x86.recorded(direct) if x86 else direct
        expected = [flag, str(original / "kernel.Image"), "--cpus", str(cpus),
                    "--archive-out", str(original / "initramfs.cpio")]
        if x86:
            expected.extend(["--x86_64", "--accel", x86.accel, "--busybox",
                             str(x86.origin / "guestbin/busybox"), "--qemu", x86.qemu["path"]])
        require(event["cpus"] == cpus and event["command"][3:] == expected, "immediate shell CPU profile")
        require(archive == SHA(direct / "initramfs.cpio") == event["archive_sha256"],
                "immediate shell archive")
        require(event["kernel_sha256"] == kernel == SHA(direct / "kernel.Image") and event["launcher_status"] == 0
                and event["requested_iterations"] == len(event["iterations"]) == 500 and event["pause_ms"] == 0
                and not event["duplicate_ready_iterations"] and not event["unexpected_tail_iterations"]
                and all(it["matches"] for it in event["iterations"]), "immediate Ctrl-C")
        command = IMMEDIATE["COMMANDS"]["printf"]
        require(event["writer"] == "printf" and event["workload_hex"] == command.hex(), "wrong stress command")
        session = (direct / "serial.bin").read_bytes().partition(b"keruba$ ")[2]
        cycle = command[:-1] + IMMEDIATE["MARKER"] + IMMEDIATE["EXPECTED_TAIL"]
        require(session.startswith(cycle * 500 + b"exit\r\n"), "unexpected immediate interrupt stream")
    return archive, cpus


def extra(out, root, corpus):
    for network, path, kernel in ((False, "guest", "image.Image"), (True, "network-guest", "network.Image")):
        checked = guest_probes(out / path, root["kernels"][kernel], network)
        if not network:
            cases = checked
        require(cases == checked, "different device profile probes")
        if root["smp"]:
            multi = out / (path + "-4cpu")
            require(guest_probes(multi, root["kernels"][kernel], network, 4) == cases, "different SMP probes")
            single = read(out / path / "results.json")
            parallel = read(multi / "results.json")
            require(single["probes"] == parallel["probes"] and all(
                single["cases"][case]["archive_sha256"] == parallel["cases"][case]["archive_sha256"]
                for case in cases), "changed SMP probe programs or archive")
    archive, cpus = immediate(out, root, corpus)
    return {"guest_probes_on_both_profiles": cases, "guest_probe_cpu_counts": [1, 4] if root["smp"] else [1],
            "shell_archive_sha256": archive,
            "metadata_transcript_sha256": observed(META["EXPECTED"])["sha256"],
            "immediate_interrupts_per_kernel": 500 if root["stress"] else None,
            "immediate_interrupt_cpus": cpus if root["stress"] else None}


def review(out):
    root = read(out / "manifest.json")
    require(root["result"] == "pass" and root["network"] and root["paired"], "need successful --network")
    require(CHECK["inputs"](True) == root["inputs"] and CHECK["harness"](True) == root["harness"]
            and hashlib.sha256(json.dumps(root["inputs"], sort_keys=True).encode()).hexdigest()
            == root["inputs_sha256"], "sources changed")
    checks = "rust-host format image-tests image-lint image-guest-lint image-build smoke-oracles smoke".split()
    if root["smp"]:
        checks.append("smoke-4cpu")
    checks += ["collector-tests", "rust-sysroot", "archive", "linux", "paired"]
    if root["smp"]:
        checks += ["linux-2cpu", "paired-2cpu", "linux-3cpu", "paired-3cpu", "linux-4cpu", "paired-4cpu"]
    checks += """system-cpio busybox-init task-names shell-linux shell-keruba shell-metadata
                network-format network-tests network-lint network-guest-lint network-build network-smoke""".split()
    if root["smp"]:
        checks.append("network-smoke-4cpu")
    checks += """ssh-reference-tests ssh-pair-tests ssh-series-tests ssh-pair ssh-shell
                concurrent-linux concurrent-keruba""".split()
    if root["smp"]:
        checks += ["concurrent-smp-linux", "concurrent-smp-keruba"]
    if root["stress"]:
        checks += ["ssh-series"]
    if root["smp"]:
        checks += ["smp-options", "smp-oracles", "smp"]
    if root["stress"]:
        checks += ["immediate-linux", "immediate-keruba"]
    require([c["name"] for c in root["checks"]] == checks
            and all(c["status"] == 0 and "error" not in c for c in root["checks"]), "incomplete run")
    check_files(out, root["kernels"])
    check_files(out, {c["name"] + ".log": c["log_sha256"] for c in root["checks"]})
    corpus = busybox(out, root)
    manifests = ["manifest.json", "archive/archive.json", "linux/manifest.json", "paired/manifest.json",
                 "guest/results.json", "network-guest/results.json", "system-cpio/manifest.json", "busybox-init/manifest.json",
                 "task-names/manifest.json", "concurrent-linux/manifest.json", "concurrent-keruba/manifest.json",
                 "shell-metadata/manifest.json", "ssh/manifest.json"]
    if root["stress"]:
        manifests.extend(["immediate-linux/events.json", "immediate-keruba/events.json", "ssh-series/manifest.json"])
    if root["smp"]:
        manifests += ["guest-4cpu/results.json", "network-guest-4cpu/results.json",
                      "smp/results.json", "concurrent-smp-linux/manifest.json",
                      "concurrent-smp-keruba/manifest.json"]
        for n in (2, 3, 4):
            require(busybox(out, root, n) == corpus, "BusyBox observations changed with CPU count")
            manifests += [f"linux-{n}cpu/manifest.json", f"paired-{n}cpu/manifest.json"]
    corpus["cpu_counts"] = [1, 2, 3, 4] if root["smp"] else [1]
    return {"schema": "keruba-arm64-observations/1", "local_run": out.name,
            "manifests_sha256": {k: SHA(out / k) for k in manifests}, "rust": root["rust"].splitlines()[0],
            "inputs_sha256": root["inputs_sha256"], "kernels": root["kernels"], "corpus": corpus,
            "system_cpio": shell_boots(out, corpus, "system-cpio"),
            "busybox_init": shell_boots(out, corpus, "busybox-init"),
            "task_names": shell_boots(out, corpus, "task-names"),
            "shell_metadata": shell_boots(out, corpus, "shell-metadata"),
            "ssh": dropbear(out, root, corpus),
            **({"smp": smp_boots(out, root, corpus)} if root["smp"] else {}),
            "additional_checks": extra(out, root, corpus)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="existing local --network directory, with original inputs")
    parser.add_argument("--standalone-smp", type=Path, metavar="DIR",
                        help="after checking the network run, report a separate linux_smp.py capture of its images")
    args = parser.parse_args()
    result = review(args.run.resolve())
    if args.standalone_smp:
        result = standalone_smp(args.standalone_smp.resolve(), result)
    print(json.dumps(result, indent=2))
