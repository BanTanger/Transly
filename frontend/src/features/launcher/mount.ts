/**
 * The launcher surface: one input-first home. The page opens on a large
 * question, a 760px input card and the six input modes; pasting text or picking
 * a source starts one Job, the progress card expands in place, and a finished
 * Job takes over the whole window as a result document.
 *
 * One running Job owns one `DocumentStore` once its `document_id` is known; the
 * store is the single source for progress patches and for the paged result
 * document, so event merge (EVENT_GAP, stale cursors) is not re-implemented
 * here. The shared `components/document/doc-view` renders the result document.
 *
 * The feature never imports another feature. The host injects the source client
 * (native picker + subtitle/video Job creation + screen capture) and the slot
 * the speech feature mounts into; the launcher only places that slot inside its
 * 语音 section. A mode whose backend is not wired on this build renders disabled
 * with a reason and makes no IPC call — it is never hidden.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { OverlaySpec } from "../../app/launcher-overlays";
import type { JobProjection } from "../../app/store/job-projection";
import { applyJobEvent, projectJobSnapshot } from "../../app/store/job-projection";
import { DocumentStore } from "../../app/store/document-store";
import { newId } from "../../ipc/ids";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { SourceClient, SourceFailure } from "../../ipc/source-client";
import type { Subscription } from "../../ipc/subscription";
import type { JobEvent, JobError, JobState, JobSummary, Lang, Settings } from "../../generated/types";
import { mountDocumentView } from "../../components/document/doc-view";

import "./launcher.css";

/**
 * The launcher's widened mount context (T23). The frozen v1 `MountContext`
 * carries no overlay wiring; the host composes the glossary and history
 * overlays in the app layer and passes their descriptors as `overlays`.
 * `sources` and `speechRoot` arrive through the same context.
 */
export interface LauncherMountContext extends MountContext {
  readonly overlays?: readonly OverlaySpec[];
}

type ModeId = "subtitle" | "audio" | "link" | "speech" | "screen" | "video";
type View = "input" | "document";

interface ModeSpec {
  readonly id: ModeId;
  readonly label: string;
}

const MODES: readonly ModeSpec[] = [
  { id: "subtitle", label: "字幕" },
  { id: "audio", label: "音频" },
  { id: "link", label: "链接" },
  { id: "speech", label: "语音" },
  { id: "screen", label: "屏幕" },
  { id: "video", label: "视频" },
];

/**
 * Modes whose chip needs the injected source client to do anything. Every mode
 * has a real backend on this branch; a build that mounts the launcher without
 * the client (tests, a stripped build) marks those chips unavailable instead of
 * pretending the action works.
 */
const BACKED_BY_SOURCES: ReadonlySet<ModeId> = new Set<ModeId>([
  "subtitle",
  "audio",
  "link",
  "screen",
  "video",
]);

const SOURCE_LANGS: readonly { value: Lang; label: string }[] = [
  { value: "auto", label: "自动检测" },
  { value: "ja", label: "日本語" },
  { value: "en", label: "English" },
  { value: "zh-Hans", label: "中文" },
];

const STATE_LABELS: Record<JobState, string> = {
  queued: "排队中",
  running: "运行中",
  waiting_resource: "等待资源",
  waiting_input: "等待输入",
  interrupted: "已中断",
  cancelling: "取消中",
  succeeded: "已成功",
  failed: "失败",
  cancelled: "已取消",
};

const STAGE_LABELS: Record<string, string> = {
  ingest: "接收",
  segment: "分段",
  translate: "翻译中",
  polish_translation: "精修",
  export: "导出",
  cleanup: "清理",
};

const TARGET_LANG_LABELS: Record<string, string> = {
  "zh-Hans": "简体中文",
  ja: "日本語",
  en: "English",
};

const QUALITY_LABELS: Record<string, string> = {
  fast: "快速",
  standard: "标准",
  refined: "精修",
};

/** One tag with an optional class and text, so the layout below stays legible. */
function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className !== undefined) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function formatProgress(progress: JobProjection["progress"]): string {
  const total = progress.total;
  return total === null ? String(progress.completed) : `${progress.completed}/${total}`;
}

function errorLabel(error: JobError): string {
  return error.message_key === "" ? error.code : error.message_key;
}

function errorText(error: unknown): string {
  if (error instanceof IpcCallError) return error.messageKey;
  if (error instanceof Error) return error.message;
  return "未知错误";
}

function fileName(path: string): string {
  const parts = path.split(/[\\/]/u);
  return parts[parts.length - 1] ?? path;
}

/** The actionable tail appended to a screen failure line. */
function remedyFor(error: SourceFailure): string {
  if (error.code === "PERMISSION_DENIED") {
    return " · 请在系统设置中允许屏幕录制与辅助功能";
  }
  if (error.code === "INPUT_REQUIRED") {
    return " · 请先选中文字，或拖出要翻译的区域";
  }
  return error.retryable ? " · 可以重试" : "";
}

