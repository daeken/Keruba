#!/bin/sh
# SPDX-License-Identifier: MIT
# Run on Alpine AArch64. A native rustc builds the freestanding Arm image.
set -eu
umask 077
work=${KERUBA_BUILD_DIR:-/opt/keruba-build}
host=aarch64-unknown-linux-musl
target=aarch64-unknown-none-softfloat
dist=https://static.rust-lang.org/dist/2026-11-27

die() {
    printf '%s\n' "$*" >&2
    exit 1
}

# SHA-256 of the xz packages in the official 1.100.1 release manifest.
# Verify each download before letting either xz or tar read it.
packages() {
    cat <<'END'
rustc-1.100.1-aarch64-unknown-linux-musl.tar.xz eeda24a5c2077d3e9377ee223ac93810d1fe27e5b8e6b6e3475a4158dfa709d4
cargo-1.100.1-aarch64-unknown-linux-musl.tar.xz cbafeb3969e4a2de9ed81bcbca267f5a4a52b104410cf4fff074abcc2e471a44
rust-std-1.100.1-aarch64-unknown-linux-musl.tar.xz af15016b12ee0e63c54c6142c4dd141a6cdbd98cba2ccecbc1e1ab22eadc7353
rust-std-1.100.1-aarch64-unknown-none-softfloat.tar.xz fe4af234bffaa6b6169de26dee95bd2a9fd46d4e10379d3032d3413da3286b73
llvm-tools-1.100.1-aarch64-unknown-linux-musl.tar.xz ca30ebcffdf8cf258e958182c321c3c9f29492eef653cbd94e4de74aad786c8b
END
}

install_tools() (
    cd "$work"
    [ ! -e sdk ] && [ ! -L sdk ] || die "SDK already exists in $work"
    dir=$(mktemp -d "$work/unpack.XXXXXX")
    mkdir "$dir/sdk"
    packages > "$dir/packages"
    while read -r archive digest; do
        if [ ! -f "$archive" ]; then
            curl -fsS --max-time 600 --retry 2 -o "$dir/$archive" "$dist/$archive"
            printf '%s  %s\n' "$digest" "$dir/$archive" | sha256sum -c -
            mv "$dir/$archive" .
        else
            printf '%s  %s\n' "$digest" "$archive" | sha256sum -c -
        fi
        # BusyBox tar's built-in xz decoder cannot handle all these archives.
        # Use a single xz thread and check both exit statuses separately.
        xz -T1 -dc "$archive" > "$dir/package.tar"
        tar -C "$dir/sdk" --strip-components=2 -xf "$dir/package.tar"
        rm "$dir/package.tar"
    done < "$dir/packages"
    mv "$dir/sdk" sdk
    rm "$dir/packages"
    rmdir "$dir"
    rustc -Vv
    cargo -V
    rust-lld -flavor gnu --version
    llvm-objcopy --version
)

[ "$#" = 1 ] || die "usage: $0 {tools|fetch|virt|xavier}"
case $1 in
    tools|fetch|virt|xavier) ;;
    *) die "unknown action $1" ;;
esac
case "$work" in
    *[!a-zA-Z0-9/._-]*) die 'use a simple absolute path for KERUBA_BUILD_DIR' ;;
    /*) ;;
    *) die 'KERUBA_BUILD_DIR must be absolute' ;;
esac
[ "$(uname -m)" = aarch64 ] || die 'run on an AArch64 Alpine system'
repo=$(CDPATH='' cd -- "$(dirname "$0")/../.." && pwd -P)
cd "$repo"
grep -qx 'channel = "1.100.1"' rust-toolchain.toml || die 'Rust pin changed'
mkdir -p "$work"
[ "$(stat -f -c %t "$work")" = 1021994 ] || die "use a tmpfs for $work"
export PATH="$work/sdk/lib/rustlib/$host/bin:$work/sdk/bin:$PATH"
export CARGO_HOME="$work/cargo" CARGO_BUILD_JOBS=1 TMPDIR="$work"
export CARGO_NET_GIT_FETCH_WITH_CLI=true
export RUSTC_WRAPPER="$repo/compat/xavier/musl-link.sh"
if [ "$1" = tools ]; then
    install_tools
    exit
fi
[ -x "$work/sdk/bin/rustc" ] && [ -x "$work/sdk/bin/cargo" ] || die 'install tools first'
if [ "$1" = fetch ]; then
    exec cargo fetch --locked --target "$target" --manifest-path kernel/xavier-net/Cargo.toml
fi

profile=$1
out="$work/$profile"
git rev-parse HEAD
git diff --exit-code HEAD --stat
case "$profile" in
    virt) set -- -p keruba-linux --features image ;;
    xavier)
        # Match scripts/xavier_linux.py, including its path remapping.
        set -- --manifest-path kernel/xavier-net/Cargo.toml --features xavier-root,paired \
            --config "target.$target.rustflags=[\"--remap-path-prefix=$CARGO_HOME=/cargo\"]"
        ;;
esac
cargo build --offline --locked --release --target "$target" --target-dir "$out" \
    "$@" --bin keruba-linux
elf="$out/$target/release/keruba-linux"
llvm-objcopy -O binary "$elf" "$out/Image.new"
mv "$out/Image.new" "$out/Image"
sha256sum "$elf" "$out/Image"
git diff --exit-code HEAD --stat
