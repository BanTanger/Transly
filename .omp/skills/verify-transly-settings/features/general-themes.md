# General and themes

The 通用 category: pick one of six themes, pick the interface language, turn on
start at login, and see which models are installed. The theme is the only visual
switch in the product — there is no separate light/dark toggle — and it applies to
every open window immediately.

## Sub-features

- `TH-1` Six theme cards: 静默 (`quiet`, default), 液态玻璃 (`liquid`), 纸面
  (`paper`), 瑞士网格 (`swiss`), 终端 (`terminal`), 便当 (`bento`).
- `TH-2` The pressed card shows a `✓` in its own label and the whole window
  repaints; other open windows repaint through the settings-changed event.
- `TH-3` 界面语言: a popup, currently 简体中文 (`zh-Hans`).
- `TH-4` 开机启动: a switch writing `settings.desktop.start_at_login`.
- `TH-5` 模型与运行: the model list with sizes and `未下载`, plus per-model
  `阅读并接受许可` / `下载` buttons.

## How to get to it (user POV)

1. From the launcher, click `设置` (the hint row at the bottom), or press ⌘,.
2. The `Preferences` window opens on 通用.

## Driving it with verify.mjs

**Preconditions:** instance up (`launch --fresh`), `verify.mjs doctor` green,
`verify.mjs window Preferences` set, `ax raise` passed.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences        # every later command targets this window
node $S ax raise                  # exit 0 proves Preferences owns the front
node $S ax click 通用             # 通用 is the default; click anyway to be explicit
node $S ax dump | grep AXCheckBox # six cards; the pressed one reads "终端 ✓"
node $S ax click 终端             # switch theme
node $S db "SELECT revision, json_extract(value_json,'$.theme') theme FROM settings"
node $S shot general-terminal
node $S window --clear            # aim back at the launcher
node $S ax raise
node $S shot launcher-terminal    # the launcher repainted without being driven
```

Expected: `theme=terminal` and `revision` +1 per accepted write; the launcher
capture is dark while the 通用 capture shows the `终端` card checked.

## Gotchas

- The initial click on a freshly rendered panel can be dropped. Re-read the tree
  and click again; assert the rendered `✓` **and** the row, never the click's
  exit code.
- `静默` is the default; a fresh database has no `settings` row at all until the
  first accepted write.
- Do not use the 界面语言 popup in a scripted proof: activating it opens a native
  menu that the AX tree reports as a separate menu window.
- 模型与运行 needs the network and the license gate; downloading is out of scope
  for this map. `未下载` on every model is the correct fresh-install state.
