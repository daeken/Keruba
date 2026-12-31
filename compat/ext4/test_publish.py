#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare unnamed-file publication and atomic exchanges across guests."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import phases


if __name__ == '__main__':
    sys.exit(phases.main(__doc__, 'publish', 'publish.c'))
