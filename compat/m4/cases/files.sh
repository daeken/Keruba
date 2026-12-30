#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
umask 022
/bin/busybox mkdir -p /tmp/m4/sub
printf 'A\000B\n' > /tmp/m4/sub/payload
/bin/busybox chmod 640 /tmp/m4/sub/payload
/bin/busybox ln -s sub/payload /tmp/m4/link
/bin/busybox cat /tmp/m4/link
/bin/busybox readlink /tmp/m4/link
