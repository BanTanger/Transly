/**
 * Shared result-document renderer (T21): body, status, inspector, export and
 * inline source/translation correction.
 *
 * Both the launcher and the standalone document feature paint the same surface
 * through this one component, so paging, export and edit refresh are written
 * once. It owns no store: it reads the passed `DocumentStore` projection,
 * renders rows from `subscribe` patches, and asks the store to reload the
 * loaded pages after a successful edit. It never imports another feature.
 */

import type {
  DocumentKind,
  DocumentSummary,
  JobState,
  SegmentSummary,
} from "../../generated/types";
import type { DocumentStore, Patch } from "../../app/store/document-store";
import type { DocumentIpc, Subscription } from "../../ipc/subscription";
import type { DocumentEditClient } from "../../ipc/document-edit-client";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { Unmount } from "../../app/mount-contract";

import "./doc-view.css";

export interface DocumentViewOptions {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
  readonly store: DocumentStore;
  /** Present in a build that can correct text; the body stays read-only without it. */
  readonly edits?: DocumentEditClient;
}

const KIND_LABELS: Record<DocumentKind, string> = {
  subtitle: "字幕",
  audio: "音频",
  web: "网页",
  speech: "语音",
  text: "文本",
  image: "图片",
  comic: "漫画",
  pdf: "PDF",
  video: "视频",
};

const LANG_LABELS: Record<string, string> = {
  "zh-Hans": "简体中文",
  "zh-Hant": "繁體中文",
  ja: "日本語",
  en: "English",
  ko: "한국어",
  auto: "自动检测",
  und: "未确定",
};

const EXPORT_STATE_LABELS: Record<JobState, string> = {
  queued: "导出排队中",
  running: "导出中",
  waiting_resource: "导出等待资源",
  waiting_input: "导出等待输入",
  interrupted: "导出已中断",
  cancelling: "导出取消中",
  succeeded: "已导出",
  failed: "导出失败",
  cancelled: "导出已取消",
};

const RETRANSLATE_STATE_LABELS: Record<JobState, string> = {
  queued: "重译排队中",
  running: "重译中",
  waiting_resource: "重译等待资源",
  waiting_input: "重译等待输入",
  interrupted: "重译已中断",
  cancelling: "重译取消中",
  succeeded: "重译完成",
  failed: "重译失败",
  cancelled: "重译已取消",
};

function isTerminal(state: JobState): boolean {
  return state === "succeeded" || state === "failed" || state === "cancelled";
}

function langLabel(lang: string): string {
  return LANG_LABELS[lang] ?? lang;
}

function isTranscript(kind: DocumentKind | undefined): boolean {
  return kind === "subtitle" || kind === "audio" || kind === "speech" || kind === "video";
}

function exportFormats(kind: DocumentKind | undefined): readonly { value: string; label: string }[] {
  if (isTranscript(kind)) {
    return [
      { value: "srt", label: "SRT 字幕" },
      { value: "ass", label: "ASS 字幕" },
      { value: "vtt", label: "WebVTT 字幕" },
      { value: "json", label: "JSON 文档" },
    ];
  }
  return [{ value: "json", label: "JSON 文档" }];
}

interface SegmentRow {
  readonly li: HTMLLIElement;
  readonly source: HTMLSpanElement;
  readonly target: HTMLSpanElement;
  readonly badges: HTMLSpanElement;
  readonly editSource: HTMLButtonElement;
  readonly editTarget: HTMLButtonElement;
  readonly editor: HTMLDivElement;
  readonly editorText: HTMLTextAreaElement;
  readonly editorError: HTMLParagraphElement;
  readonly save: HTMLButtonElement;
  readonly cancel: HTMLButtonElement;
  editing: "source" | "target" | null;
}

