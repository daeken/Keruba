#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
umask 022
exec 3>/tmp/m4-fd
/bin/sh -c 'printf "inherited\n" >&3; printf "child stderr\n" >&2'
exec 3>&-
/bin/busybox cat /tmp/m4-fd
