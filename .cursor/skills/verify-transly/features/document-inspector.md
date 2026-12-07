# Document inspector

A finished Job opens a document view: the header names the document and its
language pair, every segment renders its source above its translation, and the
side rail holds 检查器, 导出 and 重译全文. It is where a user reads and corrects a
translation.

## Sub-features

- `doc-header` shows the document title, the pair (`日语 → 英语`), and the status
  line `来源：文本 · 已译 n/m` ending in `完整` or `进行中`.
- `doc-segments` renders one row per segment with the source line and the
  translated line.
- `doc-inspector` toggles the 检查器 panel (`关闭检查器` closes it) with export
  format, export status and the retranslate action.
- `doc-edit` opens `改原文` / `改译文` per segment: a textarea, `保存` and `取消`;
  an empty value is rejected with `内容不能为空。`.
- `doc-retranslate` runs `重译全文` and reports its status in `retranslate-status`.
- `doc-export` picks a format from `导出格式` and presses `导出`; the export status
  reports the result and `重试` appears on failure.
- `doc-more` loads further segment pages with `加载更多`.
- `doc-back` returns to the home list with `返回首页`.

## How to get to it (user POV)

- Finish a Job from the composer (it opens automatically).
- Choose a succeeded row on the home list or in the workspace rail.
- Choose `返回首页` to leave.

## Driving it with verify.mjs

Preconditions:

- A succeeded Job exists in this run (run `verify.mjs journey home-text-translation`
  first, or create one from the composer).
- The document view is on screen (`返回首页` is present).

- **Header and status.** Run `verify.mjs ax dump`. It contains the source text as
  the title, `日语 → 英语`, `已译 1/1`, and `完整`.
- **Segment lines.** The same dump contains the source line and the translated
  line prefixed `【验证】`.
- **Inspector.** Press `检查器`. Run `verify.mjs ax click 检查器`. The dump now
  contains `导出格式`, `导出`, `重译全文`. Press `关闭检查器` (or 检查器 again) to
  close it.
- **Inline correction.** Press `改译文` on the row. Run `verify.mjs ax click 改译文`,
  then `verify.mjs ax type-into 内容不能为空 "已经改过的译文"` (the editor textarea's
  placeholder is empty; address it by the visible editor after the click, e.g.
  `verify.mjs ax rect textarea`), and `verify.mjs ax click 保存`. The row's
  translation shows the new text, and
  `verify.mjs db "SELECT text FROM translation;"` returns the edited value.
- **Empty editor rejected.** Clear the editor and press `保存`: `内容不能为空。`
  appears and the stored row keeps its previous text.
- **Export.** Press `导出` after choosing a format in `导出格式`. A success writes
  a file whose path the export status names; confirm it exists on disk.
- **Proof.** `verify.mjs shot document` plus the dump and the DB rows read back
  after the edit. The inspector and the export panel are irrelevant unless the
  action's stored effect is visible too.

## Gotchas

- `改原文` changes the source revision, which can mark the translation stale
  (`待更新 n 条`); prefer `改译文` when proving a translation edit.
- The inspector is a panel inside the document view, not a window; `关闭检查器`
  is its close button's accessible name.
- The editor's `保存` button is the third `保存`-like control in the tree (the
  provider form is not mounted here, but the inspector's export actions also
  exist); confirm the row changed rather than trusting the click.
- Export formats differ per document kind; a text document does not offer `.srt`.
- A cancelled Job never reaches this view; its row opens the job card instead.
