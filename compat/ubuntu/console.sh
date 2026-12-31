# SPDX-License-Identifier: MIT
# BusyBox init attaches the serial console and waits for Bash to exit.
set -e
export HOME=/root USER=root LOGNAME=root
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export LC_ALL=C TERM=dumb HISTFILE=/dev/null
export PS1='ubuntu# ' PS2='ubuntu> '
cd "$HOME"
exec /bin/bash --noprofile --norc --login -i
