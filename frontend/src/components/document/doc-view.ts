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
  BBox,
  DocumentKind,
  DocumentSummary,
  JobState,
  OutputFormat,
  SegmentSummary,
  TextBlock,
} from "../../generated/types";
import type { DocumentStore, Patch } from "../../app/store/document-store";
import type { DocumentIpc, Subscription } from "../../ipc/subscription";
import type { TextBlockPage } from "../../ipc/commands.generated";
import type { DocumentEditClient } from "../../ipc/document-edit-client";
import type { SaveExport } from "../../ipc/export-client";
import { assetUrl, mediaUrl } from "../../ipc/asset-url";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { Unmount } from "../../app/mount-contract";

import "./doc-view.css";

export interface DocumentViewOptions {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
  readonly store: DocumentStore;
  /** Present in a build that can correct text; the body stays read-only without it. */
  readonly edits?: DocumentEditClient;
  /** Present in a desktop build; saves a produced export through the native dialog. */
  readonly saveExport?: SaveExport;
  readonly confirmHardsubRegion?: (documentId: string, region: BBox) => Promise<void>;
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
  readonly index: HTMLSpanElement;
  readonly time: HTMLButtonElement;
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
  const { root, ipc, store, edits, saveExport } = options;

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
  const exportButton = document.createElement("button");
  exportButton.type = "button";
  exportButton.setAttribute("data-testid", "document-export");
  exportButton.textContent = "导出";
  exportButton.className = "doc-primary";
  exportButton.setAttribute("aria-expanded", "false");
  exportButton.setAttribute("aria-controls", "document-inspector");
  topActions.append(exportButton);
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

  // Page documents (image/comic) show the original on the left with clickable
  // text regions; every translation sits to its right. Text documents keep the
  // single-column list and the pane stays hidden.
  const layout = document.createElement("div");
  layout.className = "doc-image-layout";
  const imagePane = document.createElement("section");
  imagePane.className = "doc-image-pane";
  imagePane.setAttribute("data-testid", "document-image-pane");
  imagePane.hidden = true;
  const imageHead = document.createElement("div");
  imageHead.className = "doc-image-head";
  const imageTitle = document.createElement("h3");
  imageTitle.textContent = "原图";
  const imageHint = document.createElement("span");
  imageHint.className = "doc-image-hint";
  imageHint.setAttribute("data-testid", "document-image-hint");
  const imageTabs = document.createElement("div");
  imageTabs.className = "doc-image-tabs";
  imageTabs.setAttribute("data-testid", "document-image-tabs");
  imageTabs.hidden = true;
  const zoomBar = document.createElement("div");
  zoomBar.className = "doc-image-zoom-bar";
  const zoomOut = document.createElement("button");
  zoomOut.type = "button";
  zoomOut.className = "doc-image-zoom-button";
  zoomOut.textContent = "−";
  zoomOut.setAttribute("aria-label", "缩小图片");
  const zoomLabel = document.createElement("span");
  zoomLabel.className = "doc-image-zoom-label";
  zoomLabel.setAttribute("data-testid", "document-image-zoom");
  zoomLabel.textContent = "100%";
  const zoomIn = document.createElement("button");
  zoomIn.type = "button";
  zoomIn.className = "doc-image-zoom-button";
  zoomIn.textContent = "+";
  zoomIn.setAttribute("aria-label", "放大图片");
  const zoomReset = document.createElement("button");
  zoomReset.type = "button";
  zoomReset.className = "doc-image-zoom-button";
  zoomReset.textContent = "适应";
  zoomReset.setAttribute("aria-label", "适应窗口");
  zoomBar.append(zoomOut, zoomLabel, zoomIn, zoomReset);
  imageHead.append(imageTitle, imageTabs, imageHint, zoomBar);
  const imageStage = document.createElement("div");
  imageStage.className = "doc-image-stage";
  const zoomLayer = document.createElement("div");
  zoomLayer.className = "doc-image-zoom";
  const pageImage = document.createElement("img");
  pageImage.className = "doc-image";
  pageImage.setAttribute("data-testid", "document-image");
  pageImage.alt = "待翻译的原图";
  pageImage.decoding = "async";
  pageImage.hidden = true;
  const overlays = document.createElement("div");
  overlays.className = "doc-image-overlays";
  zoomLayer.append(pageImage, overlays);
  const imageDetail = document.createElement("div");
  imageDetail.className = "doc-image-detail";
  imageDetail.setAttribute("data-testid", "document-image-detail");
  imageDetail.hidden = true;
  const imageEmpty = document.createElement("p");
  imageEmpty.className = "doc-image-empty";
  imageEmpty.textContent = "原图暂不可用";
  imageStage.append(zoomLayer, imageDetail, imageEmpty);
  imagePane.append(imageHead, imageStage);
  // Video documents put the picture beside the cue list. The overlay repeats
  // the active cue under the frame: source on top, translation below, with the
  // translation scalable without touching the source.
  const mediaPane = document.createElement("section");
  mediaPane.className = "doc-media-pane";
  mediaPane.setAttribute("data-testid", "document-media-pane");
  mediaPane.hidden = true;
  const mediaHead = document.createElement("div");
  mediaHead.className = "doc-media-head";
  const mediaTitle = document.createElement("h3");
  mediaTitle.textContent = "画面";
  const mediaHint = document.createElement("span");
  mediaHint.className = "doc-media-hint";
  mediaHint.setAttribute("data-testid", "document-media-hint");
  const mediaActions = document.createElement("div");
  mediaActions.className = "doc-media-actions";
  const overlayToggle = document.createElement("button");
  overlayToggle.type = "button";
  overlayToggle.className = "doc-media-button";
  overlayToggle.setAttribute("data-testid", "document-media-overlay-toggle");
  overlayToggle.setAttribute("aria-pressed", "true");
  overlayToggle.textContent = "字幕";
  const fontDec = document.createElement("button");
  fontDec.type = "button";
  fontDec.className = "doc-media-button";
  fontDec.setAttribute("aria-label", "缩小译文");
  fontDec.setAttribute("data-testid", "document-media-font-dec");
  fontDec.textContent = "A−";
  const fontLabel = document.createElement("span");
  fontLabel.className = "doc-media-font-label";
  fontLabel.setAttribute("data-testid", "document-media-font-label");
  fontLabel.textContent = "100%";
  const fontInc = document.createElement("button");
  fontInc.type = "button";
  fontInc.className = "doc-media-button";
  fontInc.setAttribute("aria-label", "放大译文");
  fontInc.setAttribute("data-testid", "document-media-font-inc");
  fontInc.textContent = "A+";
  const exportCues = document.createElement("button");
  exportCues.type = "button";
  exportCues.className = "doc-media-button doc-media-export";
  exportCues.setAttribute("data-testid", "document-media-export");
  exportCues.textContent = "导出字幕";
  mediaActions.append(overlayToggle, fontDec, fontLabel, fontInc, exportCues);
  mediaHead.append(mediaTitle, mediaHint, mediaActions);
  const mediaStage = document.createElement("div");
  mediaStage.className = "doc-media-stage";
  const video = document.createElement("video");
  video.className = "doc-media-video";
  video.setAttribute("data-testid", "document-video");
  video.setAttribute("playsinline", "");
  video.setAttribute("controls", "");
  video.preload = "metadata";
  const mediaOverlay = document.createElement("div");
  mediaOverlay.className = "doc-media-overlay";
  mediaOverlay.setAttribute("data-testid", "document-media-overlay");
  mediaOverlay.hidden = true;
  const overlaySource = document.createElement("p");
  overlaySource.className = "doc-media-source";
  const overlayTarget = document.createElement("p");
  overlayTarget.className = "doc-media-target";
  mediaOverlay.append(overlaySource, overlayTarget);
  const mediaFallback = document.createElement("p");
  mediaFallback.className = "doc-media-fallback";
  mediaFallback.setAttribute("data-testid", "document-media-fallback");
  mediaFallback.hidden = true;
  mediaStage.append(video, mediaFallback);
  // The subtitle box sits below the picture, in the blank band under the
  // player, so it never covers the frame or the burned-in source subtitle.
  mediaPane.append(mediaHead, mediaStage, mediaOverlay);

