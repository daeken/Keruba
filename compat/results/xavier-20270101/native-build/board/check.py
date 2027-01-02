#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the saved record of the first Xavier-built Xavier Image."""

import argparse
from hashlib import sha256
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify_file(path, expected):
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    require(path.stat().st_size == expected["bytes"], f"length mismatch for {path}")
    require(digest.hexdigest() == expected["sha256"], f"SHA-256 mismatch for {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("image", "elf", "log", "qemu-rehearsal"):
        parser.add_argument(f"--{name}", type=Path)
    args = parser.parse_args()
    record = json.loads((HERE / "record.json").read_text())

    try:
        for filename, facts in record["public_files"].items():
            verify_file(HERE / filename, facts)

        outputs = record["board_outputs"]
        matched = []
        for control in record["alpine_aarch64_controls"]:
            same = all(control[name] == outputs[name] for name in ("image", "elf"))
            require(same == (control["checkout"] == record["source"]["checkout"]),
                    "control outcome disagrees with the recorded checkout")
            if same:
                matched.append(control["host_linker"])
        require(len(set(matched)) == 2, "expected two distinct matching linker setups")

        qemu = record["qemu"]
        require(qemu["image"] == outputs["image"]["sha256"], "QEMU used a different Image")
        require([boot["boot"] for boot in qemu["boots"]] == [1, 2], "expected two QEMU boots")
        require(qemu["fixture"] != qemu["boots"][0]["disk_after"], "first QEMU boot left no disk changes")

        transcript = (HERE / "transcript.txt").read_text()
        markers = ("marker written and synced", "marker persisted")
        for index, marker in enumerate(markers, 1):
            heading = f"QEMU disk boot {index}\n"
            require(heading in transcript, f"missing QEMU boot {index} excerpt")
            section = transcript.split(heading, 1)[1].split("QEMU disk boot", 1)[0]
            for expected in (marker, "Keruba SMP online=4", "Keruba power down"):
                require(expected in section, f"QEMU boot {index} missing {expected}")

        cboot = record["first_cboot"]
        serial_path = HERE / "first-attempt.bin"
        verify_file(serial_path, cboot["serial"])
        serial = serial_path.read_bytes().splitlines()
        require(serial[-2:] == [
            f'Keruba SDMMC4 Some({cboot["sdmmc_cmd"]}) Interrupt({cboot["sdmmc_interrupt"]})'.encode(),
            f'Keruba boot refused eMMC root errno {cboot["root_errno"]}'.encode(),
        ], "CBoot serial disagrees with the recorded refusal")

        for name in ("image", "elf", "log"):
            path = getattr(args, name)
            if path is not None:
                verify_file(path, outputs[name])
        if args.qemu_rehearsal is not None:
            for boot in qemu["boots"]:
                verify_file(args.qemu_rehearsal / f'boot-{boot["boot"]}.bin', boot["serial"])
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")

    print("Verified the Xavier build, Alpine controls, two QEMU boots and CBoot refusal record.")


if __name__ == "__main__":
    main()
