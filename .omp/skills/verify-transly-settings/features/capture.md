# Capture

The 捕获 category: turn automatic selection on or off, and enable the floating
ball. Both are persisted immediately; the floating ball is a real window that is
created and destroyed to match the stored setting.

## Sub-features

- `CP-1` 自动划词: a switch writing `settings.desktop.auto_selection_enabled`.
- `CP-2` 悬浮球: a switch writing `settings.desktop.floating_ball.enabled`; the
  product creates or closes the `Transly Ball` window to match.
- `CP-3` The note under the switch: 悬浮球默认关闭。关闭它只销毁这个窗口，不停止任务。
  Closing the ball never cancels a running Job.

## How to get to it (user POV)

1. Open `Preferences` (launcher `设置` button or ⌘,).
2. Click `捕获` in the left rail.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax click 捕获
node $S ax texts                      # 自动划词 / 悬浮球 / the note
node $S ax focus 自动划词
osascript -e 'tell application "System Events" to keystroke " "'
node $S db "SELECT json_extract(value_json,'$.desktop.auto_selection_enabled') v FROM settings"
```

Expected: the stored flag flips and `revision` goes up by one per accepted write.
Enabling 悬浮球 should additionally make `ax windows` list `Transly Ball`.

## Gotchas

- The switches do **not** react to a synthetic mouse click on the row or on the
  track in the 2026-12-06 dev build: the `AXCheckBox` frame is the whole row and
  its centre is dead space. The keyboard path (focus the control, press Space)
  does write the setting and is what the journey uses. Treat a mouse click here
  as unproven, not as a failure of the setting.
- `自动划词` also needs macOS Input Monitoring / Accessibility in the packaged
  app; the dev window can still flip the stored flag without the permission.
- Enabling the floating ball may put a small always-on-top window on the screen.
  Disable it again before finishing so the next run does not inherit it.
