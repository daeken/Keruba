#!/bin/bash
# SPDX-License-Identifier: MIT
# Build an operator-specific macOS app. Packaging never runs the relay.
set -euo pipefail
umask 077
if [[ $# -lt 2 || $# -gt 3 || $1 != *.app || ! -f $2 || ! -x $2 ]]; then
    echo 'usage: build-mac.sh OUTPUT.app EXECUTABLE_RELAY [PREVIOUS_CAPTURE.png]' >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
# Build in an owned temporary directory beside the requested destination.
dest=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
[[ ! -e "$dest" && ! -L "$dest" ]] || { echo 'Destination exists.' >&2; exit 2; }
tmp=$(mktemp -d "$(dirname "$dest")/.keruba-display.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
bundle="$tmp/Keruba Display.app"
mac="$bundle/Contents/MacOS"
res="$bundle/Contents/Resources"
mkdir -p "$mac" "$res"
install -m 700 "$2" "$res/relay"
install -m 600 "$here/decode.py" "$res/decode.py"
if [[ $# == 3 ]]; then
    install -m 600 "$3" "$res/last-session.png"
fi
install -m 600 "$here/mac/Info.plist" "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist"
mkdir "$tmp/Display.iconset"
xcrun swift "$here/make-icon.swift" "$tmp/Display.iconset"
iconutil --convert icns --output "$res/Display.icns" "$tmp/Display.iconset"
xcrun swiftc -O -warnings-as-errors -target arm64-apple-macos14.0 \
    "$here"/mac/*.swift -o "$mac/KerubaDisplay"
codesign --force --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
"$mac/KerubaDisplay" --self-test
[[ ! -e "$dest" && ! -L "$dest" ]]
mv -n "$bundle" "$dest"
[[ ! -d "$bundle" ]]
printf 'Built %s\n' "$dest"
