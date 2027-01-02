#!/bin/sh
# SPDX-License-Identifier: MIT
# BusyBox init runs this after mounting proc. c-ares needs to be able to
# seek to the end of its resolver file. A direct proc symlink reads empty.
set -eu
link=${1:-/etc/resolv.conf}
target=${2:-/etc/keruba-resolv.conf}
source=${3:-/proc/net/pnp}

owned_file() {
    [ ! -L "$target" ] && { [ ! -e "$target" ] || [ -f "$target" ]; }
}

publish() {
    # A supplied or replaced resolver file always belongs to its owner.
    [ "$(readlink "$link")" = "$target" ] || return 1
    owned_file || return 1
    config=$(cat "$source") || return 1
    if [ "$config" = "$published" ] && [ -f "$target" ]; then
        return 0
    fi
    tmp=$(mktemp "$target.XXXXXX") || return 1
    if printf '%s\n' "$config" > "$tmp" &&
       chmod 0644 "$tmp" && mv -f "$tmp" "$target"; then
        published=$config
    else
        rm -f "$tmp"
        return 1
    fi
}

[ -r "$source" ] && [ "$(readlink "$link")" = "$target" ] || exit 0
owned_file || exit 1
published=$(cat "$target" 2>/dev/null) || published=
publish || exit 1
# Return immediately even without a cable. Refresh only the owned file
# when the DHCP lease arrives, changes or expires.
(
    while sleep 2; do
        publish || exit 0
    done
) </dev/null >/dev/null 2>&1 &
