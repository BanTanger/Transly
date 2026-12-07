# Home task list

The home screen lists every known Job, newest first, with the document title it
produced and its state. It is the user's history and their way back into a
finished translation.

## Sub-features

- `list-empty` shows `还没有翻译任务。` until the first Job exists.
- `list-rows` lists every Job (backend cap 100) as a row with icon, title and a
  state label; the heading carries a `n 条` count.
- `list-states` renders the Job state as a label: `排队中`, `运行中`,
  `等待资源`, `已中断`, `取消中`, `已成功`, `失败`, `已取消`; a running row also
  shows `n%` when a total exists.
- `list-meta` shows the language pair and the document kind (`日语 → 英语 · 文本`)
  for a finished Job, or the mode label when there is no document yet.
- `list-open` opens the row's document read-only (a succeeded Job with a document
  goes straight to the document view; anything else opens its live job card).

## How to get to it (user POV)

- Launch the app; the home screen is the first surface.
- Press `返回首页` from the workspace to return to the same list.

## Driving it with verify.mjs

Preconditions:

- `verify.mjs launch --fresh` finished and `verify.mjs doctor` passed.
- The run's isolated database is empty.

- **Empty state.** Read the home tree. Run `verify.mjs ax dump`. It contains
  `翻译任务` and `还没有翻译任务。`, and no row button.
- **One row after a Job.** Run `verify.mjs journey home-text-translation`
  (or the composer steps in `text-translation.md`), then
  `verify.mjs ax dump` on the home screen. The row contains the source text and
  the state `已成功`; the heading shows `1 条`.
- **Open a finished Job.** Click the row. Run
  `verify.mjs ax click "今日はいい天気ですね"`. The workspace opens the document
  view: `返回首页` and `检查器` are present and the translation line is visible.
- **Open a non-finished Job.** With a cancelled or failed Job in the list, click
  its row: the workspace shows the job card (`取消` hidden once terminal) rather
  than a document. Assert the state label, not the absence of a document.
- **Ordering.** With two Jobs, `verify.mjs db "SELECT id, updated_at FROM job ORDER BY updated_at DESC;"`
  is the order the rows render; the newest row is first.
- **Proof.** `verify.mjs shot home-list` plus the dump that shows the row and its
  state. The list is proven by the row the user sees *and* the `job` row read
  back from SQLite.

## Gotchas

- A row's title is the document title; for a text Job that is the full source
  text, so compare a substring (AX values are truncated at 160 chars).
- The count label is `n 条` on the home list and `n 个任务` on the workspace rail;
  they are different strings.
- The list refreshes from `list_jobs` after job events; a stale row right after
  submit means the event has not landed yet. Wait for the label to change.
- A Job without a document (failed at create) is titled `任务` or `当前翻译`, not
  by document title.
- Rows carry `data-job-id` but the AX tree does not expose test ids; address a
  row by its visible title text.
