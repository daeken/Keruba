#!/bin/bash
# SPDX-License-Identifier: MIT
# Run in the disposable developer VM with a trusted public commit.
set -euo pipefail
[[ ($# == 1 || $# == 3) && $1 =~ ^[0-9a-f]{40}$ ]] || exit 2
expected=$1
if [[ $# == 3 ]]; then
    [[ $2 == --cold && $3 =~ ^[0-9a-f]{64}$ ]] || exit 2
    [[ $CARGO_HOME == /opt/cargo && ! -e /opt/cargo/registry && ! -L /opt/cargo/registry ]]
    [[ $(cat /etc/hosts) == '127.0.0.1 localhost' ]]
    echo '== guest DNS and empty Cargo registry =='
fi
unset GIT_SSL_NO_VERIFY
export CARGO_NET_OFFLINE=true
cd /work
[[ ! -e Keruba && ! -L Keruba && ! -e kernel && ! -L kernel ]]
echo '== developer tools =='
uname -a
git --version
python3 -V
rustc -Vv
cargo -V
cc -dumpfullversion
echo '== fresh checkout =='
remote=https://github.com/daeken/Keruba.git
fetch=(git -c credential.helper= -c http.sslVerify=true -c http.version=HTTP/1.1 -c pack.threads=1)
"${fetch[@]}" clone --quiet --no-checkout --depth=1 --no-tags --single-branch \
    --branch main "$remote" Keruba
cd Keruba
if [[ $(git rev-parse HEAD) != "$expected" ]]; then
    # A later replay can still select the tested public commit.
    "${fetch[@]}" fetch --quiet --no-tags --depth=1 origin "$expected"
fi
git checkout --quiet --detach "$expected"
[[ $(git rev-parse HEAD) == "$expected" && ! -e target ]]
git remote get-url origin
git rev-parse HEAD 'HEAD^{tree}'
git fsck --full --no-progress
clean() {
    local changes
    changes="$(git status --porcelain)"
    [[ -z "$changes" ]] || { printf '%s\n' "$changes" >&2; return 1; }
}
clean
sync
if [[ $# == 3 ]]; then
    echo '== fetching locked crates =='
    lock=$(sha256sum kernel/linux-net/Cargo.lock)
    [[ $lock == "$3  kernel/linux-net/Cargo.lock" ]]
    echo "$lock"
    [[ ! -e /opt/cargo/registry && ! -L /opt/cargo/registry ]]
    CARGO_NET_OFFLINE=false CARGO_HTTP_CAINFO=/etc/ssl/certs/ca-certificates.crt \
        CARGO_HTTP_MULTIPLEXING=false cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml
    sha256sum /opt/cargo/registry/cache/*/*.crate
    clean
    echo '== back offline =='
fi
echo '== building Keruba =='
case "$(uname -m)" in
    x86_64) arch=(--x86_64) ;;
    aarch64) arch=() ;;
    *) echo 'unsupported developer platform' >&2; exit 2 ;;
esac
image="$(bash scripts/linux_build.sh "${arch[@]}" --bootstrap)"
[[ -s "$image" ]]
cp "$image" /work/kernel
clean
sync
sha256sum /work/kernel
echo '== clean build complete =='
