---
name: verify-transly-desktop
description: Verify a built Transly.app on macOS: launch window, engine handshake, package integrity, quit/restart hygiene, the frozen command table with a real text Job, the event subscription, the asset scheme, and the 720x520 preferences window.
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

## 5. Frozen command table, text Job, event surface and asset scheme

T31 F05 mounts the command table, the Job host, the event subscription and the
`transly://asset/` scheme. Prove each layer.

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
local inference.

5c. Event subscription and `EVENT_GAP` (unit + integration, no window needed):

```bash
cargo test -p transly-app --test ui_events -- --nocapture
```

Pass: snapshot cursor, events after the snapshot forwarded, 65 unacked emits
`{"type":"EVENT_GAP","reason":"unacked"}` and closes, acking each keeps it open,
and the ack deadline emits `reason:"ack_timeout"`.

5d. Asset scheme and real-window host suite (launches the installed app):

```bash
pnpm --dir frontend test:e2e -- --app "$APP" --out "$EVID"
```

Pass: H0-H7 — bundle, ad-hoc codesign, process, `job_host_ready`, 720x520
window, luma, OCR `Transly Ready`, no engine residue. A black frame is a FAIL.
The Tauri `Channel` command itself is code-inspected only; the hub rules are
step 5c.

## 6. Preferences window (T22)

```bash
pnpm --dir frontend test:e2e:preferences -- --app "$APP" --out "$EVID" --record "$EVID/preferences-run.mov"
```

Pass: a 720x520 `Preferences` window, five categories (通用/捕获/语言/输出/快捷键),
the theme grid is painted, and the general controls (界面语言/开机启动) render.
Six-theme rendering and instant apply are proven by
`frontend/tests/preferences/mount.test.ts`; tesseract under-reads 12 px CJK, so
the window gate is structural. A failed write must leave the visible value
unchanged and show `设置不可用` without a raw exception.

## 7. Six-mode launcher and a real SRT Job (T21)

Window gate (needs an unlocked console):

```bash
pnpm --dir frontend test:e2e:launcher -- --app "$APP" --out "$EVID" --record "$EVID/launcher-run.mov"
```

Pass: the home renders `要翻什么？`, six mode chips (字幕/音频/链接/语音/屏幕/视频),
the `粘贴要翻译的文本` input and the `翻译` action; a Job shows its progress in
place, cancel shows `已取消`, and a restart lists the finished row. A black frame
is a FAIL.

Non-window gate (real engine + smoke provider):

```bash
TRANSLY_TEST_PYTHON=<python-3.12-with-engine-deps> \
TRANSLY_SMOKE_PROVIDER_PROFILE=<canonical profile.json> \
TRANSLY_SMOKE_PROVIDER_TOKEN=<token> \
cargo test -p transly-app --test subtitle_job -- --nocapture
```

Pass: the local `.srt` is parsed and split into two segments, both carry a
selected Chinese translation, and the exported `document.srt` keeps the source
timecodes `00:00:01,000 --> 00:00:03,000` / `00:00:04,000 --> 00:00:06,000`.
The provider is a test stand-in (`local=false`), never local inference.

## 8. Matrix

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
|C11|text Job through the frozen command table (step 5b)|
|C12|event subscription + `EVENT_GAP` (step 5c)|
|C13|real-window host suite (step 5d)|
|C14|preferences window, five categories, theme grid (step 6)|
|C15|six-mode launcher window gate (step 7)|
|C16|SRT Job parse/translate/export through the real engine (step 7)|

Bind every artifact to `$BUILD_ID`. A rebuild invalidates older evidence.

## Still absent in this build

- Audio/ASR, OCR and image modes need real model weights; without them the Job
  pauses with a classified error and the mode stays NOT VERIFIED.
- Web-link extraction needs network and a supported site; a blocked target is a
  classified pause, not a pass.
- Tray, hotkeys, floating ball and model-install six-state (T22 remainder).
- Windows installer matrix (macOS host only here).

## Publish evidence to GitHub

When this skill's proof is for a PR or issue, publish the evidence directory with
the canonical helper before claiming verified:

```bash
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <evidence-dir> --pr <n>
```

Local Desktop/engine folders alone are not review proof for other agents.

