---
name: verify-transly-desktop
description: Verify a built Transly.app on macOS: launch window, engine handshake, package integrity, quit/restart hygiene, and (when the T10 command bridge is present) a real text Job create/cancel/paginate through IPC.
---

# verify-transly-desktop

Use after `python scripts/package-desktop.py --target <host> --profile smoke`.
Every step records the raw command, exit code and evidence path. A missing
engine, a stale package or a fabricated pass is a failure, not a warning.

## 0. Identify the artifact

```bash
APP="<path>/Transly.app"
BIN="$APP/Contents/MacOS/Transly"
RES="$APP/Contents/Resources"
BUILD_ID=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['build_id'])" "$RES/build-manifest.json")
EVID="$HOME/Desktop/Transly-delivery/evidence/$BUILD_ID"
mkdir -p "$EVID"
```

Assert: `build-manifest.json` `source_dirty` is false; `build_id` starts with the
commit it was built from; `audit-package.py --checks resources` exits 0.

## 1. Permission preflight

```bash
screencapture -x "$EVID/preflight.png"; echo $?         # must be 0
screencapture -V 2 "$EVID/preflight.mov"; echo $?       # must be 0
```

Non-zero: write `BLOCKED-permission.md` with the responsible process and stop.

## 2. Cold start and window

```bash
open "$APP"; sleep 4
pgrep -f "Transly.app/Contents/MacOS/Transly"
osascript -e 'tell application "System Events" to get name of every window of process "Transly"'
```

Pass: process exists, one window, title from `tauri.conf.json`.
Capture the screen and the window; the first screen must show the quiet theme.

## 3. Engine handshake

The packaged engine is a sidecar onedir. The handshake proof is the packaged
engine's own audit (no system Python):

```bash
PATH= python3 scripts/audit-package.py --package "<app>" --checks handshake,exit
```

Pass: hello/ping succeeds with an empty `PATH`, exit is within the 3 s contract,
and no owned engine process remains after quit (`ps -axo pid,command | grep transly-engine`).

## 4. Quit and restart hygiene

```bash
osascript -e 'tell application "Transly" to quit'
sleep 4
ps -axo pid,command | grep -c "[t]ransly-engine"     # must be 0
open "$APP"; sleep 4; osascript -e 'tell application "Transly" to quit'; sleep 4
```

Repeat five times for the consecutive start/stop case; keep the process list log.

## 5. Real text Job through IPC (only when the command bridge is present)

`transly://` host + `ui_dispatch` register the frozen `command_specs/jobs.json`.
With the bridge, run from the WebView console or the E2E runner:

1. `create_text_job` with a stable `client_request_id` → returns a Job id.
2. `get_job` → `queued|running`.
3. `list_jobs` with `limit=1` twice → second page cursor either `null` or a
   different id; no duplicate rows.
4. `list_segments` pages until `next_cursor` is null.
5. `cancel_job` → terminal `cancelled`; the Job never reports `succeeded`.

Pass requires the real store rows and the engine `segment` stage; a driver-only
or mock result does not count. When the bridge is absent, record
`NOT VERIFIED: T10 command bridge not mounted in this build` and keep the rest.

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
|C11|text Job full chain (step 5)|

Bind every artifact to `$BUILD_ID`. A rebuild invalidates older evidence.
