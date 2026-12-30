#!/bin/sh
# SPDX-License-Identifier: MIT
# Run in the offline AArch64 container with the build mounted read-only.
set -eu
cd /dropbear/build
sha256sum -c /recipe/artifacts.sha256
version='Dropbear v2026.95'
test "$(./dropbear -V 2>&1)" = "$version"
test "$(./dbclient -V 2>&1)" = "$version"

help=$(./dropbear -h 2>&1)
printf '%s\n' "$help" | grep -q '^-i[[:space:]]'
printf '%s\n' "$help" | grep -q '^-r[[:space:]]'
if printf '%s\n' "$help" | grep -Eq '^-[sgBjk][[:space:]]'; then
    echo 'Dropbear help exposed a password or forwarding option' >&2
    exit 1
fi
./dropbearkey -h
printf '%s\n' "$version offline checks passed"
