# SPDX-License-Identifier: MIT
"""Reconstruct a complete native comparison from its saved files."""
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / "check.py"))
SHARED = CHECK["SHARED"]
GATE = CHECK["GATE"]
SMOKE = runpy.run_path(str(HERE / "review_smoke.py"))
BUSY = runpy.run_path(str(HERE / "review_busybox.py"))
DISK = runpy.run_path(str(HERE / "review_install.py"))
require, sha = CHECK["require"], CHECK["sha"]


def inputs(out, record):
    require(record["schema"] == CHECK["SCHEMA"] and record["result"] == "pass", "incomplete comparison")
    require(type(record["native_helper"]) is bool and type(record["stress"]) is bool
            and record["accel"] in ("kvm", "tcg"), "comparison profile")
    require(record["sources"] == CHECK["fingerprints"](), "source fingerprints changed")
    origin = Path(record["origin"])
    qemu = record["qemu"]
    require(origin.is_absolute() and Path(qemu["path"]).is_absolute()
            and sha(qemu["path"]) == qemu["sha256"], "emulator changed")
    require(record["kernels"] == {name: sha(out / name) for name in CHECK["KERNELS"]}, "kernel set changed")
    for name, digest in CHECK["guest_pins"]().items():
        require(sha(out / "guestbin" / name) == digest, f"changed guest binary {name}")
    require(sha(out / "archive.cpio") == record["archive_sha256"]
            and GATE["artifact_hash"](out / "probes") == record["probes"], "program inputs changed")
    steps = CHECK["plan"](origin, qemu["path"], record["accel"], record["stress"])
    require(set(record["checks"]) == set(steps), "incomplete check set")
    for name, step in steps.items():
        entry = record["checks"][name]
        require(entry["argv"] == step["argv"] and entry["status"] == 0
                and entry["log_sha256"] == sha(out / (name + ".log")), f"invalid execution of {name}")
        if step["files"]:
            require(entry["artifacts"] == GATE["artifact_hash"](out / name), f"changed evidence for {name}")
    return SHARED["X86Run"](out, origin, record["accel"], qemu, record["native_helper"])


def compare_profiles(out, record, run):
    """Require the same corpus and the same guest probes for all eight pairs."""
    qemu = {k: run.qemu[k] for k in ("version", "sha256")}
    corpus = smp_output = None
    profiles = {}
    probes = {}
    inputs = {group: {p.name: sha(p) for p in (out / "probes" / group).glob("*.elf")}
              for group in ("smoke", "smp")}
    for device, kernel in (("serial", "image.Image"), ("network", "network.Image")):
        network = device == "network"
        profiles[device] = {}
        for cpus in range(1, 5):
            suffix = f"-{cpus}cpu" if cpus > 1 else ""
            prefix = "network-" if network else ""
            guest = out / (prefix + "guest" + suffix)
            smoke = SMOKE["review"](guest)
            busy = BUSY["review"](out / (prefix + "paired" + suffix))
            elf_inputs = dict(inputs["smoke"])
            if cpus > 1:
                elf_inputs.update(inputs["smp"])
            require(elf_inputs == SHARED["read"](guest / "results.json")["probes"], "probe inputs changed")
            for row in (smoke, busy):
                require(row["cpus"] == cpus and row["network"] is network and row["accel"] == run.accel,
                        f"wrong {device} comparison profile")
            require(smoke["kernels"]["keruba.elf"] == busy["keruba"]["sha256"] == record["kernels"][kernel],
                    "inconsistent Keruba kernels")
            require(smoke["qemu_sha256"] == qemu["sha256"] and smoke["qemu_version"] == qemu["version"]
                    and busy["qemu"] == qemu, "different QEMU")
            require(busy["archive"]["sha256"] == record["archive_sha256"], "different BusyBox archive")
            current = {key: busy[key] for key in ("linux", "archive", "busybox_sha256", "matched_cases", "interactive")}
            if corpus is None:
                corpus = current
            require(corpus == current, f"BusyBox observations changed at {cpus} CPUs on {device}")
            suite = smoke["cases"]
            for name, case in suite.items():
                require(probes.setdefault(name, case["archive_sha256"]) == case["archive_sha256"],
                        f"changed probe {name}")
            row = {"smoke_boots": smoke["counts"], "smoke_sha256": smoke["results_sha256"],
                   "paired_sha256": busy["manifest_sha256"], "paired_boots_per_kernel": busy["boots_per_kernel"]}
            if cpus > 1:
                smp = suite["smp-keruba"]["observed"]
                linux = suite["smp-linux"]["observed"]
                require(linux["serial_payload_hex"] == smp["serial_payload_hex"], "different SMP output")
                row["smp"] = {k: v for k, v in smp.items() if k != "serial_payload_hex"}
                if smp_output is None:
                    smp_output = smp["serial_payload_hex"]
                require(smp["serial_payload_hex"] == smp_output, "different SMP sessions")
            profiles[device][str(cpus)] = row
        require(any(profiles[device][str(n)]["smp"]["outstanding_at_stop"] for n in (2, 3, 4)),
                f"{device} shutdown never had an outstanding worker")
    return {"corpus": corpus, "profiles": profiles, "probe_archives": probes, "smp_payload_hex": smp_output}


def review(out, record):
    run = inputs(out, record)
    summary = compare_profiles(out, record, run)
    context = {"qemu": run.qemu, "linux": {"image_sha256": CHECK["X86"]["LINUX_SHA"]}}
    for name in ("linux", "keruba"):
        lines = (out / f"shell-{name}.log").read_bytes().splitlines()
        require(any(line.startswith(b"PASS stty speed,") for line in lines)
                and b"PASS 4-CPU serial shell affinity, CPU reporting, and shutdown" in lines,
                f"missing {name} terminal session")
    log = (out / "ssh-shell.log").read_bytes()
    live = set(re.findall(rb"(?m)^test_live_shell_(\w+) .* \.\.\. ok$", log))
    require(live == {b"ctrl_c_and_local_terminal_restore", b"smp_affinity",
                     b"hangup_stops_the_guest_and_restores_terminal", b"journal_persists_on_a_readonly_reboot"}
            and log.rstrip().endswith(b"OK"), "live SSH launcher coverage")
    shell = {name: SHARED["shell_boots"](out, context, name, x86=run) for name in CHECK["SHELL_CASES"]}
    root = {"kernels": record["kernels"], "smp": True, "stress": record["stress"]}
    SHARED["immediate"](out, root, context, x86=run)
    # The 25-login SSH series is always required, including when the optional
    # immediate Ctrl-C exercise is run separately.
    ssh = SHARED["dropbear"](out, dict(root, stress=True), context, x86=run)
    install = {str(n): DISK["review_install"](out / f"install-{n}cpu", record["kernels"]["disk.Image"],
                                             n, run.accel) for n in (1, 4)}
    exchange = DISK["review_ssh_disk"](out / "ssh-disk", record["kernels"]["network-disk.Image"], 4, run.accel)
    return {"schema": CHECK["SCHEMA"], "sources": record["sources"], "kernels": record["kernels"],
            "manifest_sha256": sha(out / "manifest.json"), "checks": len(record["checks"]),
            "accel": run.accel, "qemu": {k: run.qemu[k] for k in ("version", "sha256")},
            "shell": shell, "immediate_interrupts_per_kernel": 500 if record["stress"] else None,
            "ssh": ssh, "install": install, "ssh_disk": exchange, **summary}
