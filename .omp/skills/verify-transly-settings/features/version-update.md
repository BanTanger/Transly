# Version update

The 版本更新 block lives at the bottom of 通用 and is rendered by the
preferences feature itself. It checks GitHub Releases and, after an explicit
click, installs that release in place. The window shows only the five-category
surface; nothing stacks below it.

## Sub-features

- `BU-1` 版本更新: current version, a write-only read-only token, 检查更新 and
  `update_check`. A newer release unlocks 立即更新.
- `BU-2` 立即更新 (`update_install`): downloads the platform assets, verifies the
  release manifest and archive hash, takes a full backup, then exits and lets a
  detached helper replace the app. The reply arrives before the exit.
- `BU-3` Launcher prompt: a token-backed check at launch opens a modal with the
  new version, release notes, 立即更新 and 稍后. 稍后 closes it for that launch.

## How to get to it (user POV)

Open `Preferences`, then 通用. 版本更新 is the last block.

## Driving it with verify.mjs

**Preconditions:** instance up, doctor green, `verify.mjs window Preferences` set.

```bash
S=.cursor/skills/verify-transly/scripts/verify.mjs
node $S window Preferences
node $S ax rect 版本更新
node $S ax rect 当前版本
```

## Gotchas

- Never click 立即更新 on the operator's instance while verifying: it downloads a
  release, backs up, replaces `/Applications/Transly.app` and restarts the app.
  The install path is proven by `src-tauri/src/update/install.rs` unit tests and
  the update UI tests; a real release install is an explicit, separate decision.
- `update_install` takes its own full backup into the isolated data root, never
  into the operator's real profile, because the launch replaces `HOME`.
- The update block needs a stored read-only token. Without one, 检查更新 stays
  disabled and the status says so; that is the expected state on a fresh profile.
