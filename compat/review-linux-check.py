#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recheck a successful local --network run, including any requested stress checks."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
from subprocess import CompletedProcess

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE.parent / "scripts/linux_check.py"))
M4 = runpy.run_path(str(HERE / "run-busybox-reference.py"))
SSH = runpy.run_path(str(HERE / "dropbear/run-ssh-pair.py"))
SERIES = runpy.run_path(str(HERE / "dropbear/run-ssh-series.py"))
META = runpy.run_path(str(HERE / "shell/test_metadata.py"))
CPIO = runpy.run_path(str(HERE / "shell/test_cpio.py"))
CONCURRENT = runpy.run_path(str(HERE / "dropbear/test_concurrent.py"))
IMMEDIATE = runpy.run_path(str(HERE / "shell/test_immediate.py"))
SHA = CHECK["sha"]
POLICY = "m3-deferred-call"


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


def busybox(out, root):
    baseline = out / "linux/manifest.json"
    # The baseline reader invokes QEMU --version. Only use our installed emulator.
    installed = shutil.which("qemu-system-aarch64")
    require(installed and read(baseline)["qemu"]["path"] == str(Path(installed).resolve()), "unexpected QEMU path")
    linux, expected, initial = M4["reviewed_baseline"](baseline)
    archive = read(out / "archive/archive.json")
    require(not initial and linux["archive"]["expectation_format"] == "raw-crlf", "need full raw corpus")
    require(linux["archive"]["path"] == str(out / "archive/initramfs.cpio")
            and archive["archive"] == observed((out / "archive/initramfs.cpio").read_bytes()), "different CPIO")
    pair = read(out / "paired/manifest.json")
    require(pair["linux_manifest"] == {"path": str(baseline), "sha256": SHA(baseline)}, "wrong Linux baseline")
    require(pair["keruba"] == {"image": str(out / "image.Image"), "sha256": root["kernels"]["image.Image"],
                               "revision": "source-" + root["inputs_sha256"]}, "wrong image")
    command = linux["qemu_argv"].copy()
    command[command.index("-kernel") + 1] = pair["keruba"]["image"]
    require(pair["qemu_argv"] == command and pair["linux_qemu_argv"] == linux["qemu_argv"], "launch changed")
    for key in ("archive", "qemu", "host_env", "runner_sha256", "interrupt_pause_ns"):
        require(pair[key] == linux[key], f"different {key}")
    for index, (boot, oracle) in enumerate(zip(pair["observations"], expected, strict=True), 1):
        directory = out / "paired" / f"boot-{index}"
        require(boot["run"] == directory.name and boot["result"] == "pass", "unaccepted Keruba boot")
        require(set(boot["logs"]) == set(linux["observations"][index-1]["logs"]), "missing logs")
        check_files(directory, boot["logs"])
        require(not (directory / "qemu-stderr.log").read_bytes(), "unexpected guest transport error")
        raw = (directory / "serial.log").read_bytes()
        M4["check_keruba_transport"](raw, boot["qemu_status"])
        M4["validate_timings"](read(directory / "serial-timing.json"))
        require(read(directory / "serial-input.json") == [cmd.hex() for _, cmd in M4["DRIVE"]], "different drive")
        actual = M4["parse_serial"](raw)
        require(actual == read(directory / "result.json"), "Keruba transcript disagrees with result")
        policy = M4["compare"](oracle, actual, allow_deferred_policy=True)
        require(policy == boot["policy_rejections"] == [POLICY], "wrong policy result")
    common = expected[0]["cases"].copy()
    rejection = {"linux": common.pop(POLICY), "keruba": actual["cases"][POLICY]}
    return {
        "linux": {k: v for k, v in linux["linux"].items() if k not in ("image", "config")},
        "qemu": {k: linux["qemu"][k] for k in ("version", "sha256")},
        "boots_per_kernel": len(expected), "archive": archive["archive"], "busybox": archive["busybox"],
        "binaries": {k: v["sha256"] for k, v in archive["binaries"].items()},
        "tools": {k: v["version"] for k, v in archive["toolchain"].items()}, "seeds": archive["seeds"],
        "runner_sha256": linux["runner_sha256"], "interrupt_pause_ns": linux["interrupt_pause_ns"],
        "matched_cases": common, "policy": {POLICY: rejection}, "interactive": expected[0]["interactive"],
    }


def batch(driver, folder, case, status):
    stem = driver["output_stem"](case)
    streams = [(folder / f"{stem}-{which}.bin").read_bytes() for which in ("stdout", "stderr")]
    driver["compare"](CompletedProcess([], status, *streams), case)


