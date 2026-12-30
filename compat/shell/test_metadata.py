#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare a bounded ash filesystem transcript using the two direct-shell images."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "scripts/linux_shell.py"
COMMANDS = b"""(
set -e
mkdir /tmp/work
cd /tmp/work
echo META_BEGIN
stat -c '%a %s %b %B %h' .
printf x >x
ln x hard
ln -s x sym
: >z
stat -c '%a %s %b %B %h' . x hard sym z
busybox truncate -s 4097 z
stat -c '%a %s %b %B %h' z
mkdir e d
mv x y
stat -c '%a %s %b %B %h' . d
rmdir d
mv e f
mv sym s
stat -c '%a %s %b %B %h' . f
du -sk .
busybox truncate -s 0 z
dd if=/bin/busybox of=z bs=4097 count=1 2>/dev/null
stat -c '%b %B' z
for i in 127 128; do
  ln -s "$(printf "%0${i}d" 0)" link
  stat -c '%s %b' link
  rm link
done
echo META_END
)
echo META_EXIT=$?
exit
"""
EXPECTED = b"""META_BEGIN
755 40 0 512 2
755 120 0 512 2
644 1 8 512 2
644 1 8 512 2
777 1 0 512 1
644 0 0 512 1
644 4097 0 512 1
755 160 0 512 4
755 40 0 512 2
755 140 0 512 3
755 40 0 512 2
4\t.
16 512
127 0
128 8
META_END
""".replace(b"\n", b"\r\n")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(raw, guest):
    poweroff = b"reboot: Power down\r\n" if guest == "linux" else b"Keruba power down\n"
    marker = b"\r\nMETA_BEGIN\r\n"
    if raw.count(marker) != 1 or raw.count(b"\r\nMETA_END\r\n") != 1:
        raise ValueError("missing or duplicated transcript boundary")
    start = raw.index(marker) + 2
    if raw[start:start + len(EXPECTED)] != EXPECTED:
        raise ValueError(f"metadata transcript differs: {raw[start:start + len(EXPECTED)]!r}")
    if raw.count(b"\r\nMETA_EXIT=0\r\n") != 1 or not raw.endswith(poweroff):
        raise ValueError("missing successful child status or shell shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--linux-image", type=Path, required=True)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    if out.is_relative_to(ROOT):
        parser.error("use a fresh directory outside the checkout")
    out.mkdir(mode=0o700)
    (out / "commands.ash").write_bytes(COMMANDS)
    (out / "expected.bin").write_bytes(EXPECTED)
    record = {"schema": "keruba-shell-metadata/1", "result": "incomplete",
              "test_sha256": sha(Path(__file__)), "launcher_sha256": sha(LAUNCHER), "boots": []}
    try:
        for name, flag, path in (("linux", "--linux-image", args.linux_image),
                                 ("keruba", "--kernel", args.kernel)):
            archive = out / (name + ".cpio")
            kernel = path.resolve()
            cmd = [sys.executable, "-B", str(LAUNCHER), flag, str(kernel), "--archive-out", str(archive)]
            item = {"guest": name, "kernel_sha256": sha(kernel), "command": cmd}
            record["boots"].append(item)
            log = out / (name + ".bin")
            with log.open("xb") as stdout, (out / (name + ".log")).open("xb") as stderr:
                result = subprocess.run(cmd, cwd=ROOT, input=COMMANDS, stdout=stdout, stderr=stderr, timeout=45)
            item.update(launcher_status=result.returncode, serial_sha256=sha(log), archive_sha256=sha(archive))
            if result.returncode or sha(kernel) != item["kernel_sha256"]:
                raise ValueError(f"{name} launch failed or image changed")
            check(log.read_bytes(), name)
            if item["archive_sha256"] != record["boots"][0]["archive_sha256"]:
                raise ValueError("shell archives differ")
        record["result"] = "pass"
        print("Matched directory, file, hard-link, symlink, sparse, truncate and du observations.")
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        record.update(result="failure", detail=str(error))
        print(error, file=sys.stderr)
        return 1
    finally:
        (out / "manifest.json").write_text(json.dumps(record, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
