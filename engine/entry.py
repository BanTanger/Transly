#!/usr/bin/env python3
"""PyInstaller and development entrypoint for the Transly Python engine.

The frozen Windows engine loads NumPy before the control loop blocks on stdin.
Otherwise the first worker can hang loading NumPy's native extension. Pipeline
modules still load on the first ``engine.run``.
"""

from __future__ import annotations

import os
import sys

from transly_engine.protocol.server import main

if __name__ == "__main__":
    try:
        if sys.platform == "win32" and getattr(sys, "frozen", False):
            import numpy

        exit_code = main()
    except BaseException:
        # Never print a traceback: stderr is classified diagnostics only.
        exit_code = 1
    try:
        sys.stdout.flush()
        sys.stderr.flush()
    except Exception:
        pass
    # Bound process exit even when a native worker call never returns.
    os._exit(exit_code)
