#!/bin/sh
# SPDX-License-Identifier: MIT
# Four independent processes. Wait for every child and validate its result.
set -eu
children=
for i in 1 2 3 4; do
    awk 'BEGIN { for (n = 1; n <= 300000; n++) total += n; exit (total != 45000150000) }' &
    children="$children $!"
done
status=0
for pid in $children; do
    wait "$pid" || status=1
done
[ "$status" = 0 ] || exit 1
echo 'Four sums correct'
