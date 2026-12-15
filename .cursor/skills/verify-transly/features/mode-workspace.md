# Mode workspace

Choosing one of the six input modes leaves the home screen for that mode's
workspace: a task rail on the left, the mode's create form or the selected task
in the centre, and the target-language rail on the right. It is how a user starts
any Job that is not plain text.

## Sub-features

- `mode-chips` shows six chips — `字幕`, `音频`, `链接`, `语音`, `屏幕`, `视频` —
  and marks the active one with `aria-pressed`.
- `mode-rail` groups the mode's tasks under `今天` and `更早`, counts them with
  `n 个任务`, and offers `新建任务`.
- `mode-rail-collapse` collapses the left task rail from its head (`收起任务栏`)
  to a 44px strip holding one `展开任务栏` button, and restores it from there; the
  right language rail collapses from the header (`收起侧边栏` → `展开侧边栏`).
- `mode-empty` reads `这个分类还没有任务。` with a `新建任务` action when the mode
  has no Job yet.
- `mode-create` shows the mode's own form:
  - 字幕 — `选择 .srt 文件（可选）`, `开始翻译` disabled until a file is picked.
  - 音频 — `选择音频文件（可选）`, same disable-until-picked rule.
  - 链接 — `网页链接` input and `翻译链接`; an invalid URL shows an inline error.
  - 视频 — `视频链接` input or `选择本地文件` (exactly one of the two).
  - 语音 — hosts the speech panel, or the note `这个窗口没有接入语音面板…`.
  - 屏幕 — `截图翻译`, `划词翻译`, `图片/漫画`, `PDF`, all needing a real capture.
- `mode-lang` offers `中文`, `日本語`, `English` in the right rail and shows the
  selected task's pair (`未选择任务` before a selection).
- `mode-back` returns to the home list with `返回首页`.

## How to get to it (user POV)

- Choose a mode chip under the composer on the home screen.
- Choose `新建任务` in a workspace to reopen that mode's form.
- Choose a task row in the home list (it opens that mode's workspace).

## Driving it with verify.mjs

Preconditions:

- `verify.mjs launch --fresh` finished and `verify.mjs doctor` passed.
- The home screen shows `要翻什么？` and no tasks.

- **Enter a mode.** Click the 字幕 chip. Run `verify.mjs ax click 字幕`. The
  workspace appears: `verify.mjs ax texts` contains `今天`, `更早`,
  `这个分类还没有任务。` and `目标语言`.
- **Open the create form.** Press `新建任务` in the empty state. Run
  `verify.mjs ax click 新建任务`. The dump lists `字幕`'s form: `选择 .srt 文件（可选）`
  and a `开始翻译` button. Confirm the button is disabled: `verify.mjs ax rect 开始翻译`
  shows the composer button and the panel button, but only the panel is the
  `subtitle-run` control; a click with no file produces no Job row.
- **Check the language rail.** `verify.mjs ax buttons` lists the three language
  options; `verify.mjs ax texts` includes `未选择任务`.
- **Leave.** Press `返回首页`. Run `verify.mjs ax click 返回首页`. The home screen
  returns with `要翻什么？` and the task list.
- **Collapse the task rail.** Run `verify.mjs ax click 收起任务栏`. `verify.mjs ax
  buttons` then lists `展开任务栏` and no `新建任务`; `verify.mjs shot` shows the
  narrow strip. Run `verify.mjs ax click 展开任务栏`: the head, `新建任务` and the
  task rows come back.
- **Collapse the language rail.** Run `verify.mjs ax click 收起侧边栏`. The
  header's rail control reports `aria-pressed=true` and the right rail disappears;
  click it again to restore.
- **Invalid link.** Enter `链接` mode, type `not a url` into `网页链接`
  (`verify.mjs ax type-into 网页链接 "not a url"`), press `翻译链接`. An inline
  error appears and no Job row is added.
- **Proof.** `verify.mjs shot workspace` plus the dump that names the active mode,
  the rail groups and the form. This feature is UI-only until a Job is created;
  prove the state transition you claim, not a list of strings that also exist in
  hidden panels.

## Gotchas

- Every panel and the workspace stay in the accessibility tree while hidden. A
  dump that "contains 字幕" proves nothing by itself; assert what changed after
  the action (`aria-pressed`, the form that became visible, the empty-state text
  disappearing).
- `开始翻译` exists three times (composer, 字幕/音频 panels). The driver clicks the
  first match in tree order, which is the composer on the home screen. Click a
  panel's own control by navigating into the form first, or by `clickat` on the
  geometry `verify.mjs ax rect` reports.
- 语音 without the speech slot shows a note, not a recording control; do not
  report a recording as verified from that note.
- Screen capture modes need TCC permissions and a real selection; a permission
  refusal is a classified error (`· 请在系统设置中允许屏幕录制与辅助功能`), not a pass.
- The link and video modes reach the network. Use an invalid URL for the UI path;
  a real fetch is a separate, network-dependent proof.
- After restart, a queued web or video link Job with no temporary input must not run. Verify the recovered Job's reimport action, not a resume action. Test this recovery path separately from URL entry.
