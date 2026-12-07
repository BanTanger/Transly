# Output and history

The 输出 category: choose the translation quality and whether finished Jobs are
kept in local history. Both are written immediately and take effect for the next
Job.

## Sub-features

- `OU-1` 质量 popup, default 标准 (`standard`).
- `OU-2` 历史记录 switch writing `settings.history_enabled` (default on).

## How to get to it (user POV)

1. Open `Preferences` (launcher `设置` button or ⌘,).
2. Click `输出` in the left rail.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax click 输出
node $S ax dump | grep -E 'AXPopUpButton|AXCheckBox'
# 质量 | 标准 ; 历史记录
node $S ax focus 历史记录
osascript -e 'tell application "System Events" to keystroke " "'
node $S db "SELECT json_extract(value_json,'$.history_enabled') h, revision FROM settings"
```

Expected: `history_enabled` flips with `revision` +1. Turning it off is what a
privacy run asserts: afterwards a completed Job must not appear on the home list
after a restart.

## Gotchas

- The 质量 popup opens a native menu; `标准` is the stored default on a fresh row,
  so a proof that never touches the popup is still meaningful.
- Turning history off does not delete existing history; it stops new entries. A
  follow-on Job is needed to prove the retention behaviour.
- The switch does not react to a synthetic mouse click on the row in this build;
  use `ax focus` plus Space (see `capture.md`).
