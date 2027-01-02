#!/bin/sh
# SPDX-License-Identifier: MIT
set -eu
exec /opt/weston/run headless --width=1920 --height=1080 \
    --modules=/opt/weston-hdmi/weston-hdmi.so "$@"
