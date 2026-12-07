#!/usr/bin/env python3
"""PyInstaller and development entrypoint for the Transly Python engine.

Only the protocol control loop and its lifecycle watch run here. Heavy model and
pipeline modules are imported lazily by the dispatcher on the first ``engine.run``,
never during ``engine.hello``.
"""

from __future__ import annotations

import os
import sys

from transly_engine.protocol.server import main

if __name__ == "__main__":
    try:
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
