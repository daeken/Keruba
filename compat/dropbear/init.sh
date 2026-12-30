#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
export HOME=/root PATH=/bin:/sbin LC_ALL=C TZ=UTC0
umask 077

printf 'KERUBA-SSH v1 init\n'
if ! /bin/busybox mount -t proc proc /proc; then
    printf 'KERUBA-SSH v1 proc mount unavailable\n' >&2
fi
if [ -f /etc/keruba-ssh-pty ]; then
    if ! /bin/busybox mount -t devpts -o mode=0620,ptmxmode=0666 devpts /dev/pts; then
        printf 'KERUBA-SSH v1 devpts mount unavailable\n' >&2
    fi
fi
/bin/busybox ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up
printf 'KERUBA-SSH v1 eth0 10.0.2.15/24\n'
exec /sbin/dropbear -F -m -s -r /etc/dropbear/host_ed25519_key -p 0.0.0.0:22