  const translations = document.createElement("div");
  translations.className = "doc-translations";
  const translationsHead = document.createElement("div");
  translationsHead.className = "doc-translations-head";
  const translationsTitle = document.createElement("h3");
  translationsTitle.textContent = "译文";
  translationsHead.append(translationsTitle);
  // The list scrolls on its own so the original page and the translations
  // never move each other.
  const timeline = document.createElement("div");
  timeline.className = "doc-media-timeline";
  timeline.setAttribute("data-testid", "document-media-timeline");
  timeline.hidden = true;
  const timelineBar = document.createElement("button");
  timelineBar.type = "button";
  timelineBar.className = "doc-media-timeline-bar";
  timelineBar.setAttribute("aria-label", "视频时间轴");
  const timelineFill = document.createElement("span");
  timelineFill.className = "doc-media-timeline-fill";
  timelineBar.append(timelineFill);
  const timelineLabel = document.createElement("span");
  timelineLabel.className = "doc-media-timeline-label";
  timelineLabel.textContent = "00:00 / 00:00";
  timeline.append(timelineBar, timelineLabel);
  const translationsScroll = document.createElement("div");
  translationsScroll.className = "doc-translations-scroll";
  translationsScroll.append(list);
  translations.append(translationsHead, timeline, translationsScroll);
  layout.append(imagePane, mediaPane, translations);

  const more = document.createElement("button");
  more.type = "button";
  more.setAttribute("data-testid", "document-more");
  more.textContent = "加载更多";
  const moreRow = document.createElement("div");
  moreRow.className = "document-more-row";
  moreRow.append(more);
  translationsScroll.append(moreRow);
  content.append(layout);
  scroll.append(content);