export function mountLauncher(context: LauncherMountContext): Unmount {
  const { root, ipc, settings } = context;
  const sources: SourceClient | undefined = context.sources;
  const disposers: Unmount[] = [];
  root.textContent = "";
  root.dataset["feature"] = "launcher";

  const shell = element("div", "launcher");
  shell.dataset["view"] = "input";

  // --- header: back (document only) + settings and the overlay toggles ---
  const header = element("header", "launcher-header");
  const homeButton = element("button", "launcher-ghost", "返回首页");
  homeButton.type = "button";
  homeButton.setAttribute("data-testid", "launcher-home");
  homeButton.hidden = true;
  const headerActions = element("div", "launcher-actions");
  const settingsButton = element("button", "launcher-ghost", "设置");
  settingsButton.type = "button";
  settingsButton.setAttribute("data-testid", "launcher-settings");
  headerActions.append(settingsButton);
  header.append(homeButton, headerActions);

  // --- home surface ---
  const column = element("div", "launcher-column");
  const home = element("div", "launcher-home");
  const heading = element("h1", "launcher-title", "要翻什么？");
  const lede = element("p", "launcher-lede", "粘贴文本或选择一种来源，翻完就写成文档。");

  // Input card: textarea grows with its content, the footer carries the source
  // language, the resolved target and the one primary action.
  const inputView = element("div", "launcher-input");
  const textarea = element("textarea", "launcher-input-field");
  textarea.setAttribute("data-testid", "launcher-text");
  textarea.setAttribute("aria-label", "要翻译的文本");
  textarea.placeholder = "粘贴要翻译的文本";
  textarea.rows = 1;
  const inputFoot = element("div", "launcher-input-foot");
  const langSelect = element("select", "launcher-select");
  langSelect.setAttribute("data-testid", "launcher-source-lang");
  for (const option of SOURCE_LANGS) {
    const item = element("option", undefined, option.label);
    item.value = option.value;
    langSelect.append(item);
  }
  const targetLine = element("p", "launcher-target");
  const runButton = element("button", "launcher-primary", "翻译");
  runButton.type = "button";
  runButton.setAttribute("data-testid", "launcher-run");
  const inputError = element("p", "launcher-error");
  inputError.hidden = true;
  inputFoot.append(langSelect, targetLine, runButton);
  inputView.append(textarea, inputFoot, inputError);

  // --- six mode chips, one row ---
  const modes = element("div", "launcher-modes");
  modes.setAttribute("role", "group");
  modes.setAttribute("aria-label", "输入来源");
  const modeButtons = new Map<ModeId, HTMLButtonElement>();
  const modeSections = new Map<ModeId, HTMLElement>();
  const unavailableReason = (mode: ModeId): string | undefined =>
    BACKED_BY_SOURCES.has(mode) && sources === undefined ? "接入中" : undefined;
  for (const mode of MODES) {
    const button = element("button", "launcher-mode", mode.label);
    button.type = "button";
    button.dataset["mode"] = mode.id;
    button.setAttribute("data-testid", `mode-${mode.id}`);
    const reason = unavailableReason(mode.id);
    if (reason !== undefined) {
      button.disabled = true;
      button.dataset["disabled"] = "true";
      button.title = reason;
      button.setAttribute("aria-disabled", "true");
    }
    modes.append(button);
    modeButtons.set(mode.id, button);
  }

  // --- mode panels (one open at a time; disabled modes get none) ---
  const subtitlePanel = element("section", "launcher-mode-panel");
  subtitlePanel.dataset["mode"] = "subtitle";
  subtitlePanel.setAttribute("data-testid", "mode-panel-subtitle");
  subtitlePanel.hidden = true;
  const subtitleStatus = element("p", "launcher-status");
  subtitleStatus.setAttribute("data-testid", "subtitle-status");
  subtitleStatus.setAttribute("role", "status");
  subtitlePanel.append(
    element("h2", "launcher-section-title", "字幕"),
    element("p", "launcher-note", "选中一个 .srt 文件后立即开始翻译，译文按原时间轴排好。"),
    subtitleStatus,
  );

  const audioPanel = element("section", "launcher-mode-panel");
  audioPanel.dataset["mode"] = "audio";
  audioPanel.setAttribute("data-testid", "mode-panel-audio");
  audioPanel.hidden = true;
  const audioStatus = element("p", "launcher-status");
  audioStatus.setAttribute("data-testid", "audio-status");
  audioStatus.setAttribute("role", "status");
  audioPanel.append(
    element("h2", "launcher-section-title", "音频"),
    element("p", "launcher-note", "选中一个音频文件后立即转录并翻译，不会改动原文件。"),
    audioStatus,
  );

  const videoPanel = element("section", "launcher-mode-panel");
  videoPanel.dataset["mode"] = "video";
  videoPanel.setAttribute("data-testid", "mode-panel-video");
  videoPanel.hidden = true;
  const videoUrl = element("input", "launcher-input-field launcher-url");
  videoUrl.type = "url";
  videoUrl.placeholder = "粘贴视频链接";
  videoUrl.setAttribute("data-testid", "video-url");
  videoUrl.setAttribute("aria-label", "视频链接");
  const videoPick = element("button", "launcher-ghost", "选择本地文件");
  videoPick.type = "button";
  videoPick.setAttribute("data-testid", "video-pick");
  const videoSource = element("span", "launcher-note");
  videoSource.setAttribute("data-testid", "video-source");
  const videoPickRow = element("div", "launcher-row");
  videoPickRow.append(videoPick, videoSource);
  const videoError = element("p", "launcher-error");
  videoError.hidden = true;
  videoError.setAttribute("data-testid", "video-error");
  const videoRun = element("button", "launcher-primary", "开始翻译");
  videoRun.type = "button";
  videoRun.setAttribute("data-testid", "video-run");
  const videoActions = element("div", "launcher-row");
  videoActions.append(videoRun);
  videoPanel.append(
    element("h2", "launcher-section-title", "视频"),
    element("p", "launcher-note", "粘贴视频链接，或选择本地文件；链接与本地文件二选一。"),
    videoUrl,
    videoPickRow,
    videoError,
    videoActions,
  );

  const linkPanel = element("section", "launcher-mode-panel");
  linkPanel.dataset["mode"] = "link";
  linkPanel.setAttribute("data-testid", "mode-panel-link");
  linkPanel.hidden = true;
  const linkUrl = element("input", "launcher-input-field launcher-url");
  linkUrl.type = "url";
  linkUrl.placeholder = "粘贴网页链接";
  linkUrl.setAttribute("data-testid", "link-url");
  linkUrl.setAttribute("aria-label", "网页链接");
  const linkError = element("p", "launcher-error");
  linkError.hidden = true;
  linkError.setAttribute("data-testid", "link-error");
  const linkRun = element("button", "launcher-primary", "翻译链接");
  linkRun.type = "button";
  linkRun.setAttribute("data-testid", "link-run");
  const linkActions = element("div", "launcher-row");
  linkActions.append(linkRun);
  linkPanel.append(
    element("h2", "launcher-section-title", "链接"),
    element("p", "launcher-note", "粘贴一个网页链接，正文会抽出来翻译。"),
    linkUrl,
    linkError,
    linkActions,
  );

  const speechPanel = element("section", "launcher-mode-panel");
  speechPanel.dataset["mode"] = "speech";
  speechPanel.setAttribute("data-testid", "mode-panel-speech");
  speechPanel.hidden = true;
  speechPanel.append(element("h2", "launcher-section-title", "语音"));
  if (context.speechRoot !== undefined) {
    // The speech feature owns its own UI and behavior; the launcher only hosts
    // the slot the host handed it.
    speechPanel.append(context.speechRoot);
  } else {
    speechPanel.append(
      element("p", "launcher-note", "这个窗口没有接入语音面板，录音入口在桌面端可用。"),
    );
  }

  const screenPanel = element("section", "launcher-mode-panel");
  screenPanel.dataset["mode"] = "screen";
  screenPanel.setAttribute("data-testid", "mode-panel-screen");
  screenPanel.hidden = true;
  const screenShot = element("button", "launcher-ghost", "截图翻译");
  screenShot.type = "button";
  screenShot.setAttribute("data-testid", "screen-shot");
  const screenSelection = element("button", "launcher-ghost", "划词翻译");
  screenSelection.type = "button";
  screenSelection.setAttribute("data-testid", "screen-selection");
  const screenImage = element("button", "launcher-ghost", "图片/漫画");
  screenImage.type = "button";
  screenImage.setAttribute("data-testid", "screen-image");
  const screenPdf = element("button", "launcher-ghost", "PDF");
  screenPdf.type = "button";
  screenPdf.setAttribute("data-testid", "screen-pdf");
  const screenActions = element("div", "launcher-row");
  screenActions.append(screenShot, screenSelection, screenImage, screenPdf);
  const screenStatus = element("p", "launcher-status");
  screenStatus.setAttribute("data-testid", "screen-status");
  screenStatus.setAttribute("role", "status");
  screenPanel.append(
    element("h2", "launcher-section-title", "屏幕"),
    element("p", "launcher-note", "截图翻译读取你框选的区域；划词翻译读取当前选中的文字。"),
    screenActions,
    screenStatus,
  );

  for (const panel of [
    subtitlePanel,
    audioPanel,
    linkPanel,
    videoPanel,
    speechPanel,
    screenPanel,
  ]) {
    modeSections.set(panel.dataset["mode"] as ModeId, panel);
  }

  // --- job card, in place between the modes and the recent list ---
  const jobCard = element("section", "launcher-job");
  jobCard.setAttribute("data-testid", "job-card");
  jobCard.hidden = true;
  const jobHead = element("div", "launcher-job-head");
  const jobStateLabel = element("span", "launcher-job-state");
  jobStateLabel.setAttribute("data-testid", "job-state");
  const jobStage = element("span", "launcher-job-stage");
  jobStage.setAttribute("data-testid", "job-stage");
  const jobProgress = element("span", "launcher-job-count");
  jobProgress.setAttribute("data-testid", "job-progress");
  jobHead.append(jobStateLabel, jobStage, jobProgress);
  const jobBar = element("div", "launcher-job-bar");
  jobBar.setAttribute("role", "progressbar");
  jobBar.setAttribute("aria-valuemin", "0");
  const jobFill = element("span");
  jobBar.append(jobFill);
  jobBar.hidden = true;
  const jobError = element("p", "launcher-error launcher-job-error");
  jobError.hidden = true;
  const cancelButton = element("button", "launcher-ghost", "取消");
  cancelButton.type = "button";
  cancelButton.setAttribute("data-testid", "job-cancel");
  jobCard.append(jobHead, jobBar, jobError, cancelButton);

  // --- recent three ---
  const recent = element("section", "launcher-recent");
  const recentHeading = element("h2", "launcher-section-title", "最近");
  const historyList = element("ul", "launcher-recent-list");
  historyList.setAttribute("data-testid", "history-list");
  const recentEmpty = element("p", "launcher-note", "还没有任务。从上面的输入框开始。");
  recentEmpty.hidden = true;
  recent.append(recentHeading, historyList, recentEmpty);

  const hint = element("p", "launcher-hint", "⌘J 历史 · ⌘, 设置 · ⌘⇧Y 划词");

  home.append(
    heading,
    lede,
    inputView,
    modes,
    subtitlePanel,
    audioPanel,
    linkPanel,
    videoPanel,
    speechPanel,
    screenPanel,
    jobCard,
    recent,
    hint,
  );

  const documentRoot = element("div", "launcher-document");
  documentRoot.hidden = true;
  column.append(home, documentRoot);

  // --- glossary and history overlays (T23) ---
  // The app layer builds the descriptors and only offers one whose client is
  // wired; this feature renders what it is given and never imports a feature.
  const overlays: { spec: OverlaySpec; section: HTMLElement; toggle: HTMLButtonElement }[] = [];
  const overlaySections: HTMLElement[] = [];
  for (const spec of context.overlays ?? []) {
    const section = element("section", "launcher-overlay");
    section.setAttribute("data-testid", spec.panelTestId);
    section.hidden = true;
    disposers.push(spec.mount(section, context));
    const toggle = element("button", "launcher-ghost", spec.label);
    toggle.type = "button";
    toggle.setAttribute("data-testid", spec.toggleTestId);
    headerActions.append(toggle);
    overlays.push({ spec, section, toggle });
    overlaySections.push(section);
  }
  overlaySections.forEach((section) => shell.append(section));

  shell.append(header, column);
  root.append(shell);

  let currentSettings: Settings | null = null;
  let view: View = "input";
  let openMode: ModeId | null = null;
  let activeJob: { id: string; cancelRequested: boolean } | null = null;
  let jobProjection: JobProjection | null = null;
  let jobStore: DocumentStore | null = null;
  let storeUnsubscribe: (() => void) | null = null;
  let jobSubscription: Subscription | null = null;
  let documentUnmount: Unmount | null = null;
  let disposed = false;
  let videoPath: string | null = null;
  let subtitleBusy = false;
  let audioBusy = false;

  function effectiveState(state: JobState): JobState {
    if (activeJob?.cancelRequested === true) {
      return state === "cancelled" ? "cancelled" : "cancelling";
    }
    return state;
  }

  function isTerminal(state: JobState): boolean {
    return state === "succeeded" || state === "failed" || state === "cancelled";
  }

  function syncJobCard(): void {
    jobCard.hidden = view === "document" || (activeJob === null && jobError.hidden);
  }

  function setView(next: View): void {
    view = next;
    shell.dataset["view"] = next;
    const showDocument = next === "document";
    home.hidden = showDocument;
    documentRoot.hidden = !showDocument;
    homeButton.hidden = !showDocument;
    // The overlays belong to the home surface; switching to the result
    // document closes whichever one is open.
    if (showDocument) hideOverlay();
    syncJobCard();
  }

  /** Show one overlay at a time; a second click on the same overlay closes it. */
  function toggleOverlay(id: string): void {
    for (const overlay of overlays) {
      overlay.section.hidden = overlay.spec.id === id ? !overlay.section.hidden : true;
    }
  }

  function hideOverlay(): void {
    for (const overlay of overlays) overlay.section.hidden = true;
  }

  /** Open one mode panel, or close it when the same chip is clicked again. */
  function setOpenMode(mode: ModeId | null): void {
    openMode = mode;
    for (const [id, panel] of modeSections) panel.hidden = id !== mode;
    for (const [id, button] of modeButtons) {
      if (button.dataset["disabled"] === "true") continue;
      const active = id === mode;
      button.dataset["active"] = active ? "true" : "false";
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
  }

  function renderTargetLine(): void {
    if (currentSettings === null) {
      targetLine.textContent = "";
      return;
    }
    const lang = TARGET_LANG_LABELS[currentSettings.target_lang] ?? currentSettings.target_lang;
    const quality = QUALITY_LABELS[currentSettings.quality] ?? currentSettings.quality;
    targetLine.textContent = `目标语言：${lang} · 质量：${quality}`;
  }

  function syncProgressBar(progress: JobProjection["progress"]): void {
    const total = progress.total;
    if (total === null || total <= 0) {
      jobBar.hidden = true;
      jobFill.style.transform = "scaleX(0)";
      jobBar.removeAttribute("aria-valuenow");
      return;
    }
    const ratio = Math.min(1, Math.max(0, progress.completed / total));
    jobBar.hidden = false;
    jobFill.style.transform = `scaleX(${ratio})`;
    jobBar.setAttribute("aria-valuenow", String(progress.completed));
    jobBar.setAttribute("aria-valuemax", String(total));
  }

  function renderJobCard(projection: JobProjection | null): void {
    if (projection !== null && activeJob !== null) {
      const state = effectiveState(projection.state);
      jobCard.dataset["state"] = state;
      jobStateLabel.textContent = STATE_LABELS[state] ?? state;
      jobStage.textContent = STAGE_LABELS[projection.stage] ?? projection.stage;
      jobProgress.textContent = formatProgress(projection.progress);
      cancelButton.hidden = isTerminal(state);
      if (state === "failed") {
        jobError.hidden = false;
        jobError.textContent = projection.error !== null ? errorLabel(projection.error) : "失败";
      } else {
        jobError.hidden = true;
      }
      syncProgressBar(projection.progress);
    }
    syncJobCard();
  }

  function handleJobProjection(projection: JobProjection | null): void {
    jobProjection = projection;
    renderJobCard(projection);
    if (
      projection !== null &&
      projection.state === "succeeded" &&
      activeJob?.cancelRequested !== true &&
      jobStore !== null
    ) {
      openDocumentView();
    }
  }

  function openDocumentView(): void {
    if (disposed || jobStore === null) return;
    closeDocumentUnmount();
    documentUnmount = mountDocumentView({ root: documentRoot, ipc, store: jobStore, edits: context.edits });
    setView("document");
  }

  function closeDocumentUnmount(): void {
    documentUnmount?.();
    documentUnmount = null;
  }

  function closeJobStore(): void {
    storeUnsubscribe?.();
    storeUnsubscribe = null;
    jobSubscription?.close();
    jobSubscription = null;
    jobStore?.close();
    jobStore = null;
  }

  function resetJob(): void {
    closeDocumentUnmount();
    closeJobStore();
    activeJob = null;
    jobProjection = null;
    jobCard.hidden = true;
    jobError.hidden = true;
    jobBar.hidden = true;
    cancelButton.disabled = false;
  }

  async function startJobStore(documentId: string, jobId: string): Promise<void> {
    closeJobStore();
    const store = new DocumentStore({ ipc, documentId, jobId });
    jobStore = store;
    const off = store.subscribe(() => {
      if (disposed || jobStore !== store) return;
      handleJobProjection(store.projection.job);
    });
    storeUnsubscribe = off;
    try {
      await store.open();
    } catch (error) {
      showJobError(error);
      return;
    }
    if (jobStore === store && !disposed) {
      handleJobProjection(store.projection.job);
    }
  }

  function onDirectSnapshot(snapshot: JobSummary): void {
    if (disposed) return;
    handleJobProjection(projectJobSnapshot(snapshot));
    if (snapshot.document_id !== null && jobStore === null) {
      const { document_id: documentId, id } = snapshot;
      jobSubscription?.close();
      jobSubscription = null;
      void startJobStore(documentId, id);
    }
  }

  function onDirectEvent(event: JobEvent): void {
    if (disposed) return;
    const change = applyJobEvent(jobProjection, event);
    if (change === null) return;
    handleJobProjection(change.projection);
    if (event.document_id !== null && jobStore === null) {
      jobSubscription?.close();
      jobSubscription = null;
      void startJobStore(event.document_id, event.job_id);
    }
  }

  async function startJob(summary: JobSummary): Promise<void> {
    closeJobStore();
    activeJob = { id: summary.id, cancelRequested: false };
    jobError.hidden = true;
    handleJobProjection(projectJobSnapshot(summary));
    if (summary.document_id !== null) {
      await startJobStore(summary.document_id, summary.id);
      return;
    }
    // Rare: the document is not committed until the first event. Track the job
    // directly and open the store as soon as the document id is known.
    const sub = ipc.subscribe("job", {
      jobId: summary.id,
      onSnapshot: onDirectSnapshot,
      onEvent: onDirectEvent,
    });
    jobSubscription = sub;
    void sub.ready.then((snapshot) => {
      if (!disposed && jobSubscription === sub) onDirectSnapshot(snapshot);
    });
  }

  function showJobError(error: unknown): void {
    if (disposed) return;
    const message = errorText(error);
    jobCard.dataset["state"] = "failed";
    jobStateLabel.textContent = STATE_LABELS.failed;
    jobStage.textContent = "";
    jobProgress.textContent = "";
    jobBar.hidden = true;
    jobError.hidden = false;
    jobError.textContent = `失败：${message}`;
    cancelButton.hidden = true;
    syncJobCard();
  }

  // --- text: the existing end-to-end flow ---
  async function onRun(): Promise<void> {
    if (disposed) return;
    const text = textarea.value;
    if (text.trim() === "") {
      inputError.hidden = false;
      inputError.textContent = "请输入要翻译的文本";
      return;
    }
    inputError.hidden = true;
    runButton.disabled = true;
    try {
      const summary = unwrap(
        await ipc.call("create_text_job", {
          client_request_id: newId(),
          text,
          source_lang: langSelect.value,
          options: {},
        }),
      );
      await startJob(summary);
    } catch (error) {
      showJobError(error);
    } finally {
      runButton.disabled = false;
    }
  }

  async function onCancel(): Promise<void> {
    if (disposed || activeJob === null) return;
    activeJob = { ...activeJob, cancelRequested: true };
    cancelButton.disabled = true;
    renderJobCard(jobProjection);
    try {
      await unwrap(await ipc.call("cancel_job", { job_id: activeJob.id }));
    } catch (error) {
      showJobError(error);
    }
  }

  // --- subtitle/audio modes: pick one local file, then create the Job ---
  async function onPickedJob(mode: "subtitle" | "audio"): Promise<void> {
    if (sources === undefined) return;
    if (mode === "subtitle" ? subtitleBusy : audioBusy) return;
    const status = mode === "subtitle" ? subtitleStatus : audioStatus;
    const label = mode === "subtitle" ? "字幕文件" : "音频文件";
    if (mode === "subtitle") subtitleBusy = true;
    else audioBusy = true;
    status.textContent = `正在选择${label}…`;
    try {
      const path = await sources.pick(mode);
      if (path === null) {
        status.textContent = `没有选择文件。选择${label}后会立即开始翻译。`;
        return;
      }
      status.textContent = `已选择 ${fileName(path)}，正在创建任务…`;
      const request = { client_request_id: newId(), source_lang: langSelect.value, options: {} };
      const summary =
        mode === "subtitle"
          ? await sources.createSubtitleJob({ ...request, srt_path: path })
          : await sources.createAudioJob({ ...request, audio_path: path });
      await startJob(summary);
      status.textContent = "";
      setOpenMode(null);
    } catch (error) {
      const action = mode === "subtitle" ? "字幕" : "音频";
      status.textContent = `未能创建${action}任务：${errorText(error)}`;
    } finally {
      if (mode === "subtitle") subtitleBusy = false;
      else audioBusy = false;
    }
  }

  // --- link mode: one http(s) URL ---
  function showLinkError(message: string): void {
    linkError.hidden = false;
    linkError.textContent = message;
  }

  async function onLinkRun(): Promise<void> {
    if (sources === undefined) return;
    const url = linkUrl.value.trim();
    const lower = url.toLowerCase();
    if (!lower.startsWith("http://") && !lower.startsWith("https://")) {
      showLinkError("链接需要以 http:// 或 https:// 开头。");
      return;
    }
    linkRun.disabled = true;
    try {
      const summary = await sources.createWebJob({
        client_request_id: newId(),
        url,
        options: {},
      });
      await startJob(summary);
      linkUrl.value = "";
      linkError.hidden = true;
      setOpenMode(null);
    } catch (error) {
      showLinkError(`未能创建链接任务：${errorText(error)}`);
    } finally {
      linkRun.disabled = false;
    }
  }

  // --- video mode: one URL or one local file, never both ---
  function showVideoError(message: string): void {
    videoError.hidden = false;
    videoError.textContent = message;
  }

  async function onVideoPick(): Promise<void> {
    if (sources === undefined) return;
    videoPick.disabled = true;
    try {
      const path = await sources.pick("video");
      if (path === null) return;
      videoPath = path;
      videoUrl.value = "";
      videoSource.textContent = `已选择：${fileName(path)}`;
      videoError.hidden = true;
    } catch (error) {
      showVideoError(`未能打开文件选择：${errorText(error)}`);
    } finally {
      videoPick.disabled = false;
    }
  }

  function onVideoUrlInput(): void {
    // Typing a link replaces a previously picked local file.
    videoPath = null;
    videoSource.textContent = "";
  }

  async function onVideoRun(): Promise<void> {
    if (sources === undefined) return;
    const url = videoUrl.value.trim();
    if (videoPath === null && url === "") {
      showVideoError("粘贴视频链接，或选择一个本地视频文件。");
      return;
    }
    videoRun.disabled = true;
    try {
      const summary = await sources.createVideoJob({
        client_request_id: newId(),
        url: videoPath === null ? url : "",
        media_path: videoPath,
      });
      await startJob(summary);
      videoUrl.value = "";
      videoPath = null;
      videoSource.textContent = "";
      videoError.hidden = true;
      setOpenMode(null);
    } catch (error) {
      showVideoError(`未能创建视频任务：${errorText(error)}`);
    } finally {
      videoRun.disabled = false;
    }
  }

  // --- screen mode: two explicit entries ---
  async function onScreen(kind: "screenshot" | "selection", label: string): Promise<void> {
    if (sources === undefined) return;
    screenStatus.textContent = `正在打开${label}…`;
    try {
      const snapshot = await sources.startScreenCapture(kind);
      const failure = snapshot.error ?? null;
      if (failure !== null) {
        screenStatus.textContent = `${label}未开始：${failure.message_key}${remedyFor(failure)}`;
        return;
      }
      screenStatus.textContent =
        snapshot.phase === "succeeded"
          ? `${label}已提交，结果会在浮层中打开。`
          : `${label}已开始，按提示完成选择。`;
    } catch (error) {
      screenStatus.textContent = `${label}未开始：${errorText(error)}`;
    }
  }

  async function onScreenFile(kind: "image" | "pdf"): Promise<void> {
    if (sources === undefined) return;
    const label = kind === "image" ? "图片/漫画文件" : "PDF 文件";
    screenStatus.textContent = `正在选择${label}…`;
    try {
      const path = await sources.pick(kind);
      if (path === null) {
        screenStatus.textContent = `没有选择文件。选择${label}后会立即开始识别与翻译。`;
        return;
      }
      screenStatus.textContent = `已选择 ${fileName(path)}，正在创建任务…`;
      const request = { client_request_id: newId(), source_lang: langSelect.value, options: {} };
      const summary =
        kind === "image"
          ? await sources.createImageJob({ ...request, image_path: path })
          : await sources.createPdfJob({ ...request, pdf_path: path });
      await startJob(summary);
      screenStatus.textContent = "";
      setOpenMode(null);
    } catch (error) {
      screenStatus.textContent = `未能创建${label}任务：${errorText(error)}`;
    }
  }

  function onModeClick(mode: ModeId): void {
    if (modeButtons.get(mode)?.dataset["disabled"] === "true") return;
    // 字幕/音频 pick immediately; a second click retries instead of closing.
    if (mode === "subtitle" || mode === "audio") {
      setOpenMode(mode);
      void onPickedJob(mode);
      return;
    }
    setOpenMode(openMode === mode ? null : mode);
  }

  function onHome(): void {
    if (disposed) return;
    resetJob();
    setView("input");
    void refreshHistory();
  }

  async function openReadOnlyDocument(documentId: string): Promise<void> {
    if (disposed) return;
    resetJob();
    const store = new DocumentStore({ ipc, documentId, jobId: null });
    jobStore = store;
    try {
      await store.open();
    } catch (error) {
      showJobError(error);
      setView("input");
      return;
    }
    if (disposed || jobStore !== store) return;
    documentUnmount = mountDocumentView({ root: documentRoot, ipc, store, edits: context.edits });
    setView("document");
  }

  function renderHistory(items: readonly JobSummary[]): void {
    historyList.replaceChildren();
    const visible = items.slice(0, 3);
    recentEmpty.hidden = visible.length > 0;
    for (const item of visible) {
      const li = element("li");
      li.setAttribute("data-testid", "history-item");
      li.dataset["state"] = item.state;
      li.dataset["jobId"] = item.id;
      if (item.document_id !== null) li.dataset["documentId"] = item.document_id;
      const state = element("span", "history-state", STATE_LABELS[item.state] ?? item.state);
      const excerpt = element("span", "history-excerpt");
      li.append(state, excerpt);
      historyList.append(li);
      if (item.document_id === null) {
        excerpt.textContent = "（无文档）";
      } else {
        void fillExcerpt(excerpt, item.document_id);
      }
    }
  }

  async function fillExcerpt(span: HTMLSpanElement, documentId: string): Promise<void> {
    try {
      const summary = unwrap(await ipc.call("get_document", { document_id: documentId }));
      span.textContent = summary.title || "（无标题）";
    } catch {
      span.textContent = "（无标题）";
    }
  }

  async function refreshHistory(): Promise<void> {
    if (disposed) return;
    try {
      const page = unwrap(await ipc.call("list_jobs", { limit: 3 }));
      renderHistory(page.items);
    } catch {
      historyList.replaceChildren();
      recentEmpty.hidden = false;
    }
  }

  function onHistoryClick(event: Event): void {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const item = target.closest<HTMLElement>('[data-testid="history-item"]');
    if (item === null) return;
    const documentId = item.dataset["documentId"];
    if (documentId === undefined || documentId === "") return;
    void openReadOnlyDocument(documentId);
  }

  function growInput(): void {
    textarea.style.height = "auto";
    textarea.style.height = `${Math.min(Math.max(textarea.scrollHeight, 34), 200)}px`;
  }

  // --- listeners ---
  const runListener = () => void onRun();
  const cancelListener = () => void onCancel();
  const homeListener = () => onHome();
  const settingsListener = () => {
    void context.openPreferences();
  };
  const inputListener = () => growInput();
  const videoPickListener = () => void onVideoPick();
  const videoRunListener = () => void onVideoRun();
  const videoUrlListener = () => onVideoUrlInput();
  const linkRunListener = () => void onLinkRun();
  const linkUrlListener = () => {
    linkError.hidden = true;
  };
  const screenShotListener = () => void onScreen("screenshot", "截图翻译");
  const screenSelectionListener = () => void onScreen("selection", "划词翻译");
  const screenImageListener = () => void onScreenFile("image");
  const screenPdfListener = () => void onScreenFile("pdf");

  runButton.addEventListener("click", runListener);
  cancelButton.addEventListener("click", cancelListener);
  homeButton.addEventListener("click", homeListener);
  settingsButton.addEventListener("click", settingsListener);
  textarea.addEventListener("input", inputListener);
  videoPick.addEventListener("click", videoPickListener);
  videoRun.addEventListener("click", videoRunListener);
  videoUrl.addEventListener("input", videoUrlListener);
  linkRun.addEventListener("click", linkRunListener);
  linkUrl.addEventListener("input", linkUrlListener);
  screenShot.addEventListener("click", screenShotListener);
  screenSelection.addEventListener("click", screenSelectionListener);
  screenImage.addEventListener("click", screenImageListener);
  screenPdf.addEventListener("click", screenPdfListener);
  historyList.addEventListener("click", onHistoryClick);
  disposers.push(
    () => runButton.removeEventListener("click", runListener),
    () => cancelButton.removeEventListener("click", cancelListener),
    () => homeButton.removeEventListener("click", homeListener),
    () => settingsButton.removeEventListener("click", settingsListener),
    () => textarea.removeEventListener("input", inputListener),
    () => videoPick.removeEventListener("click", videoPickListener),
    () => videoRun.removeEventListener("click", videoRunListener),
    () => videoUrl.removeEventListener("input", videoUrlListener),
    () => linkRun.removeEventListener("click", linkRunListener),
    () => linkUrl.removeEventListener("input", linkUrlListener),
    () => screenShot.removeEventListener("click", screenShotListener),
    () => screenSelection.removeEventListener("click", screenSelectionListener),
    () => screenImage.removeEventListener("click", screenImageListener),
    () => screenPdf.removeEventListener("click", screenPdfListener),
    () => historyList.removeEventListener("click", onHistoryClick),
  );

  for (const [id, button] of modeButtons) {
    const listener = () => onModeClick(id);
    button.addEventListener("click", listener);
    disposers.push(() => button.removeEventListener("click", listener));
  }
  for (const overlay of overlays) {
    const toggleListener = () => toggleOverlay(overlay.spec.id);
    overlay.toggle.addEventListener("click", toggleListener);
    disposers.push(() => overlay.toggle.removeEventListener("click", toggleListener));
  }

  // The hint line is honest: these two shortcuts open what it names.
  const onKeydown = (event: KeyboardEvent): void => {
    if (!event.metaKey && !event.ctrlKey) return;
    if (event.key === "j" || event.key === "J") {
      if (!overlays.some((overlay) => overlay.spec.id === "history")) return;
      event.preventDefault();
      toggleOverlay("history");
      return;
    }
    if (event.key === ",") {
      event.preventDefault();
      settingsListener();
    }
  };
  document.addEventListener("keydown", onKeydown);
  disposers.push(() => document.removeEventListener("keydown", onKeydown));

  setOpenMode(null);
  setView("input");
  growInput();

  void (async () => {
    try {
      currentSettings = await settings.get();
    } catch {
      currentSettings = null;
    }
    renderTargetLine();
  })();
  void refreshHistory();

  return () => {
    disposed = true;
    resetJob();
    for (const dispose of disposers) dispose();
    // The speech slot belongs to the host; only the launcher's own tree goes.
    root.textContent = "";
  };
}

const launcher: FeatureMount = {
  id: "launcher",
  version: 1,
  mount: (context) => mountLauncher(context as LauncherMountContext),
};

export default launcher;
