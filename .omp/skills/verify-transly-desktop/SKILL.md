---
name: verify-transly-desktop
description: Verify a built Transly.app on macOS: launch window, engine handshake, package integrity, quit/restart hygiene, and the frozen command table with a real text Job.
---

# verify-transly-desktop

Use after `python scripts/package-desktop.py --target <host> --profile smoke`.
Every step records the raw command, exit code and evidence path. A missing
engine, a stale package, a black capture or a fabricated pass is a failure.

## 0. Identify the artifact

```bash
APP="<path>/Transly.app"
BIN="$APP/Contents/MacOS/transly-app"
RES="$APP/Contents/Resources"
BUILD_ID=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['build_id'])" "$RES/build-manifest.json")
EVID="$HOME/Desktop/Transly-delivery/evidence/$BUILD_ID"
mkdir -p "$EVID"
```

Assert: `build-manifest.json` `source_dirty` is false; `build_id` starts with the
commit it was built from; `audit-package.py --checks resources` exits 0.

## 1. Permission preflight and lock check

```bash
screencapture -x "$EVID/preflight.png"; echo $?         # must be 0
screencapture -V 2 "$EVID/preflight.mov"; echo $?       # must be 0
```

A locked session returns exit 0 with black pixels. Reject that:

```bash
python3 - "$EVID/preflight.png" <<'PY'
import sys
from PIL import Image
extrema = Image.open(sys.argv[1]).convert("RGB").getextrema()
sys.exit(0 if any(high > low for low, high in extrema) else 1)
PY
```

Non-zero means the screen is locked: write `BLOCKED-visual.md`, skip the visual
cases, and report them BLOCKED instead of PASS.

## 2. Cold start and window

```bash
open "$APP"; sleep 4
pgrep -f "$BIN"
osascript -e 'tell application "System Events" to get name of every window of process "transly-app"'
```

Pass: process exists, one window, title from `tauri.conf.json`, and exactly one
`transly-engine` process. Capture the screen; the first screen must use the
quiet theme.

## 3. Engine handshake

The packaged engine is a sidecar onedir. Prove it without system Python:

```bash
PATH= python3 scripts/audit-package.py --package "<app>" --checks handshake,exit
```

Pass: hello/ping succeeds with an empty `PATH`, exit is within the 3 s contract,
and no owned engine process remains after quit.

## 4. Quit and restart hygiene

```bash
osascript -e 'tell application "Transly" to quit'
sleep 4
ps -axo pid,command | grep -c "[t]ransly-engine"     # must be 0
open "$APP"; sleep 4; osascript -e 'tell application "Transly" to quit'; sleep 4
```

Repeat five times for the consecutive start/stop case; keep the process list log.

## 5. Real text Job through the frozen command table

T31 F04 mounts the table and the Job host. Prove it in two layers.

5a. Table and dispatcher:

```bash
python3 scripts/generate-ui-registry.py --check      # names, surfaces, implementations
```

5b. The same entry the Tauri command uses, over a real store and engine:

```bash
TRANSLY_TEST_PYTHON=<python>=3.12 \
TRANSLY_SMOKE_PROVIDER_PROFILE=<canonical profile.json> \
TRANSLY_SMOKE_PROVIDER_TOKEN=<token> \
cargo test -p transly-app --test ui_ipc -- --nocapture
```

The test creates a Job, waits for `succeeded`, pages `list_segments`, reads
`list_jobs`, cancels a second Job and asserts an unknown command is refused.
The provider is a test stand-in (`local=false`); label it as such, never as
local inference. The product action surface (T21) and the event subscription
(`desktop_subscribe`/`desktop_ack`) are still absent, so a WebView-driven Job
chain stays `NOT VERIFIED: no product action surface in this build` until they
land.

## 6. Matrix

|case|check|
|---|---|
|C1|cold start within the app's budget, window visible|
|C2|first screen uses `data-theme="quiet"`|
|C3|engine ready observed by the package audit|
|C4|⌘Q quits, no engine residue after 3 s|
|C5|window close leaves no orphan when the app exits|
|C6|restart reads the same data root|
|C7|empty PATH handshake (step 3)|
|C8|package integrity: no weights, no updater, codesign verify|
|C9|five consecutive start/stop|
|C10|`python3 -m pytest packaging/tests`|
|C11|text Job through the product action surface (step 5b until T21)|

Bind every artifact to `$BUILD_ID`. A rebuild invalidates older evidence.