def concurrent(out, kernels):
    for guest in ("linux", "keruba"):
        folder = out / f"concurrent-{guest}"
        evidence = read(folder / "manifest.json")
        require(evidence["result"] == "pass" and evidence["kernel"] == kernels[guest]
                and evidence["credential_scratch_removed"] and evidence["poweroff"]["graceful"]
                and evidence["qemu_exit_before_cleanup"] == 0, "overlapping sessions")
        check_files(folder, evidence["evidence_sha256"])
        session, = evidence["sessions"]
        require(session["result"] == "pass" and evidence["pty_status"] == 23, "concurrent SSH exits")
        batch(CONCURRENT["DRIVER"], folder, CONCURRENT["CASE"], session["status"])
        require((folder / "ssh-pty-transcript.bin").read_bytes() == CONCURRENT["EXPECTED"].replace(b"\n", b"\r\n")
                and not (folder / "ssh-pty-stderr.bin").read_bytes(), "concurrent PTY transcript")
    return {"command_exit": session["status"], "pty_exit": evidence["pty_status"]}


def dropbear(out, root, corpus):
    pair = read(out / "ssh/manifest.json")
    require(pair["result"] == "pass", "SSH result")
    for guest, digest in (("linux", corpus["linux"]["image_sha256"]), ("keruba", root["kernels"]["network.Image"])):
        require(pair["kernels"][guest]["sha256"] == digest, "different SSH kernel")
    control = pair["boots"][0]
    driver = SSH["DRIVER"]
    for boot, name in zip(pair["boots"], ("linux-1", "linux-2", "keruba-1", "keruba-2"), strict=True):
        guest, folder = name.split("-")[0], out / "ssh" / name
        require(boot["guest"] == guest and boot["boot"] == name and boot["result"] == "pass", name)
        argv = boot["qemu_argv"]
        require(argv[argv.index("-kernel") + 1] == pair["kernels"][guest]["path"], "SSH -kernel")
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
        require(series["result"] == "pass" and series["credential_scratch_removed"]
                and series["qemu_exit_before_cleanup"] == 0 and series["poweroff"]["graceful"]
                and series["kernel"] == pair["kernels"]["keruba"] and len(series["sessions"]) == 25, "SSH series")
        check_files(folder, series["evidence_sha256"])
        SERIES["check_children"](folder / "serial.log", 25)
        for i, session in enumerate(series["sessions"], 1):
            require(session["result"] == "pass", "incomplete reuse run")
            batch(driver, folder, SERIES["command_case"](i, 64), session["status"])
    return {"boots_per_kernel": 2, "archive": pair["archive"],
            "binaries": {k: v["sha256"] for k, v in pair["binaries"].items()},
            "client": control["ssh"]["version"], "statuses": dict(SSH["SESSION_STATUS"]),
            "matched_streams": {k: observed(v) for k, v in reference.items()},
            "consecutive_logins": 25 if root["stress"] else None,
            "concurrent_sessions": concurrent(out, pair["kernels"])}


def system_cpio(out, root, corpus):
    folder = out / "system-cpio"
    record = read(folder / "manifest.json")
    archive = folder / "initramfs.cpio"
    require(record["result"] == "pass" and record["archive_sha256"] == SHA(archive)
            and record["busybox_sha256"] == M4["BUSYBOX_SHA"] and record["init_sha256"] == SHA(CPIO["INIT"])
            and record["qemu"]["sha256"] == corpus["qemu"]["sha256"], "system cpio inputs")
    reference = read(out / "linux/manifest.json")
    for boot, name in zip(record["boots"], ("linux-1", "linux-2", "keruba-1", "keruba-2"), strict=True):
        guest = name.split("-")[0]
        raw = folder / name / "serial.bin"
        kernel = Path(reference["linux"]["image"]) if guest == "linux" else out / "image.Image"
        require(boot["name"] == name and boot["result"] == "pass" and boot["qemu_status"] == 0
                and boot["serial_sha256"] == SHA(raw) and boot["kernel_sha256"] == SHA(kernel)
                and boot["qemu_argv"] == M4["qemu_command"](reference["qemu"]["path"], kernel, archive)
                and not (raw.parent / "qemu-stderr.bin").read_bytes(), name)
        CPIO["check"](guest, raw.read_bytes())
    return {"boots_per_kernel": 2, "archive_sha256": record["archive_sha256"], "init_sha256": record["init_sha256"],
            "packer": record["cpio"]["version"], "script_output_hex": CPIO["EXPECTED"].hex()}


