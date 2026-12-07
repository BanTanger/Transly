#!/usr/bin/env bash
# Visible-page walkthrough for a PixPin screen recording.
# Start PixPin recording over the browser window first, then run this file.
# It navigates the visible ego lite tab with ?demo= routes, so no hidden page is driven.
set -euo pipefail
BASE="http://127.0.0.1:4173/docs/ui/transly-demo"
goto() { open -a "ego lite" "$1"; sleep "${2:-5}"; }

goto "$BASE/index.html" 3
goto "$BASE/explain.html#architecture" 4
goto "$BASE/explain.html#subtitle" 3
goto "$BASE/index.html?mode=subtitle" 2
goto "$BASE/index.html?demo=subtitle" 8
goto "$BASE/index.html?settings=models" 4
goto "$BASE/index.html?demo=audio" 8
goto "$BASE/index.html?demo=web" 8
goto "$BASE/index.html?demo=voice" 8
goto "$BASE/index.html?demo=screen-text" 8
goto "$BASE/index.html?demo=comic" 8
goto "$BASE/index.html?demo=pdf" 8
goto "$BASE/index.html?demo=video-link" 8
goto "$BASE/index.html?demo=video-local" 8
goto "$BASE/index.html?demo=bar" 6
goto "$BASE/index.html?panel=history" 4
goto "$BASE/index.html?settings=privacy" 4
