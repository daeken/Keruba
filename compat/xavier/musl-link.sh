#!/bin/sh
# SPDX-License-Identifier: MIT
# Cargo invokes RUSTC_WRAPPER for both build scripts and target crates.
# Build the host executables using the musl sysroot and Rust's bundled LLD.
# Target crates already have their own linker flags in .cargo/config.toml.
set -eu
compiler=$1
shift
for argument do
    case $argument in
        --target|--target=*) exec "$compiler" "$@" ;;
    esac
done
exec "$compiler" -Clinker=rust-lld -Clinker-flavor=ld.lld \
    -Ctarget-feature=+crt-static -Clink-self-contained=yes "$@"
