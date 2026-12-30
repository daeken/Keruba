#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
set -o pipefail
/bin/busybox seq 1 50000 | /bin/busybox wc -l
