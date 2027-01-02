#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
temp=$(mktemp -d "${TMPDIR:-/tmp}/keruba-coldplug-test.XXXXXX")
trap 'rm -rf "$temp"' EXIT
trap 'exit 1' HUP INT TERM
temp=$(readlink -f "$temp")
root=$temp/guest
sys=$root/sys
db=$root/run/udev/data
mkdir -p "$sys/class/input" "$sys/dev/char" "$db"

fixture() {
    input=input$1
    event=event$2
    minor=$((64 + $2))
    parent=$sys/devices/virtual/input/$input
    node=$parent/$event
    mkdir -p "$parent/id" "$parent/capabilities" "$node"
    printf '0006\n' > "$parent/id/bustype"
    printf '%s\n' "$3" > "$parent/id/vendor"
    printf '%s\n' "$4" > "$parent/id/product"
    printf '0001\n' > "$parent/id/version"
    printf '%s\n' "$5" > "$parent/name"
    printf '%s\n' "$6" > "$parent/capabilities/ev"
    printf '%s\n' "$7" > "$parent/capabilities/key"
    printf '%s\n' "$8" > "$parent/capabilities/rel"
    printf '13:%s\n' "$minor" > "$node/dev"
    printf 'MAJOR=13\nMINOR=%s\nDEVNAME=input/%s\n' "$minor" "$event" > "$node/uevent"
    ln -s .. "$node/device"
    ln -s ../../../../../class/input "$node/subsystem"
    ln -s "../../devices/virtual/input/$input/$event" "$sys/class/input/$event"
    ln -s "../../devices/virtual/input/$input/$event" "$sys/dev/char/13:$minor"
}

# Nonconsecutive event numbers and different input numbers exercise discovery.
fixture 14 2 4b52 0001 'Keruba Test Keyboard' 3 '1 200100050000000' 0
fixture 15 8 4b52 0002 'Keruba Test Mouse' 7 '70000 0 0 0 0' 103
fixture 99 9 ffff 0002 'Keruba Test Mouse' 7 '70000 0 0 0 0' 103
printf 'E:ID_INPUT=1\nE:OTHER_OWNER=1\n' > "$db/c13:73"

run() {
    sh "$here/coldplug.sh" "$1" "$root"
}
expect_failure() {
    if run publish > "$temp/bad.log" 2>&1; then
        cat "$temp/bad.log" >&2
        exit 1
    fi
    grep -Fq "$1" "$temp/bad.log"
}

run publish > "$temp/first.log"
run publish > "$temp/repeat.log"
cmp "$temp/first.log" "$temp/repeat.log"
grep -Fxq 'event2 13:66 keyboard seat0' "$temp/first.log"
grep -Fxq 'event8 13:72 mouse seat0' "$temp/first.log"
grep -Fxq 'E:ID_INPUT_KEYBOARD=1' "$db/c13:66"
grep -Fxq 'E:ID_INPUT_KEY=1' "$db/c13:66"
grep -Fxq 'E:ID_INPUT_MOUSE=1' "$db/c13:72"
grep -Fxq 'E:ID_INPUT=1' "$db/c13:66"
grep -Fxq 'I:1' "$db/c13:72"
! grep -Fq 'ID_INPUT_MOUSE' "$db/c13:66"
! grep -Fq 'ID_INPUT_KEY' "$db/c13:72"
grep -Fxq 'E:OTHER_OWNER=1' "$db/c13:73"

# A same-name record owned by another program is never overwritten.
cp "$db/c13:72" "$temp/mouse"
printf 'E:OTHER_OWNER=1\n' > "$db/c13:72"
expect_failure 'refusing to replace'
grep -Fxq 'E:OTHER_OWNER=1' "$db/c13:72"
cp "$temp/mouse" "$db/c13:72"

mouse=$sys/devices/virtual/input/input15
printf '70000 0 0 0 xx\n' > "$mouse/capabilities/key"
expect_failure 'invalid or unsupported capabilities'
printf '70000 0 0 0 0\n' > "$mouse/capabilities/key"
printf '1\n' > "$mouse/capabilities/rel"
expect_failure 'invalid or unsupported capabilities'
printf '103\n' > "$mouse/capabilities/rel"
printf 'MAJOR=13\nMINOR=72\nDEVNAME=input/event2\n' > "$mouse/event8/uevent"
expect_failure 'inconsistent uevent'
printf 'MAJOR=13\nMINOR=72\nDEVNAME=input/event8\n' > "$mouse/event8/uevent"
rm "$sys/dev/char/13:72"
expect_failure 'missing its dev/char alias'
ln -s ../../devices/virtual/input/input15/event8 "$sys/dev/char/13:72"
cmp "$db/c13:72" "$temp/mouse"

run clean > "$temp/clean.log"
grep -Fxq 'removed c13:66' "$temp/clean.log"
grep -Fxq 'removed c13:72' "$temp/clean.log"
[ ! -e "$db/c13:66" ] && [ ! -e "$db/c13:72" ]
grep -Fxq 'E:OTHER_OWNER=1' "$db/c13:73"
[ -z "$(find "$db" -name '.keruba-input.*' -print)" ]

rm "$sys/class/input/event2" "$sys/class/input/event8"
expect_failure 'no matching Keruba fixtures'
printf '%s\n' 'PASS coldplug metadata, masks, atomic records, conflicts, cleanup'
