# Text translation from the composer

The home composer turns one pasted text into a real translation Job: the app
creates the Job, shows its state in place, and opens the finished document where
the source line and its translation sit side by side. This is the primary path
the launcher exists for.

## Sub-features

- `compose-type` accepts a source text in the composer and keeps it until submit.
- `compose-submit` creates the Job from the composer's 开始翻译 action.
- `compose-card` shows the Job's state, stage and progress without leaving the workspace.
- `compose-document` opens the run's document view when the Job succeeds.
- `compose-error` reports a rejected create inline (`请输入要翻译的文本`, or the IPC
  failure text) instead of a dead button.

## How to get to it (user POV)

- Type or paste into the composer whose placeholder is `粘贴链接、拖入文件，或按住说话`
  on the home screen (`要翻什么？`).
- Press the `⌘↵` / 开始翻译 button at the composer's right edge.
- Press ⌘↵ while the composer has focus.

## Driving it with verify.mjs

Preconditions:

- `verify.mjs launch --fresh` finished and `verify.mjs doctor` printed all PASS.
- The isolated database is empty (`还没有翻译任务。` on the home list).
- The run's `instance.json` records `mock.port`; the loopback LLM stand-in is healthy.

- **Type the source.** Focus the composer and type. Run
  `verify.mjs ax type-into "要翻译的文本" "今日はいい天気ですね。明日は図書館へ行きます。"`.
  `verify.mjs ax dump` then contains that text inside `AXTextArea`.
- **Submit.** Press the composer action. Run `verify.mjs ax click 开始翻译`. Within
  90 s the dump shows a job state (`运行中`, `翻译中`, `排队中`, `等待资源`, or a
  `n/m` counter) or the document view's `返回首页`.
- **Watch the card.** Sample `verify.mjs ax dump` while it runs: the card carries
  `data-testid="job-state"` labels (`STATE_LABELS`) and a `progressbar` that is
  only visible while progress has a total. A fast loopback answer may skip
  straight to the document; record which state you actually observed.
- **Read the document.** Wait for `返回首页`, then `verify.mjs ax dump`. The dump
  contains the source text as the title, the translated line prefixed `【验证】`,
  `检查器`, and the status `已译 1/1`.
- **Prove persistence.** Press `返回首页` (`verify.mjs ax click 返回首页`) and wait
  for `已成功` on the home row. Then read the stored rows read-only:
  `verify.mjs db "SELECT state FROM job ORDER BY created_at DESC LIMIT 1;"` →
  `succeeded`, `verify.mjs db "SELECT text FROM translation;"` → one row starting
  `【验证】`.
- **Proof.** `verify.mjs shot 04-home-list` plus the run's `03-document.ax.txt`,
  `05-db.json` and `06-mock-requests.jsonl`. `verify.mjs journey home-text-translation`
  runs exactly this sequence and writes `journey.json`.
- **Empty input.** With the composer cleared, press 开始翻译. The home shows
  `请输入要翻译的文本` and no Job row is created.

## Gotchas

- A fresh isolated database has no provider. `create_text_job` then fails with
  `error.provider_disabled`; the launcher sets the list row from `list_jobs`, which
  stays empty. That is the product's real first-run behavior — report it, do not
  call it a harness failure. `launch` injects the smoke provider profile so the
  journey can reach a succeeded Job.
- The composer button's accessible title is `开始翻译` (its visible label is
  `⌘↵`). The subtitle/audio/screen panels expose a hidden `开始翻译` too; the
  composer's button comes first in the AX tree, so the click lands there — verify
  by the state that follows, not by the click's exit code.
- The document title is the whole source text; `ax-driver dump` truncates values
  at 160 characters, so assert a substring.
- The translated line only appears once the document store has loaded the
  segment page; wait for `【验证】`, never for a fixed sleep.
- Hidden workspace panels stay in the accessibility tree. `texts` and `dump`
  include them; assert the state that follows an action rather than raw presence.