  const inspector = document.createElement("aside");
  inspector.setAttribute("data-testid", "document-inspector");
  inspector.className = "document-inspector";
  inspector.hidden = true;
  const inspectorHead = document.createElement("div");
  inspectorHead.className = "inspector-head";
  const inspectorTitle = document.createElement("h3");
  inspectorTitle.textContent = "导出";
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
  const exportSection = document.createElement("section");
  exportSection.className = "document-export-section";
  const exportTitle = document.createElement("h4");
  exportTitle.textContent = "导出文件";
  const exportList = document.createElement("div");
  exportList.className = "document-export-list";
  exportList.setAttribute("data-testid", "document-export-list");
  exportSection.append(exportTitle, exportList);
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
  inspectorBody.append(inspectorMeta, exportSection, exportAction, retranslateAction);
  const regionPanel = document.createElement("details");
  regionPanel.hidden = true;
  regionPanel.className = "document-export-section";
  const regionTitle = document.createElement("summary");
  regionTitle.textContent = "硬字幕区域";
  regionPanel.append(regionTitle);
  function edge(label: string, value: number): HTMLInputElement {
    const row = document.createElement("label");
    row.className = "document-action-row";
    const input = document.createElement("input");
    input.type = "number";
    input.min = "0";
    input.max = "100";
    input.value = String(value);
    input.setAttribute("aria-label", label);
    row.append(label, input, "%");
    regionPanel.append(row);
    return input;
  }
  const left = edge("左边界", 0);
  const right = edge("右边界", 100);
  const top = edge("上边界", 72);
  const bottom = edge("下边界", 98);
  const confirmRegion = document.createElement("button");
  confirmRegion.type = "button";
  confirmRegion.textContent = "确认区域并新建识别任务";
  confirmRegion.setAttribute("data-testid", "confirm-hardsub-region");
  const regionStatus = document.createElement("span");
  regionStatus.className = "export-status";
  regionStatus.setAttribute("role", "status");
  regionPanel.append(confirmRegion, regionStatus);
  inspectorBody.append(regionPanel);
  confirmRegion.addEventListener("click", async () => {
    if (!options.confirmHardsubRegion || !mediaReady || disposed) return;
    const x0 = left.valueAsNumber / 100;
    const x1 = right.valueAsNumber / 100;
    const y0 = top.valueAsNumber / 100;
    const y1 = bottom.valueAsNumber / 100;
    if (!(0 <= x0 && x0 < x1 && x1 <= 1 && 0 <= y0 && y0 < y1 && y1 <= 1)) {
      regionStatus.textContent = "请输入 0 到 100 之间的边界，左边小于右边，上边小于下边。";
      return;
    }
    confirmRegion.disabled = true;
    regionStatus.textContent = "正在创建任务…";
    try {
      await options.confirmHardsubRegion(store.documentId, { x0, x1, y0, y1 });
    } catch {
      regionStatus.textContent = "无法创建任务，请检查源视频和翻译设置。";
      confirmRegion.disabled = false;
    }
  });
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
  let exportFormatKey = "";
  let lastExportFormat: OutputFormat = "json";
  let exportBusy = false;
  const pageBlocks = new Map<string, TextBlock[]>();
  let blocksRevision = -1;
  let blocksLoading = false;
  let imageUrl: string | null = null;
  let zoom = 1;
  let gestureBaseZoom = 1;
  let selectedSegmentId: string | null = null;
  const boxBySegment = new Map<string, { x0: number; y0: number; x1: number; y1: number }>();
  const boxPage = new Map<string, string>();
  let pageAssets: string[] = [];
  let currentPageAssetId: string | null = null;
  let mediaArmedFor: string | null = null;
  let mediaReady = false;
  let overlayOn = true;
  let targetScale = 1;
  let activeSegmentId: string | null = null;
  let inspectorAutoOpened = false;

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
    inspectorTitle.textContent = isTranscript(current?.kind) ? "字幕文件" : "导出";
    exportButton.textContent = isTranscript(current?.kind) ? "导出字幕" : "导出";
    if (current?.kind === "video" && !inspectorAutoOpened) {
      // The sidebar is the export surface for a video result; open it once so
      // the subtitle file formats are visible without hunting for the button.
      inspectorAutoOpened = true;
      setInspector(true);
    }
    renderExportList();
    syncLayout();
  }

  function renderExportList(): void {
    const formats = exportFormats(summary?.kind);
    const key = formats.map((format) => format.value).join(",");
    if (key === exportFormatKey) return;
    exportFormatKey = key;
    exportList.replaceChildren();
    for (const format of formats) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "export-format-row";
      button.setAttribute("data-testid", `document-export-format-${format.value}`);
      const label = document.createElement("span");
      label.textContent = format.label;
      const action = document.createElement("span");
      action.className = "export-format-action";
      action.textContent = "导出";
      button.append(label, action);
      button.disabled = exportBusy;
      const listener = () => void runExport(format.value as OutputFormat);
      button.addEventListener("click", listener);
      exportList.append(button);
    }
    if (formats.length === 0) return;
    lastExportFormat = formats[0]?.value as OutputFormat;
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

  function isPageDocument(kind: DocumentKind | undefined): boolean {
    return kind === "image" || kind === "comic";
  }

  function syncLayout(): void {
    const page = isPageDocument(summary?.kind);
    const videoDoc = summary?.kind === "video";
    imagePane.hidden = !page;
    mediaPane.hidden = !videoDoc;
    layout.classList.toggle("doc-image-layout--split", page);
    layout.classList.toggle("doc-media-layout", videoDoc);
    content.classList.toggle("doc-content--page", page);
    content.classList.toggle("doc-content--media", videoDoc);
    scroll.classList.toggle("doc-scroll--page", page);
    timeline.hidden = !videoDoc;
    if (videoDoc) armVideo();
    if (!page) return;
    void loadPageBlocks();
  }

  /** Arm the result player for the open document. The URL carries the document
   * id only; Rust resolves the downloaded asset or the local grant. */
  function armVideo(): void {
    if (summary === null || summary.kind !== "video") return;
    if (mediaArmedFor === store.documentId) return;
    mediaArmedFor = store.documentId;
    mediaReady = false;
    mediaOverlay.hidden = false;
    overlaySource.textContent = "";
    overlayTarget.textContent = "";
    mediaFallback.hidden = true;
    mediaHint.textContent = "正在加载画面…";
    video.src = mediaUrl(store.documentId);
    video.load();
  }

  function formatClock(ms: number): string {
    const total = Math.max(0, Math.floor(ms / 1000));
    const minutes = Math.floor(total / 60);
    const seconds = total % 60;
    return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  }

  /** The cue whose source range contains `ms`; segments are in ordinal order. */
  function segmentAt(ms: number): SegmentSummary | null {
    for (const segment of store.projection.segments) {
      if (segment.start_ms === null || segment.end_ms === null) continue;
      if (segment.start_ms > ms) break;
      if (ms >= segment.start_ms && ms < segment.end_ms) return segment;
    }
    return null;
  }

  function showOverlay(segment: SegmentSummary | null): void {
    // The bar keeps its reserved height from the first cue to the last; only
    // the text changes, so the transcript below never jumps.
    if (segment === null || !overlayOn) {
      overlaySource.textContent = "";
      overlayTarget.textContent = "";
      mediaOverlay.classList.add("is-empty");
      return;
    }
    overlaySource.textContent = segment.source_text ?? "";
    overlayTarget.textContent = segment.selected_translation?.text ?? "";
    mediaOverlay.classList.remove("is-empty");
  }

  function markActiveSegment(segment: SegmentSummary | null): void {
    const next = segment?.id ?? null;
    if (next === activeSegmentId) {
      showOverlay(segment);
      return;
    }
    if (activeSegmentId !== null) rows.get(activeSegmentId)?.li.classList.remove("is-playing");
    activeSegmentId = next;
    const row = segment === null ? undefined : rows.get(segment.id);
    row?.li.classList.add("is-playing");
    if (row !== undefined && !video.paused) {
      row.li.scrollIntoView({ block: "nearest" });
    }
    showOverlay(segment);
  }

  function updateTimeline(): void {
    const duration = Number.isFinite(video.duration) ? video.duration : 0;
    const current = Number.isFinite(video.currentTime) ? video.currentTime : 0;
    timelineFill.style.width = duration > 0 ? `${Math.min(100, (current / duration) * 100)}%` : "0%";
    timelineLabel.textContent = `${formatClock(current * 1000)} / ${formatClock(duration * 1000)}`;
  }

  /** Seek to a cue. Without a picture the row still selects the cue so the
   * translation stays readable and exportable. */
  function seekTo(ms: number): void {
    if (!mediaReady) {
      mediaFallback.hidden = false;
      mediaFallback.textContent = "画面未下载或无法播放；字幕仍可编辑和导出。";
      markActiveSegment(segmentAt(ms));
      return;
    }
    const seconds = Math.max(0, ms / 1000);
    video.currentTime = Number.isFinite(video.duration)
      ? Math.min(seconds, video.duration)
      : seconds;
    void video.play().catch(() => {
      // Autoplay may be refused; the seek itself still lands.
    });
    markActiveSegment(segmentAt(ms));
    updateTimeline();
  }

  function setTargetScale(next: number): void {
    targetScale = Math.min(2, Math.max(0.85, Math.round(next * 100) / 100));
    mediaPane.style.setProperty("--media-target-scale", String(targetScale));
    fontLabel.textContent = `${Math.round(targetScale * 100)}%`;
  }

  /** Zoom the page, keeping the bubble overlay in the same coordinate space. */
  /**
   * 100% means the whole page fits the pane: the smaller of the pane width and
   * the width its height allows at the image's aspect ratio. Zooming grows from
   * that fitted width and scrolls the pane.
   */
  function fitPageWidth(): number {
    const availableWidth = imageStage.clientWidth;
    const availableHeight = imageStage.clientHeight;
    const naturalWidth = pageImage.naturalWidth;
    const naturalHeight = pageImage.naturalHeight;
    if (naturalWidth <= 0 || naturalHeight <= 0 || availableHeight <= 0 || availableWidth <= 0) {
      return availableWidth;
    }
    return Math.min(availableWidth, (availableHeight * naturalWidth) / naturalHeight);
  }

  function applyZoom(): void {
    zoomLayer.style.width = `${Math.max(1, Math.round(fitPageWidth() * zoom))}px`;
    zoomLabel.textContent = `${Math.round(zoom * 100)}%`;
    if (selectedSegmentId !== null && !imageDetail.hidden) {
      selectSegment(selectedSegmentId, true);
    }
  }

  function setZoom(next: number): void {
    zoom = Math.min(5, Math.max(1, next));
    applyZoom();
  }

  function clearPageBlocks(): void {
    pageBlocks.clear();
    blocksRevision = -1;
    boxBySegment.clear();
    boxPage.clear();
    pageAssets = [];
    currentPageAssetId = null;
    imageTabs.replaceChildren();
    imageTabs.hidden = true;
    selectedSegmentId = null;
    imageDetail.hidden = true;
  }

  async function loadPageBlocks(): Promise<void> {
    const current = summary;
    if (current === null || blocksLoading) return;
    if (blocksRevision !== current.revision) clearPageBlocks();
    const targets = store.projection.segments.filter(
      (segment) => segment.block_count > 0 && !pageBlocks.has(segment.id),
    );
    if (targets.length === 0) {
      renderOverlays();
      return;
    }
    blocksLoading = true;
    const loaded: Array<readonly [string, TextBlock[]]> = [];
    try {
      for (const segment of targets) {
        const blocks: TextBlock[] = [];
        let cursor: string | null = null;
        for (let page = 0; page < 5; page += 1) {
          const data: TextBlockPage = unwrap(
            await ipc.call("list_text_blocks", {
              segment_id: segment.id,
              document_revision: current.revision,
              cursor,
              limit: 100,
            }),
          );
          blocks.push(...data.items);
          cursor = data.next_cursor;
          if (cursor === null) break;
        }
        loaded.push([segment.id, blocks] as const);
      }
    } catch {
      // The revision is stale or this build has no text-block command. The
      // original image and the translation list still render; the hint below
      // says why no bubble outline appeared.
    } finally {
      blocksLoading = false;
    }
    if (disposed) return;
    for (const [id, blocks] of loaded) pageBlocks.set(id, blocks);
    blocksRevision = current.revision;
    renderOverlays();
  }

  /** Axis-aligned union of one segment's blocks; `null` when no block has geometry. */
  function segmentBox(blocks: readonly TextBlock[]): { x0: number; y0: number; x1: number; y1: number } | null {
    let box: { x0: number; y0: number; x1: number; y1: number } | null = null;
    for (const block of blocks) {
      let candidate: { x0: number; y0: number; x1: number; y1: number } | null = null;
      if (block.bbox !== null) {
        const { x0, y0, x1, y1 } = block.bbox;
        candidate = {
          x0: Math.min(x0, x1),
          y0: Math.min(y0, y1),
          x1: Math.max(x0, x1),
          y1: Math.max(y0, y1),
        };
      } else if (block.polygon !== null && block.polygon.length > 0) {
        const polygon = block.polygon;
        const xs = polygon.map((point) => point[0] ?? 0);
        const ys = polygon.map((point) => point[1] ?? 0);
        candidate = {
          x0: Math.min(...xs),
          y0: Math.min(...ys),
          x1: Math.max(...xs),
          y1: Math.max(...ys),
        };
      }
      if (candidate === null) continue;
      box =
        box === null
          ? candidate
          : {
              x0: Math.min(box.x0, candidate.x0),
              y0: Math.min(box.y0, candidate.y0),
              x1: Math.max(box.x1, candidate.x1),
              y1: Math.max(box.y1, candidate.y1),
            };
    }
    if (box === null) return null;
    if (!Number.isFinite(box.x0) || !Number.isFinite(box.y1)) return null;
    if (box.x1 <= box.x0 || box.y1 <= box.y0) return null;
    // A whole-page box is the OCR fallback with no real position; drawing it
    // would cover the page and make every bubble the same target.
    if (box.x1 - box.x0 >= 0.985 && box.y1 - box.y0 >= 0.985) return null;
    return box;
  }

  function renderOverlays(): void {
    overlays.replaceChildren();
    boxBySegment.clear();
    boxPage.clear();
    const assets: string[] = [];
    const byAsset = new Map<
      string,
      Array<{ segment: SegmentSummary; box: { x0: number; y0: number; x1: number; y1: number } }>
    >();
    const seen = new Set<string>();
    for (const segment of store.projection.segments) {
      const blocks = pageBlocks.get(segment.id);
      if (blocks === undefined || blocks.length === 0) continue;
      const withAsset = blocks.find((block) => block.asset_id !== null);
      const asset = withAsset?.asset_id ?? null;
      if (asset === null) continue;
      if (!assets.includes(asset)) assets.push(asset);
      const box = segmentBox(blocks);
      if (box === null) continue;
      const key = [asset, box.x0, box.y0, box.x1, box.y1]
        .map((value) => (typeof value === "number" ? value.toFixed(3) : value))
        .join(":");
      if (seen.has(key)) continue;
      seen.add(key);
      const entries = byAsset.get(asset) ?? [];
      entries.push({ segment, box });
      byAsset.set(asset, entries);
      boxBySegment.set(segment.id, box);
      boxPage.set(segment.id, asset);
    }
    pageAssets = assets;
    if (currentPageAssetId === null || !assets.includes(currentPageAssetId)) {
      currentPageAssetId = assets[0] ?? null;
    }
    renderImageTabs();
    const asset = currentPageAssetId;
    const entries = asset === null ? [] : byAsset.get(asset) ?? [];
    for (const { segment, box } of entries) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "doc-image-box";
      button.setAttribute("data-testid", "document-image-bubble");
      button.dataset["segmentId"] = segment.id;
      button.style.left = `${box.x0 * 100}%`;
      button.style.top = `${box.y0 * 100}%`;
      button.style.width = `${(box.x1 - box.x0) * 100}%`;
      button.style.height = `${(box.y1 - box.y0) * 100}%`;
      const source = segment.source_text ?? "";
      button.title = source;
      button.setAttribute("aria-label", source === "" ? "文字区域" : `文字区域：${source}`);
      // The badge is the segment's own number, not the drawing order: a segment
      // whose box is missing or shared still owns its translation-row number.
      button.dataset["index"] = String(segment.ordinal + 1);
      button.textContent = "";
      overlays.append(button);
    }
    if (asset !== null) {
      try {
        const url = assetUrl(asset);
        if (imageUrl !== url) {
          imageUrl = url;
          pageImage.src = url;
        }
        pageImage.hidden = false;
        imageEmpty.hidden = true;
        // The pane reaches its final height only once the overlay render has
        // settled; fit again then instead of trusting the load-time box.
        requestAnimationFrame(() => {
          if (!disposed && !imagePane.hidden) applyZoom();
        });
      } catch {
        imageUrl = null;
        pageImage.hidden = true;
        imageEmpty.hidden = false;
      }
    } else {
      imageUrl = null;
      pageImage.hidden = true;
      imageEmpty.hidden = false;
    }
    const pageIndex = asset === null ? -1 : assets.indexOf(asset);
    const pagePart =
      assets.length > 1 && pageIndex >= 0 ? `第 ${pageIndex + 1}/${assets.length} 页 · ` : "";
    imageHint.textContent =
      entries.length > 0
        ? `${pagePart}${entries.length} 处文字 · 点气泡看译文`
        : assets.length > 0
          ? `${pagePart}该页未返回文字坐标，气泡不可点`
          : "该页未返回文字坐标，气泡不可点";
    syncSelection();
  }

  function renderImageTabs(): void {
    imageTabs.replaceChildren();
    imageTabs.hidden = pageAssets.length <= 1;
    pageAssets.forEach((asset, index) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "doc-image-tab";
      button.textContent = `第 ${index + 1} 页`;
      button.setAttribute("aria-pressed", asset === currentPageAssetId ? "true" : "false");
      button.classList.toggle("is-active", asset === currentPageAssetId);
      button.addEventListener("click", () => {
        if (currentPageAssetId === asset) return;
        currentPageAssetId = asset;
        hideDetail();
        renderOverlays();
      });
      imageTabs.append(button);
    });
  }

  function syncSelection(): void {
    for (const [id, row] of rows) {
      row.li.classList.toggle("is-selected", id === selectedSegmentId);
    }
    for (const box of overlays.querySelectorAll<HTMLButtonElement>(".doc-image-box")) {
      box.classList.toggle("is-selected", box.dataset["segmentId"] === selectedSegmentId);
    }
  }

  function hideDetail(): void {
    imageDetail.hidden = true;
    imageDetail.replaceChildren();
  }

  /** Select one segment from a bubble or a translation row. */
  function selectSegment(segmentId: string | null, fromBubble: boolean, reveal = false): void {
    selectedSegmentId = segmentId;
    if (segmentId === null) {
      syncSelection();
      hideDetail();
      return;
    }
    const page = boxPage.get(segmentId);
    if (!fromBubble && page !== undefined && page !== currentPageAssetId) {
      currentPageAssetId = page;
      renderOverlays();
    }
    syncSelection();
    const segment = store.projection.segments.find((row) => row.id === segmentId);
    const box = boxBySegment.get(segmentId);
    if (!fromBubble || segment === undefined || box === undefined) {
      hideDetail();
      if (!fromBubble || reveal) {
        // A bubble click centres the matching row in the translation pane; a
        // row click only nudges it into view.
        rows.get(segmentId)?.li.scrollIntoView?.({
          block: reveal ? "center" : "nearest",
          behavior: "smooth",
        });
      }
      return;
    }
    // A bubble click jumps to the translation row carrying the same number; the
    // popover still anchors to the bubble itself.
    if (reveal) {
      rows.get(segmentId)?.li.scrollIntoView?.({ block: "center", behavior: "smooth" });
    }
    imageDetail.replaceChildren();
    const target = document.createElement("p");
    target.className = "doc-image-detail-target";
    target.textContent = segment.selected_translation?.text ?? "（未翻译）";
    const source = document.createElement("p");
    source.className = "doc-image-detail-source";
    source.textContent = segment.source_text ?? "";
    imageDetail.append(target, source);
    // The anchor lives in the zoom layer's pixel space, so the popover uses the
    // same offsets; a percentage would drift once the page is zoomed.
    const anchor = overlays.querySelector<HTMLButtonElement>(
      `[data-segment-id="${segmentId}"]`,
    );
    const anchorWidth = anchor?.offsetWidth ?? 0;
    const anchorHeight = anchor?.offsetHeight ?? 0;
    const center = (anchor?.offsetLeft ?? 0) + anchorWidth / 2;
    const anchorTop = anchor?.offsetTop ?? 0;
    const maxCenter = Math.max(110, zoomLayer.clientWidth - 110);
    imageDetail.style.left = `${Math.min(Math.max(center, 110), maxCenter)}px`;
    const above = anchorTop > 90;
    imageDetail.style.top = `${above ? anchorTop : anchorTop + anchorHeight}px`;
    imageDetail.classList.toggle("is-below", !above);
    imageDetail.hidden = false;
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
    const gutter = document.createElement("div");
    gutter.className = "segment-gutter";
    const index = document.createElement("span");
    index.className = "segment-index";
    index.setAttribute("data-testid", "segment-index");
    const time = document.createElement("button");
    time.type = "button";
    time.className = "segment-time";
    time.setAttribute("data-testid", "segment-time");
    time.hidden = true;
    gutter.append(index, time);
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
      index,
      time,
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
    const timeListener = (event: Event) => {
      event.stopPropagation();
      if (segment.start_ms !== null) seekTo(segment.start_ms);
    };
    const selectListener = (event: Event) => {
      const target = event.target as HTMLElement | null;
      if (target !== null && target.closest("button, textarea, select, input") !== null) return;
      if (summary?.kind === "video") {
        if (segment.start_ms !== null) seekTo(segment.start_ms);
        return;
      }
      if (!isPageDocument(summary?.kind)) return;
      selectSegment(segment.id, false);
    };
    editSource.addEventListener("click", sourceListener);
    editTarget.addEventListener("click", targetListener);
    save.addEventListener("click", saveListener);
    cancel.addEventListener("click", cancelListener);
    time.addEventListener("click", timeListener);
    row.li.addEventListener("click", selectListener);
    row.li.addEventListener("transly:unmount", () => {
      editSource.removeEventListener("click", sourceListener);
      editTarget.removeEventListener("click", targetListener);
      save.removeEventListener("click", saveListener);
      cancel.removeEventListener("click", cancelListener);
      time.removeEventListener("click", timeListener);
      row.li.removeEventListener("click", selectListener);
    });

    line.append(gutter, source, target, badges, actions);
    li.append(line, editor);
    return row;
  }

  function updateRow(row: SegmentRow, segment: SegmentSummary): void {
    // One-based, and the same number the bubble on the page carries.
    const number = String(segment.ordinal + 1);
    row.index.textContent = number;
    row.index.dataset["index"] = number;
    row.time.hidden = segment.start_ms === null;
    row.time.textContent = segment.start_ms === null ? "" : formatClock(segment.start_ms);
    row.time.setAttribute(
      "aria-label",
      segment.start_ms === null ? "无时间码" : `跳转到 ${formatClock(segment.start_ms)}`,
    );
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
    const previousRevision = summary?.revision ?? -1;
    summary = store.projection.summary ?? summary;
    if (
      blocksRevision !== -1 &&
      summary !== null &&
      summary.revision !== previousRevision
    ) {
      clearPageBlocks();
    }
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
    syncSelection();
    if (selectedSegmentId !== null && !imageDetail.hidden) {
      selectSegment(selectedSegmentId, true);
    }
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
    if (patch.state) void refreshSummary();
    renderPaging();
  }

  function setExportBusy(busy: boolean): void {
    exportBusy = busy;
    retry.hidden = true;
    for (const button of exportList.querySelectorAll<HTMLButtonElement>(".export-format-row")) {
      button.disabled = busy;
    }
  }

  function showExportFailure(error: unknown): void {
    exportStatus.textContent = `导出失败：${errorText(error)}`;
    setExportBusy(false);
    retry.hidden = false;
  }

  function waitForExportTerminal(jobId: string): Promise<JobState> {
    return new Promise((resolve, reject) => {
      let settled = false;
      const finish = (state: JobState): void => {
        if (settled || !isTerminal(state)) return;
        settled = true;
        exportSub?.close();
        exportSub = null;
        resolve(state);
      };
      exportSub?.close();
      try {
        exportSub = ipc.subscribe("job", {
          jobId,
          onSnapshot: (snapshot) => finish(snapshot.state),
          onEvent: (event) => finish(event.state),
          onGap: () => {
            if (settled) return;
            settled = true;
            exportSub?.close();
            exportSub = null;
            reject(new Error("导出事件中断"));
          },
        });
      } catch (error) {
        reject(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }

  /**
   * Render the exported file, then hand it to the native save dialog. The Job
   * write alone leaves the artifact inside the app's data root, which is why the
   * old button looked like it did nothing.
   */
  async function runExport(format: OutputFormat): Promise<void> {
    if (disposed || exportBusy) return;
    lastExportFormat = format;
    setExportBusy(true);
    exportStatus.textContent = "导出中…";
    let job;
    try {
      job = unwrap(
        await ipc.call("export_document", {
          document_id: store.documentId,
          output_format: format,
        }),
      );
    } catch (error) {
      showExportFailure(error);
      return;
    }
    exportStatus.textContent = EXPORT_STATE_LABELS[job.state] ?? job.state;
    let state = job.state;
    if (!isTerminal(state)) {
      try {
        state = await waitForExportTerminal(job.id);
      } catch (error) {
        showExportFailure(error);
        return;
      }
    }
    if (disposed) return;
    if (state !== "succeeded") {
      exportStatus.textContent = `导出失败：${EXPORT_STATE_LABELS[state] ?? state}`;
      setExportBusy(false);
      retry.hidden = false;
      return;
    }
    if (saveExport === undefined) {
      exportStatus.textContent = "已生成导出文件";
      setExportBusy(false);
      return;
    }
    exportStatus.textContent = "已生成，请选择保存位置…";
    try {
      const saved = await saveExport(store.documentId, format);
      if (disposed) return;
      if (saved.status === "saved") {
        exportStatus.textContent = `已保存：${saved.file_name ?? "文件"}`;
      } else if (saved.status === "cancelled") {
        exportStatus.textContent = "已取消保存";
      } else {
        exportStatus.textContent = "导出文件尚未生成，请重试";
      }
    } catch (error) {
      showExportFailure(error);
      return;
    }
    setExportBusy(false);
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

  function setInspector(open: boolean): void {
    inspector.hidden = !open;
    exportButton.setAttribute("aria-expanded", open ? "true" : "false");
    syncLayout();
  }

  function toggleInspector(): void {
    setInspector(inspector.hidden);
  }

  const unsubscribe = store.subscribe(onPatch);
  renderHeader();
  renderInspectorMeta();
  reconcile();
  renderPaging();
  applyZoom();
  // A document opened after its Job already finished would otherwise keep the
  // counts from the moment the store first read it (often 0/0).
  void refreshSummary();
  const stageObserver =
    typeof ResizeObserver === "undefined"
      ? null
      : new ResizeObserver(() => {
          if (disposed || imagePane.hidden) return;
          applyZoom();
        });
  stageObserver?.observe(imageStage);

  const moreListener = () => onMore();
  const exportListener = () => toggleInspector();
  const retryListener = () => void runExport(lastExportFormat);
  const retranslateListener = () => void runRetranslate();
  const overlayListener = (event: Event) => {
    const target = event.target as HTMLElement | null;
    const button = target?.closest<HTMLButtonElement>(".doc-image-box") ?? null;
    if (button === null) return;
    const segmentId = button.dataset["segmentId"];
    if (segmentId === undefined) return;
    selectSegment(segmentId, true, true);
  };
  const stageListener = (event: Event) => {
    const target = event.target as HTMLElement | null;
    if (target === null) return;
    if (target.closest(".doc-image-box, .doc-image-detail") !== null) return;
    if (target !== imageStage && target !== pageImage && target !== overlays) return;
    selectSegment(null, false);
  };
  const imageErrorListener = () => {
    pageImage.hidden = true;
    imageEmpty.hidden = false;
    imageEmpty.textContent = "原图加载失败";
  };
  const imageLoadListener = () => {
    imageEmpty.textContent = "原图暂不可用";
    applyZoom();
  };
  const zoomOutListener = () => setZoom(zoom / 1.2);
  const zoomInListener = () => setZoom(zoom * 1.2);
  const zoomResetListener = () => setZoom(1);
  const wheelListener = (event: WheelEvent) => {
    // A macOS trackpad pinch reaches the WebView as a ctrl-modified wheel.
    if (!event.ctrlKey) return;
    event.preventDefault();
    setZoom(zoom * (event.deltaY < 0 ? 1.1 : 0.9));
  };
  const gestureStartListener = (event: Event) => {
    event.preventDefault();
    gestureBaseZoom = zoom;
  };
  const gestureChangeListener = (event: Event) => {
    const scale = (event as Event & { readonly scale?: number }).scale;
    if (typeof scale !== "number") return;
    event.preventDefault();
    setZoom(gestureBaseZoom * scale);
  };
  const videoMetadataListener = () => {
    mediaReady = true;
    regionPanel.hidden = options.confirmHardsubRegion === undefined;
    mediaFallback.hidden = true;
    mediaHint.textContent = Number.isFinite(video.duration)
      ? `${formatClock(video.duration * 1000)} · 画面已就绪`
      : "";
    updateTimeline();
    markActiveSegment(segmentAt(video.currentTime * 1000));
  };
  const videoErrorListener = () => {
    mediaReady = false;
    regionPanel.hidden = true;
    overlaySource.textContent = "";
    overlayTarget.textContent = "";
    mediaOverlay.classList.add("is-empty");
    mediaHint.textContent = "";
    mediaFallback.hidden = false;
    mediaFallback.textContent = "画面未下载或无法播放；字幕仍可编辑和导出。";
  };
  const videoTimeListener = () => {
    updateTimeline();
    markActiveSegment(segmentAt(video.currentTime * 1000));
  };
  const overlayToggleListener = () => {
    overlayOn = !overlayOn;
    overlayToggle.setAttribute("aria-pressed", overlayOn ? "true" : "false");
    showOverlay(segmentAt(video.currentTime * 1000));
  };
  const fontDecListener = () => setTargetScale(targetScale - 0.1);
  const fontIncListener = () => setTargetScale(targetScale + 0.1);
  const mediaExportListener = () => {
    setInspector(true);
    requestAnimationFrame(() => exportSection.scrollIntoView({ block: "start" }));
  };
  const timelineListener = (event: MouseEvent) => {
    if (!mediaReady || !Number.isFinite(video.duration) || video.duration <= 0) return;
    const rect = timelineBar.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    seekTo(ratio * video.duration * 1000);
  };
  more.addEventListener("click", moreListener);
  exportButton.addEventListener("click", exportListener);
  video.addEventListener("loadedmetadata", videoMetadataListener);
  video.addEventListener("error", videoErrorListener);
  video.addEventListener("timeupdate", videoTimeListener);
  overlayToggle.addEventListener("click", overlayToggleListener);
  fontDec.addEventListener("click", fontDecListener);
  fontInc.addEventListener("click", fontIncListener);
  exportCues.addEventListener("click", mediaExportListener);
  timelineBar.addEventListener("click", timelineListener);
  retry.addEventListener("click", retryListener);
  retranslate.addEventListener("click", retranslateListener);
  inspectorClose.addEventListener("click", exportListener);
  overlays.addEventListener("click", overlayListener);
  imageStage.addEventListener("click", stageListener);
  pageImage.addEventListener("error", imageErrorListener);
  pageImage.addEventListener("load", imageLoadListener);
  zoomOut.addEventListener("click", zoomOutListener);
  zoomIn.addEventListener("click", zoomInListener);
  zoomReset.addEventListener("click", zoomResetListener);
  imageStage.addEventListener("wheel", wheelListener, { passive: false });
  imageStage.addEventListener("gesturestart", gestureStartListener);
  imageStage.addEventListener("gesturechange", gestureChangeListener);

  return () => {
    disposed = true;
    unsubscribe();
    stageObserver?.disconnect();
    exportSub?.close();
    exportSub = null;
    retranslateSub?.close();
    retranslateSub = null;
    more.removeEventListener("click", moreListener);
    exportButton.removeEventListener("click", exportListener);
    video.removeEventListener("loadedmetadata", videoMetadataListener);
    video.removeEventListener("error", videoErrorListener);
    video.removeEventListener("timeupdate", videoTimeListener);
    overlayToggle.removeEventListener("click", overlayToggleListener);
    fontDec.removeEventListener("click", fontDecListener);
    fontInc.removeEventListener("click", fontIncListener);
    exportCues.removeEventListener("click", mediaExportListener);
    timelineBar.removeEventListener("click", timelineListener);
    retry.removeEventListener("click", retryListener);
    retranslate.removeEventListener("click", retranslateListener);
    inspectorClose.removeEventListener("click", exportListener);
    overlays.removeEventListener("click", overlayListener);
    imageStage.removeEventListener("click", stageListener);
    pageImage.removeEventListener("error", imageErrorListener);
    pageImage.removeEventListener("load", imageLoadListener);
    zoomOut.removeEventListener("click", zoomOutListener);
    zoomIn.removeEventListener("click", zoomInListener);
    zoomReset.removeEventListener("click", zoomResetListener);
    imageStage.removeEventListener("wheel", wheelListener);
    imageStage.removeEventListener("gesturestart", gestureStartListener);
    imageStage.removeEventListener("gesturechange", gestureChangeListener);
    for (const row of rows.values()) {
      row.li.dispatchEvent(new Event("transly:unmount"));
    }
    rows.clear();
    root.textContent = "";
  };
}

function errorText(error: unknown): string {
  if (error instanceof IpcCallError) return error.messageKey;
  if (error instanceof Error) return error.message;
  if (typeof error === "string" && error.length > 0) return error;
  return "未知错误";
}
