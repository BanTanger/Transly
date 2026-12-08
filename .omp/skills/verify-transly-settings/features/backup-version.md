# Backup and version update

The 备份与恢复 section belongs to the preferences window and is rendered below
the category panels by the host. The 版本更新 block lives in 通用 and is rendered
by the preferences feature itself. Backup writes a self-contained local archive.
The update block checks GitHub Releases and, after an explicit click, installs
that release in place.

## Sub-features

- `BS-1` 立即备份: `backup_create`, then the list shows the new backup instead of
  暂无备份.
- `BS-2` Per-backup rows carry verify and restore actions (`backup_verify`,
  `backup_restore`); restore reports `restart_required` and an asset count.
- `BU-1` 版本更新: current version, a write-only read-only token, 检查更新 and
  `update_check`. A newer release unlocks 立即更新.
- `BU-2` 立即更新 (`update_install`): downloads the platform assets, verifies the
  release manifest and archive hash, takes a full backup, then exits and lets a
  detached helper replace the app. The reply arrives before the exit.
- `BU-3` Launcher prompt: a token-backed check at launch opens a modal with the
  new version, release notes, 立即更新 and 稍后. 稍后 closes it for that launch.

## How to get to it (user POV)

Open `Preferences`. 版本更新 is at the bottom of 通用. 备份与恢复 is below the
category panels and reached by scrolling.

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

- The backup section's AX frame lies outside the 720×521 window in the dev build,
  and the window does not scroll. `verify.mjs ax click 立即备份` fails with
  `outside the window … scroll it into view first`. That refusal is correct: a
  click there would land on whatever sits behind the window.
- Never click 立即更新 on the operator's instance while verifying: it downloads a
  release, backs up, replaces `/Applications/Transly.app` and restarts the app.
  The install path is proven by `src-tauri/src/update/install.rs` unit tests and
  the update UI tests; a real release install is an explicit, separate decision.
- Backup writes into the isolated data root, never into the operator's real
  profile, because the launch replaces `HOME`. A backup proof must name the file it
  created and leave it in evidence.
- Restore is a destructive action against the isolated profile only; never run it
  against the operator's instance.
- The update block needs a stored read-only token. Without one, 检查更新 stays
  disabled and the status says so; that is the expected state on a fresh profile.
