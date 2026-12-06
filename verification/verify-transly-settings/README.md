# verify-transly-settings run evidence

Runtime proof for `.omp/skills/verify-transly-settings`. Nothing here is
committed; each `journey.mjs` run creates `runs/<id>/`.

| file | what it proves |
|---|---|
| `01-windows.txt` | `Preferences` exists as a 720×521 window next to the launcher |
| `02-buttons.txt` | the five sidebar categories as rendered |
| `03-general.ax.txt` | the 通用 panel before the theme switch (six cards, pressed one marked) |
| `04-general-terminal.ax.txt` | the same panel after switching to `终端` |
| `05-settings-terminal.json` | the stored row: `revision`, `theme=terminal` |
| `05-general-terminal.png` | window-only capture of Preferences in the terminal theme |
| `06-launcher-terminal.png` | the launcher repainted while Preferences was the driven window |
| `07-<category>.txt`, `07-shortcuts.png` | each visited category and the 快捷键 view |
| `08-settings-quiet.json`, `08b-settings-bilingual.json` | the stored row after the theme restore and after the bilingual switch |
| `08-general-quiet.png`, `08b-language-bilingual.png` | window-only captures of those two states |
| `09-windows-after-close.txt` | `Preferences` gone after ⌘W |
| `journey.json` | steps, verdicts, click attempts, git head, final verdict |

The app under test runs with `HOME=/tmp/transly-verify-home`, so the operator's
own `~/Library/Application Support/com.transly.app/transly/transly.sqlite3` is
never written; the journey asserts that by comparing its size and mtime.

Screenshots are window-only (`screencapture -l <cgid>`), so they show the target
window and not the rest of the desktop.
