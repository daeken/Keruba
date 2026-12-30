#!/bin/sh
# SPDX-License-Identifier: MIT
echo START_ASH
/bin/busybox seq 1 10000 | /bin/busybox wc -l >/tmp/lines
/bin/busybox cat /tmp/lines
echo LAST_ASH
exec /bin/busybox poweroff -f
