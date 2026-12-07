---
name: verify-transly
description: "Drive the real Transly desktop window as a user (home composer, six modes, task list, document view, swipe-to-delete and its layout) and capture evidence. Use to prove or regression-check launcher/WebView/IPC behaviour that unit tests cannot."
---

# verify-transly (omp entry)

The canonical harness, feature map, selectors and evidence rules live in the
Cursor skill of the same name:

```
.cursor/skills/verify-transly/SKILL.md
```

Read that file in full before driving anything. It is the single source of
truth; this file only makes the skill discoverable from omp, which scans
`.omp/skills/`.

Everything runs from the repository root:

```bash
node .cursor/skills/verify-transly/scripts/verify.mjs launch --fresh
node .cursor/skills/verify-transly/scripts/verify.mjs doctor
node .cursor/skills/verify-transly/scripts/verify.mjs journey home-text-translation
node .cursor/skills/verify-transly/scripts/verify.mjs stop
```

The feature map is `.cursor/skills/verify-transly/features/README.md`. Evidence
lands in `verification/verify-transly/runs/<id>/`.

Rules that still apply here: one action then the observable state; address
controls by accessible name; read side effects from the isolated SQLite DB and
the mock log; never kill a process by name, only what the run recorded.
