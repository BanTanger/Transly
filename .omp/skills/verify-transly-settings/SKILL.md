---
name: verify-transly-settings
description: "Drive the real Transly Preferences window (⌘,): the five categories, the six themes, language/cloud, output/history, shortcuts, and the settings row they write. Use to prove or regression-check settings behaviour in the window, not in unit tests."
---

# verify-transly-settings

The surface is the `Preferences` window of the dev-run Transly app: a separate
720×521 `WebviewWindow` (title `Preferences`, label `preferences`) that floats
over the launcher. It is a second window of the same pid, so the launcher
harness cannot drive it by default: `verify.mjs ax click` raises the **largest**
window (the launcher) before clicking, which buries Preferences and sends the
click to the wrong window. This skill adds window targeting (a
`TRANSLY_VERIFY_WINDOW` selector in `ax-driver.swift` and a `verify.mjs window`
command) and drives the settings window with it.

Unit tests and `frontend/tests/e2e-runner/preferences.mjs` cover parts of this:
the e2e runner asserts the painted categories and theme labels of a **packaged**
app. Neither proves that a click in the real window writes the canonical row and
repaints the other window. That is what this map proves.

Everything runs from the repository root (`$TRANSLY_REPO`), the checkout the
launcher skill is bound to:

```bash
cd "$(git rev-parse --show-toplevel)"
```

The settings feature map lives in `features/` (index: `features/README.md`).

## Launch

The Preferences surface is a real window, so this skill is opt-in: set
`TRANSLY_VERIFY_GUI=1` only after the operator agreed in this conversation to
give up the foreground. Behavior that is not about the window belongs in the
headless CLI (`node .cursor/skills/verify-transly/scripts/cli.mjs`).

The app must already be up. Launch it through the launcher skill once:

```bash
TRANSLY_VERIFY_GUI=1 node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh
```

That starts Vite on 1420, the loopback LLM stand-in, `cargo tauri dev` under the
isolated `HOME=/tmp/transly-verify-home`, and prints the instance JSON. The app
stays up between commands, so launch once and drive many journeys.

Opening Preferences is part of the drive, not the launch. Two user entry points,
both proven:

- the launcher's `设置` button (bottom shortcut hint row), and
- ⌘, from the launcher.

A fresh isolated database has **no** settings row until the first write. That is
the product's first-run shape: the window renders the defaults (`quiet` theme)
and the first change creates `settings` row `id=1, revision=1`.

## Doctor

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs doctor
```

Read-only. It is the launcher skill's 14 checks plus `target-window` when a
window selector is recorded. Run it first whenever anything looks wrong. If
`window-capture` fails the window has no CGWindow id and `shot` cannot capture
it; if `frontmost-window` warns, another app holds the front.

Then check the window itself:

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs ax windows
```

`<title> | <x>,<y> | <w>x<h> | <cgid>`. `Preferences` must appear as `720x521`.
An unmatched selector is exit 2, never a silent fallback onto the launcher.

## Drive

Aim every later command at the settings window, then prove it is frontmost:

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs window Preferences
node .cursor/skills/verify-transly/scripts/verify.mjs ax raise
```

`window <title>` records a title substring in `runs/<id>/instance.json`; every
`ax` and `shot` command then reads only that window's subtree, raises it, and
refuses unless *that window*, not merely the pid, owns the front. `window --clear`
returns to the launcher.

Reading and driving (all scoped to the target window):

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs ax dump          # role | title | description | placeholder | value
node .cursor/skills/verify-transly/scripts/verify.mjs ax texts         # static text
node .cursor/skills/verify-transly/scripts/verify.mjs ax buttons       # sidebar categories and buttons
node .cursor/skills/verify-transly/scripts/verify.mjs ax rect 终端     # geometry of a theme card
node .cursor/skills/verify-transly/scripts/verify.mjs ax click 终端    # switch theme
node .cursor/skills/verify-transly/scripts/verify.mjs ax value 静默    # AXValue of a switch/field
node .cursor/skills/verify-transly/scripts/verify.mjs shot general     # PNG into the launcher run dir
```

Categories are plain `AXButton`s with the label as title: `通用`, `捕获`, `语言`,
`输出`, `快捷键`. Theme cards are `<button aria-pressed>` and surface as
`AXCheckBox`; the pressed one carries `✓` inside its title (`终端 ✓`).

The one scripted journey:

```bash
node .omp/skills/verify-transly-settings/scripts/journey.mjs
```

It runs, in order: doctor; close a window left open by an earlier run; open with
⌘, and check `720x521`; target and raise Preferences; check the five category
buttons; check the six theme cards and which one is pressed; switch to `终端` and
require the rendered `✓`, the stored `theme` and `revision + 1`; capture the
**launcher** while `terminal` is stored (the cross-window signal); walk 捕获 →
语言 → 输出 → 快捷键 and require each panel's marker; switch back to `静默`; close
with ⌘W and require the launcher frontmost; compare the operator's real database
by size and mtime.

