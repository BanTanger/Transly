# Transly Preferences verification map

This directory is the maintained source for verifying the user-facing behaviour of
the Transly `Preferences` window (T22). Read the index before driving, then use
the matching feature file as the recipe.

## Baseline preconditions

- The checkout is `/private/tmp/transly-t21` on `feat/t21-product`, built by
  `cargo tauri dev` and launched through
  `node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh`
  (isolated `HOME=/tmp/transly-verify-home`).
- Preferences is a **second window** of the same pid: title `Preferences`,
  720×521, label `preferences`, centred on the primary monitor. The launcher
  harness raises the largest window, so every command here must first run
  `verify.mjs window Preferences`; from then on `ax` reads only that window's
  subtree and actions raise it.
- A fresh isolated database has no `settings` row. The window renders defaults
  (`quiet`, `zh-Hans`, `standard`) and the first change creates
  `settings(id=1, revision=1)`.
- Run `verify.mjs doctor` and require every check to pass, plus
  `verify.mjs ax windows` listing `Preferences | … | 720x521 | <cgid>`.
- The one scripted journey is
  `node .omp/skills/verify-transly-settings/scripts/journey.mjs`.

## Driving conventions

- Address controls by accessible name. Sidebar categories are `AXButton`s
  (`通用`, `捕获`, `语言`, `输出`, `快捷键`); theme cards are `AXCheckBox`es whose
  pressed member carries `✓` in its title (`终端 ✓`).
- Switching category re-renders the panel. Re-read the tree after the click; do
  not reuse a geometry from before the switch.
- A click that lands while the WebView re-renders can be dropped. Observe the
  state, then click again; never report a click's exit code as proof.
- Everything is written immediately through the settings client: there is no
  Save button. Read the result back from `settings.value_json`.
- Screenshots are window-only captures of the target window (`screencapture -l`).
- Never drive the operator's own Transly. `stop` kills only the process group
  `launch` recorded.

## Proof and skip reporting

- A settings change is proven by three things together: the rendered control
  state, the stored `settings` row (`revision` +1, the field changed), and a
  window screenshot.
- A cross-window claim (theme applies everywhere) needs a capture of the window
  that was **not** driven while the new value is stored.
- Report an unreachable control with the attempted command and the reason; never
  mark it verified through a different entry point.

## Feature entry contract

Each feature file starts with an H1 and one paragraph of user-visible behaviour,
then exactly four H2 sections in this order: `Sub-features`,
`How to get to it (user POV)`, `Driving it with verify.mjs`, `Gotchas`.

## Features

- [General and themes](./general-themes.md) — the six theme cards, interface
  language, start at login, and the model list.
- [Capture](./capture.md) — auto selection and the floating ball.
- [Language and cloud](./language-cloud.md) — source/target language, bilingual
  mode, and the BYOK provider form.
- [Output and history](./output-history.md) — translation quality and history
  retention.
- [Shortcuts](./shortcuts.md) — the four global bindings and their status.
- [Backup and version update](./backup-version.md) — the shared backup section and
  the in-app update block. **Backup is currently unreachable in the window**;
  read its Gotchas before claiming either.

Not mapped yet: the 历史 (⌘J) and 词汇表 overlays, the tray menu, the floating
ball window itself, and any model install flow that needs the network. Add a file
here before claiming one of them verified.
