#!/usr/bin/env python3
"""Check the public receipt and optionally rederive it from private ZIPs."""

import argparse
import gzip
import io
from hashlib import sha256
import json
from pathlib import Path
import re
from zipfile import BadZipFile, ZipFile

RECEIPT = Path(__file__).with_name("receipt.txt")
HEADER = (
    "boot result poll_us call_us state_at_500ms reads writes flushes ubuntu manifest_sha256"
)
HEX = r"[0-9a-f]{64}"
PENDING = "01fb01f6/0/1"
PAYLOAD = "43850995d0c607238842bb3542fe2245f2f0a1e22c32904b69546006afdcad28"
SECTOR_TIMES = {
    171: ("16656", "0", "68859", "68859"),
    172: ("176", "0", "75989", "661"),
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def snapshot(present, irq, count, base):
    return f"{int(present, base):08x}/{int(irq, base):x}/{int(count)}"


def check_roundtrip(boot, serial, post, image):
    first, = re.findall(r"SDMMC4 first write [^\r\n]*elapsed_us=(\d+) ok=true", serial)
    writes, = re.findall(r"eMMC root reads=\d+ writes=(\d+) flushes=", serial)
    timing, = re.findall(
        r"SDMMC4 completed sectors=(\d+) over_500ms=(\d+) longest_us=(\d+) "
        r"longest_after_first_us=(\d+)", serial
    )
    sectors, slow, longest, later = map(int, timing)
    require(sectors == int(writes) * 8 and sectors > 1, f"boot {boot}: sector count")
    require(longest == max(int(first), later) and 0 < later <= longest
            and (slow > 0) == (longest > 500000) and slow <= sectors,
            f"boot {boot}: sector duration bounds")
    require(timing == SECTOR_TIMES[boot], f"boot {boot}: sector measurements")
    actions = ["write"] if boot == 171 else ["read", "clean"]
    serial = serial.replace("\r", "")
    steps = re.findall(r"^PASS Xavier eMMC (\w+) 8389156 bytes$", serial, re.M)
    require(steps == actions and all(f"disk{verb}=0\n" in serial for verb in actions),
            f"boot {boot}: Alpine operations")
    require(serial.count(f"{PAYLOAD}  /var/lib/keruba-emmc-run/data\n") == len(actions),
            f"boot {boot}: Alpine file digest")
    marker = f"roundtrip_sha256={PAYLOAD}" if boot == 171 else "roundtrip_absent=yes"
    require(marker in post.splitlines(), f"boot {boot}: Ubuntu readback")
    with gzip.GzipFile(fileobj=io.BytesIO(image)) as compressed:
        buf = compressed.read(64 * 1024 * 1024 + 1)
    require(len(buf) == 64 * 1024 * 1024 and
            f"inner_sha256={sha256(buf).hexdigest()}" in post.splitlines(),
            f"boot {boot}: Ubuntu filesystem image")


def derive(boot, archive):
    with ZipFile(archive) as z:
        raw_manifest = z.read("checksums.json")
        manifest = json.loads(raw_manifest)

        def read(name):
            data = z.read(name)
            expected = manifest[name]
            require(
                len(data) == expected["bytes"] and sha256(data).hexdigest() == expected["sha256"],
                f"boot {boot}: digest or size mismatch for {name}",
            )
            return data

        names = z.namelist()
        serial_name = "first-serial.bin" if "first-serial.bin" in names else "first-attempt.bin"
        serial = read(serial_name).decode("ascii", errors="replace")
        post = read("postboot-ubuntu.txt").decode("ascii")
        if boot in SECTOR_TIMES:
            check_roundtrip(boot, serial, post, read("after.ext4.gz"))
        ubuntu = "checked"
        if "first-ubuntu-return.rx" in names:
            crash = read("first-ubuntu-return.rx")
            linux, panic, reboot = (
                crash.find(token) for token in (b"Linux version 4.9", b"Kernel panic", b"Rebooting in")
            )
            require(0 <= linux < panic < reboot, f"boot {boot}: missing Ubuntu restart sequence")
            ubuntu = "reboot-checked"

    require(
        all(re.search(pattern, post, re.M) for pattern in (
            rf"^guard_sha256={HEX}$",
            rf"^inner_sha256={HEX}$",
            r"^FIEMAP matched all 16386 pages on emmc including both guards$",
            rf"^checked{boot}\.img: OK$",
            r"^Pass 5: Checking group summary information$",
            rf"^checked{boot}\.img: \d+/\d+ files .*\bblocks$",
        )),
        f"boot {boot}: missing Ubuntu checks",
    )
    reads, writes, flushes, stop = re.findall(
        r"eMMC root reads=(\d+) writes=(\d+) flushes=(\d+) stop=(\S+)", serial
    )[0]
    first = re.search(r"SDMMC4 first write [^\r\n]*elapsed_us=(\d+) ok=(true|false)", serial)
    failure = re.search(
        r"SDMMC4 write [^\r\n]*cmd=Some\(24\) elapsed_us=(\d+) error="
        r"Io\(WriteTransferTimeout\(WriteTimeout \{ waited_us: (\d+), present: (\d+), "
        r"interrupt_status: (\d+), [^\r\n]*block_count: (\d+)", serial
    )
    samples = re.findall(
        r"SDMMC4 PIO (\w+) wait_us=(\d+) present=0x([0-9a-f]+) "
        r"irq=0x([0-9a-f]+) blocks=(\d+)", serial
    )
    by_point = {point: (delay, state, irq, count) for point, delay, state, irq, count in samples}
    require(len(by_point) == len(samples), f"boot {boot}: duplicate PIO samples")
    state500 = "-"
    if "Delayed" in by_point:
        delay, state, irq, count = by_point["Delayed"]
        require(delay == "500000", f"boot {boot}: wrong delayed sample time")
        state500 = snapshot(state, irq, count, 16)

    if failure:
        call, poll, state, irq, count = failure.groups()
        if not first or first[2] == "false":
            result = "timeout"
        else:
            raise ValueError(f"boot {boot}: conflicting first-write outcome")
        if poll == "500000":
            state500 = snapshot(state, irq, count, 10)
        require(stop == "Err(5)" and writes == flushes == "0", f"boot {boot}: unexpected root stop")
    else:
        require(first and first[2] == "true", f"boot {boot}: missing successful first write")
        result, call, poll = "complete", first[1], "-"
        if "Complete" in by_point:
            poll, _, irq, count = by_point["Complete"]
            require(int(irq, 16) & 2 and count == "0", f"boot {boot}: missing PIO completion")
            require({"Ready", "Filled"} <= by_point.keys(), f"boot {boot}: missing FIFO samples")
        require(stop == "Ok(())" and "Alpine Linux" in serial, f"boot {boot}: missing root boot")
    return " ".join((str(boot), result, poll, call, state500, reads, writes, flushes,
                     ubuntu, sha256(raw_manifest).hexdigest()))


def public_rows():
    header, *lines = RECEIPT.read_text(encoding="ascii").splitlines()
    require(header == HEADER, "receipt header")
    rows = {}
    for line in lines:
        boot, result, poll, call, at_500, reads, writes, flushes, ubuntu, digest = line.split()
        n = int(boot)
        require(n == 158 + len(rows) and n <= 172, "boot sequence")
        require(re.fullmatch(HEX, digest), f"boot {boot}: manifest digest")
        require(int(reads) > 0 and int(call) > 0, f"boot {boot}: missing counters")
        require(ubuntu == ("reboot-checked" if n == 161 else "checked"), f"boot {boot}: Ubuntu check")
        if poll != "-":
            require(0 <= int(poll) <= int(call), f"boot {boot}: invalid timing")
        require(
            at_500 == "-" or re.fullmatch(r"[0-9a-f]{8}/[0-9a-f]+/\d+", at_500),
            f"boot {boot}: state encoding",
        )
        if result == "timeout":
            require(writes == flushes == "0" and poll != "-", f"boot {boot}: timeout counters")
        else:
            require(result == "complete" and int(writes) > 0 and int(flushes) > 0,
                    f"boot {boot}: missing completion counters")
        if n in (158, 159, 162):
            require(result == "timeout" and poll == "500000" and at_500 == PENDING,
                    f"boot {boot}: initial cutoff evidence")
        elif n >= 163:
            require(result == "complete" and poll != "-" and 0 <= int(poll) <= 2_000_000,
                    f"boot {boot}: missing bounded PIO completion")
            require(at_500 == (PENDING if int(poll) > 500_000 else "-"),
                    f"boot {boot}: unexpected delay sample")
        rows[n] = line
    require(len(rows) == 15, "expected all boots 158 through 172")
    require(rows[163].split()[1:5] == ["complete", "659000", "684959", PENDING],
            "boot 163: delayed-success evidence")
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--raw", metavar="BOOT=ZIP", nargs="+", help="compare archive evidence")
    group.add_argument("--derive", metavar="BOOT=ZIP", nargs="+", help="print archive rows")
    args = parser.parse_args()
    try:
        if args.derive:
            print(HEADER)
        else:
            rows = public_rows()
        for item in args.derive or args.raw or []:
            boot, archive = item.split("=", 1)
            line = derive(int(boot), archive)
            if args.derive:
                print(line)
            else:
                require(line == rows[int(boot)], f"boot {boot}: evidence differs from receipt")
        if not args.derive:
            print(f"Verified {len(rows)} public rows and {len(args.raw or [])} private archives.")
    except (ValueError, OSError, EOFError, KeyError, IndexError, BadZipFile) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
