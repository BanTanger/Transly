# Transly launcher verification map

This directory is the maintained source for verifying the user-facing behavior of
the Transly desktop launcher (T21): the home task list and the per-mode
workspace. Read the index before driving the app, then use the matching feature
file as the recipe.

## CLI first

Behavior (does the command work, does the Job reach `succeeded`, is the row
stored, did the pipeline reach the engine) is proven headlessly, with no window
and no focus change:

```bash
node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip
cargo run -p transly-driver -- list
```

Each feature file's recipe describes the window path, because layout and
accessibility are what the window is for. Use it only when the question is the
picture itself, and only after the operator agreed to give up the foreground
(`TRANSLY_VERIFY_GUI=1`). "The CLI cannot see the DOM" is a reason to say what
the CLI proved and what is left unproven, not a reason to open a window.

## Baseline preconditions

- The checkout is this repository root (`git rev-parse --show-toplevel`), built by
  `cargo tauri dev` (dev server `http://127.0.0.1:1420`, binary
  `target/debug/transly-app`). Do not hard-code `/private/tmp/transly-t21`.
- Launch through `node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh`.
  It sets `HOME=/tmp/transly-verify-home` (override with `TRANSLY_VERIFY_HOME`),
  so the app reads and writes `…/Library/Application Support/com.transly.app/transly/transly.sqlite3`
  under that isolated home, never the user's own database.
- A fresh isolated database has **no provider profile**. Jobs created from the
  composer need one; `launch` injects the app's own smoke hook
  (`TRANSLY_SMOKE_PROVIDER_PROFILE` + `TRANSLY_SMOKE_PROVIDER_TOKEN`, read in
  `src-tauri/src/lib.rs`) with a profile whose `base_url` is a loopback
  `anthropic-messages` stand-in, `scripts/mock-llm.mjs`. The adapter explicitly
  accepts `http://127.0.0.1:<port>` for this (`messages_url` in
  `crates/runtime/src/llm/cloud.rs`). Without the hook the composer's create call
  fails with `error.provider_disabled` — that is the product's real first-run
  behavior, not a harness defect.
- Run `verify.mjs doctor` and require every check to pass before driving.
- The app is addressed by **pid**, never by bundle id: a `cargo tauri dev` binary
  has no LaunchServices record, and the user may have another Transly running.
- Never drive an instance this run did not start. `stop` kills only the process
  group `launch` recorded.

## Driving conventions

- Start every recipe from the state `launch --fresh` leaves: an empty home list
  and no workspace selection.
- Prefer accessible names (`要翻什么？`, `开始翻译`, `返回首页`, `检查器`, `字幕`)
  over coordinates. The webview exposes `aria-label` as the AX title.
- Treat every command as literal. Keep quoted names and flags unchanged.
- Every `verify.mjs ax …` command addresses the recorded pid and refuses
  (exit 4) when another process owns the frontmost window.
- Screenshots capture the app window (`screencapture -l <id>`), not the desktop.
- Do not use `pkill transly-app` or `quit app "Transly"`: both reach the user's
  own instance.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final screen.
- UI proof includes an AX dump and a window screenshot with the app identity
  visible.
- A job is not proven by the job card alone: reopen the row on the home list and
  read the stored rows (`verify.mjs db …`).
- Record the feature id and run id with every artifact.
- Report an unreachable path with the attempted command and the unmet
  precondition; never report a skipped entry point as verified through another.
- When the work under test is a PR or issue, publish the run with
  `post-evidence.mjs` (or `--pr`/`--issue` on `cli.mjs` / `verify.mjs`). A
  local `runs/<id>/` path alone is not proof for other reviewers.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the
user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short ids with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with verify.mjs` starts with `Preconditions:` and pairs each user
   action with an exact command and an observable result.
4. `Gotchas` lists traps that can waste or invalidate a run.

## Features

- [Text translation from the composer](./text-translation.md) covers typing a
  source text, submitting it, watching the job card, and reading the document.
- [Home task list](./home-task-list.md) covers the rows, their states, reopening
  a finished document, and the empty state.
- [Mode workspace](./mode-workspace.md) covers the six mode chips, the per-mode
  create panels, the left rail, the target-language rail and the empty state.
- [Document inspector](./document-inspector.md) covers 检查器, per-segment inline
  correction, 重译全文 and 导出.

## verified-unreachable (honesty)

These surfaces are **not** proven by the headless CLI, and the window harness on
this Linux/agent box cannot reach them either. Report them as
`verified-unreachable` with the unmet prerequisite — never as PASS via a
different entry point.

| Id | Why unreachable today | Concrete proof recipe when the prerequisite exists |
|---|---|---|
| `windows-speech-bar-overlay` | Window path is macOS Accessibility + `screencapture`; Windows transparent speech/subtitle bar needs a Windows GUI host and a capture of the layered HWND. | On Windows: launch the app, open the floating subtitle/speech bar, capture a window/layered screenshot showing the bar is transparent (desktop/wallpaper visible through it) plus an AX/UIA dump of the bar text; publish PNGs with `post-evidence.mjs --pr/--issue`. |
| `real-model-weights` | Harness mocks the cloud LLM boundary and skips downloading Silero / faster-whisper / OCR weights. | Install the real weights the product requires, run the matching Job (ASR or OCR) without `TRANSLY_VISION_OCR` / mock profile, assert `job.state=succeeded` and that the document text is non-empty; attach `doctor.json` + mock-free logs via `post-evidence.mjs`. |
| `network-image-ocr` | Network image URLs and real OCR need egress + weights; drop-to-OCR is only sketched for Safari drag on macOS. | Serve or use a public image URL, create the image/OCR Job from the launcher image entry (or paste link), assert the Job leaves `MODEL_UNAVAILABLE` behind and reaches a readable OCR document; screenshot the document + publish. |
| `floating-ball` | Global floating ball / tray / hotkeys are outside the main window AX tree and need GUI + OS permission. | With GUI consent: show the ball, click it to open the launcher or speech UI, screenshot before/after, confirm no focus steal beyond the agreed path; publish media. |
| `history-glossary-overlays` | 历史 (⌘J) and 词汇表 overlays are not mapped in a feature file yet. | Add a feature file first, then drive open/close from the launcher, dump AX + shot, publish. |

Not mapped yet (add a feature file before claiming verified): 历史 (⌘J) and
词汇表 overlays, the floating ball, tray, hotkeys and the speech/OCR modes that
need model weights.

The 设置 window (⌘,) is a separate `Preferences` window of the same pid and is
mapped by its own skill: `.omp/skills/verify-transly-settings/` (target it with
`verify.mjs window Preferences`). Do not claim it verified from this map. When
settings work is for a PR/issue, publish its run with
`scripts/post-evidence.mjs` the same way.