Every step is PASS/FAIL; one FAIL exits 1. A click that lands while the WebView
re-renders can be dropped (observed: two of six theme cards on a freshly rendered
panel), so the journey repeats the click and re-asserts the state; the assertion
never weakens.

## Evidence

Evidence lives in `verification/verify-transly-settings/runs/<id>/` (git-ignored;
`README.md` explains the layout). One journey leaves:

- `01-windows.txt` — the window list before driving (proves `Preferences 720x521`);
- `02-buttons.txt` — the sidebar categories as rendered;
- `03-general.ax.txt`, `04-general-terminal.ax.txt` — the 通用 panel, before and after the theme switch;
- `05-general-terminal.png`, `08-general-quiet.png` — the window after each switch;
- `05-settings-terminal.json`, `08-settings-quiet.json` — the canonical `settings` row (`revision`, `theme`);
- `06-launcher-terminal.png` — the launcher repainted while it was **not** the window being driven;
- `07-<category>.txt`, `07-shortcuts.png` — each category panel and the 快捷键 view;
- `09-windows-after-close.txt` — `Preferences` gone after ⌘W;
- `journey.json` — steps, verdicts, click attempts, git head, verdict.

`verify.mjs shot` writes into the launcher run directory
(`verification/verify-transly/runs/<id>/`); the journey captures its own
screenshots with `screencapture -l` straight into its evidence directory, so a
proof never depends on the other skill's run.

Proof standards: open the window the way the user does (⌘, or the `设置` button);
click controls by accessible name; read the result back from the rendered tree,
a window-only screenshot **and** the isolated SQLite row; for the cross-window
claim, capture the other window while the change is stored. Never mock the app's
own IPC: `backup_list`, `settings` and the theme event are the product.

## Cleanup

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs stop               # keep evidence
node .cursor/skills/verify-transly/scripts/verify.mjs stop --purge-data  # drop the isolated data
```

`stop` kills only the process group `launch` recorded, snapshots the isolated DB
into the run directory, and never touches the operator's own instance. Close the
window with ⌘W rather than killing the app: the journey does that itself, and a
failed run should still `stop` so nothing is stranded.

The journey restores the stored theme to `quiet` and leaves Preferences closed;
if it fails midway the window may be left open with another theme. Closing it and
rerunning the journey is safe.

## Helpers

| path | invocation | what it is |
|---|---|---|
| `.cursor/skills/verify-transly/scripts/verify.mjs` | `node … <launch\|doctor\|ax\|window\|shot\|db\|stop>` | the pid-targeted harness; `window <title>` is the settings-window seam added here |
| `.cursor/skills/verify-transly/scripts/ax-driver.swift` | compiled to `/tmp/transly-verify-ax-driver` by `verify.mjs` | AX driver; `TRANSLY_VERIFY_WINDOW` scopes reads and raises/clicks that window |
| `.omp/skills/verify-transly-settings/scripts/journey.mjs` | `node .omp/skills/verify-transly-settings/scripts/journey.mjs` | the whole Preferences proof |



### Publish to GitHub (mandatory for PR/issue proof)

Settings journeys write git-ignored local runs. When this work is for a PR or
issue, publish with the canonical helper before claiming verified:

```bash
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <settings-run-path> --pr <n>
```

Point `--run` at `verification/verify-transly-settings/runs/<id>/` (or pass that
directory path). Local paths alone are not review proof.

## Refusals and limits

- Do not claim settings verified for a PR/issue without a `## verify-transly evidence` comment from `post-evidence.mjs`.

- A control whose AX frame sits outside the window is refused (driver exit 5,
  `verify.mjs` exit 1): the click would land on whatever is behind the window.
  This is not a harness quirk, it is the build's layout — see the backup note in
  `features/README.md`.
- A click whose point is covered by another process's window is refused (driver
  exit 4). A second Transly instance, or its floating panels, overlap this
  window on one screen; the guard checks the topmost window at the exact point,
  so a covered click is a refusal and not a silent miss (this cost a false FAIL
  before the guard existed). Stop the other instance, or drive when it is gone.
- Scroll events posted to this window do not reach the Preferences WebView, so a
  panel taller than 521 px cannot be scrolled. Everything below the fold is
  unreachable by click today.
- The `界面语言` control is an `AXPopUpButton`; activating it opens a native menu.
  Drive it only if you then read the reopened menu with `ax click`, and never
  assert the menu itself as a settings write.
- `开机启动` writes `settings.desktop.start_at_login`; the OS login item is the
  product's business, not this harness's. Assert the stored flag, not the System
  Settings pane.
- Model download buttons in 通用 → 模型与运行 need the network and the license
  gate (`阅读并接受许可`). Install paths are outside this map.
- ⌘W closes the window (the launcher is a separate window and is unaffected).
  ⌘Q or killing the app is never part of a run.
- A second Transly (the operator's) that owns the front makes every action
  refuse by design; close it or wait.
