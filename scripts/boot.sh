#!/usr/bin/env bash
# Boot the Keruba M1 image interactively: serial on stdio, no timeout.
# Quit QEMU with Ctrl-A then X.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
exec python3 scripts/smoke.py --run "$@"