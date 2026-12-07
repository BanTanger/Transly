# Backup and version check

The 备份与恢复 section and the 检查本地新版本 section are rendered by the same
component on every category panel, below the category's own controls. Backup
writes a self-contained local archive; the version check compares a pasted
`package-manifest.json` with the running package, offline.

## Sub-features

- `BS-1` 立即备份: `backup_create`, then the list shows the new backup instead of
  暂无备份.
- `BS-2` Per-backup rows carry verify and restore actions (`backup_verify`,
  `backup_restore`); restore reports `restart_required` and an asset count.
- `BS-3` 检查本地新版本: a textarea for `package-manifest.json` content and a
  `检查` button (`package_check`), reporting 可替换（更新）/ 本地重建 / 降级 /
  不兼容 plus failing checks.

## How to get to it (user POV)

Open `Preferences` and look below the active category. The section is not a
category of its own.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax rect 立即备份
node $S ax rect 备份与恢复
```

As of 2026-12-06 this returns `立即备份` at `y=847` while the window ends at
`y=769`: the buttons sit **below the window** and `ax click` refuses them
(driver exit 5, `verify.mjs` exit 1). Scroll events posted to the app do not reach
this WebView, so there is no way to bring them into view. Do not report this
section as verified until the layout or the scroll path is fixed.

## Gotchas

- The section's AX frame lies outside the 720×521 window in the dev build, and the
  window does not scroll. `verify.mjs ax click 立即备份` fails with
  `outside the window … scroll it into view first`. That refusal is correct: a
  click there would land on whatever sits behind the window.
- Backup writes into the isolated data root, never into the operator's real
  profile, because the launch replaces `HOME`. A backup proof must name the file it
  created and leave it in evidence.
- Restore is a destructive action against the isolated profile only; never run it
  against the operator's instance.
- T25 (备份与恢复与本地包兼容检查) is still open; treat the rendering as ahead of
  the acceptance evidence, not as proof it works.
