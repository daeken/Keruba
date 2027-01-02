#!/bin/sh
# SPDX-License-Identifier: MIT
# Set only libudev database properties for the disposable Keruba fixtures.
set -eu
export LC_ALL=C

fail() {
    printf 'coldplug: %s\n' "$*" >&2
    exit 1
}

[ "$#" = 2 ] || fail "usage: $0 publish|clean ROOT"
action=$1
case $action in publish|clean) ;; *) fail "unknown action $action" ;; esac
case $2 in /*) ;; *) fail "ROOT must be an absolute guest or fixture path" ;; esac
root=$(readlink -f "$2") || fail "cannot resolve ROOT"
[ -d "$root" ] || fail "ROOT does not exist"
root=${root%/}
sys=$root/sys
db=$root/run/udev/data

# Keep writes in this root's existing /run. The guest uses its own tmpfs.
[ -d "$root/run" ] && [ ! -L "$root/run" ] || fail "ROOT needs a real /run directory"
for dir in "$root/run/udev" "$db"; do
    [ ! -L "$dir" ] || fail "refusing symlink $dir"
done

owned='E:KERUBA_INPUT_COLDPLUG=1'
case $action in
    clean)
        for record in "$db"/c13:*; do
            [ -f "$record" ] && [ ! -L "$record" ] || continue
            minor=${record##*:}
            case $minor in ''|*[!0-9]*) continue ;; esac
            if grep -Fxq "$owned" "$record"; then
                rm "$record"
                printf 'removed %s\n' "${record##*/}"
            fi
        done
        exit 0
        ;;
esac

# Linux presents the most significant machine word first. Each AArch64
# word has 64 bits. Inspect one hex digit so neither awk nor sh has to
# represent an unsigned 64-bit value.
classify() {
    awk '
    function valid(mask,     words, count, i) {
        count = split(mask, words, /[ \t]+/)
        if (count < 1 || count > 12) return 0
        for (i = 1; i <= count; i++)
            if (length(words[i]) > 16 || words[i] !~ /^[[:xdigit:]]+$/) return 0
        return 1
    }
    function bit(mask, code,     words, word, pos, digit, value) {
        word = words[split(mask, words, /[ \t]+/) - int(code / 64)]
        pos = length(word) - int((code % 64) / 4)
        if (pos < 1) return 0
        digit = tolower(substr(word, pos, 1))
        value = index("0123456789abcdef", digit) - 1
        return int(value / 2 ^ (code % 4)) % 2
    }
    FNR != 1 { bad = 1; next }
    {
        gsub(/^[ \t]+|[ \t]+$/, "")
        masks[FILENAME] = $0
    }
    END {
        ev = masks[ARGV[1]]; key = masks[ARGV[2]]; rel = masks[ARGV[3]]
        if (bad || !valid(ev) || !valid(key) || !valid(rel) || !bit(ev, 1)) exit 1
        # REL_X, REL_Y and BTN_LEFT. Exclude absolute axes.
        if (bit(ev, 2) && !bit(ev, 3) && bit(rel, 0) && bit(rel, 1) && bit(key, 272))
            print "mouse"
        # KEY_ENTER, KEY_A, KEY_Z and KEY_SPACE. No pointer axes.
        else if (!bit(ev, 2) && !bit(ev, 3) && bit(key, 28) && bit(key, 30) && bit(key, 44) && bit(key, 57))
            print "keyboard"
        else exit 1
    }' "$1/ev" "$1/key" "$1/rel"
}

valid_number() {
    case $1 in ''|*[!0-9]*|0[0-9]*) return 1 ;; esac
    [ "${#1}" -le 7 ]
}

[ -d "$sys/class/input" ] || fail "missing sysfs input class"
[ "$(readlink -f "$sys")" = "$sys" ] || fail "sysfs escapes ROOT"
umask 022
tmp=
trap '[ -z "$tmp" ] || rm -f "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

count=0
for alias in "$sys"/class/input/event*; do
    [ -d "$alias" ] || continue
    event=${alias##*/}
    number=${event#event}
    valid_number "$number" && [ "$number" -le 1048511 ] || continue
    device=$(readlink -f "$alias/device") || continue
    case $device in "$sys"/devices/virtual/input/input*) ;; *) continue ;; esac
    input=${device##*/}
    case $input in input*) valid_number "${input#input}" || continue ;; *) continue ;; esac
    [ "$device" = "$sys/devices/virtual/input/$input" ] || continue
    [ "$(cat "$device/id/bustype")" = 0006 ] || continue
    [ "$(cat "$device/id/vendor")" = 4b52 ] || continue
    [ "$(cat "$device/id/version")" = 0001 ] || continue
    case $(cat "$device/id/product"):$(cat "$device/name") in
        '0001:Keruba Test Keyboard') expected=keyboard ;;
        '0002:Keruba Test Mouse') expected=mouse ;;
        *) continue ;;
    esac
    type=$(classify "$device/capabilities") || fail "$event has invalid or unsupported capabilities"
    [ "$type" = "$expected" ] || fail "$event reports $type instead of $expected"

    node=$(readlink -f "$alias") || fail "cannot resolve $event"
    [ "$node" = "$device/$event" ] || fail "$event has an inconsistent parent"
    [ "$(readlink -f "$alias/subsystem")" = "$sys/class/input" ] || fail "$event has an inconsistent subsystem"
    devnum=13:$((64 + number))
    [ "$(cat "$alias/dev")" = "$devnum" ] || fail "$event has an inconsistent device number"
    [ "$(readlink -f "$sys/dev/char/$devnum")" = "$node" ] || fail "$event is missing its dev/char alias"
    grep -Fxq 'MAJOR=13' "$alias/uevent" &&
        grep -Fxq "MINOR=${devnum#*:}" "$alias/uevent" &&
        grep -Fxq "DEVNAME=input/$event" "$alias/uevent" || fail "$event has an inconsistent uevent"

    mkdir -p "$db"
    record=$db/c$devnum
    tmp=$(mktemp "$db/.keruba-input.XXXXXX") || fail "cannot stage $record"
    {
        printf '%s\n' 'I:1' 'E:ID_INPUT=1' 'E:ID_SEAT=seat0' "$owned"
        case $type in
            keyboard) printf '%s\n' 'E:ID_INPUT_KEY=1' 'E:ID_INPUT_KEYBOARD=1' ;;
            mouse) printf '%s\n' 'E:ID_INPUT_MOUSE=1' ;;
        esac
        printf '%s\n' 'V:1'
    } > "$tmp"
    chmod 0644 "$tmp"
    if [ -e "$record" ] || [ -L "$record" ]; then
        [ -f "$record" ] && [ ! -L "$record" ] && cmp -s "$tmp" "$record" ||
            fail "refusing to replace $record"
    else
        # Publish a complete record without overwriting any existing owner.
        ln "$tmp" "$record" || fail "cannot publish $record"
    fi
    rm "$tmp"
    tmp=
    printf '%s %s %s seat0\n' "$event" "$devnum" "$type"
    count=$((count + 1))
done
[ "$count" -gt 0 ] || fail "no matching Keruba fixtures"
