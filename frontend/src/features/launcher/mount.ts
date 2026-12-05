/**
 * The launcher surface: paste text, run one translation Job, watch progress,
 * cancel it, read the result document, export it and reopen history after a
 * restart. It is the default feature for any window that is not `preferences`.
 *
 * One running Job owns one `DocumentStore` once its `document_id` is known; the
 * store is the single source for progress patches and for the paged result
 * document, so event merge (EVENT_GAP, stale cursors) is not re-implemented
 * here. The shared `components/document/doc-view` renders the result document.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { JobProjection } from "../../app/store/job-projection";
import { applyJobEvent, projectJobSnapshot } from "../../app/store/job-projection";
import { DocumentStore } from "../../app/store/document-store";
import { newId } from "../../ipc/ids";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { Subscription } from "../../ipc/subscription";
import type { GlossaryClient } from "../../ipc/glossary-client";
import type { HistoryClient } from "../../ipc/history-client";
import type { PortableClient } from "../../ipc/portable-client";
import type { JobEvent, JobError, JobState, JobSummary, Lang, Settings } from "../../generated/types";
import { mountDocumentView } from "../../components/document/doc-view";
import { mountGlossary } from "../glossary/mount";
import { mountHistory } from "../history/mount";

import "./launcher.css";

/**
 * The launcher's widened mount context (T23). The frozen v1 `MountContext`
 * carries only the settings and provider clients; the glossary and history
 * overlays read their own transport-primitive clients, so the host passes them
 * as optional fields the same way the preferences surface passes `providers`.
 */
export interface LauncherMountContext extends MountContext {
  readonly glossary?: GlossaryClient;
  readonly portable?: PortableClient;
  readonly history?: HistoryClient;
}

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

function formatProgress(progress: JobProjection["progress"]): string {
  const total = progress.total;
  return total === null ? String(progress.completed) : `${progress.completed}/${total}`;
}

function errorLabel(error: JobError): string {
  return error.message_key === "" ? error.code : error.message_key;
}

