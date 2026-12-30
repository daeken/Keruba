#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare persisted regular-file operations across Linux and Keruba."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import phases


if __name__ == '__main__':
    sys.exit(phases.main(__doc__, 'fileio', 'fileio_guest.c'))
