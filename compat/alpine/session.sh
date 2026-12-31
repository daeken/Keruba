# SPDX-License-Identifier: MIT
# Invoked by check.py in a fresh Alpine login shell with sh -eu.
op=$1
ticket=$2
packages() {
    /sbin/apk --no-network --repositories-file /dev/null --no-progress "$@"
}
inventory() {
    packages info >/run/installed
    sort /run/installed | tr '\n' ' '
    echo
}
extras() {
    packages info -e ed jq oniguruma tree >/dev/null
    sha256sum /usr/bin/jq /usr/lib/libjq.so.1 /usr/lib/libonig.so.5
    ldd /usr/bin/jq
    echo '[2,3,5]' | jq -M add
    tree --version | cut -d' ' -f1-2
    ed --version | head -1
}
base() {
    test ! -f /usr/bin/jq
    test "$(readlink /usr/bin/tree)" = /bin/busybox
    test ! -f /bin/ed
    test ! -e /usr/lib/libonig.so.5
}
printf '\nALPINE-%s\n' BEGIN
uname -srm
hostname
nproc
cat /etc/alpine-release
readlink /proc/1/exe
stat -f -c %t / /run
cat /run/openrc/softlevel
echo
rc-service hostname status
rc-service local status
test ! -e /run/session
echo "$ticket" >/run/session
exec 8>/run/hold
flock -xn 8
exec 7>&8
exec 8>&-
exec 9>/run/hold
if flock -xn 9; then exit 51; else test "$?" = 1; fi
flock -u 7
flock -xn 9
echo locks-ok
apk --version
sha256sum /bin/busybox /sbin/apk /lib/ld-musl-aarch64.so.1 /sbin/openrc
ldd /sbin/apk
inventory
case "$op" in
    install)
        base
        packages add /opt/apks/*.apk
        extras ;;
    verify)
        extras ;;
    remove)
        extras
        packages del ed jq oniguruma tree
        base ;;
    clean)
        base ;;
    *) exit 52 ;;
esac
inventory
echo "$ticket" >>/root/boots
cat /root/boots
sync
printf 'ALPINE-%s\n' END
