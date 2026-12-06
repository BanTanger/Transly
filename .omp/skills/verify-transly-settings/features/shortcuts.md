# Shortcuts

The 快捷键 category: four global bindings, each a text field showing the current
chord and whether it registered this session.

## Sub-features

- `SC-1` 显示 / 隐藏启动器: default `CmdOrCtrl+Shift+Space`.
- `SC-2` 翻译选中文字: default `CmdOrCtrl+Shift+Y`.
- `SC-3` 截图翻译: unbound by default.
- `SC-4` 开始 / 停止系统声音: unbound by default.
- `SC-5` Per-binding status text: `本次未注册，可重新绑定` when the chord did not
  register in this process. The heading note: 默认只保留两个全局入口。冲突时保留原来的绑定。

## How to get to it (user POV)

1. Open `Preferences` (launcher `设置` button or ⌘,).
2. Click `快捷键` in the left rail.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax click 快捷键
node $S ax dump | grep AXTextField
# 显示 / 隐藏启动器 | value CmdOrCtrl+Shift+Space
# 翻译选中文字     | value CmdOrCtrl+Shift+Y
# 截图翻译 / 开始 / 停止系统声音 | value empty
node $S ax texts | grep 本次未注册
```

Expected: four fields, the two defaults present, and one status line per binding.

## Gotchas

- The app log records `startup_hotkey_conflicts [Launcher, Selection]` on every
  dev launch: the chords do not own a global registration in this process, which
  is why every status reads `本次未注册`. That is the current build's honest state;
  do not report a binding as working because the field shows a chord.
- Rebind is a text field, not a recorder: typing replaces the chord. A proof that
  changes one must put the original back before finishing.
- The status line sits on the row, so `ax texts` returns it once per binding; count
  them, do not assume uniqueness by content.
