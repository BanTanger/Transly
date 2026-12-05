/**
 * Shared result-document renderer. Both the launcher feature and the document
 * feature paint the same document surface through this one component, so the
 * paging, export and stale-cursor handling is written once.
 *
 * It owns no store. It reads the passed, already-opened `DocumentStore`
 * projection, renders rows only from `subscribe` patches (never polling), and
 * issues `loadNextPage` / `export_document` through the IPC it is given. It
 * never imports another feature.
 */

import type { JobState, SegmentSummary } from "../../generated/types";
import type { DocumentStore, Patch } from "../../app/store/document-store";
import type { DocumentIpc, Subscription } from "../../ipc/subscription";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { Unmount } from "../../app/mount-contract";

export interface DocumentViewOptions {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
  readonly store: DocumentStore;
}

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

function isExportTerminal(state: JobState): boolean {
  return state === "succeeded" || state === "failed" || state === "cancelled";
}

interface SegmentRow {
  readonly li: HTMLLIElement;
  readonly source: HTMLSpanElement;
  readonly target: HTMLSpanElement;
}

export function mountDocumentView(options: DocumentViewOptions): Unmount {
  const { root, ipc, store } = options;

  root.textContent = "";
  const section = document.createElement("section");
  section.setAttribute("data-testid", "document-view");

  const title = document.createElement("h2");
  title.setAttribute("data-testid", "document-title");

  const list = document.createElement("ol");
  list.className = "document-segments";

  const more = document.createElement("button");
  more.type = "button";
  more.setAttribute("data-testid", "document-more");
  more.textContent = "加载更多";

  const exportButton = document.createElement("button");
  exportButton.type = "button";
  exportButton.setAttribute("data-testid", "document-export");
  exportButton.textContent = "导出";

  const exportStatus = document.createElement("span");
  exportStatus.setAttribute("data-testid", "export-status");
  exportStatus.className = "export-status";

  const retry = document.createElement("button");
  retry.type = "button";
  retry.setAttribute("data-testid", "export-retry");
  retry.textContent = "重试";
  retry.hidden = true;

  const actions = document.createElement("div");
  actions.className = "document-actions";
  actions.append(more, exportButton, exportStatus, retry);

  section.append(title, list, actions);
  root.append(section);

  const rows = new Map<string, SegmentRow>();
  let disposed = false;
  let exportSub: Subscription | null = null;

  function makeRow(segment: SegmentSummary): SegmentRow {
    const li = document.createElement("li");
    li.setAttribute("data-testid", "segment-row");
    li.dataset["segmentId"] = segment.id;
    const source = document.createElement("span");
    source.setAttribute("data-testid", "segment-source");
    const target = document.createElement("span");
    target.setAttribute("data-testid", "segment-target");
    li.append(source, target);
    return { li, source, target };
  }

  function updateRow(row: SegmentRow, segment: SegmentSummary): void {
    row.source.textContent = segment.source_text ?? "";
    row.target.textContent = segment.selected_translation?.text ?? "";
  }

  /** Append new rows and refresh text in place; rows are ordered by (ordinal, id). */
  function reconcile(): void {
    const segments = store.projection.segments;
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
        rows.get(id)?.li.remove();
        rows.delete(id);
      }
    }
  }

  function renderHeader(): void {
    title.textContent = store.projection.summary?.title ?? "";
  }

  function renderPaging(): void {
    more.hidden = store.projection.nextCursor === null;
  }

  function onPatch(patch: Patch): void {
    if (disposed) return;
    renderHeader();
    if (patch.committed > 0) reconcile();
    renderPaging();
  }

  function renderExportState(state: JobState): void {
    exportStatus.textContent = EXPORT_STATE_LABELS[state] ?? state;
    if (isExportTerminal(state)) {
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
    const message =
      error instanceof IpcCallError
        ? error.messageKey
        : error instanceof Error
          ? error.message
          : "export_document failed";
    exportStatus.textContent = `导出失败：${message}`;
    exportButton.disabled = false;
    retry.hidden = false;
  }

  async function runExport(): Promise<void> {
    if (disposed) return;
    exportButton.disabled = true;
    retry.hidden = true;
    exportStatus.textContent = "导出中…";
    let summary;
    try {
      // `output_format` is omitted: the canonical Settings resolve the default
      // format for this document kind on the Rust side (§2.9).
      summary = unwrap(await ipc.call("export_document", { document_id: store.documentId }));
    } catch (error) {
      showExportFailure(error);
      return;
    }
    renderExportState(summary.state);
    if (isExportTerminal(summary.state)) return;
    exportSub?.close();
    exportSub = ipc.subscribe("job", {
      jobId: summary.id,
      onSnapshot: (snapshot) => renderExportState(snapshot.state),
      onEvent: (event) => renderExportState(event.state),
    });
  }

  function onMore(): void {
    void store.loadNextPage().catch(() => {
      // The cursor is stale or the store closed; the view simply stays put.
    });
  }

  const unsubscribe = store.subscribe(onPatch);
  renderHeader();
  reconcile();
  renderPaging();

  const moreListener = () => onMore();
  const exportListener = () => void runExport();
  const retryListener = () => void runExport();
  more.addEventListener("click", moreListener);
  exportButton.addEventListener("click", exportListener);
  retry.addEventListener("click", retryListener);

  return () => {
    disposed = true;
    unsubscribe();
    exportSub?.close();
    exportSub = null;
    more.removeEventListener("click", moreListener);
    exportButton.removeEventListener("click", exportListener);
    retry.removeEventListener("click", retryListener);
    root.textContent = "";
  };
}
