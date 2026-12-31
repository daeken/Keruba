#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu

. /etc/os-release
test "$ID" = ubuntu
IFS= read -r pid1 < /proc/1/comm
test "$pid1" = systemd
test "$(id -u)" -eq 0
test -S /run/systemd/journal/socket
systemctl --quiet is-active systemd-journald.service
machine=$(uname -m)
test "$machine" = aarch64
libc=$(getconf GNU_LIBC_VERSION)
test "$libc" = 'glibc 2.43'

printf 'KERUBA-UBUNTU-SERVER: %s | PID 1: %s | %s | %s\n' \
    "$PRETTY_NAME" "$pid1" "$machine" "$libc"
