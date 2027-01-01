#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare a bounded ash filesystem transcript on four boots of the direct login archive."""
from pathlib import Path
import runpy
import sys

check_poweroff = runpy.run_path(str(Path(__file__).with_name("serial_check.py")))["check_poweroff"]
# During a pasted script ash can briefly restore terminal echo between
# reads. Keep the output delimiters out of every possible input suffix.
COMMANDS = b"""(
set -e
mkdir /tmp/work
cd /tmp/work
printf 'META_%s\\n' BEGIN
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
exec 3<hard
readlink /proc/self/fd/3
exec 4</proc/self/fd/3
mv hard f/renamed-alias-over-fifteen
readlink /proc/self/fd/3
readlink /proc/self/fd/4
rm f/renamed-alias-over-fifteen
printf new >f/renamed-alias-over-fifteen
readlink /proc/self/fd/3
readlink /proc/self/fd/4
cat <&3; echo
cat <&4; echo
cat /proc/self/fd/3; echo
cat /proc/self/fd/4; echo
cat f/renamed-alias-over-fifteen; echo
exec 5<f/renamed-alias-over-fifteen
mv y f/renamed-alias-over-fifteen
readlink /proc/self/fd/5
rm f/renamed-alias-over-fifteen
mv f old-dir
rmdir old-dir
mkdir old-dir
readlink /proc/self/fd/4
readlink /proc/self/fd/5
cat /proc/self/fd/4; echo
cat /proc/self/fd/5; echo
exec 3<&- 4<&- 5<&-
ln /bin/busybox old-dir/readlink
old-dir/readlink /proc/self/exe
ln -s old-dir/readlink readlink
./readlink /proc/self/exe
./readlink /proc/1/exe
cmp /proc/1/exe /bin/busybox
./readlink /proc/$$/exe
ln /bin/busybox old-dir/sh
old-dir/sh -ec '
  readlink /proc/$$/exe
  mv old-dir/sh old-dir/moved-sh
  readlink /proc/$$/exe
  rm old-dir/moved-sh
  echo replacement > old-dir/moved-sh
  readlink /proc/$$/exe
  cmp /proc/$$/exe /bin/busybox
  cat old-dir/moved-sh
'
printf 'META_%s\\n' END
)
printf 'META_%s=%s\\n' EXIT "$?"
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
/tmp/work/hard
/tmp/work/f/renamed-alias-over-fifteen
/tmp/work/f/renamed-alias-over-fifteen
/tmp/work/f/renamed-alias-over-fifteen (deleted)
/tmp/work/f/renamed-alias-over-fifteen (deleted)
x
x
x
x
new
/tmp/work/f/renamed-alias-over-fifteen (deleted)
/tmp/work/old-dir/renamed-alias-over-fifteen (deleted)
/tmp/work/old-dir/renamed-alias-over-fifteen (deleted)
x
new
/tmp/work/old-dir/readlink
/tmp/work/old-dir/readlink
/bin/busybox
/bin/busybox
/tmp/work/old-dir/sh
/tmp/work/old-dir/moved-sh
/tmp/work/old-dir/moved-sh (deleted)
replacement
META_END
""".replace(b"\n", b"\r\n")
FINISH = (b"keruba$ printf 'META_%s=%s\\n' EXIT \"$?\"\r\n"
          b"META_EXIT=0\r\nkeruba$ exit\r\n")


def check(guest, raw):
    marker = b"\r\nMETA_BEGIN\r\n"
    if marker not in raw or any(raw.count(m) != 1 for m in (b"META_BEGIN", b"META_END", b"META_EXIT=")):
        raise ValueError("missing or duplicated transcript boundary")
    start = raw.index(marker) + 2
    if raw[start:start + len(EXPECTED)] != EXPECTED:
        raise ValueError(f"metadata transcript differs: {raw[start:start + len(EXPECTED)]!r}")
    tail = raw[start + len(EXPECTED):]
    if not tail.startswith(FINISH):
        offset = next((i for i, (a, b) in enumerate(zip(FINISH, tail)) if a != b), len(tail))
        raise ValueError(
            f"unexpected shell output or child status after metadata at serial byte "
            f"{start + len(EXPECTED) + offset}, expected {FINISH[offset:offset + 56]!r}, "
            f"observed {tail[offset:offset + 56]!r}"
        )
    check_poweroff(guest, raw, tail[len(FINISH):])


if __name__ == "__main__":
    compare = runpy.run_path(str(Path(__file__).with_name("test_cpio.py")))["main"]
    sys.exit(compare(metadata=(COMMANDS, EXPECTED, check)))
