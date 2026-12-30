#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
if /bin/busybox false; then
    printf 'incorrect branch\n'
    exit 1
fi
case "$1" in
    'two words') /bin/busybox echo "$1" ;;
    *) exit 2 ;;
esac