export function mountDocumentView(options: DocumentViewOptions): Unmount {
  const { root, ipc, store, edits } = options;

  root.textContent = "";
  const section = document.createElement("section");
  section.setAttribute("data-testid", "document-view");
  section.className = "document-surface";

  // Top bar: title + language on the left, inspector toggle + export on the right.
  const topbar = document.createElement("header");
  topbar.className = "doc-topbar";
  const heading = document.createElement("div");
  heading.className = "doc-heading";
  const title = document.createElement("h2");
  title.setAttribute("data-testid", "document-title");
  const meta = document.createElement("span");
  meta.setAttribute("data-testid", "document-meta");
  meta.className = "doc-lang";
  heading.append(title, meta);
  const topActions = document.createElement("div");
  topActions.className = "doc-actions";
  const inspectorToggle = document.createElement("button");
  inspectorToggle.type = "button";
  inspectorToggle.setAttribute("data-testid", "document-inspector-toggle");
  inspectorToggle.textContent = "检查器";
  inspectorToggle.className = "doc-ghost";
  inspectorToggle.setAttribute("aria-expanded", "false");
  inspectorToggle.setAttribute("aria-controls", "document-inspector");
  const exportButton = document.createElement("button");
  exportButton.type = "button";
  exportButton.setAttribute("data-testid", "document-export");
  exportButton.textContent = "导出";
  exportButton.className = "doc-primary";
  topActions.append(inspectorToggle, exportButton);
  topbar.append(heading, topActions);

  // Body: the scrolling cue list and the docked inspector share a flex row.
  const body = document.createElement("div");
  body.className = "doc-body";
  const scroll = document.createElement("div");
  scroll.className = "doc-scroll";
  const content = document.createElement("article");
  content.className = "doc-content";
  const list = document.createElement("ol");
  list.className = "document-segments";
  const more = document.createElement("button");
  more.type = "button";
  more.setAttribute("data-testid", "document-more");
  more.textContent = "加载更多";
  const moreRow = document.createElement("div");
  moreRow.className = "document-more-row";
  moreRow.append(more);
  content.append(list, moreRow);
  scroll.append(content);

  const inspector = document.createElement("aside");
  inspector.setAttribute("data-testid", "document-inspector");
  inspector.className = "document-inspector";
  inspector.hidden = true;
  const inspectorHead = document.createElement("div");
  inspectorHead.className = "inspector-head";
  const inspectorTitle = document.createElement("h3");
  inspectorTitle.textContent = "检查器";
  const inspectorClose = document.createElement("button");
  inspectorClose.type = "button";
  inspectorClose.className = "inspector-close";
  inspectorClose.textContent = "×";
  inspectorClose.setAttribute("aria-label", "关闭检查器");
  inspectorHead.append(inspectorTitle, inspectorClose);
  const inspectorBody = document.createElement("div");
  inspectorBody.className = "inspector-body";
  const inspectorMeta = document.createElement("dl");
  inspectorMeta.className = "document-inspector-meta";
  const formatLabel = document.createElement("label");
  formatLabel.className = "document-field";
  formatLabel.textContent = "导出格式";
  const formatSelect = document.createElement("select");
  formatSelect.setAttribute("data-testid", "document-export-format");
  formatLabel.append(formatSelect);
  const exportStatus = document.createElement("span");
  exportStatus.setAttribute("data-testid", "export-status");
  exportStatus.className = "export-status";
  const retry = document.createElement("button");
  retry.type = "button";
  retry.setAttribute("data-testid", "export-retry");
  retry.textContent = "重试";
  retry.hidden = true;
  const exportAction = document.createElement("div");
  exportAction.className = "document-action-row";
  exportAction.append(exportStatus, retry);
  const retranslate = document.createElement("button");
  retranslate.type = "button";
  retranslate.setAttribute("data-testid", "document-retranslate");
  retranslate.textContent = "重译全文";
  retranslate.hidden = edits === undefined;
  const retranslateStatus = document.createElement("span");
  retranslateStatus.setAttribute("data-testid", "retranslate-status");
  retranslateStatus.className = "export-status";
  const retranslateAction = document.createElement("div");
  retranslateAction.className = "document-action-row";
  retranslateAction.append(retranslate, retranslateStatus);
  inspectorBody.append(inspectorMeta, formatLabel, exportAction, retranslateAction);
  inspector.append(inspectorHead, inspectorBody);
  body.append(scroll, inspector);

  // Status bar: translated count on the left, completion state on the right.
  const statusbar = document.createElement("footer");
  statusbar.className = "doc-statusbar";
  const status = document.createElement("span");
  status.setAttribute("data-testid", "document-status");
  const complete = document.createElement("span");
  complete.className = "doc-complete";
  statusbar.append(status, complete);

  section.append(topbar, body, statusbar);
  root.append(section);

  const rows = new Map<string, SegmentRow>();
  let disposed = false;
  let exportSub: Subscription | null = null;
  let retranslateSub: Subscription | null = null;
  let summary: DocumentSummary | null = store.projection.summary;

  function renderHeader(): void {
    const current = summary;
    title.textContent = current?.title ?? "";
    meta.textContent =
      current === null
        ? ""
        : `${langLabel(current.source_lang)} → ${langLabel(current.target_lang)}`;
    if (current === null) {
      status.textContent = "";
      complete.textContent = "";
    } else {
      const parts = [
        `来源：${KIND_LABELS[current.kind] ?? current.kind}`,
        `已译 ${current.translated_count}/${current.segment_count}`,
      ];
      if (current.flags.keyword_blocked) parts.push(`拦截 ${current.flags.blocked_count} 条`);
      if (current.stale_count > 0) parts.push(`待更新 ${current.stale_count} 条`);
      status.textContent = parts.join(" · ");
      complete.textContent =
        current.translated_count >= current.segment_count && current.stale_count === 0
          ? "完整"
          : "进行中";
    }
    const formats = exportFormats(current?.kind);
    const previous = formatSelect.value;
    formatSelect.replaceChildren();
    for (const format of formats) {
      const option = document.createElement("option");
      option.value = format.value;
      option.textContent = format.label;
      formatSelect.append(option);
    }
    formatSelect.value = formats.some((format) => format.value === previous)
      ? previous
      : formats[0]?.value ?? "json";
  }

  function renderInspectorMeta(): void {
    inspectorMeta.replaceChildren();
    if (summary === null) return;
    const entries: [string, string][] = [
      ["来源", KIND_LABELS[summary.kind] ?? summary.kind],
      ["目标语言", langLabel(summary.target_lang)],
      ["状态", `${summary.translated_count}/${summary.segment_count} 已译`],
    ];
    for (const [key, value] of entries) {
      const dt = document.createElement("dt");
      dt.textContent = key;
      const dd = document.createElement("dd");
      dd.textContent = value;
      inspectorMeta.append(dt, dd);
    }
  }

  async function refreshSummary(): Promise<void> {
    try {
      const fresh = unwrap(await ipc.call("get_document", { document_id: store.documentId }));
      summary = fresh;
    } catch {
      // A stale read keeps the last known header instead of blanking it.
    }
    renderHeader();
    renderInspectorMeta();
  }

  function closeEditor(row: SegmentRow): void {
    row.editing = null;
    row.editor.hidden = true;
    row.editorError.hidden = true;
  }

  function openEditor(row: SegmentRow, segment: SegmentSummary, field: "source" | "target"): void {
    if (edits === undefined) return;
    row.editing = field;
    row.editor.hidden = false;
    row.editorError.hidden = true;
    row.editorText.value =
      field === "source"
        ? segment.source_text ?? ""
        : segment.selected_translation?.text ?? "";
    row.editorText.focus();
  }

  async function saveEditor(row: SegmentRow, segment: SegmentSummary): Promise<void> {
    if (edits === undefined || row.editing === null) return;
    const field = row.editing;
    row.save.disabled = true;
    row.editorError.hidden = true;
    try {
      const text = row.editorText.value;
      if (text.trim() === "") {
        row.editorError.hidden = false;
        row.editorError.textContent = "内容不能为空。";
        return;
      }
      if (field === "source") {
        await edits.editSource(segment.id, text, segment.source_revision);
      } else {
        await edits.submitManual(segment.id, text, segment.source_revision);
      }
      closeEditor(row);
      await store.reloadLoadedPages();
      await refreshSummary();
    } catch (error) {
      row.editorError.hidden = false;
      row.editorError.textContent = errorText(error);
    } finally {
      row.save.disabled = false;
    }
  }

  function makeRow(segment: SegmentSummary): SegmentRow {
    const li = document.createElement("li");
    li.setAttribute("data-testid", "segment-row");
    li.dataset["segmentId"] = segment.id;
    const line = document.createElement("div");
    line.className = "segment-line";
    const source = document.createElement("span");
    source.setAttribute("data-testid", "segment-source");
    source.className = "segment-source";
    const target = document.createElement("span");
    target.setAttribute("data-testid", "segment-target");
    target.className = "segment-target";
    const badges = document.createElement("span");
    badges.className = "segment-badges";
    const actions = document.createElement("div");
    actions.className = "segment-actions";
    const editSource = document.createElement("button");
    editSource.type = "button";
    editSource.textContent = "改原文";
    editSource.setAttribute("data-testid", "segment-edit-source");
    const editTarget = document.createElement("button");
    editTarget.type = "button";
    editTarget.textContent = "改译文";
    editTarget.setAttribute("data-testid", "segment-edit-target");
    if (edits === undefined) {
      editSource.hidden = true;
      editTarget.hidden = true;
    }
    actions.append(editSource, editTarget);

    const editor = document.createElement("div");
    editor.className = "segment-editor";
    editor.hidden = true;
    const editorText = document.createElement("textarea");
    editorText.setAttribute("data-testid", "segment-editor-text");
    const editorError = document.createElement("p");
    editorError.className = "segment-editor-error";
    editorError.hidden = true;
    const save = document.createElement("button");
    save.type = "button";
    save.textContent = "保存";
    save.setAttribute("data-testid", "segment-editor-save");
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.textContent = "取消";
    cancel.setAttribute("data-testid", "segment-editor-cancel");
    const editorRow = document.createElement("div");
    editorRow.className = "segment-editor-actions";
    editorRow.append(save, cancel);
    editor.append(editorText, editorError, editorRow);

    const row: SegmentRow = {
      li,
      source,
      target,
      badges,
      editSource,
      editTarget,
      editor,
      editorText,
      editorError,
      save,
      cancel,
      editing: null,
    };

    const sourceListener = () => openEditor(row, segment, "source");
    const targetListener = () => openEditor(row, segment, "target");
    const saveListener = () => void saveEditor(row, segment);
    const cancelListener = () => closeEditor(row);
    editSource.addEventListener("click", sourceListener);
    editTarget.addEventListener("click", targetListener);
    save.addEventListener("click", saveListener);
    cancel.addEventListener("click", cancelListener);
    row.li.addEventListener("transly:unmount", () => {
      editSource.removeEventListener("click", sourceListener);
      editTarget.removeEventListener("click", targetListener);
      save.removeEventListener("click", saveListener);
      cancel.removeEventListener("click", cancelListener);
    });

    line.append(source, target, badges, actions);
    li.append(line, editor);
    return row;
  }

  function updateRow(row: SegmentRow, segment: SegmentSummary): void {
    row.source.textContent = segment.source_text ?? "";
    row.target.textContent = segment.selected_translation?.text ?? "";
    row.editTarget.hidden =
      edits === undefined || segment.selected_translation === null || !segment.translatable;
    row.editSource.hidden = edits === undefined || segment.source_text === null;
    row.badges.replaceChildren();
    if (segment.flags.keyword_blocked) addBadge(row.badges, "关键词拦截");
    if (segment.flags.needs_review) addBadge(row.badges, "待复核");
    if (segment.stale_reasons.length > 0) addBadge(row.badges, "待更新");
    if (!segment.translatable && !segment.flags.keyword_blocked) addBadge(row.badges, "不翻译");
  }

  function addBadge(parent: HTMLElement, text: string): void {
    const badge = document.createElement("span");
    badge.className = "segment-badge";
    badge.textContent = text;
    parent.append(badge);
  }

  function reconcile(): void {
    const segments = store.projection.segments;
    summary = store.projection.summary ?? summary;
    const seen = new Set<string>();
    for (const segment of segments) {
      seen.add(segment.id);
      let row = rows.get(segment.id);
      if (row === undefined) {
        row = makeRow(segment);
        rows.set(segment.id, row);
        list.append(row.li);
      }
      updateRow(row, segment);
    }
    for (const id of rows.keys()) {
      if (!seen.has(id)) {
        rows.get(id)?.li.dispatchEvent(new Event("transly:unmount"));
        rows.get(id)?.li.remove();
        rows.delete(id);
      }
    }
    renderHeader();
    renderInspectorMeta();
  }

  function renderPaging(): void {
    more.hidden = store.projection.nextCursor === null;
  }

  function onPatch(patch: Patch): void {
    if (disposed) return;
    if (patch.committed > 0) reconcile();
    else {
      summary = store.projection.summary ?? summary;
      renderHeader();
    }
    renderPaging();
  }

  function renderExportState(state: JobState): void {
    exportStatus.textContent = EXPORT_STATE_LABELS[state] ?? state;
    if (isTerminal(state)) {
      exportButton.disabled = false;
      retry.hidden = state !== "failed";
      if (state !== "failed") {
        exportSub?.close();
        exportSub = null;
      }
    } else {
      exportButton.disabled = true;
      retry.hidden = true;
    }
  }

  function showExportFailure(error: unknown): void {
    exportStatus.textContent = `导出失败：${errorText(error)}`;
    exportButton.disabled = false;
    retry.hidden = false;
  }

  async function runExport(): Promise<void> {
    if (disposed) return;
    exportButton.disabled = true;
    retry.hidden = true;
    exportStatus.textContent = "导出中…";
    let job;
    try {
      job = unwrap(
        await ipc.call("export_document", {
          document_id: store.documentId,
          output_format: formatSelect.value as "json" | "srt" | "ass" | "vtt",
        }),
      );
    } catch (error) {
      showExportFailure(error);
      return;
    }
    renderExportState(job.state);
    if (isTerminal(job.state)) return;
    exportSub?.close();
    exportSub = ipc.subscribe("job", {
      jobId: job.id,
      onSnapshot: (snapshot) => renderExportState(snapshot.state),
      onEvent: (event) => renderExportState(event.state),
    });
  }

  async function runRetranslate(): Promise<void> {
    if (edits === undefined || disposed) return;
    retranslate.disabled = true;
    retranslateStatus.textContent = "正在创建重译任务…";
    let job;
    try {
      job = await edits.retranslate(store.documentId);
    } catch (error) {
      retranslateStatus.textContent = `重译失败：${errorText(error)}`;
      retranslate.disabled = false;
      return;
    }
    retranslateStatus.textContent = RETRANSLATE_STATE_LABELS[job.state] ?? job.state;
    retranslateSub?.close();
    retranslateSub = ipc.subscribe("job", {
      jobId: job.id,
      onSnapshot: (snapshot) => void onRetranslateState(snapshot.state),
      onEvent: (event) => void onRetranslateState(event.state),
    });
  }

  async function onRetranslateState(state: JobState): Promise<void> {
    retranslateStatus.textContent = RETRANSLATE_STATE_LABELS[state] ?? state;
    if (!isTerminal(state)) return;
    retranslateSub?.close();
    retranslateSub = null;
    retranslate.disabled = false;
    if (state === "succeeded" && !disposed) {
      await store.reloadLoadedPages();
      await refreshSummary();
    }
  }

  function onMore(): void {
    void store.loadNextPage().catch(() => {
      // The cursor is stale or the store closed; the view simply stays put.
    });
  }

  function toggleInspector(): void {
    inspector.hidden = !inspector.hidden;
    inspectorToggle.setAttribute("aria-expanded", inspector.hidden ? "false" : "true");
  }

  const unsubscribe = store.subscribe(onPatch);
  renderHeader();
  renderInspectorMeta();
  reconcile();
  renderPaging();
  inspectorToggle.dataset["active"] = "false";

  const moreListener = () => onMore();
  const exportListener = () => void runExport();
  const retryListener = () => void runExport();
  const retranslateListener = () => void runRetranslate();
  const inspectorListener = () => toggleInspector();
  more.addEventListener("click", moreListener);
  exportButton.addEventListener("click", exportListener);
  retry.addEventListener("click", retryListener);
  retranslate.addEventListener("click", retranslateListener);
  inspectorToggle.addEventListener("click", inspectorListener);
  inspectorClose.addEventListener("click", inspectorListener);

  return () => {
    disposed = true;
    unsubscribe();
    exportSub?.close();
    exportSub = null;
    retranslateSub?.close();
    retranslateSub = null;
    more.removeEventListener("click", moreListener);
    exportButton.removeEventListener("click", exportListener);
    retry.removeEventListener("click", retryListener);
    retranslate.removeEventListener("click", retranslateListener);
    inspectorToggle.removeEventListener("click", inspectorListener);
    inspectorClose.removeEventListener("click", inspectorListener);
    for (const row of rows.values()) {
      row.li.dispatchEvent(new Event("transly:unmount"));
    }
    rows.clear();
    root.textContent = "";
  };
}

function errorText(error: unknown): string {
  if (error instanceof IpcCallError) return error.messageKey;
  return error instanceof Error ? error.message : "未知错误";
}
