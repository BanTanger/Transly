/**
 * The reusable minimal result surface (T32). T21 mounts the same component in
 * the full document flow, so it owns only the result shape: original text,
 * translation, warnings, progress, cancel and close.
 *
 * A cancelled session never renders a success: the caller keeps the `cancelled`
 * latch and this view only renders what it is given. A failure keeps the
 * original image for comparison.
 */

import { dependencyHint, isModelComponent, messageText } from "../../app/messages";
import type { JobClock } from "../job-progress";
import { elapsedLabel, progressSummary, stepLabel } from "../job-progress";

export type QuickSurfacePhase =
  | "idle"
  | "needs_input"
  | "reading"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled";

export interface QuickSurfaceWarning {
  readonly code: string;
  readonly message: string;
}

export interface QuickSurfaceError {
  readonly code: string;
  readonly message_key: string;
  readonly retryable: boolean;
  /** The missing dependency's component name, when the failure named one. */
  readonly component: string | null;
}

export interface QuickSurfaceProgress {
  readonly state: string;
  readonly stage: string;
  readonly completed: number;
  readonly total: number | null;
  readonly unit: string;
  /** The Job's pipeline and start time; both come from a snapshot, never an event. */
  readonly pipeline: string;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface QuickSurfaceView {
  readonly phase: QuickSurfacePhase;
  /** `本地模型 · …` / `云端服务 · …`; empty when no engine can be named. */
  readonly engine: string;
  readonly originalText: string | null;
  readonly translationText: string | null;
  readonly imageUrl: string | null;
  readonly progress: QuickSurfaceProgress | null;
  readonly warnings: readonly QuickSurfaceWarning[];
  readonly blockedCount: number;
  readonly error: QuickSurfaceError | null;
  readonly cancelled: boolean;
  readonly canCancel: boolean;
  /** The selection could not be read; offer the explicit remedies. */
  readonly needsInput: boolean;
}

export interface QuickSurfaceActions {
  cancel(): void;
  close(): void;
  /** Explicit consent for one clipboard copy assist. */
  consentCopy(): void;
  openPreferences(): void;
}

export interface QuickSurfaceHandle {
  update(view: QuickSurfaceView): void;
  destroy(): void;
}

const PHASE_LABELS: Record<QuickSurfacePhase, string> = {
  idle: "准备中",
  needs_input: "需要输入",
  reading: "读取中",
  running: "处理中",
  succeeded: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

const STATE_LABELS: Record<string, string> = {
  queued: "排队中",
  running: "进行中",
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
  detect_text: "检测文字",
  ocr: "识别文字",
  segment: "分段",
  screen_keywords: "关键词检查",
  translate: "翻译中",
  polish_translation: "精修",
  export: "导出",
  cleanup: "收尾",
};

const WARNING_LABELS: Record<string, string> = {
  OCR_LOW_CONFIDENCE: "OCR 低置信度",
  KEYWORD_BLOCKED: "关键词拦截",
  SOURCE_FALLBACK: "使用原文",
  ASSET_MISSING: "资源缺失",
};

interface Remedy {
  readonly label: string;
  readonly message: string;
  readonly settings: boolean;
}

/** A failure the user can act on, with the exact next step. */
export function remedyFor(error: QuickSurfaceError | null): Remedy | null {
  if (error === null) return null;
  const key = error.message_key;
  if (error.code === "PERMISSION_DENIED" || key.startsWith("capture.permission")) {
    return { label: "打开设置授予权限", message: "需要系统权限", settings: true };
  }
  if (key === "capture.protected_content") {
    return { label: "打开设置", message: "密码框或高权限窗口不可读取", settings: true };
  }
  if (key === "capture.selection_unavailable" || key === "capture.clipboard_changed") {
    return { label: "打开设置", message: "无法读取选区，请改用复制或框选", settings: true };
  }
  if (key === "error.model_unavailable" || key === "stage.local_runtime_missing") {
    return { label: "打开设置安装模型", message: "本地模型不可用", settings: true };
  }
  if (key === "error.engine_unavailable") {
    return { label: "打开设置", message: "翻译引擎未就绪", settings: true };
  }
  if (error.code === "PROVIDER_DISABLED" || key === "error.cloud_credential_rejected") {
    return { label: "打开设置", message: messageText(key, error.code), settings: true };
  }
  if (error.code === "DEPENDENCY_MISSING") {
    const component = error.component;
    if (component === null || component === "") {
      return { label: "打开设置", message: messageText(key, error.code), settings: true };
    }
    // The same three buckets the launcher card uses: a media binary the user
    // installs, a runtime this build cannot supply, and a catalog model.
    if (isModelComponent(component)) {
      return { label: "打开设置安装模型", message: dependencyHint(component), settings: true };
    }
    return { label: "安装后重新运行", message: dependencyHint(component), settings: false };
  }
  if (key === "quick_result.region_required") {
    return { label: "使用截图快捷键框选", message: "需要先框选截图区域", settings: false };
  }
  if (key === "quick_result.ocr_empty" || key === "quick_result.ocr_result_missing") {
    return { label: "打开设置", message: "未识别到文字，已保留原图", settings: true };
  }
  return error.retryable
    ? { label: "重试", message: messageText(key, error.code), settings: false }
    : null;
}

const TERMINAL_JOB_STATES: ReadonlySet<string> = new Set<string>(["succeeded", "failed", "cancelled"]);

/**
 * The same information set as the launcher card: state, pipeline step, stage
 * and count. Elapsed time follows in its own node so the timer can advance it
 * without repainting this line.
 */
function progressLabel(progress: QuickSurfaceProgress | null): string {
  if (progress === null) return "";
  const parts = [
    STATE_LABELS[progress.state] ?? progress.state,
    stepLabel(progress.pipeline, progress.stage),
    STAGE_LABELS[progress.stage] ?? progress.stage,
    progressSummary(progress),
  ];
  return parts.filter((part) => part !== "").join(" · ");
}

export function mountQuickResult(options: {
  root: HTMLElement;
  actions: QuickSurfaceActions;
}): QuickSurfaceHandle {
  const { root, actions } = options;
  root.textContent = "";

  const surface = document.createElement("article");
  surface.className = "quick-result";
  surface.setAttribute("data-testid", "quick-result");
  surface.setAttribute("role", "dialog");
  surface.setAttribute("aria-label", "划词结果");

  const header = document.createElement("header");
  header.className = "quick-result-header";
  const heading = document.createElement("h1");
  heading.className = "quick-result-title";
  heading.textContent = "Transly";
  const phaseLabel = document.createElement("span");
  phaseLabel.className = "quick-result-phase";
  phaseLabel.setAttribute("data-testid", "quick-result-phase");
  const closeButton = document.createElement("button");
  closeButton.type = "button";
  closeButton.className = "quick-result-close";
  closeButton.setAttribute("data-testid", "quick-result-close");
  closeButton.setAttribute("aria-label", "关闭");
  closeButton.textContent = "×";
  closeButton.addEventListener("click", () => actions.close());
  header.append(heading, phaseLabel, closeButton);

  const progressLine = document.createElement("p");
  progressLine.className = "quick-result-progress";
  progressLine.setAttribute("data-testid", "quick-result-progress");
  progressLine.hidden = true;
  const progressSummaryNode = document.createElement("span");
  const progressElapsed = document.createElement("span");
  progressElapsed.setAttribute("data-testid", "quick-result-elapsed");
  progressElapsed.setAttribute("role", "timer");
  progressLine.append(progressSummaryNode, progressElapsed);

  const progressBar = document.createElement("div");
  progressBar.className = "quick-result-bar";
  progressBar.setAttribute("data-testid", "quick-result-bar");
  progressBar.setAttribute("role", "progressbar");
  progressBar.setAttribute("aria-valuemin", "0");
  const progressFill = document.createElement("span");
  progressBar.append(progressFill);
  progressBar.hidden = true;

  const engineLabel = document.createElement("p");
  engineLabel.className = "quick-result-engine";
  engineLabel.setAttribute("data-testid", "quick-result-engine");
  engineLabel.hidden = true;

  const errorBlock = document.createElement("section");
  errorBlock.className = "quick-result-error";
  errorBlock.setAttribute("data-testid", "quick-result-error");
  errorBlock.hidden = true;
  const errorText = document.createElement("p");
  const remedyButton = document.createElement("button");
  remedyButton.type = "button";
  remedyButton.setAttribute("data-testid", "quick-result-remedy");
  errorBlock.append(errorText, remedyButton);

  const image = document.createElement("img");
  image.className = "quick-result-image";
  image.setAttribute("data-testid", "quick-result-image");
  image.alt = "原图";
  image.hidden = true;

  const original = document.createElement("section");
  original.className = "quick-result-original";
  original.setAttribute("data-testid", "quick-result-original");
  original.hidden = true;
  const originalLabel = document.createElement("p");
  originalLabel.className = "quick-result-label";
  originalLabel.textContent = "原文";
  const originalText = document.createElement("p");
  originalText.className = "quick-result-original-text";
  original.append(originalLabel, originalText);

  const translation = document.createElement("section");
  translation.className = "quick-result-translation";
  translation.setAttribute("data-testid", "quick-result-translation");
  translation.hidden = true;
  const translationLabel = document.createElement("p");
  translationLabel.className = "quick-result-label";
  translationLabel.textContent = "译文";
  const translationText = document.createElement("p");
  translationText.className = "quick-result-translation-text";
  translation.append(translationLabel, translationText);

  const blockedNote = document.createElement("p");
  blockedNote.className = "quick-result-blocked";
  blockedNote.setAttribute("data-testid", "quick-result-blocked");
  blockedNote.hidden = true;

  const warningList = document.createElement("ul");
  warningList.className = "quick-result-warnings";
  warningList.setAttribute("data-testid", "quick-result-warnings");
  warningList.hidden = true;

  const remedies = document.createElement("section");
  remedies.className = "quick-result-remedies";
  remedies.setAttribute("data-testid", "quick-result-remedies");
  remedies.hidden = true;
  const copyButton = document.createElement("button");
  copyButton.type = "button";
  copyButton.setAttribute("data-testid", "quick-result-copy");
  copyButton.textContent = "同意复制读取";
  copyButton.addEventListener("click", () => {
    copyButton.disabled = true;
    actions.consentCopy();
  });
  const ocrHint = document.createElement("p");
  ocrHint.className = "quick-result-ocr-hint";
  ocrHint.setAttribute("data-testid", "quick-result-ocr-hint");
  ocrHint.textContent = "或使用截图快捷键框选后识别";
  remedies.append(copyButton, ocrHint);

  const cancelledNote = document.createElement("p");
  cancelledNote.className = "quick-result-cancelled";
  cancelledNote.setAttribute("data-testid", "quick-result-cancelled");
  cancelledNote.hidden = true;
  cancelledNote.textContent = "已取消，迟到的结果不会显示为完成";

  const footer = document.createElement("footer");
  footer.className = "quick-result-actions";
  const cancelButton = document.createElement("button");
  cancelButton.type = "button";
  cancelButton.setAttribute("data-testid", "quick-result-cancel");
  cancelButton.textContent = "取消";
  cancelButton.addEventListener("click", () => actions.cancel());
  footer.append(cancelButton);

  surface.append(
    header,
    progressLine,
    progressBar,
    engineLabel,
    errorBlock,
    cancelledNote,
    image,
    original,
    translation,
    blockedNote,
    warningList,
    remedies,
    footer,
  );
  const dispose = bindThemeSelector(surface);
  root.append(surface);

  let summaryText = "";
  let clock: JobClock | null = null;

  /** The timer writes this one span; the rest of the surface is untouched. */
  function paintElapsed(): void {
    const elapsed = clock === null ? "" : elapsedLabel(clock, Date.now());
    const next = elapsed === "" ? "" : summaryText === "" ? elapsed : ` · ${elapsed}`;
    if (progressElapsed.textContent !== next) progressElapsed.textContent = next;
  }

  const elapsedTimer = window.setInterval(paintElapsed, 1000);

  function update(view: QuickSurfaceView): void {
    surface.dataset["phase"] = view.phase;
    surface.dataset["cancelled"] = String(view.cancelled);
    phaseLabel.textContent = PHASE_LABELS[view.phase] ?? view.phase;
    phaseLabel.dataset["phase"] = view.phase;

    const progress = progressLabel(view.progress);
    // `succeeded` and `cancelled` drop the state text and the count, but the
    // elapsed total stays: issue #74 keeps a finished Job's duration visible,
    // frozen at `updated_at - created_at`.
    const hideSummary =
      progress === "" || view.phase === "succeeded" || view.phase === "cancelled";
    summaryText = hideSummary ? "" : progress;
    progressSummaryNode.textContent = summaryText;
    clock =
      view.progress === null
        ? null
        : {
            createdAt: view.progress.createdAt,
            updatedAt: view.progress.updatedAt,
            terminal:
              TERMINAL_JOB_STATES.has(view.progress.state) ||
              view.phase === "succeeded" ||
              view.phase === "cancelled",
          };
    progressLine.hidden =
      summaryText === "" && (clock === null || elapsedLabel(clock, Date.now()) === "");
    paintElapsed();

    engineLabel.textContent = view.engine;
    engineLabel.hidden = view.engine === "";

    // The bar answers "is it moving?" even before a stage knows its total.
    const total = view.progress?.total ?? null;
    const waiting =
      view.progress !== null &&
      (view.phase === "idle" ||
        view.phase === "reading" ||
        view.phase === "needs_input" ||
        view.phase === "running");
    if (!waiting) {
      progressBar.hidden = true;
      progressBar.removeAttribute("data-indeterminate");
      progressBar.removeAttribute("aria-valuenow");
      progressBar.removeAttribute("aria-valuemax");
      progressBar.removeAttribute("aria-valuetext");
      progressFill.style.transform = "scaleX(0)";
    } else if (total !== null && total > 0) {
      const ratio = Math.min(1, Math.max(0, (view.progress?.completed ?? 0) / total));
      progressBar.hidden = false;
      progressBar.removeAttribute("data-indeterminate");
      progressFill.style.transform = `scaleX(${ratio})`;
      progressBar.setAttribute("aria-valuenow", String(view.progress?.completed ?? 0));
      progressBar.setAttribute("aria-valuemax", String(total));
      progressBar.setAttribute("aria-valuetext", `${Math.round(ratio * 100)}%`);
    } else {
      progressBar.hidden = false;
      progressBar.setAttribute("data-indeterminate", "true");
      progressBar.removeAttribute("aria-valuenow");
      progressBar.removeAttribute("aria-valuemax");
      progressBar.setAttribute("aria-valuetext", "正在执行，进度未知");
      progressFill.style.transform = "scaleX(0)";
    }

    const remedy = remedyFor(view.error);
    errorBlock.hidden = view.error === null;
    errorText.textContent =
      view.error === null ? "" : `${remedy?.message ?? view.error.message_key}（${view.error.code}）`;
    remedyButton.hidden = remedy === null;
    remedyButton.textContent = remedy?.label ?? "";
    remedyButton.dataset["settings"] = remedy?.settings === true ? "true" : "false";

    image.hidden = view.imageUrl === null;
    if (view.imageUrl !== null) image.src = view.imageUrl;

    original.hidden = view.originalText === null;
    originalText.textContent = view.originalText ?? "";

    // Never claim a translation when the session is cancelled or failed.
    const showTranslation =
      view.translationText !== null &&
      view.translationText !== "" &&
      !view.cancelled &&
      view.phase !== "failed";
    translation.hidden = !showTranslation;
    translationText.textContent = showTranslation ? (view.translationText ?? "") : "";

    blockedNote.hidden = view.blockedCount === 0;
    if (view.blockedCount > 0) {
      blockedNote.textContent = `${view.blockedCount} 段命中关键词拦截，保留原文，未全部翻译`;
    }

    warningList.textContent = "";
    warningList.hidden = view.warnings.length === 0;
    for (const warning of view.warnings) {
      const item = document.createElement("li");
      item.setAttribute("data-testid", "quick-result-warning");
      item.dataset["code"] = warning.code;
      const name = WARNING_LABELS[warning.code] ?? warning.code;
      item.textContent = warning.message === "" ? name : `${name}：${warning.message}`;
      warningList.append(item);
    }

    remedies.hidden = !view.needsInput;
    copyButton.disabled = !view.needsInput || view.phase === "cancelled";

    cancelledNote.hidden = !view.cancelled;
    cancelButton.hidden =
      !view.canCancel ||
      view.phase === "succeeded" ||
      view.phase === "failed" ||
      view.phase === "cancelled";
  }

  function destroy(): void {
    window.clearInterval(elapsedTimer);
    dispose();
    root.textContent = "";
  }

  return { update, destroy };
}

/** Follow the theme of the window root; the component defines no color. */
function bindThemeSelector(surface: HTMLElement): () => void {
  const root = document.documentElement;
  const sync = (): void => {
    const theme = root.dataset["theme"];
    if (theme !== undefined) surface.dataset["theme"] = theme;
  };
  sync();
  const observer = new MutationObserver(sync);
  observer.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
  return () => observer.disconnect();
}