def extra(out, root, corpus):
    for network, path, kernel in ((False, "guest", "image.Image"), (True, "network-guest", "network.Image")):
        folder = out / path
        guest = read(folder / "results.json")
        require(guest["kernel_sha256"] == root["kernels"][kernel] == SHA(folder / "kernel.Image")
                and guest["network"] is network and len(guest["cases"]) == 24
                and all(case["result"] == "pass" and case["qemu_status"] == 0 and case["stderr_bytes"] == 0
                        for case in guest["cases"].values()), "guest probes")
        CPIO["SMOKE"]["check_memory"]((folder / "memory-reuse/serial.bin").read_bytes(), 0)
        if not network:
            cases = list(guest["cases"])
        require(cases == list(guest["cases"]), "different device profile probes")
    folder = out / "shell-metadata"
    meta = read(folder / "manifest.json")
    require(meta["result"] == "pass" and (folder / "commands.ash").read_bytes() == META["COMMANDS"],
            "metadata test")
    for boot, (name, kernel) in zip(meta["boots"], (("linux", corpus["linux"]["image_sha256"]),
                                                 ("keruba", root["kernels"]["image.Image"])), strict=True):
        raw = folder / f"{name}.bin"
        require(boot["guest"] == name and boot["kernel_sha256"] == kernel and boot["launcher_status"] == 0
                and SHA(raw) == boot["serial_sha256"], "metadata guest")
        META["check"](raw.read_bytes())
        require(SHA(folder / f"{name}.cpio") == boot["archive_sha256"] == meta["boots"][0]["archive_sha256"],
                "direct shell archives")
        if not root["stress"]:
            continue
        direct = out / f"immediate-{name}"
        event = read(direct / "events.json")
        require(boot["archive_sha256"] == SHA(direct / "initramfs.cpio") == event["archive_sha256"],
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
    return {"guest_probes_on_both_profiles": cases, "shell_archive_sha256": boot["archive_sha256"],
            "metadata_transcript_sha256": observed(META["EXPECTED"])["sha256"],
            "immediate_interrupts_per_kernel": 500 if root["stress"] else None}


def review(out):
    root = read(out / "manifest.json")
    require(root["result"] == "pass" and root["network"] and root["paired"], "need successful --network")
    require(CHECK["inputs"](True) == root["inputs"] and CHECK["harness"](True) == root["harness"]
            and hashlib.sha256(json.dumps(root["inputs"], sort_keys=True).encode()).hexdigest()
            == root["inputs_sha256"], "sources changed")
    checks = """format image-tests image-lint image-guest-lint image-build smoke-oracles smoke
                collector-tests archive linux paired system-cpio shell-linux shell-keruba shell-metadata
                network-tests network-lint network-guest-lint network-build network-smoke
                ssh-reference-tests ssh-pair-tests ssh-series-tests ssh-pair ssh-shell
                concurrent-linux concurrent-keruba""".split()
    if root["stress"]:
        checks += ["ssh-series", "immediate-linux", "immediate-keruba"]
    require([c["name"] for c in root["checks"]] == checks and all(c["status"] == 0 for c in root["checks"]),
            "incomplete run")
    check_files(out, root["kernels"])
    check_files(out, {c["name"] + ".log": c["log_sha256"] for c in root["checks"]})
    corpus = busybox(out, root)
    manifests = ["manifest.json", "archive/archive.json", "linux/manifest.json", "paired/manifest.json",
                 "guest/results.json", "network-guest/results.json", "system-cpio/manifest.json",
                 "concurrent-linux/manifest.json", "concurrent-keruba/manifest.json",
                 "shell-metadata/manifest.json", "ssh/manifest.json"]
    if root["stress"]:
        manifests.extend(["immediate-linux/events.json", "immediate-keruba/events.json", "ssh-series/manifest.json"])
    return {"schema": "keruba-arm64-observations/1", "local_run": out.name,
            "manifests_sha256": {k: SHA(out / k) for k in manifests}, "rust": root["rust"].splitlines()[0],
            "inputs_sha256": root["inputs_sha256"], "kernels": root["kernels"], "corpus": corpus,
            "system_cpio": system_cpio(out, root, corpus), "ssh": dropbear(out, root, corpus),
            "additional_checks": extra(out, root, corpus)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="existing local --network directory, with original inputs")
    print(json.dumps(review(parser.parse_args().run.resolve()), indent=2))
