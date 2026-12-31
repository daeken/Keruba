#!/bin/sh
# SPDX-License-Identifier: MIT
# Download-only step in a disposable, pinned builder. No tests run here.
set -eu
export DEBIAN_FRONTEND=noninteractive
echo "deb [check-valid-until=no] https://snapshot.debian.org/archive/debian/20261201T000000Z/ bookworm main" >/tmp/ltp.list
pinned_apt() {
  apt-get -o Acquire::https::CaInfo=/tmp/root-ca.pem -o Dir::Etc::sourcelist=/tmp/ltp.list -o Dir::Etc::sourceparts=- -o Acquire::Retries=2 "$@"
}
pinned_apt update
pinned_apt -y --download-only --no-install-recommends install gcc make libc6-dev xz-utils file pkg-config
cp /var/cache/apt/archives/*.deb /out/
cd /out
sha256sum -c "/recipe/$(dpkg --print-architecture).sha256"