export function mountLauncher(context: LauncherMountContext): Unmount {
  const { root, ipc, settings, glossary: glossaryClient, portable, history: historyClient } =
    context;
  const disposers: Unmount[] = [];
  root.textContent = "";
  root.dataset["feature"] = "launcher";

  const shell = document.createElement("div");
  shell.className = "launcher";



  const header = document.createElement("header");
  header.className = "launcher-header";
  const heading = document.createElement("h1");
  heading.textContent = "Transly";
  const settingsButton = document.createElement("button");
  settingsButton.type = "button";
  settingsButton.setAttribute("data-testid", "launcher-settings");
  settingsButton.textContent = "设置";
  const onSettings = () => {
    void context.openPreferences();
  };
  settingsButton.addEventListener("click", onSettings);
  disposers.push(() => settingsButton.removeEventListener("click", onSettings));
  header.append(heading, settingsButton);

  // --- glossary and history overlays (T23) ---
  // The searchable history panel and the glossary sub-view are only offered
  // when the host wired their transport-primitive clients; an unwired build
  // must never show an overlay that cannot render.
  let glossaryOverlay: HTMLButtonElement | null = null;
  let historyPanel: HTMLButtonElement | null = null;
  let glossarySection: HTMLElement | null = null;
  let historySection: HTMLElement | null = null;
  let glossaryUnmount: Unmount | null = null;
  let historyUnmount: Unmount | null = null;
  if (glossaryClient) {
    glossarySection = document.createElement("section");
    glossarySection.className = "launcher-overlay";
    glossarySection.setAttribute("data-testid", "launcher-glossary");
    glossarySection.hidden = true;
    glossaryUnmount = mountGlossary({
      ...context,
      root: glossarySection,
      glossary: glossaryClient,
      portable,
    });
    disposers.push(glossaryUnmount);
    glossaryOverlay = document.createElement("button");
    glossaryOverlay.type = "button";
    glossaryOverlay.setAttribute("data-testid", "launcher-glossary-toggle");
    glossaryOverlay.textContent = "术语";
    header.append(glossaryOverlay);
  }
  if (historyClient) {
    historySection = document.createElement("section");
    historySection.className = "launcher-overlay";
    historySection.setAttribute("data-testid", "launcher-history-panel");
    historySection.hidden = true;
    historyUnmount = mountHistory({ ...context, root: historySection, history: historyClient });
    disposers.push(historyUnmount);
    historyPanel = document.createElement("button");
    historyPanel.type = "button";
    historyPanel.setAttribute("data-testid", "launcher-history-toggle");
    historyPanel.textContent = "历史";
    header.append(historyPanel);
  }

  // --- input view ---
  const inputView = document.createElement("section");
  inputView.className = "launcher-input";
  const textarea = document.createElement("textarea");
  textarea.setAttribute("data-testid", "launcher-text");
  textarea.placeholder = "粘贴要翻译的文本";
  const langSelect = document.createElement("select");
  langSelect.setAttribute("data-testid", "launcher-source-lang");
  for (const option of SOURCE_LANGS) {
    const item = document.createElement("option");
    item.value = option.value;
    item.textContent = option.label;
    langSelect.append(item);
  }
  const runButton = document.createElement("button");
  runButton.type = "button";
  runButton.setAttribute("data-testid", "launcher-run");
  runButton.textContent = "翻译";
  const targetLine = document.createElement("p");
  targetLine.className = "launcher-target";
  const inputError = document.createElement("p");
  inputError.className = "launcher-error";
  inputError.hidden = true;
  inputView.append(textarea, langSelect, runButton, targetLine, inputError);

  // --- job card ---
  const jobCard = document.createElement("section");
  jobCard.setAttribute("data-testid", "job-card");
  jobCard.className = "launcher-job";
  jobCard.hidden = true;
  const jobStateLabel = document.createElement("span");
  jobStateLabel.setAttribute("data-testid", "job-state");
  jobStateLabel.className = "launcher-job-state";
  const jobStage = document.createElement("span");
  jobStage.setAttribute("data-testid", "job-stage");
  const jobProgress = document.createElement("span");
  jobProgress.setAttribute("data-testid", "job-progress");
  const jobError = document.createElement("p");
  jobError.className = "launcher-job-error";
  jobError.hidden = true;
  const cancelButton = document.createElement("button");
  cancelButton.type = "button";
  cancelButton.setAttribute("data-testid", "job-cancel");
  cancelButton.textContent = "取消";
  jobCard.append(jobStateLabel, jobStage, jobProgress, jobError, cancelButton);

  // --- history view ---
  const historyView = document.createElement("section");
  historyView.className = "launcher-history";
  const historyHeading = document.createElement("h2");
  historyHeading.textContent = "历史";
  const historyList = document.createElement("ul");
  historyList.setAttribute("data-testid", "history-list");
  historyView.append(historyHeading, historyList);

  // --- document view chrome ---
  const homeButton = document.createElement("button");
  homeButton.type = "button";
  homeButton.setAttribute("data-testid", "launcher-home");
  homeButton.textContent = "返回首页";
  homeButton.hidden = true;
  const documentRoot = document.createElement("div");
  documentRoot.className = "launcher-document";
  documentRoot.hidden = true;

  shell.append(header, inputView, jobCard, historyView, homeButton, documentRoot);
  if (glossarySection) shell.append(glossarySection);
  if (historySection) shell.append(historySection);
  root.append(shell);

  let currentSettings: Settings | null = null;
  let view: "input" | "document" = "input";
  let activeJob: { id: string; cancelRequested: boolean } | null = null;
  let jobProjection: JobProjection | null = null;
  let jobStore: DocumentStore | null = null;
  let storeUnsubscribe: (() => void) | null = null;
  let jobSubscription: Subscription | null = null;
  let documentUnmount: Unmount | null = null;
  let disposed = false;

  function effectiveState(state: JobState): JobState {
    if (activeJob?.cancelRequested === true) {
      return state === "cancelled" ? "cancelled" : "cancelling";
    }
    return state;
  }

  function isTerminal(state: JobState): boolean {
    return state === "succeeded" || state === "failed" || state === "cancelled";
  }

  function setView(next: "input" | "document"): void {
    view = next;
    const showDocument = next === "document";
    inputView.hidden = showDocument;
    historyView.hidden = showDocument;
    jobCard.hidden = showDocument || activeJob === null;
    homeButton.hidden = !showDocument;
    documentRoot.hidden = !showDocument;
    // The overlays belong to the input surface only; switching to the result
    // document closes whichever one is open.
    hideOverlay();
  }

  /** Show one overlay at a time; a second click on the same overlay closes it. */
  function toggleOverlay(target: "glossary" | "history"): void {
    const glossarySection_ = glossarySection;
    const historySection_ = historySection;
    if (glossarySection_ === null && historySection_ === null) return;
    const showGlossary = target === "glossary";
    const section = showGlossary ? glossarySection_ : historySection_;
    const other = showGlossary ? historySection_ : glossarySection_;
    const wasOpen = section !== null && !section.hidden;
    if (section) section.hidden = wasOpen;
    if (other) other.hidden = true;
  }

  function hideOverlay(): void {
    if (glossarySection) glossarySection.hidden = true;
    if (historySection) historySection.hidden = true;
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

  function renderJobCard(projection: JobProjection | null): void {
    // A store patch can arrive with no job yet; the card that already reports a
    // failure must stay readable instead of blinking out of the page.
    if (projection === null && jobError.hidden) {
      if (activeJob === null) jobCard.hidden = true;
      return;
    }
    if (projection === null) return;
    if (activeJob === null) {
      jobCard.hidden = true;
      return;
    }
    const state = effectiveState(projection.state);
    jobCard.hidden = false;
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
    setView(view);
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
    documentUnmount = mountDocumentView({ root: documentRoot, ipc, store: jobStore });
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
    const message =
      error instanceof IpcCallError
        ? error.messageKey
        : error instanceof Error
          ? error.message
          : "任务失败";
    jobCard.hidden = false;
    jobCard.dataset["state"] = "failed";
    jobStateLabel.textContent = STATE_LABELS.failed;
    jobError.hidden = false;
    jobError.textContent = `失败：${message}`;
    cancelButton.hidden = true;
  }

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
    documentUnmount = mountDocumentView({ root: documentRoot, ipc, store });
    setView("document");
  }

  function renderHistory(items: readonly JobSummary[]): void {
    historyList.replaceChildren();
    for (const item of items.slice(0, 6)) {
      const li = document.createElement("li");
      li.setAttribute("data-testid", "history-item");
      li.dataset["state"] = item.state;
      li.dataset["jobId"] = item.id;
      if (item.document_id !== null) li.dataset["documentId"] = item.document_id;
      const state = document.createElement("span");
      state.className = "history-state";
      state.textContent = STATE_LABELS[item.state] ?? item.state;
      const excerpt = document.createElement("span");
      excerpt.className = "history-excerpt";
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
      const page = unwrap(await ipc.call("list_jobs", { limit: 6 }));
      renderHistory(page.items);
    } catch {
      historyList.replaceChildren();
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

  const runListener = () => void onRun();
  const cancelListener = () => void onCancel();
  const homeListener = () => onHome();
  const glossaryToggleListener = () => toggleOverlay("glossary");
  const historyToggleListener = () => toggleOverlay("history");
  runButton.addEventListener("click", runListener);
  cancelButton.addEventListener("click", cancelListener);
  homeButton.addEventListener("click", homeListener);
  historyList.addEventListener("click", onHistoryClick);
  glossaryOverlay?.addEventListener("click", glossaryToggleListener);
  historyPanel?.addEventListener("click", historyToggleListener);
  disposers.push(
    () => runButton.removeEventListener("click", runListener),
    () => cancelButton.removeEventListener("click", cancelListener),
    () => homeButton.removeEventListener("click", homeListener),
    () => historyList.removeEventListener("click", onHistoryClick),
    () => glossaryOverlay?.removeEventListener("click", glossaryToggleListener),
    () => historyPanel?.removeEventListener("click", historyToggleListener),
  );

  setView("input");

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
    root.textContent = "";
  };
}

const launcher: FeatureMount = {
  id: "launcher",
  version: 1,
  mount: (context) => mountLauncher(context as LauncherMountContext),
};

export default launcher;
