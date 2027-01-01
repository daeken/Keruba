#!/bin/sh
# SPDX-License-Identifier: MIT
export HOME=/root USER=root LOGNAME=root TERM=dumb SHELL=/bin/bash
export PATH=/opt/rust/bin:/usr/bin:/bin:/sbin LC_ALL=C HISTFILE=/dev/null
export RUST_MIN_STACK=8388608 CARGO_BUILD_JOBS=1 CARGO_HOME=/opt/cargo
export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_NOSYSTEM=1 GIT_SSL_CAINFO=/etc/ssl/certs/ca-certificates.crt
export PS1='builder# ' PYTHONDONTWRITEBYTECODE=1
/bin/busybox stty cols 160
cd /work || exit 1
/bin/busybox ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up
case "$(uname -r)" in
    *-keruba*) ;;
    *) /bin/busybox route add default gw 10.0.2.2 ;;
esac
exec /bin/bash --noprofile --norc -i
