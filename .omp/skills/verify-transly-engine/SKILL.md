---
name: verify-transly-engine
description: "Drive the Transly Python engine over its frozen JSONL protocol and prove a stage unit is served, or classified. Use when a Job fails with stage.engine_transport / ENGINE_CRASHED, after changing engine dependencies or the registrations, or before packaging a sidecar."
---

# verify-transly-engine

This is the backend half of the project verification map. It talks to the real
engine process, not a mock: one `engine.hello`, one `engine.run` for a text
`segment` unit, then it reads the reply frame. It works against the dev
`engine/entry.py` or the packaged sidecar inside `Transly.app`, and it never
starts the Tauri window.

The frontend half is `verify-transly` (real window). A Job that fails in the
window with `stage.engine_transport` is diagnosed here first: the window cannot
tell you why the engine process rejected the unit.

## Launch

```bash
cd <repo root>          # this checkout, e.g. /private/tmp/transly-t21
ENGINE="engine/.venv/bin/python engine/entry.py"   # dev engine (or install engine deps first)
```

The packaged artifact is the same protocol:

```bash
ENGINE="/Applications/Transly.app/Contents/Resources/sidecar/transly-engine/transly-engine"
```

`probe.py` starts the engine itself and closes stdin when done, so a probe never
leaves a process behind.

## Doctor

Run this before trusting a failure:

```bash
python3 .omp/skills/verify-transly-engine/probe.py --engine "$ENGINE" --json
```

Exit code 0 means the engine handshook and returned at least one segment. Exit
code 1 means the engine answered with an `error` frame and the JSON names the
classified code; that is the failure to chase. Exit code 2 means it never
answered.

For a packaged sidecar, also check the dependency payload the registry imports
at startup:

```bash
python3 - <<'PY'
import pathlib, sys
internal = pathlib.Path("/Applications/Transly.app/Contents/Resources/sidecar/transly-engine/_internal")
for name in ("numpy", "PIL", "trafilatura", "yt_dlp", "lxml"):
    print(name, "present" if any(internal.glob(f"{name}*")) else "MISSING")
print("playwright", "present (unexpected)" if any(internal.glob("playwright*")) else "absent")
PY
```

`playwright` must be **absent**: the SPA renderer drives the installed
Chrome/Edge over the DevTools Protocol, and the Playwright client alone adds a
~150 MB Node driver (`playwright/driver/node`) to the sidecar.

A sidecar whose `_internal` has no `numpy` answers every `engine.run` with
`ENGINE_CRASHED`: the registry imports `image.pipeline` (which imports numpy)
before it can dispatch any stage. The Rust worker maps that to
`message_key: stage.engine_transport`, `code: INTERNAL_ERROR`, `retryable: true`.

## Drive

```bash
python3 .omp/skills/verify-transly-engine/probe.py --engine "$ENGINE"            # 世界 / ja
python3 .omp/skills/verify-transly-engine/probe.py --engine "$ENGINE" --json     # raw frames
python3 .omp/skills/verify-transly-engine/probe.py --engine "$ENGINE" --text "Hello world." --lang en
```

The probe asserts the real contract: a `response` frame whose `result.segments`
is non-empty and whose first `origin_locator` addresses the request text. It
exits non-zero for an `error` frame, so it can gate a build.

## Evidence

Write proof under `verification/verify-engine/runs/<UTC stamp>/`:

```bash
RUN="verification/verify-engine/runs/$(date -u +%Y%m%dT%H%M%SZ)"
mkdir -p "$RUN"
python3 .omp/skills/verify-transly-engine/probe.py --engine "$ENGINE" --json | tee "$RUN/probe.json"
python3 - "$RUN/probe.json" <<'PY'
import json, sys
frame = json.load(open(sys.argv[1]))
if frame.get("kind") != "response":
    raise SystemExit(f"expected response, got {frame.get('kind')}: {frame.get('error')}")
segments = frame["result"]["segments"]
assert segments and segments[0]["origin_locator"].startswith("text:"), segments
print("PASS", len(segments), segments[0]["origin_locator"])
PY
```

Keep the failing run too: a probe that has never failed proves nothing.

## Cleanup

The probe owns its child process and waits for it. Nothing else to stop. If a
probe hangs, the child is killed by the probe's timeout; delete nothing under
`verification/`, that is evidence.

## Gotchas

- The engine is line-delimited JSON on stdin/stdout. Closing stdin makes the
  control loop shut down and cancels in-flight work, which looks like
  `CAPTURE_CANCELLED`; read the reply before closing.
- The `engine.run` payload is the closed `UnitPayload` union, not an externally
  tagged enum: `{"source_text": "...", "source_lang": "ja"}` for `segment`.
- `stage.engine_transport` is the Rust worker's message key for any transport
  `error` frame that maps to `INTERNAL_ERROR` (ENGINE_CRASHED / IPC_EOF /
  PROTOCOL_MISMATCH). It is not the engine's code; read the error frame.
- A missing optional inference runtime (torch, onnxruntime, ffmpeg) is a
  capability problem for that pipeline. A missing `numpy` is not optional: the
  registry imports it at startup and every pipeline dies with it.
- `engine/requirements-build.lock` is the sidecar build input. Its package list
  must cover what the registry imports, or a packaged app fails where the dev
  engine passes.

## Covered code

- `engine/entry.py`, `engine/transly_engine/protocol/**` (frame contract)
- `engine/transly_engine/pipelines/dispatch.py`, `registry*.py`,
  `registrations/text.py` (route resolution and the text segment unit)
- `src-tauri/src/pipeline_dispatch.rs`, `src-tauri/src/jobs/worker.rs`
  (transport error mapping to `Job.error`)
- `engine/requirements-build.lock`, `scripts/package-desktop.py` (sidecar input)

## Publish evidence to GitHub

When this skill's proof is for a PR or issue, publish the evidence directory with
the canonical helper before claiming verified:

```bash
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <evidence-dir> --pr <n>
```

Local Desktop/engine folders alone are not review proof for other agents.

