# SPDX-License-Identifier: MIT
# Called once by the VM's BusyBox init, then init syncs and powers off.
set -efu
export HOME=/root USER=root LOGNAME=root LC_ALL=C TERM=dumb
export LTPROOT=/opt/ltp TMPDIR=/run/ltp
export PATH="$LTPROOT/testcases/bin:/usr/sbin:/usr/bin:/sbin:/bin"
export LTP_COLORIZE_OUTPUT=n
IFS= read -r args </proc/cmdline
id=
for arg in $args; do
    case "$arg" in keruba.ltp=*) id=${arg#keruba.ltp=} ;; esac
done
case "$id" in ''|*[!a-z0-9_]*) exit 110 ;; esac
binary="$LTPROOT/testcases/bin/$id"
test -f "$binary" && test -x "$binary" || exit 111
proc= run=
while read -r source target kind rest; do
    case "$target" in
        /proc) proc=$kind ;;
        /run) run=$kind ;;
    esac
done </proc/mounts
printf '\nK-LTP system %s\n' "$(uname -srm)"
printf 'K-LTP mounts %s %s\n' "$proc" "$run"
test "$proc:$run" = proc:tmpfs || exit 112
/opt/keruba/busybox mkdir -m 1777 "$TMPDIR"
cd "$TMPDIR"
printf 'K-LTP begin %s\n' "$id"
rc=0
"$binary" || rc=$?
printf '\nK-LTP end %s %u\n' "$id" "$rc"
