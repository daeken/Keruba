#!/bin/sh
# SPDX-License-Identifier: MIT
set -efu
export LC_ALL=C
read -r args </proc/cmdline
cases=
for arg in $args; do
    case "$arg" in keruba.musl_threads=*) cases=${arg#keruba.musl_threads=} ;; esac
done
case "$cases" in ''|*[!0-9,]*) exit 110 ;; esac
printf '\nMUSL-THREADS ready %s %s\n' "$(uname -m)" "$cases"
IFS=,
set -- $cases
unset IFS
for id do
    case "$id" in 0[1-6]) ;; *) exit 111 ;; esac
    printf 'MUSL-THREADS start %s\n' "$id"
    rc=0
    /usr/local/bin/musl-thread "$id" || rc=$?
    printf '\nMUSL-THREADS end %s %u\n' "$id" "$rc"
done
printf 'MUSL-THREADS done\n'
