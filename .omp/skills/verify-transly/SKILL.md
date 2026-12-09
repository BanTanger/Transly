---
name: verify-transly
description: "Drive the real Transly desktop window as a user (home composer, six modes, task list, document view, swipe-to-delete and its layout) and capture evidence. Use to prove or regression-check launcher/WebView/IPC behaviour that unit tests cannot."
---

# verify-transly (omp entry)

**Default: headless CLI.** It proves the command surface, the Job host, the
pipelines, the store and the engine without opening a window, so it never takes
the operator's focus:

```bash
node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip
cargo run -p transly-driver -- list
```

Reach for the window only when the question is pixels, layout or
accessibility, and only after the operator agreed in this conversation. The
window path exits 64 unless `TRANSLY_VERIFY_GUI=1` is set.

The canonical harness, feature map, selectors and evidence rules live in the
Cursor skill of the same name:

```
.cursor/skills/verify-transly/SKILL.md
```

Read that file in full before driving anything. It is the single source of
truth; this file only makes the skill discoverable from omp, which scans
`.omp/skills/`.

Everything runs from the repository root (`git rev-parse --show-toplevel`):

```bash
node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip        # headless, default
TRANSLY_VERIFY_GUI=1 node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh
node .cursor/skills/verify-transly/scripts/verify.mjs doctor
node .cursor/skills/verify-transly/scripts/verify.mjs journey home-text-translation
node .cursor/skills/verify-transly/scripts/verify.mjs stop
# When verifying a PR/issue — mandatory before claiming verified:
node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id> --pr <n>
```

The feature map is `.cursor/skills/verify-transly/features/README.md`. Evidence
lands in `verification/verify-transly/runs/<id>/` (git-ignored). **Local runs
alone are not proof for review** — publish with `post-evidence.mjs` (or pass
`--pr` / `--issue` to `cli.mjs` / `verify.mjs`) so screenshots and video are on
the PR/issue comment.

Rules that still apply here: one action then the observable state; address
controls by accessible name; read side effects from the isolated SQLite DB and
the mock log; never kill a process by name, only what the run recorded; never
claim pixel/Windows-overlay bugs verified from the headless CLI.
