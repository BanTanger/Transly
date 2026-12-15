/**
 * The launcher surface: a home view and a per-mode workspace.
 *
 * The home is input-first: a large question, a 760px composer, the six input
 * modes, the full translation-task list and the keyboard hints. Clicking a mode
 * chip or a task row opens the workspace for that mode: a left task rail
 * (grouped today/earlier), a center that shows one of the six create panels,
 * the live Job card or the result document, and a right rail that picks the
 * target language for new tasks and the current task's language pair.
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
import { applyTheme, watchTheme } from "../../app/theme";
import { linkTargetOf, normalizeVideoLink, type UrlTarget } from "../../app/link-target";
import type { OverlaySpec } from "../../app/launcher-overlays";
import type { JobProjection } from "../../app/store/job-projection";
import { applyJobEvent, projectJobSnapshot } from "../../app/store/job-projection";
import type { JobClock } from "../../components/job-progress";
import {
  elapsedLabel,
  engineLabel,
  estimatedRemainingSeconds,
  formatProgress,
  pipelineStages,
  progressPercent,
  progressSummary,
  type PipelineStepEntry,
  type ProgressSample,
  type StepStatus,
} from "../../components/job-progress";
import { DocumentStore } from "../../app/store/document-store";
import { newId } from "../../ipc/ids";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type { LicenseDeclaration } from "../../ipc/models-client";
import type { SourceClient, SourceFailure } from "../../ipc/source-client";
import type { DiagnosticsClient, LogEntry, LogPage } from "../../ipc/diagnostics-client";
import { jobLogReport } from "./job-log-report";
import type { ActivityLog } from "../../app/activity";
import type { UpdateReport } from "../../ipc/update-client";
import { progressText, watchUpdateProgress } from "../../ipc/update-client";
import type { Subscription } from "../../ipc/subscription";
import type {
  BBox,
  DocumentKind,
  DocumentSummary,
  JobEvent,
  JobError,
  JobState,
  JobSummary,
  ModelDownloadConsent,
  ModelInstallError,
  Pipeline,
  ProviderProfile,
  Settings,
} from "../../generated/types";
import { mountDocumentView } from "../../components/document/doc-view";
import {
  QUICK_LANGUAGES,
  SOURCE_LANGUAGES,
  TARGET_LANGUAGES,
  languageLabel,
  shortLanguage,
} from "../../app/languages";

import "./launcher.css";
import {
  dependencyHint,
  errorText as ipcErrorText,
  isModelComponent,
  messageText,
} from "../../app/messages";
import { renderMarkdown } from "../../app/markdown";

/**
 * The launcher's widened mount context (T23). The frozen v1 `MountContext`
 * carries no overlay wiring; the host composes the glossary and history
 * overlays in the app layer and passes their descriptors as `overlays`.
 * `sources` and `speechRoot` arrive through the same context.
 */
export interface LauncherMountContext extends MountContext {
  readonly overlays?: readonly OverlaySpec[];
  /** Diagnostic log read/reveal. A build without it shows an actionable note. */
  readonly diagnostics?: DiagnosticsClient;
  /** The click/command audit log, used to find the action behind a Job. */
  readonly activity?: ActivityLog;
}

type ModeId = "subtitle" | "audio" | "link" | "image" | "speech" | "screen" | "video";

/** `view` decides home vs workspace; only one is ever visible. */
type View = "home" | "workspace";

/** `center` only means something in the workspace: exactly one surface shows. */
type Center = "empty" | "create" | "job" | "document";

interface ModeSpec {
  readonly id: ModeId;
  readonly label: string;
}

const MODES: readonly ModeSpec[] = [
  { id: "subtitle", label: "字幕" },
  { id: "audio", label: "音频" },
  { id: "link", label: "链接" },
  { id: "image", label: "图片" },
  { id: "speech", label: "语音" },
  { id: "screen", label: "屏幕" },
  { id: "video", label: "视频" },
];

/**
 * One mode owns one Job pipeline. `list_jobs` reports the pipeline and the
 * document kind, so a mode group is filtered locally instead of asking the
 * backend for a second command.
 */
const MODE_PIPELINE: Record<ModeId, Pipeline> = {
  subtitle: "subtitle",
  audio: "audio",
  link: "web_link",
  image: "capture",
  speech: "speech",
  screen: "capture",
  video: "video_link",
};

/** Dropped files map to the same Job creators as the pickers. */
type DroppedKind = "subtitle" | "audio" | "video" | "image" | "pdf";

const DROP_KIND: Readonly<Record<string, DroppedKind>> = {
  srt: "subtitle",
  mp3: "audio",
  wav: "audio",
  m4a: "audio",
  aac: "audio",
  flac: "audio",
  ogg: "audio",
  opus: "audio",
  mp4: "video",
  mov: "video",
  m4v: "video",
  mkv: "video",
  webm: "video",
  avi: "video",
  png: "image",
  jpg: "image",
  jpeg: "image",
  webp: "image",
  bmp: "image",
  tif: "image",
  tiff: "image",
  gif: "image",
  avif: "image",
  heic: "image",
  heif: "image",
  pdf: "pdf",
};

const KIND_MODE: Partial<Record<DocumentKind, ModeId>> = {
  subtitle: "subtitle",
  audio: "audio",
  web: "link",
  speech: "speech",
  video: "video",
  image: "image",
  comic: "image",
  pdf: "image",
  text: "link",
};

/** Header actions and mode chips draw inline line icons; the paths live here. */
const ICON_PATHS = {
  clock: '<circle cx="8" cy="8" r="6"/><path d="M8 4.6v3.8l2.4 1.4"/>',
  sliders:
    '<path d="M2.5 4h2.6M7.4 4h6.1M2.5 8h6.6M11.9 8h1.6M2.5 12h1.1M6.4 12h7.1"/><circle cx="6" cy="4" r="1.6"/><circle cx="10.5" cy="8" r="1.6"/><circle cx="5" cy="12" r="1.6"/>',
  captions:
    '<rect x="1.8" y="3.2" width="12.4" height="9.6" rx="2"/><path d="M4.6 6.6h2.2M4.6 9.4h4.8"/>',
  audio: '<path d="M2 7v2M5 4.8v6.4M8 6.4v3.2M11 3.4v9.2M14 6.6v2.8"/>',
  link: '<path d="M6.2 9.8l3.6-3.6"/><path d="M7.4 4.8l.7-.7a2.6 2.6 0 013.7 3.7l-.7.7"/><path d="M8.6 11.2l-.7.7a2.6 2.6 0 01-3.7-3.7l.7-.7"/>',
  speech:
    '<rect x="6" y="2.4" width="4" height="7" rx="2"/><path d="M3.8 7.8a4.2 4.2 0 008.4 0M8 12v1.8"/>',
  screen:
    '<rect x="1.8" y="2.8" width="12.4" height="9" rx="1.6"/><path d="M5.6 14h4.8M8 11.8V14"/>',
  image:
    '<rect x="1.8" y="3" width="12.4" height="10" rx="1.6"/><circle cx="5.6" cy="6.4" r="1.2"/><path d="M2.4 12.2l3.4-3.4 2.2 2.2 2.8-3.6 2.8 4.8"/>',
  video: '<rect x="1.8" y="3.4" width="9.2" height="9.2" rx="2"/><path d="M11 7l3.2-1.8v5.6L11 9z"/>',
  pause: '<path d="M6 3.5v9M10 3.5v9"/>',
  play: '<path d="M5.5 3.2l7.2 4.8-7.2 4.8z"/>',
  refresh:
    '<path d="M13 8a5 5 0 1 1-1.46-3.54"/><path d="M13 2.8v2.7h-2.7"/>',
  trash:
    '<path d="M3.5 4.5h9M6.5 4.5V3h3v1.5M5 4.5l.55 8h4.9l.55-8"/>',
  drop: '<path d="M8 2.4v8.2M4.7 7.4L8 10.7l3.3-3.3M3 13.4h10"/>',
  panelRight:
    '<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M10 3v10"/><path d="M5.2 8h2.4"/>',
  panelLeft:
    '<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M6 3v10"/><path d="M8.4 8h2.4"/>',
  chevronLeft: '<path d="M9.8 3.6 5.4 8l4.4 4.4"/>',
  chevronRight: '<path d="M6.2 3.6 10.6 8l-4.4 4.4"/>',
} as const;

type IconName = keyof typeof ICON_PATHS;

/** The task rows and the mode chips use the same icon for one mode. */
const MODE_ICON_NAME: Record<ModeId, IconName> = {
  subtitle: "captions",
  audio: "audio",
  link: "link",
  image: "image",
  speech: "speech",
  screen: "screen",
  video: "video",
};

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
  "image",
  "screen",
  "video",
]);

/** The three quick languages the right rail offers for either side. */
const QUICK_LANG_VALUES = QUICK_LANGUAGES.map((language) => language.value);

interface FeatureEntry {
  readonly label: string;
  readonly detail: string;
  readonly status: "ready" | "gap";
}

const FEATURE_GROUPS: readonly { readonly title: string; readonly items: readonly FeatureEntry[] }[] = [
  {
    title: "翻译",
    items: [
      { label: "文本", detail: "输入一句话或一段文字，直接翻译。", status: "ready" },
      { label: "字幕文件", detail: "SRT 按原时间轴翻译。", status: "ready" },
      {
        label: "视频 / 硬字幕 OCR",
        detail: "视频链接或本地文件；含硬字幕时自动做字幕条 OCR。",
        status: "ready",
      },
      { label: "音频", detail: "本地音频 VAD、ASR，再翻译。", status: "ready" },
      { label: "网页链接", detail: "抓取正文并翻译。", status: "ready" },
      { label: "语音", detail: "系统声音或麦克风转写。", status: "ready" },
      { label: "截图 OCR", detail: "框选屏幕区域，识别文字后翻译。", status: "ready" },
      { label: "图片 / 漫画 OCR", detail: "本地图片、图片链接或漫画页面，识别后翻译。", status: "ready" },
      { label: "PDF", detail: "页面渲染、OCR，再翻译。", status: "ready" },
    ],
  },
  {
    title: "任务",
    items: [
      { label: "暂停 / 继续", detail: "右栏按钮；继续从已保存的检查点重跑。", status: "ready" },
      { label: "重新翻译", detail: "对已有文档按当前语言对重跑一次。", status: "ready" },
      { label: "删除任务", detail: "右栏按钮或任务行双指右滑；只从列表移除。", status: "ready" },
      { label: "导出", detail: "结果文档导出 SRT / ASS / VTT / JSON。", status: "ready" },
      { label: "检查器", detail: "逐段查看原文、译文与修订。", status: "ready" },
    ],
  },
  {
    title: "已实现但未接入",
    items: [
      { label: "词汇表", detail: "后端术语表命令完整，界面暂无入口。", status: "gap" },
      { label: "配置导入", detail: "便携设置导入命令完整，界面暂无入口。", status: "gap" },
      { label: "视频合规声明", detail: "视频下载前的声明已实现，界面暂无入口。", status: "gap" },
      { label: "任务警告", detail: "后端 list_job_warnings 已实现，界面暂无入口。", status: "gap" },
      { label: "独立文档窗口", detail: "后端可打开，当前只在内嵌视图显示。", status: "gap" },
    ],
  },
];

const STATE_LABELS: Record<JobState, string> = {
  queued: "排队中",
  running: "运行中",
  waiting_resource: "等待资源",
  waiting_input: "等待输入",
  interrupted: "已中断",
  cancelling: "暂停中",
  succeeded: "已成功",
  failed: "失败",
  cancelled: "已暂停",
};

const STAGE_LABELS: Record<string, string> = {
  ingest: "接收",
  resolve_link: "解析链接",
  extract_web: "提取正文",
  fetch_images: "获取配图",
  select_subtitle: "选择字幕",
  download_subtitle: "下载字幕",
  parse_subtitle: "解析字幕",
  probe_media: "探测媒体",
  extract_bitmap_subtitle: "提取图形字幕",
  ocr_bitmap_subtitle: "识别图形字幕",
  detect_region: "检测字幕区域",
  sample_frames: "抽帧",
  ocr_hardsub: "识别硬字幕",
  download_audio: "下载音频",
  extract_audio: "提取音频",
  merge_cues: "合并字幕",
  capture_input: "接收输入",
  capture_audio: "录制音频",
  vad: "语音检测",
  transcribe: "转写",
  render_pages: "渲染页面",
  detect_text: "检测文字",
  ocr: "识别文字",
  segment: "分段",
  screen_keywords: "关键词筛查",
  translate: "翻译中",
  polish_translation: "精修",
  repair_image: "修复配图",
  typeset: "排版",
  reflow_subtitles: "重排字幕",
  export: "导出",
  cleanup: "清理",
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

/** One stroke icon parsed from the static path map; 16px unless a chip asks smaller. */
function icon(name: IconName, size = 16): SVGSVGElement {
  const host = document.createElement("span");
  host.innerHTML = `<svg viewBox="0 0 16 16" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" aria-hidden="true">${ICON_PATHS[name]}</svg>`;
  return host.firstElementChild as SVGSVGElement;
}

/** Provider failures the launcher fixes with a settings visit, not a stage retry. */
const PROVIDER_CONFIG_KEYS: ReadonlySet<string> = new Set([
  "provider.cloud_disabled",
  "error.provider_unselected",
  "error.provider_disabled",
  "error.provider_missing_secret",
  "error.cloud_credential_rejected",
]);

const REIMPORT_HINT = `${messageText("job.source_reacquire_required", "SOURCE_UNAVAILABLE")}。重新导入会创建新任务。`;

const RECOVERY_CONTROLS = {
  resume: { label: "继续任务", icon: "play" },
  reimport: { label: "重新导入", icon: "link" },
  open_settings: { label: "设置云端服务", icon: "sliders" },
  details: { label: "查看安装方法", icon: "drop" },
} as const;

type RecoveryAction = keyof typeof RECOVERY_CONTROLS;

type RecoveryJob = Pick<JobSummary, "pipeline" | "error" | "state" | "generation">;

function modelAction(job: RecoveryJob): ModelDownloadConsent | ModelInstallError | null {
  const details = job.error?.details;
  if (details?.model_install_error != null) return details.model_install_error;
  const consent = details?.model_download;
  return job.state === "interrupted" && consent?.decision === "pending" && consent.generation === job.generation
    ? consent : null;
}

function recoveryActions(job: RecoveryJob): RecoveryAction[] {
  if (modelAction(job) !== null) return ["details"];
  const { pipeline, error } = job;
  const actions: RecoveryAction[] = [];
  if (pipeline === "video_link" || pipeline === "web_link") actions.push("reimport");
  if (error !== null && PROVIDER_CONFIG_KEYS.has(error.message_key)) actions.push("open_settings");
  else if (error?.code === "DEPENDENCY_MISSING") actions.push("details");
  if (actions.length === 0) actions.push("resume");
  return actions;
}

function isProviderSetupError(error: unknown): boolean {
  return error instanceof IpcCallError && PROVIDER_CONFIG_KEYS.has(error.messageKey);
}

function errorLabel(error: JobError): string {
  return messageText(error.message_key, error.code);
}

function errorText(error: unknown): string {
  if (error instanceof IpcCallError) return messageText(error.messageKey, error.code);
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

/** Newest first by `updated_at`; the backend orders the same way. */
function newestFirst(left: JobSummary, right: JobSummary): number {
  return right.updated_at.localeCompare(left.updated_at);
}

/** Local calendar day, so the 今天 / 更早 split matches what the user sees. */
function isToday(job: JobSummary): boolean {
  const date = new Date(job.updated_at);
  const now = new Date();
  return (
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate()
  );
}

export function mountLauncher(context: LauncherMountContext): Unmount {
  const { root, ipc, settings } = context;
  const sources: SourceClient | undefined = context.sources;
  const edits = context.edits;
  const diagnostics = context.diagnostics;
  const activityLog = context.activity;
  const disposers: Unmount[] = [];
  root.textContent = "";
  root.dataset["feature"] = "launcher";

  const shell = element("div", "launcher");
  shell.dataset["view"] = "home";

  // --- title bar: app name, then global actions. The wordmark is the home
  // control, matching the macOS swipe-back gesture rather than a button.
  // macOS traffic lights sit in the 80px gutter the CSS reserves. ---
  const header = element("header", "launcher-header");
  // Tauri's injected drag script drags this window on mousedown and toggles
  // maximize on a double click (macOS on mouseup), so the title bar a person
  // sees is the title bar the OS would give them. `deep` lets the empty header
  // area count; buttons and the wordmark stay clickable.
  header.setAttribute("data-tauri-drag-region", "deep");
  const titlebarLabel = element("div", "launcher-titlebar-label");
  titlebarLabel.setAttribute("role", "button");
  titlebarLabel.setAttribute("tabindex", "0");
  titlebarLabel.setAttribute("aria-label", "返回首页");
  titlebarLabel.setAttribute("data-testid", "launcher-wordmark");
  titlebarLabel.title = "返回首页";
  titlebarLabel.append(element("span", "launcher-appname", "Transly 译界"));
  const headerActions = element("div", "launcher-actions");
  const barButton = element("button", "launcher-icon-button");
  barButton.type = "button";
  barButton.setAttribute("data-testid", "launcher-subtitle-bar");
  barButton.setAttribute("aria-label", "字幕条");
  barButton.title = "字幕条（悬浮字幕）";
  barButton.append(icon("captions"));
  barButton.hidden = context.speech === undefined;
  const historyButton = element("button", "launcher-icon-button");
  historyButton.type = "button";
  historyButton.setAttribute("data-testid", "launcher-history");
  historyButton.setAttribute("aria-label", "历史");
  historyButton.title = "历史（⌘J）";
  historyButton.append(icon("clock"));
  historyButton.hidden = true;
  const railToggle = element("button", "launcher-icon-button");
  railToggle.type = "button";
  railToggle.setAttribute("data-testid", "launcher-rail-toggle");
  railToggle.setAttribute("aria-label", "收起侧边栏");
  railToggle.title = "收起侧边栏";
  railToggle.setAttribute("aria-pressed", "false");
  railToggle.append(icon("panelRight"));
  railToggle.hidden = true;
  const settingsButton = element("button", "launcher-icon-button");
  settingsButton.type = "button";
  settingsButton.setAttribute("data-testid", "launcher-settings");
  settingsButton.setAttribute("aria-label", "设置");
  settingsButton.title = "设置（⌘,）";
  settingsButton.append(icon("sliders"));
  headerActions.append(barButton, historyButton, railToggle, settingsButton);
  header.append(titlebarLabel, headerActions);

  // --- home surface: centered hero + composer, seven modes, task list, hints ---
  const homeView = element("div", "launcher-home");
  const hero = element("div", "launcher-hero");
  const heading = element("h1", "launcher-title", "要翻什么？");
  const lede = element("p", "launcher-lede", "粘贴链接、拖入文件或图片，或直接说一句话。");
  hero.append(heading, lede);

  // Composer: one 62px line — a decorative "+", the input, and the ⌘↵ submit.
  const inputView = element("div", "launcher-input");
  const composerPlus = element("span", "launcher-input-plus", "+");
  composerPlus.setAttribute("aria-hidden", "true");
  const textarea = element("textarea", "launcher-input-field");
  textarea.setAttribute("data-testid", "launcher-text");
  textarea.setAttribute("aria-label", "要翻译的文本");
  textarea.placeholder = "粘贴链接、拖入文件，或按住说话";
  textarea.rows = 1;
  const runButton = element("button", "launcher-input-submit");
  runButton.type = "button";
  runButton.setAttribute("data-testid", "launcher-run");
  runButton.setAttribute("aria-label", "开始翻译");
  runButton.append(element("kbd", undefined, "⌘↵"));
  inputView.append(composerPlus, textarea, runButton);
  const inputError = element("p", "launcher-error");
  inputError.hidden = true;
  const linkLabels = { image: "图片（OCR）", web: "网页", video: "视频或音频" };
  const previewRow = element("div", "launcher-row");
  previewRow.hidden = true;
  previewRow.dataset["testid"] = "link-preview";
  const previewLabel = element("span", "launcher-note");
  previewLabel.setAttribute("role", "status");
  const previewSelect = element("select", "models-select");
  previewSelect.setAttribute("aria-label", "选择链接处理方式");
  previewSelect.dataset["testid"] = "link-target";
  for (const [value, label] of Object.entries(linkLabels)) {
    const option = element("option", undefined, label);
    option.value = value;
    previewSelect.append(option);
  }
  const confirmLink = element("button", "launcher-primary", "开始翻译");
  confirmLink.type = "button";
  confirmLink.dataset["testid"] = "link-confirm";
  previewRow.append(previewLabel, previewSelect, confirmLink);
  type LinkInput = HTMLTextAreaElement | HTMLInputElement;
  let preview: { input: LinkInput; url: string; requestId: string } | null = null;
  let previewRevision = 0;

  function clearLinkPreview(): void {
    previewRevision++;
    preview = null;
    previewRow.hidden = true;
    linkActions.hidden = false;
  }

  // The native drag target: one full-window sheet that fades in on drag enter.
  // It is inert to pointer events so the OS keeps the drag session.
  const dropHint = element("div", "launcher-drop-hint");
  dropHint.setAttribute("aria-hidden", "true");
  const dropHintIcon = element("span", "launcher-drop-hint-icon");
  dropHintIcon.append(icon("drop", 22));
  dropHint.append(
    dropHintIcon,
    element("strong", "launcher-drop-hint-title", "松开开始翻译"),
    element("span", "launcher-drop-hint-detail", "SRT · 音频 · 视频 · 图片 · PDF · 链接 · 文本"),
  );

  // --- seven mode chips, one row ---
  const modes = element("div", "launcher-modes");
  modes.setAttribute("role", "group");
  modes.setAttribute("aria-label", "输入来源");
  const modeButtons = new Map<ModeId, HTMLButtonElement>();
  const modeSections = new Map<ModeId, HTMLElement>();
  const unavailableReason = (mode: ModeId): string | undefined =>
    BACKED_BY_SOURCES.has(mode) && sources === undefined ? "接入中" : undefined;
  for (const mode of MODES) {
    const button = element("button", "launcher-mode");
    button.type = "button";
    button.dataset["mode"] = mode.id;
    button.setAttribute("data-testid", `mode-${mode.id}`);
    // The icon is an element, then the plain label, so the button's textContent
    // stays exactly the label the E2E contract asserts.
    button.append(icon(MODE_ICON_NAME[mode.id], 15), document.createTextNode(mode.label));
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

  // --- home task list: every known Job, newest first ---
  const homeTasks = element("section", "launcher-tasks");
  const tasksHead = element("div", "launcher-tasks-head");
  const tasksCount = element("span", "launcher-tasks-count");
  tasksHead.append(element("h2", "launcher-tasks-title", "翻译任务"), tasksCount);
  const homeList = element("ul", "launcher-task-list");
  homeList.setAttribute("data-testid", "home-task-list");
  const homeEmpty = element(
    "p",
    "launcher-tasks-empty",
    "还没有翻译任务。粘贴链接、拖入文件，或点「图片」做 OCR。",
  );
  homeTasks.append(tasksHead, homeList, homeEmpty);

  /** One optional file source: picking a path never starts a Job by itself. */
  function fileSource(
    mode: ModeId,
    label: string,
  ): { row: HTMLElement; pick: HTMLButtonElement; chosen: HTMLSpanElement } {
    const row = element("div", "launcher-source");
    const pick = element("button", "launcher-dropzone");
    pick.type = "button";
    pick.setAttribute("data-testid", `${mode}-pick`);
    const icon = element("span", "launcher-dropzone-icon", "⇪");
    icon.setAttribute("aria-hidden", "true");
    pick.append(icon, element("span", undefined, label));
    const chosen = element("span", "launcher-source-name", "未选择文件");
    chosen.setAttribute("data-testid", `${mode}-source`);
    row.append(pick, chosen);
    return { row, pick, chosen };
  }

  const pendingPath: Partial<Record<ModeId, string>> = {};
  /** Local image or PDF chosen in 图片 mode; URL field clears this. */
  let pendingImage: { kind: "image" | "pdf"; path: string } | null = null;

  // --- mode panels (one open at a time in the workspace center) ---
  const subtitlePanel = element("section", "launcher-mode-panel");
  subtitlePanel.dataset["mode"] = "subtitle";
  subtitlePanel.setAttribute("data-testid", "mode-panel-subtitle");
  subtitlePanel.hidden = true;
  const subtitleStatus = element("p", "launcher-status");
  subtitleStatus.setAttribute("data-testid", "subtitle-status");
  subtitleStatus.setAttribute("role", "status");
  const subtitleFile = fileSource("subtitle", "选择 .srt 文件（可选）");
  const subtitleRun = element("button", "launcher-primary", "开始翻译");
  subtitleRun.type = "button";
  subtitleRun.setAttribute("data-testid", "subtitle-run");
  subtitleRun.disabled = true;
  subtitlePanel.append(
    element("h2", "launcher-section-title", "字幕"),
    element("p", "launcher-note", "可先挑一个 .srt 文件，再提交翻译；译文按原时间轴排好。"),
    subtitleFile.row,
    subtitleRun,
    subtitleStatus,
  );

  const audioPanel = element("section", "launcher-mode-panel");
  audioPanel.dataset["mode"] = "audio";
  audioPanel.setAttribute("data-testid", "mode-panel-audio");
  audioPanel.hidden = true;
  const audioStatus = element("p", "launcher-status");
  audioStatus.setAttribute("data-testid", "audio-status");
  audioStatus.setAttribute("role", "status");
  const audioFile = fileSource("audio", "选择音频文件（可选）");
  const audioRun = element("button", "launcher-primary", "开始翻译");
  audioRun.type = "button";
  audioRun.setAttribute("data-testid", "audio-run");
  audioRun.disabled = true;
  audioPanel.append(
    element("h2", "launcher-section-title", "音频"),
    element("p", "launcher-note", "可先挑一个音频文件，再提交转写与翻译；不会改动原文件。"),
    audioFile.row,
    audioRun,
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
    element(
      "p",
      "launcher-note",
      "粘贴视频链接，或选择本地文件；链接与本地文件二选一。含硬字幕的视频会自动做字幕条 OCR。",
    ),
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
  linkUrl.placeholder = "粘贴网页、图片或音视频链接";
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
    element("p", "launcher-note", "识别链接内容后自动翻译。无法读取时，可手动选择处理方式。"),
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

  const imagePanel = element("section", "launcher-mode-panel");
  imagePanel.dataset["mode"] = "image";
  imagePanel.setAttribute("data-testid", "mode-panel-image");
  imagePanel.hidden = true;
  const imageUrl = element("input", "launcher-input-field launcher-url");
  imageUrl.type = "url";
  imageUrl.placeholder = "粘贴图片链接（.png / .jpg / .webp …）";
  imageUrl.setAttribute("data-testid", "image-url");
  imageUrl.setAttribute("aria-label", "图片链接");
  const imagePick = element("button", "launcher-ghost", "选择本地图片");
  imagePick.type = "button";
  imagePick.setAttribute("data-testid", "image-pick");
  const imagePdfPick = element("button", "launcher-ghost", "选择 PDF");
  imagePdfPick.type = "button";
  imagePdfPick.setAttribute("data-testid", "image-pdf-pick");
  const imageSourceEmpty = "尚未选择本地文件（也可只粘贴图片链接）";
  const imageSource = element("span", "launcher-image-source", imageSourceEmpty);
  imageSource.setAttribute("data-testid", "image-source");
  imageSource.dataset["filled"] = "false";
  const imagePickRow = element("div", "launcher-row");
  imagePickRow.append(imagePick, imagePdfPick, imageSource);
  const imageError = element("p", "launcher-error");
  imageError.hidden = true;
  imageError.setAttribute("data-testid", "image-error");
  const imageRun = element("button", "launcher-primary", "开始识别");
  imageRun.type = "button";
  imageRun.setAttribute("data-testid", "image-run");
  const imageActions = element("div", "launcher-row");
  imageActions.append(imageRun);
  imagePanel.append(
    element("h2", "launcher-section-title", "图片 / 漫画"),
    element(
      "p",
      "launcher-note",
      "本地图片、图片链接或 PDF：先 OCR 再翻译。缺模型时打开设置 → 模型与运行，按「图片 / 漫画 OCR」清单安装。",
    ),
    imageUrl,
    imagePickRow,
    imageError,
    imageActions,
  );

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
  const screenActions = element("div", "launcher-row");
  screenActions.append(screenShot, screenSelection);
  const screenStatus = element("p", "launcher-status");
  screenStatus.setAttribute("data-testid", "screen-status");
  screenStatus.setAttribute("role", "status");
  screenPanel.append(
    element("h2", "launcher-section-title", "屏幕"),
    element(
      "p",
      "launcher-note",
      "截图翻译读取框选区域并做 OCR；划词翻译读取选中文字。图片与 PDF 请用「图片」模式。",
    ),
    screenActions,
    screenStatus,
  );

  for (const panel of [
    subtitlePanel,
    audioPanel,
    linkPanel,
    imagePanel,
    videoPanel,
    speechPanel,
    screenPanel,
  ]) {
    modeSections.set(panel.dataset["mode"] as ModeId, panel);
  }

  // --- job card, shown only while the workspace center is `job` ---
  const jobCard = element("section", "launcher-job");
  jobCard.setAttribute("data-testid", "job-card");
  jobCard.hidden = true;
  const jobHead = element("div", "launcher-job-head");
  const jobStateLabel = element("span", "launcher-job-state");
  jobStateLabel.setAttribute("data-testid", "job-state");
  const jobStep = element("span", "launcher-job-step");
  jobStep.setAttribute("data-testid", "job-step");
  const jobStage = element("span", "launcher-job-stage");
  jobStage.setAttribute("data-testid", "job-stage");
  const jobProgress = element("span", "launcher-job-count");
  jobProgress.setAttribute("data-testid", "job-progress");
  jobHead.append(jobStateLabel, jobStep, jobStage, jobProgress);
  // One line per step of the legal path the Job walks: the user asked to see
  // which step is running and how far through it is, not just a stage name.
  const jobSteps = element("ol", "launcher-job-steps");
  jobSteps.setAttribute("data-testid", "job-steps");
  jobSteps.hidden = true;
  // The one line that moves without an event: a local interval repaints this
  // text node alone. `role="timer"` is a live region with `aria-live="off"`, so
  // a per-second tick never interrupts a screen reader.
  const jobElapsed = element("p", "launcher-job-elapsed");
  jobElapsed.setAttribute("data-testid", "job-elapsed");
  jobElapsed.setAttribute("role", "timer");
  const jobEngine = element("p", "launcher-job-engine");
  jobEngine.setAttribute("data-testid", "job-engine");
  jobEngine.hidden = true;
  const jobBar = element("div", "launcher-job-bar");
  jobBar.setAttribute("role", "progressbar");
  jobBar.setAttribute("aria-valuemin", "0");
  const jobFill = element("span");
  jobBar.append(jobFill);
  jobBar.hidden = true;
  const jobLogsToggle = element("button", "launcher-ghost launcher-job-logs-toggle", "执行日志");
  jobLogsToggle.type = "button";
  jobLogsToggle.dataset["action"] = "toggle_logs";
  jobLogsToggle.setAttribute("data-testid", "job-logs-toggle");
  jobLogsToggle.hidden = true;
  const jobError = element("button", "launcher-error launcher-job-error");
  jobError.type = "button";
  jobError.setAttribute("data-testid", "job-error");
  jobError.hidden = true;
  const jobErrorDetail = element("div", "launcher-job-error-detail");
  jobErrorDetail.setAttribute("data-testid", "job-error-detail");
  jobErrorDetail.hidden = true;
  // The failed-job log viewer. It opens from the detail card and asks Rust for
  // the current Job's entries plus the action that created it, so the chain
  // reads click → command → stage → outcome.
  const jobLogs = element("section", "launcher-job-logs");
  jobLogs.setAttribute("data-testid", "job-logs");
  jobLogs.hidden = true;
  const jobLogsHead = element("div", "launcher-job-logs-head");
  const jobLogsTitle = element("h3", "launcher-job-logs-title", "执行日志");
  const jobLogsMeta = element("span", "launcher-job-logs-meta");
  jobLogsMeta.setAttribute("data-testid", "job-logs-meta");
  jobLogsHead.append(jobLogsTitle, jobLogsMeta);
  const jobLogsList = element("ol", "launcher-job-logs-list");
  jobLogsList.setAttribute("data-testid", "job-logs-list");
  const jobLogsEmpty = element("p", "launcher-job-logs-empty", "本次运行还没有写入日志。");
  jobLogsEmpty.setAttribute("data-testid", "job-logs-empty");
  const jobLogsActions = element("div", "launcher-job-logs-actions");
  const jobLogsCopy = element("button", "launcher-ghost", "复制日志");
  jobLogsCopy.type = "button";
  jobLogsCopy.dataset["action"] = "copy";
  jobLogsCopy.setAttribute("data-testid", "job-logs-copy");
  const jobLogsReveal = element("button", "launcher-ghost", "打开日志目录");
  jobLogsReveal.type = "button";
  jobLogsReveal.dataset["action"] = "reveal";
  jobLogsReveal.setAttribute("data-testid", "job-logs-reveal");
  const jobLogsRefresh = element("button", "launcher-ghost", "刷新");
  jobLogsRefresh.type = "button";
  jobLogsRefresh.dataset["action"] = "refresh";
  jobLogsRefresh.setAttribute("data-testid", "job-logs-refresh");
  jobLogsActions.append(jobLogsCopy, jobLogsReveal, jobLogsRefresh);
  jobLogs.append(jobLogsHead, jobLogsList, jobLogsEmpty, jobLogsActions);
  const cancelButton = element("button", "launcher-ghost", "暂停");
  cancelButton.type = "button";
  cancelButton.setAttribute("data-testid", "job-cancel");
  jobCard.append(jobHead, jobSteps, jobElapsed, jobEngine, jobBar, jobLogsToggle, jobError, jobErrorDetail, jobLogs, cancelButton);

  const documentRoot = element("div", "launcher-document");
  documentRoot.hidden = true;

  // --- workspace empty state: the mode owns no task yet ---
  const emptyState = element("div", "launcher-workspace-empty");
  emptyState.setAttribute("data-testid", "workspace-empty");
  emptyState.hidden = true;
  const emptyCreate = element("button", "launcher-primary", "新建任务");
  emptyCreate.type = "button";
  emptyCreate.setAttribute("data-testid", "workspace-empty-new");
  emptyState.append(element("p", "launcher-workspace-empty-text", "这个分类还没有任务。"), emptyCreate);

  // --- workspace center: panel host, job card, document, empty state ---
  const panelHost = element("div", "launcher-panel-host");
  panelHost.append(
    subtitlePanel,
    audioPanel,
    linkPanel,
    imagePanel,
    videoPanel,
    speechPanel,
    screenPanel,
  );
  const createBar = element("div", "launcher-create-bar");
  const cancelCreateButton = element("button", "launcher-ghost", "取消");
  cancelCreateButton.type = "button";
  cancelCreateButton.setAttribute("data-testid", "workspace-cancel-create");
  createBar.append(cancelCreateButton);
  const centerRoot = element("div", "launcher-center");
  centerRoot.dataset["center"] = "empty";
  centerRoot.append(panelHost, createBar, jobCard, documentRoot, emptyState);

  // --- workspace left rail: mode label, new task, grouped task list ---
  const railHead = element("div", "launcher-rail-head");
  const railModeLabel = element("h2", "launcher-rail-title");
  const railCount = element("span", "launcher-rail-count");
  const railHeadActions = element("div", "launcher-rail-head-actions");
  const railCollapseLeft = element("button", "launcher-rail-toggle");
  railCollapseLeft.type = "button";
  railCollapseLeft.setAttribute("data-testid", "workspace-rail-left-collapse");
  railCollapseLeft.setAttribute("aria-label", "收起任务栏");
  railCollapseLeft.setAttribute("aria-expanded", "true");
  railCollapseLeft.title = "收起任务栏";
  railCollapseLeft.append(icon("chevronLeft"));
  railHeadActions.append(railCount, railCollapseLeft);
  railHead.append(railModeLabel, railHeadActions);
  const newTaskButton = element("button", "launcher-ghost launcher-rail-new", "新建任务");
  newTaskButton.type = "button";
  newTaskButton.setAttribute("data-testid", "workspace-new");
  const railScroll = element("div", "launcher-rail-scroll");

  const todayGroup = element("section", "launcher-rail-group");
  todayGroup.append(element("h3", "launcher-rail-group-title", "今天"));
  const todayList = element("ul", "launcher-rail-list");
  todayList.setAttribute("data-testid", "workspace-group-today");
  todayGroup.append(todayList);
  const earlierGroup = element("section", "launcher-rail-group");
  earlierGroup.append(element("h3", "launcher-rail-group-title", "更早"));
  const earlierList = element("ul", "launcher-rail-list");
  earlierList.setAttribute("data-testid", "workspace-group-earlier");
  earlierGroup.append(earlierList);
  const railEmpty = element("p", "launcher-rail-empty", "还没有任务。");
  railScroll.append(todayGroup, earlierGroup, railEmpty);

  const leftRail = element("aside", "launcher-rail launcher-rail-left");
  // A collapsed rail keeps a narrow strip with this button, so the way back is
  // in the same place the collapse control was.
  const railExpand = element("button", "launcher-icon-button launcher-rail-expand");
  railExpand.type = "button";
  railExpand.setAttribute("data-testid", "workspace-rail-left-expand");
  railExpand.setAttribute("aria-label", "展开任务栏");
  railExpand.setAttribute("aria-expanded", "false");
  railExpand.title = "展开任务栏";
  railExpand.append(icon("chevronRight"));
  railExpand.hidden = true;
  leftRail.append(railExpand, railHead, newTaskButton, railScroll);

  // --- workspace right rail: source/target language and task actions ---
  const rightRail = element("aside", "launcher-rail launcher-rail-right");

  const sourceGroup = element("section", "launcher-lang-group");
  sourceGroup.append(element("h2", "launcher-section-title", "源语言"));
  const sourceOptions = element("div", "launcher-lang-options");
  const sourceLangButtons = new Map<string, HTMLButtonElement>();
  for (const option of SOURCE_LANGUAGES) {
    if (option.value !== "auto" && !QUICK_LANG_VALUES.includes(option.value)) continue;
    const button = element("button", "launcher-lang-option", option.short);
    button.type = "button";
    button.dataset["lang"] = option.value;
    button.setAttribute("data-testid", `workspace-source-${option.value}`);
    button.setAttribute("aria-pressed", "false");
    sourceOptions.append(button);
    sourceLangButtons.set(option.value, button);
  }
  const sourceSelect = element("select", "launcher-lang-select");
  sourceSelect.setAttribute("data-testid", "workspace-source-select");
  sourceSelect.setAttribute("aria-label", "源语言");
  for (const option of SOURCE_LANGUAGES) {
    const node = element("option", undefined, option.label);
    node.value = option.value;
    sourceSelect.append(node);
  }
  sourceGroup.append(sourceOptions, sourceSelect);

  const targetGroup = element("section", "launcher-lang-group");
  targetGroup.append(element("h2", "launcher-section-title", "目标语言"));
  const targetOptions = element("div", "launcher-lang-options");
  const targetLangButtons = new Map<string, HTMLButtonElement>();
  for (const option of QUICK_LANGUAGES) {
    const button = element("button", "launcher-lang-option", option.short);
    button.type = "button";
    button.dataset["lang"] = option.value;
    button.setAttribute("data-testid", `workspace-target-${option.value}`);
    button.setAttribute("aria-pressed", "false");
    targetOptions.append(button);
    targetLangButtons.set(option.value, button);
  }
  const targetSelect = element("select", "launcher-lang-select");
  targetSelect.setAttribute("data-testid", "workspace-target-select");
  targetSelect.setAttribute("aria-label", "目标语言");
  for (const option of TARGET_LANGUAGES) {
    const node = element("option", undefined, option.label);
    node.value = option.value;
    targetSelect.append(node);
  }
  targetGroup.append(targetOptions, targetSelect);

  const pairLine = element("p", "launcher-pair", "未选择任务");
  pairLine.setAttribute("data-testid", "workspace-pair");
  const langStatus = element("p", "launcher-status");
  langStatus.setAttribute("data-testid", "workspace-lang-status");
  langStatus.setAttribute("role", "status");

  const actionSection = element("section", "launcher-job-actions");
  actionSection.append(element("h2", "launcher-section-title", "任务操作"));
  const actionRow = element("div", "launcher-action-row");
  const runAction = element("button", "launcher-icon-button launcher-action");
  runAction.type = "button";
  runAction.setAttribute("data-testid", "workspace-pause");
  const retranslateAction = element("button", "launcher-icon-button launcher-action");
  retranslateAction.type = "button";
  retranslateAction.title = "重新翻译";
  retranslateAction.setAttribute("aria-label", "重新翻译");
  retranslateAction.setAttribute("data-testid", "workspace-retranslate");
  retranslateAction.append(icon("refresh", 15));
  const deleteAction = element("button", "launcher-icon-button launcher-action");
  deleteAction.type = "button";
  deleteAction.title = "删除任务";
  deleteAction.setAttribute("aria-label", "删除任务");
  deleteAction.setAttribute("data-testid", "workspace-delete");
  deleteAction.append(icon("trash", 15));
  actionRow.append(runAction, retranslateAction, deleteAction);
  actionSection.append(actionRow);

  const railCollapse = element("button", "launcher-ghost launcher-rail-collapse", "收起侧边栏 ›");
  railCollapse.type = "button";
  railCollapse.setAttribute("data-testid", "workspace-rail-collapse");
  railCollapse.setAttribute("aria-label", "收起侧边栏");
  rightRail.append(railCollapse, sourceGroup, targetGroup, pairLine, langStatus, actionSection);

  const workspace = element("div", "launcher-workspace");
  workspace.append(leftRail, centerRoot, rightRail);
  workspace.dataset["rail"] = "open";
  workspace.dataset["railLeft"] = "open";

  function applyLeftRail(): void {
    workspace.dataset["railLeft"] = leftRailCollapsed ? "collapsed" : "open";
    railExpand.hidden = !leftRailCollapsed;
    railCollapseLeft.setAttribute("aria-expanded", leftRailCollapsed ? "false" : "true");
    const label = leftRailCollapsed ? "展开任务栏" : "收起任务栏";
    railCollapseLeft.setAttribute("aria-label", label);
    railCollapseLeft.title = label;
  }

  function applyRightRail(): void {
    workspace.dataset["rail"] = rightRailCollapsed ? "collapsed" : "open";
    rightRail.hidden = rightRailCollapsed;
    railToggle.setAttribute("aria-pressed", rightRailCollapsed ? "true" : "false");
    const label = rightRailCollapsed ? "展开侧边栏" : "收起侧边栏";
    railToggle.setAttribute("aria-label", label);
    railToggle.title = label;
  }

  // Real keycaps, matching the prototype's hint row.
  const hintChip = (key: string, label: string): HTMLElement => {
    const chip = element("span", "launcher-hint-chip");
    chip.append(element("kbd", undefined, key), document.createTextNode(` ${label}`));
    return chip;
  };
  const hint = element("p", "launcher-hint");
  hint.append(
    hintChip("⌘J", "历史"),
    hintChip("⌘,", "设置"),
    hintChip("⌘P", "功能"),
    element("span", "launcher-hint-plain", "划词召唤"),
    element("span", "launcher-hint-plain", "拖拽文件"),
  );

  // The hint row rides the window's bottom edge, outside the centered column:
  // it stays put as the task list grows and gives the list the height the
  // window has left. Its width and wrapping follow the window, not this column.
  const hintBar = element("footer", "launcher-hint-bar");
  hintBar.append(hint);

  const homeInner = element("div", "launcher-main-inner");
  homeInner.append(hero, inputView, previewRow, inputError, modes, homeTasks);
  homeView.append(homeInner);

  // --- glossary and history overlays (T23) ---
  // The app layer builds the descriptors and only offers one whose client is
  // wired; this feature renders what it is given and never imports a feature.
  const overlays: { spec: OverlaySpec; section: HTMLElement }[] = [];
  const overlaySections: HTMLElement[] = [];
  for (const spec of context.overlays ?? []) {
    const section = element("section", "launcher-overlay");
    section.setAttribute("data-testid", spec.panelTestId);
    section.hidden = true;
    disposers.push(spec.mount(section, context));
    overlays.push({ spec, section });
    overlaySections.push(section);
  }
  overlaySections.forEach((section) => shell.append(section));

  // A local feature sheet: the seven modes are visible on the home surface, but
  // implemented backend capabilities without an entry point need one honest
  // place. Cmd+P opens it; it never pretends a gap is wired.
  const featuresSection = element("section", "launcher-overlay launcher-features");
  featuresSection.setAttribute("data-testid", "features-overlay");
  featuresSection.hidden = true;
  const featuresHead = element("div", "launcher-features-head");
  featuresHead.append(
    element("h2", "launcher-features-title", "功能"),
    element("p", "launcher-features-hint", "⌘P 打开或关闭"),
  );
  featuresSection.append(featuresHead);
  for (const group of FEATURE_GROUPS) {
    const groupEl = element("section", "launcher-feature-group");
    groupEl.append(element("h3", "launcher-feature-group-title", group.title));
    for (const entry of group.items) {
      const row = element("div", "launcher-feature-row");
      const copy = element("div", "launcher-feature-copy");
      copy.append(
        element("span", "launcher-feature-label", entry.label),
        element("span", "launcher-feature-detail", entry.detail),
      );
      const badge = element(
        "span",
        `launcher-feature-badge${entry.status === "gap" ? " is-gap" : ""}`,
        entry.status === "gap" ? "未接入" : "已接入",
      );
      row.append(copy, badge);
      groupEl.append(row);
    }
    featuresSection.append(groupEl);
  }
  shell.append(featuresSection);

  // --- update prompt ---
  // One modal per launch when the token-backed check finds a newer release. It
  // owns the install action, so an update never sends the user to GitHub.
  const updateScrim = element("div", "launcher-update-scrim");
  updateScrim.hidden = true;
  const updateDialog = element("section", "launcher-overlay launcher-update-dialog");
  updateDialog.hidden = true;
  updateDialog.setAttribute("role", "dialog");
  updateDialog.setAttribute("aria-modal", "true");
  updateDialog.setAttribute("aria-labelledby", "launcher-update-title");
  updateDialog.setAttribute("data-testid", "launcher-update-dialog");
  const updateTitle = element("h2", "launcher-update-title", "发现新版本");
  updateTitle.id = "launcher-update-title";
  const updateLead = element("p", "launcher-update-lead");
  const updateNotesLabel = element("h3", "launcher-update-notes-label", "更新内容");
  updateNotesLabel.hidden = true;
  const updateNotes = element("div", "launcher-update-notes");
  const updateStatus = element("p", "launcher-update-status");
  updateStatus.setAttribute("role", "status");
  updateStatus.dataset["testid"] = "launcher-update-status";
  const updateActions = element("div", "launcher-update-actions");
  const updateManualButton = element("button", "launcher-update-manual", "手动下载安装包");
  updateManualButton.type = "button";
  updateManualButton.hidden = true;
  updateManualButton.dataset["testid"] = "launcher-update-manual";
  const updateInstallButton = element("button", "launcher-update-install", "立即更新");
  updateInstallButton.type = "button";
  updateInstallButton.dataset["testid"] = "launcher-update-install";
  const updateLaterButton = element("button", "launcher-update-later", "稍后");
  updateLaterButton.type = "button";
  updateLaterButton.dataset["testid"] = "launcher-update-later";
  updateActions.append(updateManualButton, updateInstallButton, updateLaterButton);
  updateDialog.append(updateTitle, updateLead, updateNotesLabel, updateNotes, updateStatus, updateActions);

  // The header is built before the overlay list, so the clock only appears once
  // a history overlay exists to open.
  historyButton.hidden = !overlays.some((overlay) => overlay.spec.id === "history");

  shell.append(header, homeView, workspace, hintBar, dropHint, updateScrim, updateDialog);
  root.append(shell);

  let currentSettings: Settings | null = null;
  let view: View = "home";
  let workspaceMode: ModeId = "subtitle";
  let workspaceJobId: string | null = null;
  let railError: string | null = null;
  let railSuccess: string | null = null;
  let rightRailCollapsed = false;
  let leftRailCollapsed = false;
  let jobErrorOpen = false;
  let modelApproval: { declaration: LicenseDeclaration | null; submitting: boolean } | null = null;
  let jobLogsOpen = false;
  let jobLogsLoading = false;
  let jobLogsPage: LogPage | null = null;
  let jobLogsError: string | null = null;
  // A newer request invalidates the pending reply without releasing its read slot.
  let jobLogsRevision = 0;
  let jobLogsKey: string | null = null;
  /** Provider rows for naming the engine; `null` until the one list call lands. */
  let providerProfiles: readonly ProviderProfile[] | null = null;
  let center: Center = "empty";
  let activeJob: { id: string; cancelRequested: boolean } | null = null;
  let jobProjection: JobProjection | null = null;
  /** Stages observed for this Job, in order; picks the legal path the Job ran. */
  let seenStages: string[] = [];
  const skippedStages = new Set<string>();
  let pageCount: number | null = null;
  /** Byte samples for the download ETA; one stage's worth, trimmed to 10 s. */
  let progressSamples: ProgressSample[] = [];
  /** The stage/unit the samples belong to, so a switch resets them. */
  let progressSampleKey = "";
  let jobStore: DocumentStore | null = null;
  let storeUnsubscribe: (() => void) | null = null;
  let jobSubscription: Subscription | null = null;
  let documentUnmount: Unmount | null = null;
  let disposed = false;
  let updateBusy = false;
  let updateInstallable = true;
  let stopUpdateProgress: (() => void) | null = null;

  function closeUpdatePrompt(): void {
    updateManualButton.hidden = true;
    updateDialog.hidden = true;
    updateScrim.hidden = true;
  }

  function openUpdatePrompt(report: UpdateReport): void {
    updateTitle.textContent = `发现新版本 ${report.latest_version}`;
    updateLead.textContent = `当前版本 ${report.current_version}。更新前会自动备份本地数据，完成后应用自动重启。`;
    const notes = report.notes ?? "";
    renderMarkdown(updateNotes, notes);
    const notesEmpty = notes.trim() === "";
    updateNotesLabel.hidden = notesEmpty;
    updateNotes.hidden = notesEmpty;
    updateInstallable = report.installable;
    const blocked = !report.installable && report.install_block !== null;
    updateStatus.textContent = blocked
      ? messageText(report.install_block ?? "", "")
      : "";
    updateStatus.dataset["state"] = blocked ? "error" : "idle";
    updateInstallButton.disabled = !report.installable;
    updateInstallButton.textContent = report.installable ? "立即更新" : "无法自动更新";
    updateManualButton.hidden = !blocked;
    updateManualButton.disabled = false;
    updateLaterButton.disabled = false;
    updateScrim.hidden = false;
    updateDialog.hidden = false;
    if (report.installable) updateInstallButton.focus();
  }

  async function installFromPrompt(): Promise<void> {
    if (updateBusy || disposed || !updateInstallable) return;
    const update = context.update;
    if (update === undefined) return;
    updateBusy = true;
    updateInstallButton.disabled = true;
    updateManualButton.disabled = true;
    updateLaterButton.disabled = true;
    updateStatus.textContent = "正在下载并校验安装包…";
    updateStatus.dataset["state"] = "busy";
    stopUpdateProgress = watchUpdateProgress((progress) => {
      if (disposed || !updateBusy) return;
      updateStatus.textContent = progressText(progress);
      updateStatus.dataset["state"] = "busy";
    });
    try {
      const report = await update.install();
      if (disposed) return;
      updateStatus.textContent = `已安装 ${report.installed_version}，正在重启…`;
      updateStatus.dataset["state"] = "done";
      updateInstallButton.textContent = "正在重启…";
      updateManualButton.hidden = true;
    } catch (reason) {
      if (disposed) return;
      updateStatus.textContent = `更新未完成：${ipcErrorText(reason, "更新失败，稍后重试。")}`;
      updateStatus.dataset["state"] = "error";
      updateInstallButton.disabled = false;
      updateManualButton.hidden = false;
      updateManualButton.disabled = false;
      updateLaterButton.disabled = false;
      updateBusy = false;
    } finally {
      stopUpdateProgress?.();
      stopUpdateProgress = null;
    }
  }
  let videoPath: string | null = null;
  let subtitleBusy = false;
  let audioBusy = false;
  // One local projection of `list_jobs` plus the document summary that names
  // each row. Both the home list and the workspace rail read this one list, so
  // a submitted task appears in both places without a second source.
  let jobs: readonly JobSummary[] = [];
  const documents = new Map<string, DocumentSummary | null>();

  /** The OS preference wins over every per-component duration. */
  function prefersReducedMotion(): boolean {
    return (
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches
    );
  }

  /** Play one Web Animation and settle even when it is skipped or cancelled. */
  function animate(
    node: HTMLElement,
    keyframes: Keyframe[],
    options: KeyframeAnimationOptions,
  ): Promise<void> {
    if (typeof node.animate !== "function" || prefersReducedMotion()) {
      return Promise.resolve();
    }
    try {
      return node.animate(keyframes, options).finished.then(
        () => undefined,
        () => undefined,
      );
    } catch {
      return Promise.resolve();
    }
  }

  /** The drop sheet is pure feedback; the OS drag session stays untouched. */
  function setDragging(active: boolean): void {
    shell.classList.toggle("is-dragging", active);
    dropHint.setAttribute("aria-hidden", active ? "false" : "true");
  }

  function effectiveState(state: JobState): JobState {
    if (activeJob?.cancelRequested === true) {
      return state === "cancelled" ? "cancelled" : "cancelling";
    }
    return state;
  }

  function isStopped(state: JobState): boolean {
    return state === "succeeded" || state === "failed" || state === "cancelled" || state === "interrupted";
  }


  const STEP_STATUS_LABELS: Readonly<Record<StepStatus, string>> = {
    done: "完成",
    active: "进行中",
    pending: "待执行",
    skipped: "跳过",
    failed: "失败",
  };

  /**
   * Feed one byte-progress sample. A stage or unit change starts a new window so
   * the ETA never mixes a subtitle download with the audio download after it.
   */
  function sampleByteProgress(projection: JobProjection, now: number): void {
    const key = `${projection.generation}|${projection.stage}|${projection.progress.unit}`;
    if (key !== progressSampleKey) {
      progressSampleKey = key;
      progressSamples = [];
    }
    if (projection.progress.unit !== "byte") return;
    const completed = projection.progress.completed;
    const last = progressSamples.at(-1);
    if (last?.completed === completed) return;
    if (last && (completed < last.completed || now - last.at >= 10_000)) progressSamples = [];
    progressSamples.push({ at: now, completed });
    while (progressSamples.length > 1 && now - (progressSamples[0]?.at ?? now) > 10_000) {
      progressSamples.shift();
    }
  }

  /** `已用 02:14 · 已 12 秒无新字节` while a download's byte count is frozen. */
  function elapsedText(projection: JobProjection): string {
    const clock = clockOf(projection);
    const now = Date.now();
    const { unit, completed, total } = projection.progress;
    const last = progressSamples.at(-1);
    const base = elapsedLabel(clock, now, unit !== "byte");
    if (clock.terminal || unit !== "byte" || !last || completed === total) return base;
    const idle = Math.floor((now - last.at) / 1000);
    return idle >= 10 ? `${base} · 已 ${idle} 秒无新字节` : base;
  }

  function jobProgressText(projection: JobProjection, now: number): string {
    const { stage, progress } = projection;
    const { completed, total, unit } = progress;
    if (skippedStages.has(stage)) return "跳过";
    if (stage === "export" && unit === "step" && total !== null) return `已完成 ${completed}/${total} 个文件`;
    if (unit === "byte" && !clockOf(projection).terminal) {
      return progressSummary(progress, estimatedRemainingSeconds(progressSamples, total, now));
    }
    if (unit === "page" && total !== null && total > 0) {
      return `第 ${Math.min(completed + 1, total)}/${total} 页 · ${progressPercent(progress)}%`;
    }
    if (stage === "translate" && unit === "segment" && total !== null && pageCount !== null) {
      return `共 ${pageCount} 页 · 还剩 ${Math.max(0, total - completed)} 段待翻译 · ${progressSummary(progress)}`;
    }
    return progressSummary(progress);
  }

  /**
   * One row per step of the legal path: completed steps, the running step with
   * its live percentage, and the steps still ahead. A failed or cancelled Job
   * keeps the list so the user can see where it stopped.
   */
  function renderStepList(projection: JobProjection, terminal: boolean, state: JobState): void {
    const entries: readonly PipelineStepEntry[] | null = pipelineStages(
      projection.pipeline,
      projection.error?.stage ?? projection.stage,
      seenStages,
    );
    const active = entries?.find((entry) => entry.status === "active");
    jobStep.textContent = !terminal && active && entries ? `第 ${active.index}/${entries.length} 步` : "";
    if (entries === null) {
      jobSteps.hidden = true;
      jobSteps.replaceChildren();
      return;
    }
    const percent = progressPercent(projection.progress);
    jobSteps.hidden = false;
    const previous = jobSteps.querySelector<HTMLElement>("[aria-current=step]")?.dataset["stage"];
    jobSteps.replaceChildren(
      ...entries.map((entry) => {
        let status: StepStatus = skippedStages.has(entry.stage) ? "skipped" : entry.status;
        if (terminal) {
          if (entry.status === "active") {
            status = state === "succeeded" ? "done" : state === "interrupted" ? "pending" : "failed";
          }
        }
        const item = element("li", `launcher-job-step-entry is-${status}`);
        item.setAttribute("data-stage", entry.stage);
        item.setAttribute("data-status", status);
        if (status === "active") item.setAttribute("aria-current", "step");
        const name = entry.stage === "probe_media" && projection.progress.unit === "byte" && status === "active"
          ? "下载视频" : STAGE_LABELS[entry.stage] ?? entry.stage;
        const label = STEP_STATUS_LABELS[status];
        const share = status === "active" && percent !== null ? ` ${percent}%` : "";
        item.textContent = `第 ${entry.index}/${entries.length} 步 ${name} · ${label}${share}`;
        return item;
      }),
    );
    if (previous !== active?.stage) {
      const row = jobSteps.querySelector<HTMLElement>("[aria-current=step], .is-failed");
      if (row) jobSteps.scrollTop = row.offsetTop - jobSteps.offsetTop - jobSteps.clientHeight / 2;
    }
  }

  /** A terminal Job freezes its elapsed line; a live one keeps counting. */
  function clockOf(projection: JobProjection): JobClock {
    return {
      createdAt: projection.createdAt,
      updatedAt: projection.updatedAt,
      terminal: isStopped(effectiveState(projection.state)),
    };
  }

  /** Any overlay above the home surface hides the composer behind it. */
  function overlayVisible(): boolean {
    return !featuresSection.hidden || overlays.some((overlay) => !overlay.section.hidden);
  }

  /** Show one overlay at a time; a second click on the same overlay closes it. */
  function toggleOverlay(id: string): void {
    featuresSection.hidden = true;
    for (const overlay of overlays) {
      overlay.section.hidden = overlay.spec.id === id ? !overlay.section.hidden : true;
    }
  }

  function hideOverlay(): void {
    featuresSection.hidden = true;
    for (const overlay of overlays) overlay.section.hidden = true;
  }

  function toggleFeatures(): void {
    const opening = featuresSection.hidden;
    hideOverlay();
    featuresSection.hidden = !opening;
  }

  // --- task rows shared by the home list and the workspace rail ---

  function documentOf(job: JobSummary): DocumentSummary | null {
    return job.document_id === null ? null : documents.get(job.document_id) ?? null;
  }

  function modeOfJob(job: JobSummary): ModeId {
    const doc = documentOf(job);
    if (doc !== null) {
      const mapped = KIND_MODE[doc.kind];
      if (mapped !== undefined) return mapped;
    }
    for (const mode of MODES) {
      if (MODE_PIPELINE[mode.id] === job.pipeline) return mode.id;
    }
    return "link";
  }

  function jobState(job: JobSummary): JobState {
    if (activeJob?.id === job.id && jobProjection !== null) {
      return effectiveState(jobProjection.state);
    }
    return job.state;
  }

  function jobTitle(job: JobSummary): string {
    const doc = documentOf(job);
    if (doc !== null && doc.title.trim() !== "") return doc.title;
    if (activeJob?.id === job.id) return "当前翻译";
    return "任务";
  }

  function stateClass(state: JobState): string {
    if (state === "running" || state === "queued" || state === "waiting_resource") return "is-running";
    if (state === "succeeded") return "is-done";
    if (state === "failed" || state === "cancelled") return "is-error";
    return "";
  }

  function taskStateLabel(job: JobSummary): string {
    const state = jobState(job);
    const label = STATE_LABELS[state] ?? state;
    if (state === "running" || state === "queued" || state.startsWith("waiting")) {
      const progress =
        activeJob?.id === job.id && jobProjection !== null ? jobProjection.progress : job.progress;
      if (progress.total !== null && progress.total > 0) {
        const percent = Math.round((progress.completed / progress.total) * 100);
        return `${label} ${Math.min(100, Math.max(0, percent))}%`;
      }
    }
    return label;
  }

  function taskRow(job: JobSummary, testId: string, selected: boolean): HTMLLIElement {
    const mode = modeOfJob(job);
    const state = jobState(job);
    const item = element("li", "launcher-task");
    const row = element("button", `launcher-task-row${selected ? " is-selected" : ""}`);
    row.type = "button";
    row.setAttribute("data-testid", testId);
    row.dataset["jobId"] = job.id;
    row.dataset["mode"] = mode;
    row.dataset["state"] = state;
    if (selected) row.setAttribute("aria-current", "true");
    if (job.document_id !== null) row.dataset["documentId"] = job.document_id;
    const iconHost = element("span", "launcher-task-icon");
    iconHost.setAttribute("aria-hidden", "true");
    iconHost.append(icon(MODE_ICON_NAME[mode], 15));
    const copy = element("span", "launcher-task-copy");
    const title = element("span", "launcher-task-title", jobTitle(job));
    const meta = element("span", "launcher-task-meta", taskMeta(job));
    copy.append(title, meta);
    const stateEl = element("span", `launcher-task-state ${stateClass(state)}`.trim());
    stateEl.textContent = taskStateLabel(job);
    row.append(iconHost, copy, stateEl);
    item.append(row);
    return item;
  }

  function modeLabel(mode: ModeId): string {
    return MODES.find((item) => item.id === mode)?.label ?? mode;
  }

  function shortLang(lang: string): string {
    return shortLanguage(lang);
  }

  function langLabel(lang: string): string {
    return languageLabel(lang);
  }

  function formatCreatedAt(value: string): string {
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return "";
    const now = new Date();
    const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
    const day = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
    const clock = `${String(date.getHours()).padStart(2, "0")}:${String(
      date.getMinutes(),
    ).padStart(2, "0")}`;
    if (day === startOfToday) return `今天 ${clock}`;
    if (day === startOfToday - 86_400_000) return `昨天 ${clock}`;
    return `${date.getMonth() + 1}月${date.getDate()}日 ${clock}`;
  }

  /** The row's second line is when the task was created, not its language pair. */
  function taskMeta(job: JobSummary): string {
    return formatCreatedAt(job.created_at);
  }

  /** The document under the workspace selection, for the pair line. */
  function selectedDocument(): DocumentSummary | null {
    const summary = jobStore?.projection.summary ?? null;
    if (summary !== null) return summary;
    if (workspaceJobId === null) return null;
    const job = jobs.find((item) => item.id === workspaceJobId);
    return job === undefined ? null : documentOf(job);
  }

  function renderHomeTasks(): void {
    const rows = [...jobs].sort(newestFirst);
    homeList.replaceChildren(...rows.map((job) => taskRow(job, "home-task", false)));
    homeEmpty.hidden = rows.length > 0;
    tasksCount.textContent = `${rows.length} 条`;
  }

  function renderWorkspace(): void {
    const rows = jobs
      .filter((job) => modeOfJob(job) === workspaceMode)
      .sort(newestFirst);
    const today = rows.filter(isToday);
    const earlier = rows.filter((job) => !isToday(job));
    todayList.replaceChildren(
      ...today.map((job) => taskRow(job, "workspace-task", job.id === workspaceJobId)),
    );
    earlierList.replaceChildren(
      ...earlier.map((job) => taskRow(job, "workspace-task", job.id === workspaceJobId)),
    );
    todayGroup.hidden = today.length === 0;
    earlierGroup.hidden = earlier.length === 0;
    railEmpty.hidden = rows.length > 0;
    railModeLabel.textContent = modeLabel(workspaceMode);
    railCount.textContent = `${rows.length} 个任务`;
  }

  function selectedJob(): JobSummary | null {
    if (workspaceJobId === null) return null;
    return jobs.find((job) => job.id === workspaceJobId) ?? null;
  }

  function renderJobActions(job: JobSummary | null): void {
    actionSection.hidden = job === null;
    if (job === null) return;
    const state = jobState(job);
    const current = jobProjection?.id === job.id ? jobProjection : job;
    const actions = state === "cancelled" || state === "interrupted" || state === "failed"
      ? recoveryActions(current) : [];
    const recovery = actions.includes("open_settings")
      ? "open_settings"
      : actions.includes("details")
        ? "details"
        : actions.includes("reimport")
          ? "reimport"
          : actions[0];
    const busy = !isStopped(state);
    runAction.hidden = !busy && recovery === undefined;
    if (recovery !== undefined) {
      const { label, icon: glyph } = RECOVERY_CONTROLS[recovery];
      const actionLabel = recovery === "details" && modelAction(current) !== null ? "查看模型操作" : label;
      runAction.replaceChildren(icon(glyph, 15));
      runAction.dataset["action"] = recovery;
      runAction.dataset["testid"] = `workspace-${recovery.replace("_", "-")}`;
      runAction.title = actionLabel;
      runAction.setAttribute("aria-label", actionLabel);
      runAction.disabled = false;
    } else if (busy) {
      runAction.replaceChildren(icon("pause", 15));
      runAction.dataset["action"] = "pause";
      runAction.dataset["testid"] = "workspace-pause";
      runAction.title = state === "cancelling" ? "正在暂停" : "暂停任务";
      runAction.setAttribute("aria-label", runAction.title);
      runAction.disabled = state === "cancelling";
    } else {
      delete runAction.dataset["action"];
      delete runAction.dataset["testid"];
    }
    retranslateAction.disabled = job.document_id === null || busy || edits === undefined;
    deleteAction.disabled = edits === undefined;
  }

  function renderRightRail(): void {
    const source = currentSettings?.source_lang ?? "auto";
    const target = currentSettings?.target_lang ?? "zh-Hans";
    for (const [lang, button] of sourceLangButtons) {
      const active = lang === source;
      button.dataset["active"] = active ? "true" : "false";
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
    for (const [lang, button] of targetLangButtons) {
      const active = lang === target;
      button.dataset["active"] = active ? "true" : "false";
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
    sourceSelect.value = source;
    targetSelect.value = target;
    const summary = selectedDocument();
    pairLine.textContent =
      summary === null
        ? "未选择任务"
        : `${shortLang(summary.source_lang)} → ${shortLang(summary.target_lang)}`;
    langStatus.textContent =
      railError ?? railSuccess ?? (currentSettings === null ? "" : `新任务：${langLabel(source)} → ${langLabel(target)}`);
    renderJobActions(selectedJob());
  }

  /** One render, one source of truth: both views, both rails and both lists. */
  function render(): void {
    // The overlays belong to the home surface; opening the workspace closes
    // whichever one is open (the header can still reopen it).
    if (view === "workspace" && shell.dataset["view"] !== "workspace") hideOverlay();
    shell.dataset["view"] = view;
    homeView.hidden = view !== "home";
    hintBar.hidden = view !== "home";
    workspace.hidden = view !== "workspace";
    railToggle.hidden = view !== "workspace";
    applyRightRail();
    applyLeftRail();
    centerRoot.dataset["center"] = center;
    panelHost.hidden = center !== "create";
    createBar.hidden = center !== "create";
    for (const [id, panel] of modeSections) {
      panel.hidden = center !== "create" || id !== workspaceMode;
    }
    jobCard.hidden = center !== "job";
    documentRoot.hidden = center !== "document";
    emptyState.hidden = center !== "empty";
    for (const [id, button] of modeButtons) {
      if (button.dataset["disabled"] === "true") continue;
      const active = view === "workspace" && id === workspaceMode;
      button.dataset["active"] = active ? "true" : "false";
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
    // A gesture, its spring-back or a row delete owns the list nodes until it
    // settles; replacing them mid-flight detaches the animated row and can
    // bring a deleted row back. Rebuild the lists once, after it ends.
    if (listFrozen()) {
      pendingRender = true;
    } else {
      pendingRender = false;
      renderHomeTasks();
      renderWorkspace();
    }
    renderRightRail();
  }

  async function refreshJobs(): Promise<void> {
    if (disposed) return;
    try {
      // The backend clamps `limit` to 100; asking for the cap keeps the list
      // complete instead of the old three-card preview.
      const page = unwrap(await ipc.call("list_jobs", { limit: 100 }));
      if (disposed) return;
      const activeRecord =
        activeJob === null ? undefined : jobs.find((job) => job.id === activeJob?.id);
      jobs = page.items;
      if (activeRecord !== undefined && !jobs.some((job) => job.id === activeRecord.id)) {
        jobs = [activeRecord, ...jobs];
      }
      const missing = jobs.filter(
        (job) => job.document_id !== null && !documents.has(job.document_id),
      );
      await Promise.all(
        missing.map(async (job) => {
          const documentId = job.document_id as string;
          try {
            const summary = unwrap(await ipc.call("get_document", { document_id: documentId }));
            documents.set(documentId, summary);
          } catch {
            documents.set(documentId, null);
          }
        }),
      );
      if (disposed) return;
      render();
    } catch {
      // A transient list failure keeps the last rendered rows.
    }
  }

  function onTaskClick(event: Event): void {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const row = target.closest<HTMLElement>("[data-job-id]");
    if (row === null) return;
    const jobId = row.dataset["jobId"];
    if (jobId !== undefined) void focusJob(jobId);
  }

  async function focusJob(jobId: string): Promise<void> {
    const job = jobs.find((item) => item.id === jobId);
    if (job === undefined) return;
    workspaceMode = modeOfJob(job);
    workspaceJobId = jobId;
    view = "workspace";
    // A failed or interrupted Job has no readable result yet: keep the card,
    // where the error expands into the stage-level retry. Only a succeeded Job
    // opens the document directly.
    if (jobState(job) === "succeeded" && job.document_id !== null) {
      await openReadOnlyDocument(job.document_id);
      return;
    }
    try {
      const fresh = unwrap(await ipc.call("get_job", { job_id: jobId }));
      await startJob(fresh);
      jobCard.scrollIntoView({ block: "nearest" });
    } catch (error) {
      showJobError(error);
    }
  }

  async function refreshSettings(): Promise<void> {
    try {
      const value = await settings.get();
      if (disposed) return;
      currentSettings = value;
      applyTheme(value.theme);
    } catch {
      if (disposed) return;
      currentSettings = null;
    }
    render();
  }

  /**
   * One provider list call names the engine for every Job this window shows.
   * A failure is not fatal: the card keeps the rest of its progress and hides
   * the engine line rather than claiming a local or cloud run it cannot prove.
   */
  async function loadProviderProfiles(): Promise<void> {
    try {
      const list = await context.providers.list();
      if (disposed) return;
      providerProfiles = list.items;
    } catch {
      if (disposed) return;
      providerProfiles = [];
    }
    if (jobProjection !== null) renderJobCard(jobProjection);
  }

  function engineOf(profileId: string | null): string {
    const profile =
      profileId === null || providerProfiles === null
        ? null
        : providerProfiles.find((item) => item.id === profileId) ?? null;
    return engineLabel({
      profileId,
      profile,
      profilesLoaded: providerProfiles !== null,
    });
  }

  /**
   * The bar is the always-visible sign of life. A known total fills it by
   * ratio; an unknown total (`progress.total === null` on early stages) keeps
   * the same bar moving as an indeterminate track instead of hiding it and
   * leaving only the elapsed time.
   */
  function syncProgressBar(progress: JobProjection["progress"], active: boolean): void {
    const total = progress.total;
    if (total !== null && total > 0) {
      const ratio = Math.min(1, Math.max(0, progress.completed / total));
      jobBar.hidden = false;
      jobBar.removeAttribute("data-indeterminate");
      jobFill.style.transform = `scaleX(${ratio})`;
      jobBar.setAttribute("aria-valuenow", String(progress.completed));
      jobBar.setAttribute("aria-valuemax", String(total));
      jobBar.setAttribute(
        "aria-valuetext",
        `${Math.round(ratio * 100)}%，${formatProgress(progress)}`,
      );
      return;
    }
    jobFill.style.transform = "scaleX(0)";
    jobBar.removeAttribute("aria-valuenow");
    jobBar.removeAttribute("aria-valuemax");
    if (active) {
      jobBar.hidden = false;
      jobBar.setAttribute("data-indeterminate", "true");
      jobBar.setAttribute("aria-valuetext", "正在执行，进度未知");
    } else {
      jobBar.hidden = true;
      jobBar.removeAttribute("data-indeterminate");
      jobBar.removeAttribute("aria-valuetext");
    }
  }

  function logTime(entry: LogEntry): string {
    if (entry.timestamp === undefined) return "—";
    return new Date(entry.timestamp * 1000).toLocaleTimeString("zh-CN", { hour12: false });
  }

  function logLabel(entry: LogEntry): string {
    const stage =
      entry.stage === undefined ? undefined : STAGE_LABELS[entry.stage] ?? entry.stage;
    const subject = entry.action ?? entry.command ?? stage ?? entry.component ?? "";
    return [entry.code ?? "log", subject].filter((part) => part !== "").join(" · ");
  }

  function logDetail(entry: LogEntry): string {
    const parts: string[] = [];
    if (entry.outcome !== undefined) parts.push(`结果 ${entry.outcome}`);
    if (entry.error_code !== undefined) parts.push(`错误码 ${entry.error_code}`);
    if (entry.message_key !== undefined) parts.push(messageText(entry.message_key, entry.message_key));
    if (entry.http_status !== undefined) parts.push(`HTTP ${entry.http_status}`);
    if (entry.missing_component !== undefined) parts.push(`缺失组件 ${entry.missing_component}`);
    if (entry.duration_ms !== undefined) parts.push(`${entry.duration_ms} ms`);
    if (entry.generation !== undefined) parts.push(`第 ${entry.generation} 代`);
    return parts.join(" · ");
  }

  function renderJobLogs(): void {
    jobLogs.hidden = !jobLogsOpen;
    if (!jobLogsOpen) return;
    const entries = jobLogsPage?.entries ?? [];
    jobLogsMeta.textContent = jobLogsLoading
      ? "读取中…"
      : (jobLogsError ??
        (diagnostics === undefined
          ? "此构建没有安装诊断日志。"
          : `${entries.length} 条${jobLogsPage?.truncated === true ? " · 已截断" : ""}`));
    jobLogsList.replaceChildren();
    for (const entry of entries) {
      const row = element("li", "launcher-log-row");
      row.dataset["level"] = entry.level ?? "info";
      row.append(
        element("time", "launcher-log-time", logTime(entry)),
        element("span", "launcher-log-label", logLabel(entry)),
        element("span", "launcher-log-detail", logDetail(entry)),
      );
      jobLogsList.append(row);
    }
    jobLogsEmpty.hidden =
      jobLogsLoading || (entries.length > 0 && jobLogsError === null);
    jobLogsEmpty.textContent =
      jobLogsError ??
      (diagnostics === undefined ? "此构建没有安装诊断日志。" : "本次运行还没有写入日志。");
    jobLogsReveal.disabled = diagnostics === undefined;
    jobLogsRefresh.disabled = jobLogsLoading || diagnostics === undefined;
  }

  async function loadJobLogs(): Promise<void> {
    if (disposed || !jobLogsOpen || jobProjection === null) return;
    jobLogsRevision++;
    jobLogsError = null;
    const busy = jobLogsLoading;
    jobLogsLoading = diagnostics !== undefined;
    renderJobLogs();
    if (busy || diagnostics === undefined) return;

    while (jobProjection !== null) {
      const revision = jobLogsRevision;
      const jobId = jobProjection.id;
      let page: LogPage | null = null;
      let failure: string | null = null;
      try {
        page = await diagnostics.read({
          jobId,
          activityId: activityLog?.activityForJob(jobId),
          limit: 200,
        });
      } catch (error) {
        failure = `读取日志失败：${errorText(error)}`;
      }
      if (disposed || !jobLogsOpen || jobProjection === null) break;
      if (revision !== jobLogsRevision || jobId !== jobProjection.id) continue;
      jobLogsPage = page;
      jobLogsError = page?.entries.length === 0 && page.log_dir === "" ? "日志目录还没有创建。" : failure;
      jobLogsLoading = false;
      renderJobLogs();
      jobLogsList.scrollTop = jobLogsList.scrollHeight;
      return;
    }
    jobLogsLoading = false;
  }

  async function copyText(text: string): Promise<boolean> {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // A WebView without the async clipboard API (or without permission)
      // falls back to the selection command that has always worked.
    }
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.append(area);
    area.select();
    let copied = false;
    try {
      copied = document.execCommand("copy");
    } catch {
      copied = false;
    }
    area.remove();
    return copied;
  }

  async function copyJobLogs(): Promise<void> {
    if (jobProjection === null || !jobLogsOpen) return;
    const revision = jobLogsRevision;
    const report = jobLogReport(jobProjection, workspaceMode, jobLogsPage);
    const copied = await copyText(report);
    if (!disposed && revision === jobLogsRevision) jobLogsMeta.textContent = copied ? "已复制" : "复制失败";
  }

  async function revealJobLogs(): Promise<void> {
    if (diagnostics === undefined) return;
    const revision = jobLogsRevision;
    try {
      await diagnostics.reveal();
      if (!disposed && revision === jobLogsRevision) jobLogsMeta.textContent = "已打开日志目录";
    } catch (error) {
      if (!disposed && revision === jobLogsRevision) jobLogsMeta.textContent = `打开失败：${errorText(error)}`;
    }
  }

  function toggleJobLogs(): void {
    if (jobProjection === null) return;
    jobLogsOpen = !jobLogsOpen;
    jobLogsToggle.textContent = jobLogsOpen ? "收起日志" : "执行日志";
    jobLogsToggle.setAttribute("aria-expanded", jobLogsOpen ? "true" : "false");
    if (jobLogsOpen) {
      void loadJobLogs();
    } else {
      jobLogsRevision++;
      jobLogs.hidden = true;
    }
    renderJobErrorDetailIfFailed();
  }

  /** The failed card carries its own copy of the log toggle. */
  function renderJobErrorDetailIfFailed(): void {
    if (jobProjection !== null && effectiveState(jobProjection.state) === "failed") {
      renderJobErrorDetail(jobProjection, modelAction(jobProjection));
    }
  }

  function resetJobLogs(): void {
    jobLogsOpen = false;
    jobLogsRevision++;
    jobLogsPage = null;
    jobLogsError = null;
    jobLogsKey = null;
    jobLogs.hidden = true;
    jobLogsToggle.textContent = "执行日志";
    jobLogsToggle.setAttribute("aria-expanded", "false");
    jobLogsList.replaceChildren();
    jobLogsEmpty.hidden = false;
    jobLogsEmpty.textContent = "本次运行还没有写入日志。";
    jobLogsMeta.textContent = "";
  }

  /** The two settings fixes for a provider configuration failure. */
  function providerActionButtons(): DocumentFragment {
    const fragment = document.createDocumentFragment();
    const openSettings = element("button", "launcher-primary", "设置云端服务");
    openSettings.type = "button";
    openSettings.dataset["action"] = "open_settings";
    openSettings.setAttribute("data-testid", "job-error-open-settings");
    const openModels = element("button", "launcher-ghost", "安装本地模型");
    openModels.type = "button";
    openModels.dataset["action"] = "open_models";
    openModels.setAttribute("data-testid", "job-error-open-models");
    fragment.append(openSettings, openModels);
    return fragment;
  }

  function renderModelDownloadConsent(consent: ModelDownloadConsent): void {
    const approval = modelApproval;
    if (approval === null) return;
    const title = element("h3", undefined, "缺少模型");
    const meta = element("dl", "launcher-job-error-meta");
    const rows: Array<[string, string]> = [
      ["模型", consent.catalog_id],
      ["下载大小", `${(consent.size_bytes / (1024 * 1024)).toFixed(1)} MiB`],
      ["来源", consent.source_url],
    ];
    if (consent.license !== null) {
      rows.push(["许可", consent.license.name]);
      rows.push(["限制", consent.license.restrictions.join("、") || "无额外限制"]);
    }
    for (const [key, value] of rows) {
      meta.append(element("dt", undefined, key), element("dd", undefined, value));
    }
    const actions = element("div", "launcher-job-error-actions");
    const license = consent.license;
    const needsLicense = license?.requires_acceptance && !license.accepted;
    const approve = element("button", "launcher-primary", needsLicense ? "接受许可并下载" : "下载并继续");
    approve.type = "button";
    approve.dataset["action"] = "approve_model_download";
    approve.setAttribute("data-testid", "job-model-download-approve");
    approve.disabled = approval.submitting || (needsLicense === true && approval.declaration === null);
    if (needsLicense) {
      actions.append(element("p", "launcher-job-error-hint", "请阅读许可摘要并声明适用范围。完整许可可在模型管理中查看。"));
      const declaration = element("select", "models-select");
      declaration.disabled = approval.submitting;
      declaration.dataset["testid"] = "job-model-license-declaration";
      declaration.required = true;
      const choose = element("option", undefined, "请选择许可声明");
      choose.value = "";
      choose.disabled = true;
      choose.selected = true;
      declaration.append(choose);
      const choices: ReadonlyArray<[LicenseDeclaration, string]> = [
        ["region_applicable", "许可适用我的所在地"],
        ["private_use", "仅本人非分发使用"],
        ["region_restricted", "我在受限地区"],
      ];
      for (const [value, label] of choices) {
        const option = element("option", undefined, label);
        option.value = value;
        declaration.append(option);
      }
      declaration.value = approval.declaration ?? "";
      declaration.addEventListener("change", () => {
        approval.declaration = choices.find(([value]) => value === declaration.value)?.[0] ?? null;
        approve.disabled = approval.submitting || approval.declaration === null;
      });
      actions.append(declaration);
    }
    const later = element("button", "launcher-ghost", "暂不下载");
    later.type = "button";
    later.setAttribute("data-testid", "job-model-download-later");
    later.dataset["action"] = "close";
    later.disabled = approval.submitting;
    const stop = element("button", "launcher-ghost", "停止任务");
    stop.type = "button";
    stop.dataset["action"] = "stop_job";
    stop.disabled = approval.submitting;
    actions.append(approve, later, stop);
    jobErrorDetail.append(title, meta, actions);
  }

  const MODEL_FAILURE_COPY: Readonly<Record<string, { readonly title: string; readonly detail: string }>> = {
    MANIFEST_INVALID: { title: "模型清单无效", detail: "请更新应用后重试。" },
    UNSUPPORTED_MODEL: { title: "模型不受支持", detail: "请选择其他模型。" },
    LICENSE_REQUIRED: { title: "需要接受许可", detail: "阅读许可并声明适用范围后再继续。" },
    INCOMPLETE_SHARDS: { title: "模型文件不完整", detail: "已保留下载内容。重新获取后会再次校验。" },
    SOURCE_CHANGED: { title: "模型来源已变化", detail: "请重新获取模型文件。" },
    TEMPLATE_UNSUPPORTED: { title: "模型格式不受支持", detail: "请选择其他模型。" },
    MODEL_IN_USE: { title: "模型正在使用", detail: "关闭使用该模型的任务后重试。" },
    ROOT_MIGRATION_FAILED: { title: "模型目录迁移失败", detail: "检查模型目录空间与权限后重试。" },
    NETWORK_OFFLINE: { title: "网络不可用", detail: "已保留已下载的部分。联网后继续，不会转用镜像或云端。" },
    NETWORK_RETRY_EXHAUSTED: { title: "下载多次失败", detail: "已保留已下载的部分。检查网络或代理后继续。" },
    SOURCE_UNAUTHORIZED: { title: "来源不可访问", detail: "当前来源拒绝访问，已停止重试。更换允许的来源后继续。" },
    SOURCE_NOT_FOUND: { title: "来源不存在", detail: "清单里的文件不在该来源。更新应用后重试。" },
    DISK_FULL: { title: "磁盘空间不足", detail: "已保留已完成的文件。释放空间后继续下载。" },
    PATH_DENIED: { title: "目录不可写", detail: "模型目录无法写入。更换可写目录后继续。" },
    CHECKSUM_MISMATCH: { title: "校验不通过", detail: "下载文件与清单不一致。重新获取文件后会再次校验。" },
    LICENSE_RESTRICTED: { title: "许可地域不适用", detail: "该模型在受限地域不提供启用。请选择其他模型。" },
    PAUSED: { title: "下载已暂停", detail: "继续任务会恢复已暂停的模型下载。" },
    CANCELLED: { title: "下载已取消", detail: "请在模型管理中查看下载状态。" },
    MODEL_OPERATION_MISSING: { title: "找不到下载任务", detail: "请在模型管理中查看模型状态。" },
    NO_PROGRESS: { title: "下载没有进展", detail: "已停止等待，已下载内容仍保留。检查网络后继续。" },
  };

  function renderModelInstallFailure(failure: ModelInstallError): void {
    const copy = MODEL_FAILURE_COPY[failure.code] ?? {
      title: "模型安装未完成",
      detail: "请在模型管理中查看安装状态。",
    };
    const title = element("h3", undefined, copy.title);
    const diagnostic = failure.diagnostic_id === null ? "" : `诊断编号：${failure.diagnostic_id}`;
    const detail = element("p", "launcher-job-error-hint", `${copy.detail}${diagnostic}`);
    const actions = element("div", "launcher-job-error-actions");
    const status = element("div", "launcher-job-error-hint");
    status.setAttribute("role", "status");
    const client = sources;
    let busy = false;
    async function recover(operation: () => Promise<void>): Promise<void> {
      if (busy) return;
      busy = true;
      status.textContent = "正在处理…";
      try {
        await operation();
      } catch (error) {
        status.textContent = `操作未完成：${typeof error === "string" ? error : errorText(error)}`;
      } finally {
        busy = false;
      }
    }
    for (const id of failure.action_ids) {
      const label = MODEL_ACTION_LABELS[id];
      if (label === undefined) continue;
      const button = element("button", id === "model.resume" ? "launcher-primary" : "launcher-ghost", label);
      button.type = "button";
      if (client !== undefined && id === "model.cleanup") {
        button.onclick = () => void recover(async () => {
          const plan = await client.planModelCleanup();
          if (plan.files.length === 0) {
            status.textContent = "模型回收站为空。请释放磁盘空间或更换目录。";
            return;
          }
          status.textContent = `将永久清理模型回收站中的 ${plan.files.length} 项（${plan.bytes} 字节）。`;
          const confirm = element("button", "launcher-ghost", "确认清理");
          confirm.type = "button";
          confirm.onclick = () => void recover(async () => {
            await client.cleanModelTrash(plan.confirmation_token);
            status.textContent = "已清理模型回收站，可继续下载。";
          });
          status.append(confirm);
        });
      } else if (client !== undefined && id === "model.choose_root") {
        button.onclick = () => void recover(async () => {
          const changed = await client.chooseModelRoot(newId());
          status.textContent = changed ? "本次运行已更换模型目录，可继续下载。" : "已取消选择目录。";
        });
      } else {
        button.dataset["action"] = id === "model.resume" || id === "model.retry_from_source" || id === "model.retry"
          ? "resume" : "open_models";
      }
      actions.append(button);
    }
    const hasResume = failure.action_ids.some((id) =>
      id === "model.resume" || id === "model.retry" || id === "model.retry_from_source");
    if ((failure.retryable || failure.action_ids.includes("model.choose_root")) && !hasResume) {
      const retry = element("button", "launcher-primary", "继续下载");
      retry.type = "button";
      retry.dataset["action"] = "resume";
      actions.append(retry);
    }
    if (!actions.hasChildNodes()) {
      const models = element("button", "launcher-ghost", "打开模型管理");
      models.type = "button";
      models.dataset["action"] = "open_models";
      actions.append(models);
    }
    jobErrorDetail.append(title, detail, actions, status);
  }

  const MODEL_ACTION_LABELS: Readonly<Record<string, string>> = {
    "model.resume": "继续下载",
    "model.configure_network": "网络设置",
    "model.import_offline": "导入离线模型",
    "model.choose_source": "更换来源",
    "model.cleanup": "清理空间",
    "model.choose_root": "更换目录",
    "model.retry_from_source": "重新获取",
    "model.verify": "验证模型",
    "model.stop_jobs": "停止任务",
    "model.unbind_provider": "修改模型设置",
    "model.retry": "重试",
    "model.choose_model": "选择其他模型",
    "model.upgrade": "更新应用",
    "model.accept_license": "阅读并接受许可",
  };

  function reimportButton(): HTMLButtonElement {
    const button = element("button", "launcher-primary", RECOVERY_CONTROLS.reimport.label);
    button.type = "button";
    button.dataset["action"] = "reimport";
    button.setAttribute("data-testid", "job-error-reimport");
    return button;
  }
  function renderJobErrorDetail(projection: JobProjection, model: ModelDownloadConsent | ModelInstallError | null): void {
    jobErrorDetail.replaceChildren();
    const error = projection.error;
    if (error === null) return;
    if (model !== null) {
      if ("decision" in model) renderModelDownloadConsent(model);
      else renderModelInstallFailure(model);
      return;
    }
    const message = errorLabel(error);
    const component = error.details.component;
    const recovery = recoveryActions(projection);
    const reimport = recovery.includes("reimport");
    const deterministic = recovery.includes("details");
    const providerConfig = recovery.includes("open_settings");
    const meta = element("dl", "launcher-job-error-meta");
    const rows: Array<[string, string]> = [
      ["失败阶段", STAGE_LABELS[error.stage] ?? error.stage],
      ["错误码", error.code],
      ["错误说明", message],
    ];
    if (component !== null) rows.push(["缺失组件", component]);
    if (error.domain_code !== null) rows.push(["详细原因", error.domain_code]);
    for (const [key, value] of rows) {
      meta.append(element("dt", undefined, key), element("dd", undefined, value));
    }
    const hints: string[] = [];
    if (reimport) hints.push(REIMPORT_HINT);
    if (deterministic) hints.push(dependencyHint(component ?? ""));
    if (providerConfig) hints.push("请打开设置选择翻译服务或安装本地模型，然后重新发起任务。");
    if (recovery.includes("resume")) {
      hints.push("手动重试会从失败阶段继续，已完成的识别和已提交的译文都会保留。");
    }
    const hint = element("p", "launcher-job-error-hint", hints.join(""));
    const actions = element("div", "launcher-job-error-actions");
    const close = element("button", "launcher-ghost", "收起");
    close.type = "button";
    close.dataset["action"] = "close";
    if (reimport) actions.append(reimportButton());
    if (providerConfig) actions.append(providerActionButtons());
    if (recovery.includes("resume")) {
      const resume = element("button", "launcher-primary", "从失败阶段重试");
      resume.type = "button";
      resume.dataset["action"] = "resume";
      resume.setAttribute("data-testid", "job-error-resume");
      actions.append(resume);
    }
    // A catalog model id (never a media binary or a shipped inference runtime)
    // is fixed by installing it, so the card opens the model manager instead of
    // offering a stage retry that can never succeed. For a video link the
    // install path accompanies the reimport rather than replacing it.
    if (deterministic && component !== null && isModelComponent(component)) {
      const openModels = element("button", "launcher-primary", "打开模型管理");
      openModels.type = "button";
      openModels.dataset["action"] = "open_models";
      openModels.setAttribute("data-testid", "job-error-open-models");
      actions.append(openModels);
    }
    const logs = element("button", "launcher-ghost", jobLogsOpen ? "收起日志" : "查看日志");
    logs.type = "button";
    logs.dataset["action"] = "logs";
    logs.setAttribute("data-testid", "job-error-logs");
    actions.append(logs);
    actions.append(close);
    jobErrorDetail.append(meta, hint, actions);
  }

  function renderJobCard(projection: JobProjection | null): void {
    if (projection === null || activeJob === null) {
      jobEngine.hidden = true;
      jobLogsToggle.hidden = true;
      jobSteps.hidden = true;
      jobSteps.replaceChildren();
      return;
    }
    const state = effectiveState(projection.state);
    const terminal = isStopped(state);
    jobCard.dataset["state"] = state;
    jobStateLabel.textContent = STATE_LABELS[state] ?? state;
    const stage = terminal
      ? projection.error !== null
        ? projection.error.stage
        : null
      : projection.stage;
    jobStage.textContent = stage === "probe_media" && !terminal && projection.progress.unit === "byte"
      ? "下载视频" : stage !== null ? STAGE_LABELS[stage] ?? stage : "";
    // The observed stage order decides which legal path ran; a repeated stage
    // (the source-language wait) is not recorded twice.
    if (projection.pipeline === "video_link" && [
      "download_subtitle", "parse_subtitle", "extract_bitmap_subtitle", "ocr_bitmap_subtitle",
    ].includes(projection.stage)) {
      if (projection.progress.total === 0) skippedStages.add(projection.stage);
      else skippedStages.delete(projection.stage);
    }
    if (seenStages[seenStages.length - 1] !== projection.stage) {
      seenStages.push(projection.stage);
      if (seenStages.length > 64) seenStages = seenStages.slice(-64);
    }
    const now = Date.now();
    sampleByteProgress(projection, now);
    if (projection.progress.unit === "page" && projection.progress.total !== null) {
      pageCount = projection.progress.total;
    }
    jobProgress.textContent = jobProgressText(projection, now);
    renderStepList(projection, terminal, state);
    const engine = engineOf(projection.providerProfileId);
    jobEngine.textContent = engine;
    jobEngine.hidden = engine === "";
    jobElapsed.textContent = elapsedText(projection);
    cancelButton.hidden = terminal;
    jobLogsToggle.hidden = diagnostics === undefined && state !== "failed";
    jobLogsToggle.textContent = jobLogsOpen ? "收起日志" : "执行日志";
    jobLogsToggle.setAttribute("aria-expanded", jobLogsOpen ? "true" : "false");
    const modelDecision = terminal ? modelAction(projection) : null;
    if (state === "failed" || modelDecision !== null) {
      const error = projection.error;
      jobError.hidden = false;
      jobError.textContent = modelDecision
        ? "模型操作需要处理 · 查看详情"
        : `${error !== null ? errorLabel(error) : "失败"} · 查看详情`;
      jobError.setAttribute("aria-expanded", jobErrorOpen ? "true" : "false");
      jobErrorDetail.hidden = !jobErrorOpen;
      renderJobErrorDetail(projection, modelDecision);
    } else if ((state === "interrupted" || state === "cancelled") &&
        recoveryActions(projection).includes("reimport")) {
      jobErrorOpen = false;
      jobError.hidden = true;
      jobErrorDetail.hidden = false;
      const actions = element("div", "launcher-job-error-actions");
      actions.append(reimportButton());
      jobErrorDetail.replaceChildren(
        element("p", "launcher-job-error-hint", REIMPORT_HINT),
        actions,
      );
    } else {
      jobErrorOpen = false;
      jobError.hidden = true;
      jobErrorDetail.hidden = true;
    }
    syncProgressBar(projection.progress, !terminal);
    const logKey = `${projection.id}|${projection.generation}|${projection.stage}|${state}`;
    if (jobLogsKey !== logKey) {
      jobLogsKey = logKey;
      if (jobLogsOpen) void loadJobLogs();
    }
  }

  async function resumeJob(job: JobSummary): Promise<void> {
    try {
      const summary = unwrap(await ipc.call("resume_job", { job_id: job.id }));
      jobErrorOpen = false;
      await startJob(summary);
    } catch (error) {
      railError = `未能继续任务：${errorText(error)}`;
      renderRightRail();
    }
  }

  function handleJobProjection(projection: JobProjection | null): void {
    const previous = jobProjection === null ? null : modelAction(jobProjection);
    const next = projection === null ? null : modelAction(projection);
    const sameJob = jobProjection?.id === projection?.id && jobProjection?.generation === projection?.generation;
    if (next !== null && "decision" in next) {
      if (!sameJob || previous === null || !("decision" in previous) ||
          previous.catalog_id !== next.catalog_id || previous.license?.text_sha256 !== next.license?.text_sha256 ||
          previous.license?.accepted !== next.license?.accepted || previous.source_url !== next.source_url) {
        modelApproval = { declaration: null, submitting: false };
        jobErrorOpen = true;
      }
    } else {
      modelApproval = null;
      if (next !== null && (!sameJob || previous === null || !("code" in previous) || previous.code !== next.code)) {
        jobErrorOpen = true;
      }
    }
    jobProjection = projection;
    if (projection !== null) {
      jobs = jobs.map((job) =>
        job.id === projection.id
          ? {
              ...job,
              state: projection.state,
              stage: projection.stage,
              progress: projection.progress,
              error: projection.error,
              generation: projection.generation,
              event_seq: projection.eventSeq,
              updated_at: projection.updatedAt,
              warnings_count: projection.warningsCount,
            }
          : job,
      );
    }
    renderJobCard(projection);
    render();
    if (
      projection !== null &&
      projection.state === "succeeded" &&
      activeJob?.cancelRequested !== true &&
      jobStore !== null &&
      view === "workspace" &&
      workspaceJobId === projection.id &&
      center === "job"
    ) {
      openDocumentView();
    }
  }

  const confirmHardsubRegion = sources?.confirmHardsubRegion === undefined
    ? undefined
    : async (documentId: string, region: BBox): Promise<void> => {
        const summary = await sources.confirmHardsubRegion?.(documentId, region);
        if (summary === undefined || disposed || jobStore?.documentId !== documentId) return;
        closeDocumentUnmount();
        await startJob(summary);
      };

  function openDocumentView(): void {
    if (disposed || jobStore === null) return;
    closeDocumentUnmount();
    documentUnmount = mountDocumentView({
      root: documentRoot,
      ipc,
      store: jobStore,
      edits,
      saveExport: context.saveExport,
      confirmHardsubRegion,
    });
    center = "document";
    render();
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
    clearLinkPreview();
    railError = null;
    closeDocumentUnmount();
    closeJobStore();
    activeJob = null;
    jobProjection = null;
    modelApproval = null;
    seenStages = [];
    skippedStages.clear();
    progressSamples = [];
    progressSampleKey = "";
    pageCount = null;
    jobError.hidden = true;
    jobErrorOpen = false;
    jobErrorDetail.hidden = true;
    resetJobLogs();
    jobBar.hidden = true;
    jobBar.removeAttribute("data-indeterminate");
    jobEngine.hidden = true;
    jobEngine.textContent = "";
    jobStep.textContent = "";
    jobElapsed.textContent = "";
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
    if (jobStore !== store || disposed) return;
    // The document kind is the authoritative mode. A freshly created Job has
    // no summary in `documents` yet, so its pipeline alone cannot tell the
    // rail which mode it belongs to; converge once the store has opened.
    const opened = store.projection.summary;
    if (opened !== null) documents.set(store.documentId, opened);
    const record = jobs.find((job) => job.id === jobId);
    if (record !== undefined) workspaceMode = modeOfJob(record);
    handleJobProjection(store.projection.job);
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
    railError = null;
    closeJobStore();
    jobs = [summary, ...jobs.filter((job) => job.id !== summary.id)];
    activeJob = { id: summary.id, cancelRequested: false };
    seenStages = [summary.stage];
    skippedStages.clear();
    progressSamples = [];
    progressSampleKey = "";
    pageCount = null;
    workspaceJobId = summary.id;
    workspaceMode = modeOfJob(summary);
    center = "job";
    view = "workspace";
    jobError.hidden = true;
    jobErrorOpen = false;
    resetJobLogs();
    // The log pane is the running Job's own explanation; open it whenever the
    // build can read diagnostics. `renderJobCard` fills it on the first patch.
    jobLogsOpen = diagnostics !== undefined;
    handleJobProjection(projectJobSnapshot(summary));
    void refreshJobs();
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
    jobStep.textContent = "";
    jobStage.textContent = "";
    jobProgress.textContent = "";
    jobElapsed.textContent = "";
    jobBar.hidden = true;
    jobError.hidden = false;
    jobError.textContent = `失败：${message}`;
    // A Job rejected at creation (no persisted row) still needs the settings
    // repair: the same two actions the persisted failure card offers.
    if (isProviderSetupError(error)) {
      jobErrorDetail.replaceChildren();
      const actions = element("div", "launcher-job-error-actions");
      actions.append(providerActionButtons());
      jobErrorDetail.append(actions);
      jobErrorOpen = true;
      jobErrorDetail.hidden = false;
      jobError.textContent = `失败：${message} · 查看操作`;
      jobError.setAttribute("aria-expanded", "true");
    } else {
      jobErrorOpen = false;
      jobErrorDetail.hidden = true;
    }
    cancelButton.hidden = true;
    center = "job";
    view = "workspace";
    render();
  }

  // --- text: the existing end-to-end flow ---
  function activeSourceLang(): string {
    return currentSettings?.source_lang ?? "auto";
  }

  function activeTargetLang(): string {
    return currentSettings?.target_lang ?? "zh-Hans";
  }


  function droppedKind(path: string): DroppedKind | null {
    const dot = path.lastIndexOf(".");
    if (dot < 0) return null;
    const extension = path.slice(dot + 1).toLowerCase();
    return DROP_KIND[extension] ?? null;
  }

  function showDropMessage(message: string): void {
    inputError.hidden = false;
    inputError.textContent = message;
    if (view === "workspace") {
      railError = message;
      renderRightRail();
    }
  }

  const UNSUPPORTED_DROP = "拖入的文件类型不支持。支持 SRT、音频、视频、图片或 PDF。";
  const UNREADABLE_DROP = "拖入的内容无法识别。请拖入文件、链接或文本。";

  /**
   * A browser starts a drag with no file path: an image arrives as a PNG
   * promise, a link as `public.url`, a text selection as plain text. Rust reads
   * the live drag pasteboard and answers one of the three; the launcher runs
   * the same creators a picked file, a pasted link or a typed sentence would.
   */
  type StagedDrop = { path: string } | { url: string } | { text: string };

  async function stageDroppedContent(): Promise<StagedDrop | null> {
    try {
      const response = await fetch("transly://drop/stage", { cache: "no-store" });
      if (!response.ok) return null;
      const body: unknown = await response.json();
      if (typeof body !== "object" || body === null) return null;
      const path = (body as { path?: unknown }).path;
      if (typeof path === "string" && path !== "") return { path };
      const url = (body as { url?: unknown }).url;
      if (typeof url === "string" && url !== "") return { url };
      const text = (body as { text?: unknown }).text;
      if (typeof text === "string" && text !== "") return { text };
      return null;
    } catch {
      return null;
    }
  }

  function readPastedImage(image: File): Promise<Uint8Array> {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onloadend = () => {
        const bytes = reader.result;
        if (bytes === null || typeof bytes === "string") reject(reader.error ?? new Error("无法读取图片"));
        else resolve(new Uint8Array(bytes));
      };
      reader.readAsArrayBuffer(image);
    });
  }

  async function onPaste(event: ClipboardEvent): Promise<void> {
    if (disposed || sources === undefined || event.clipboardData === null) return;
    const image = Array.from(event.clipboardData.files).find((file) => file.type.startsWith("image/"))
      ?? Array.from(event.clipboardData.items)
        .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
        .map((item) => item.getAsFile())
        .find((file) => file !== null)
      ?? null;
    if (image === null) return;
    event.preventDefault();
    try {
      const bytes = await readPastedImage(image);
      if (disposed) return;
      const path = await sources.stagePastedImage(bytes);
      await onDroppedPaths([path]);
    } catch (error) {
      if (disposed) return;
      showDropMessage(`无法处理剪贴板图片：${errorText(error)}。请另存图片后拖入。`);
    }
  }

  /** A native drop uses the same creators as pasted links and picked files. */
  async function onDroppedPaths(paths: readonly string[]): Promise<void> {
    if (disposed || sources === undefined) return;
    if (paths.length === 0) {
      const staged = await stageDroppedContent();
      if (staged !== null && "path" in staged) {
        await onDroppedPaths([staged.path]);
        return;
      }
      if (staged !== null) {
        if (view !== "home") onHome();
        clearLinkPreview();
        inputError.hidden = true;
        textarea.value = "url" in staged ? staged.url : staged.text;
        growInput();
        await onRun();
        return;
      }
      showDropMessage(UNREADABLE_DROP);
      return;
    }
    const acceptedIndex = paths.findIndex((candidate) => droppedKind(candidate) !== null);
    const index = acceptedIndex < 0 ? 0 : acceptedIndex;
    const path = paths[index];
    const unsupported = () => showDropMessage(`不支持「${paths.map(fileName).join("、")}」。支持 SRT、音频、视频、图片或 PDF。`);
    if (acceptedIndex < 0 && path !== undefined && /\.(zip|cbz|rar|7z)$/iu.test(path)) {
      unsupported();
      return;
    }
    if (path === undefined) {
      showDropMessage(UNSUPPORTED_DROP);
      return;
    }
    const kind = droppedKind(path) ?? "image";
    const remaining = paths.filter((_, candidateIndex) => candidateIndex !== index);
    const droppedNotice = remaining.length === 0
      ? null
      : `已使用 ${path.split(/[\\/]/).pop() || path}。一次只能处理一个文件，其余 ${remaining.length} 个未处理：${remaining.map((candidate) => candidate.split(/[\\/]/).pop() || candidate).join("、")}`;
    inputError.hidden = true;
    const request = {
      client_request_id: newId(),
      source_lang: activeSourceLang(),
      options: { target_lang: activeTargetLang() },
    };
    try {
      let summary: JobSummary;
      switch (kind) {
        case "subtitle":
          summary = await sources.createSubtitleJob({ ...request, srt_path: path });
          break;
        case "audio":
          summary = await sources.createAudioJob({ ...request, audio_path: path });
          break;
        case "video":
          summary = await sources.createVideoJob({ ...request, url: "", media_path: path });
          break;
        case "image":
          summary = await sources.createImageJob({ ...request, image_path: path });
          break;
        case "pdf":
          summary = await sources.createPdfJob({ ...request, pdf_path: path });
          break;
      }
      await startJob(summary);
      if (droppedNotice !== null) {
        if (view === "workspace") railSuccess = droppedNotice;
        showDropMessage(droppedNotice);
      }
    } catch (error) {
      if (acceptedIndex < 0 && error instanceof IpcCallError && error.messageKey === "image.format") {
        unsupported();
        return;
      }
      if (isProviderSetupError(error)) {
        showJobError(error);
        if (droppedNotice !== null) {
          if (view === "workspace") railSuccess = droppedNotice;
          showDropMessage(droppedNotice);
        }
        return;
      }
      railError = `${droppedNotice === null ? "" : `${droppedNotice}。` }未能创建拖入文件的任务：${errorText(error)}`;
      showDropMessage(railError);
    }
  }

  function createLinkJob(client: SourceClient, url: string, target: UrlTarget, requestId: string): Promise<JobSummary> {
    const request = {
      client_request_id: requestId,
      source_lang: activeSourceLang(),
      options: { target_lang: activeTargetLang() },
    };
    switch (target) {
      case "video": return client.createVideoJob({ ...request, url, media_path: null });
      case "image": return client.createImageJob({ ...request, image_path: url });
      case "web": return client.createWebJob({ ...request, url });
    }
  }

  async function submitLink(client: SourceClient, input: LinkInput, hint: UrlTarget): Promise<void> {
    const url = input.value.trim();
    const explicit = input === linkUrl;
    let target: UrlTarget;
    let requestId: string;
    if (preview?.input === input && preview.url === url) {
      const selected = previewSelect.value;
      if (selected !== "image" && selected !== "web" && selected !== "video") return;
      target = selected;
      requestId = preview.requestId;
    } else {
      clearLinkPreview();
      const revision = previewRevision;
      requestId = newId();
      (explicit ? linkUrl : inputView).after(previewRow);
      linkActions.hidden = explicit;
      previewRow.hidden = false;
      previewLabel.textContent = "正在识别链接…";
      previewSelect.hidden = true;
      confirmLink.hidden = true;
      let unavailable = false;
      try {
        target = await client.previewLink(url, requestId);
      } catch (error) {
        if (disposed || revision !== previewRevision) return;
        if (!(error instanceof IpcCallError) || error.code !== "SOURCE_UNAVAILABLE") {
          clearLinkPreview();
          const message = `无法识别链接：${errorText(error)}`;
          if (explicit) showLinkError(message);
          else showDropMessage(message);
          return;
        }
        target = hint;
        unavailable = true;
      }
      if (disposed || revision !== previewRevision || input.value.trim() !== url) return;
      if (!explicit || unavailable) {
        previewLabel.textContent = unavailable
          ? "未能读取链接，请选择处理方式"
          : `识别为${linkLabels[target]}`;
        preview = { input, url, requestId };
        previewSelect.value = target;
        previewSelect.hidden = false;
        confirmLink.hidden = false;
        return;
      }
      clearLinkPreview();
    }
    const summary = await createLinkJob(client, url, target, requestId);
    if (disposed) return;
    if (input.value.trim() === url) input.value = "";
    clearLinkPreview();
    await startJob(summary);
  }

  async function onRun(): Promise<void> {
    if (disposed || runButton.disabled) return;
    const text = textarea.value;
    if (text.trim() === "") {
      inputError.hidden = false;
      inputError.textContent = "请输入要翻译的文本或链接";
      return;
    }
    inputError.hidden = true;
    runButton.disabled = true;
    confirmLink.disabled = true;
    try {
      const target = linkTargetOf(text);
      if (target !== "text" && sources !== undefined) {
        await submitLink(sources, textarea, target);
      } else {
        const summary = unwrap(
          await ipc.call("create_text_job", {
            client_request_id: newId(),
            text,
            source_lang: activeSourceLang(),
            options: { target_lang: activeTargetLang() },
          }),
        );
        await startJob(summary);
      }
    } catch (error) {
      showJobError(error);
    } finally {
      runButton.disabled = false;
      confirmLink.disabled = false;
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
  async function onPickFile(mode: "subtitle" | "audio"): Promise<void> {
    if (sources === undefined) return;
    const status = mode === "subtitle" ? subtitleStatus : audioStatus;
    const file = mode === "subtitle" ? subtitleFile : audioFile;
    const run = mode === "subtitle" ? subtitleRun : audioRun;
    const label = mode === "subtitle" ? "字幕文件" : "音频文件";
    status.textContent = `正在选择${label}…`;
    try {
      const path = await sources.pick(mode);
      if (path === null) {
        status.textContent = `还没有选择${label}。可以再点一次，或直接关闭。`;
        return;
      }
      pendingPath[mode] = path;
      file.chosen.textContent = fileName(path);
      run.disabled = false;
      status.textContent = `已选择 ${fileName(path)}，确认后开始翻译。`;
    } catch (error) {
      status.textContent = `未能打开文件选择：${errorText(error)}`;
    }
  }

  async function onSubmitFileJob(mode: "subtitle" | "audio"): Promise<void> {
    if (sources === undefined) return;
    const path = pendingPath[mode];
    if (path === undefined) return;
    if (mode === "subtitle" ? subtitleBusy : audioBusy) return;
    const status = mode === "subtitle" ? subtitleStatus : audioStatus;
    const run = mode === "subtitle" ? subtitleRun : audioRun;
    const file = mode === "subtitle" ? subtitleFile : audioFile;
    const label = mode === "subtitle" ? "字幕" : "音频";
    if (mode === "subtitle") subtitleBusy = true;
    else audioBusy = true;
    run.disabled = true;
    status.textContent = `正在创建${label}任务…`;
    try {
      const request = {
        client_request_id: newId(),
        source_lang: activeSourceLang(),
        options: { target_lang: activeTargetLang() },
      };
      const summary =
        mode === "subtitle"
          ? await sources.createSubtitleJob({ ...request, srt_path: path })
          : await sources.createAudioJob({ ...request, audio_path: path });
      await startJob(summary);
      status.textContent = "";
      delete pendingPath[mode];
      file.chosen.textContent = "未选择文件";
      run.disabled = true;
    } catch (error) {
      run.disabled = false;
      if (isProviderSetupError(error)) return showJobError(error);
      status.textContent = `未能创建${label}任务：${errorText(error)}`;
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
    if (disposed || sources === undefined || linkRun.disabled) return;
    const url = linkUrl.value.trim();
    const hint = linkTargetOf(url);
    if (hint === "text" || !/^https?:\/\//i.test(url)) {
      showLinkError("链接需要以 http:// 或 https:// 开头。");
      return;
    }
    linkRun.disabled = true;
    confirmLink.disabled = true;
    linkError.hidden = true;
    try {
      await submitLink(sources, linkUrl, hint);
    } catch (error) {
      if (isProviderSetupError(error)) return showJobError(error);
      showLinkError(`未能创建链接任务：${errorText(error)}`);
    } finally {
      linkRun.disabled = false;
      confirmLink.disabled = false;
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
    const url = normalizeVideoLink(videoUrl.value);
    if (videoPath === null && url === "") {
      showVideoError("粘贴视频链接，或选择一个本地视频文件。");
      return;
    }
    videoRun.disabled = true;
    try {
      const summary = await sources.createVideoJob({
        client_request_id: newId(),
        url: videoPath === null ? url : "",
        source_lang: activeSourceLang(),
        media_path: videoPath,
        options: { target_lang: activeTargetLang() },
      });
      await startJob(summary);
      videoUrl.value = "";
      videoPath = null;
      videoSource.textContent = "";
      videoError.hidden = true;
    } catch (error) {
      if (isProviderSetupError(error)) return showJobError(error);
      showVideoError(`未能创建视频任务：${errorText(error)}`);
    } finally {
      videoRun.disabled = false;
    }
  }

  // --- screen mode: two explicit entries ---
  async function onScreen(kind: "screenshot" | "selection", label: string): Promise<void> {
    if (kind === "screenshot") {
      if (context.speech === undefined || context.onScreenRegionSelected === undefined) {
        screenStatus.textContent = "截图区域选择暂不可用，请导入图片。";
        return;
      }
      screenStatus.textContent = "请拖拽框选截图区域，然后确认";
      try {
        await context.speech.barOpenRegion(true);
      } catch (error) {
        screenStatus.textContent = `无法打开截图区域选择：${errorText(error)}。请导入图片。`;
      }
      return;
    }
    if (sources === undefined) {
      screenStatus.textContent = "划词翻译暂不可用，请导入图片或文本。";
      return;
    }
    screenStatus.textContent = `正在打开${label}…`;
    try {
      const snapshot = await sources.startScreenCapture(kind);
      const failure = snapshot.error ?? null;
      if (failure !== null) {
        screenStatus.textContent = `${label}未开始：${messageText(failure.message_key, failure.code)}${remedyFor(failure)}`;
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

  function showImageError(message: string): void {
    imageError.hidden = false;
    imageError.textContent = message;
  }

  async function onImagePick(kind: "image" | "pdf"): Promise<void> {
    if (sources === undefined) return;
    const button = kind === "image" ? imagePick : imagePdfPick;
    button.disabled = true;
    try {
      const path = await sources.pick(kind);
      if (path === null) return;
      pendingImage = { kind, path };
      imageUrl.value = "";
      imageSource.textContent = `已选择：${fileName(path)}`;
      imageSource.dataset["filled"] = "true";
      imageError.hidden = true;
    } catch (error) {
      showImageError(`未能打开文件选择：${errorText(error)}`);
    } finally {
      button.disabled = false;
    }
  }

  function onImageUrlInput(): void {
    pendingImage = null;
    imageSource.textContent = imageSourceEmpty;
    imageSource.dataset["filled"] = "false";
    imageError.hidden = true;
  }

  async function onImageRun(): Promise<void> {
    if (sources === undefined) return;
    const url = imageUrl.value.trim();
    if (pendingImage === null && url === "") {
      showImageError("粘贴图片链接，或选择本地图片 / PDF。");
      return;
    }
    if (pendingImage === null) {
      const lower = url.toLowerCase();
      if (!lower.startsWith("http://") && !lower.startsWith("https://")) {
        showImageError("图片链接需要以 http:// 或 https:// 开头。");
        return;
      }
    }
    imageRun.disabled = true;
    try {
      const request = {
        client_request_id: newId(),
        source_lang: activeSourceLang(),
        options: { target_lang: activeTargetLang() },
      };
      const summary =
        pendingImage === null
          ? await sources.createImageJob({ ...request, image_path: url })
          : pendingImage.kind === "image"
            ? await sources.createImageJob({ ...request, image_path: pendingImage.path })
            : await sources.createPdfJob({ ...request, pdf_path: pendingImage.path });
      await startJob(summary);
      imageUrl.value = "";
      pendingImage = null;
      imageSource.textContent = imageSourceEmpty;
      imageSource.dataset["filled"] = "false";
      imageError.hidden = true;
    } catch (error) {
      if (isProviderSetupError(error)) return showJobError(error);
      showImageError(`未能创建图片任务：${errorText(error)}`);
    } finally {
      imageRun.disabled = false;
    }
  }

  // --- workspace navigation ---

  /** A mode chip opens that mode's workspace and selects its newest task. */
  function onModeClick(mode: ModeId): void {
    if (modeButtons.get(mode)?.dataset["disabled"] === "true") return;
    resetJob();
    workspaceMode = mode;
    workspaceJobId = null;
    center = "empty";
    view = "workspace";
    render();
    const newest = jobs.filter((job) => modeOfJob(job) === mode).sort(newestFirst)[0];
    if (newest !== undefined) void focusJob(newest.id);
  }

  // --- horizontal gestures ---------------------------------------------------
  // Fingers right is `wheel.deltaX < 0`. A rightward swipe that starts on a
  // task row deletes that row on release; any other rightward swipe goes back.
  // The release edge arrives on the native `transly:trackpad-phase` stream when
  // the platform sends one, and a settle timer covers a plain wheel that sends
  // none. Leftward movement is inert: nothing goes back on a left swipe.
  type GestureKind = "back" | "row";

  interface HorizontalGesture {
    kind: GestureKind;
    /** Row gestures only: the Job this row deletes. */
    jobId: string | null;
    /** The `<li>` that collapses after the row plays out. */
    item: HTMLElement | null;
    /** The `<button>` that slides over the delete affordance. */
    row: HTMLButtonElement | null;
    /** Accumulated pointer travel, positive = fingers moved right. */
    travel: number;
    /** `travel` crossed the commit threshold. */
    armed: boolean;
    /** A native phase stream drives this gesture, so it owns the release. */
    native: boolean;
    /** Fallback release timer for a wheel that carries no phase. */
    settle: number | null;
  }

  const SWIPE_COMMIT = 64;
  const ROW_TRAVEL_MAX = 110;
  const BACK_TRAVEL_MAX = 160;
  const SETTLE_MS = 260;
  const SPRING_MS = 180;
  /** A native stream that never sends its terminal edge must not freeze pages. */
  const WATCHDOG_MS = 1800;
  /** Momentum wheels right after a release must not begin a new gesture. */
  const COAST_MS = 400;

  let gesture: HorizontalGesture | null = null;
  /** Set while AppKit reports a scroll phase stream; a wheel may arrive first. */
  let nativeStream = false;
  let backNavigating = false;
  let watchdog: number | null = null;
  let ignoreWheelUntil = 0;
  // Gestures, their settle animations and the row delete keep the lists
  // frozen. Rebuilding a list mid-gesture detaches the node being animated and
  // resurrects a row that is already playing out.
  let listLocks = 0;
  let pendingRender = false;

  function stopWatchdog(): void {
    if (watchdog === null) return;
    window.clearTimeout(watchdog);
    watchdog = null;
  }

  /** Reset the gesture that lost its terminal edge; a watchdog never deletes. */
  function restartWatchdog(): void {
    stopWatchdog();
    watchdog = window.setTimeout(() => {
      watchdog = null;
      if (gesture !== null) cancelGesture();
    }, WATCHDOG_MS);
  }

  /** Ignore the coasting wheels AppKit sends after the fingers lift. */
  function startCoast(): void {
    ignoreWheelUntil = performance.now() + COAST_MS;
  }

  function listFrozen(): boolean {
    return listLocks > 0;
  }

  function lockList(): void {
    listLocks += 1;
  }

  function unlockList(): void {
    listLocks = Math.max(0, listLocks - 1);
    if (listLocks === 0) flushPendingRender();
  }

  /** One deferred repaint after the gesture or delete settles. */
  function flushPendingRender(): void {
    if (disposed || !pendingRender || listFrozen()) return;
    pendingRender = false;
    render();
  }

  /** The topmost sheet that a back gesture should close first. */
  function openStep(): HTMLElement | null {
    if (!featuresSection.hidden) return featuresSection;
    for (const overlay of overlays) {
      if (!overlay.section.hidden) return overlay.section;
    }
    return null;
  }

  function stopAnimations(element: HTMLElement): void {
    if (typeof element.getAnimations !== "function") return;
    for (const animation of element.getAnimations()) animation.cancel();
  }

  /** Fingers right slides the page right; a sheet closes without a slide. */
  function paintBack(travel: number): void {
    if (openStep() !== null) return;
    const shift = Math.min(travel * 0.45, 48);
    workspace.style.transform = `translateX(${shift}px)`;
    workspace.style.opacity = `${Math.max(0.6, 1 - shift / 160)}`;
  }

  /** Clear the live slide, gliding it home when a gesture left a shift. */
  function resetBackVisual(animateBack = true): Promise<void> {
    const from = workspace.style.transform;
    const fromOpacity = workspace.style.opacity;
    const glide =
      animateBack &&
      from !== "" &&
      typeof workspace.animate === "function" &&
      !prefersReducedMotion();
    workspace.style.transform = "";
    workspace.style.opacity = "";
    if (!glide) return Promise.resolve();
    return animate(
      workspace,
      [
        { transform: from, opacity: fromOpacity === "" ? 1 : Number(fromOpacity) },
        { transform: "translateX(0)", opacity: 1 },
      ],
      { duration: SPRING_MS, easing: "cubic-bezier(.23,1,.32,1)" },
    );
  }

  /** Back one step: close a sheet, else leave the workspace for home. */
  async function goBack(): Promise<void> {
    if (disposed || backNavigating) return;
    const step = openStep();
    if (step === null && view !== "workspace") return;
    backNavigating = true;
    try {
      if (step !== null) {
        await animate(
          step,
          [
            { opacity: 1, transform: "translate(-50%, -50%)" },
            { opacity: 0, transform: "translate(-50%, -50%) translateX(-20px)" },
          ],
          { duration: 140, easing: "ease-out" },
        );
        hideOverlay();
        stopAnimations(step);
        return;
      }
      const from = workspace.style.transform === "" ? "translateX(0)" : workspace.style.transform;
      const fromOpacity = workspace.style.opacity === "" ? 1 : Number(workspace.style.opacity);
      if (typeof workspace.animate !== "function" || prefersReducedMotion()) {
        onHome();
        return;
      }
      // Render home underneath a visual snapshot of the workspace, then move
      // both at once. Hiding the workspace before the home exists would fade
      // the whole window to its backdrop for two frames.
      const ghost = workspace.cloneNode(true) as HTMLElement;
      ghost.classList.add("launcher-exit-ghost");
      ghost.setAttribute("aria-hidden", "true");
      ghost.style.transform = from;
      ghost.style.opacity = `${fromOpacity}`;
      shell.append(ghost);
      onHome();
      await Promise.all([
        animate(
          ghost,
          [
            { transform: from, opacity: fromOpacity },
            { transform: "translateX(72px)", opacity: 0 },
          ],
          { duration: 180, easing: "cubic-bezier(.32,.72,0,1)" },
        ).finally(() => ghost.remove()),
        animate(
          homeView,
          [
            { transform: "translateX(-28px)", opacity: 0.4 },
            { transform: "translateX(0)", opacity: 1 },
          ],
          { duration: 220, easing: "cubic-bezier(.22,1,.36,1)" },
        ),
      ]);
    } finally {
      backNavigating = false;
    }
  }

  function onHome(): void {
    if (disposed) return;
    void resetBackVisual(false);
    hideOverlay();
    resetJob();
    view = "home";
    render();
    void refreshJobs();
  }

  /** 新建任务 shows the mode's create panel with no task selected. */
  function onNewTask(): void {
    if (disposed) return;
    resetJob();
    workspaceJobId = null;
    center = "create";
    view = "workspace";
    render();
    if (workspaceMode === "subtitle" || workspaceMode === "audio") {
      const file = workspaceMode === "subtitle" ? subtitleFile : audioFile;
      const path = pendingPath[workspaceMode];
      file.chosen.textContent = path === undefined ? "未选择文件" : fileName(path);
    }
  }

  /** 取消 in the create view returns to the newest task of the mode, or empty. */
  function onCancelCreate(): void {
    if (disposed) return;
    const newest = jobs.filter((job) => modeOfJob(job) === workspaceMode).sort(newestFirst)[0];
    resetJob();
    workspaceJobId = null;
    if (newest === undefined) {
      center = "empty";
      render();
      return;
    }
    void focusJob(newest.id);
  }

  async function openReadOnlyDocument(documentId: string): Promise<void> {
    if (disposed) return;
    resetJob();
    const store = new DocumentStore({ ipc, documentId, jobId: null });
    jobStore = store;
    try {
      await store.open();
    } catch (error) {
      closeJobStore();
      showJobError(error);
      return;
    }
    if (disposed || jobStore !== store) return;
    documentUnmount = mountDocumentView({
      root: documentRoot,
      ipc,
      store,
      edits,
      saveExport: context.saveExport,
      confirmHardsubRegion,
    });
    center = "document";
    render();
  }

  // --- right rail: source/target language for new tasks and task actions ---

  function onLanguage(field: "source_lang" | "target_lang", lang: string): Promise<void> {
    if (disposed || currentSettings === null) return Promise.resolve();
    railError = null;
    const next: Settings =
      field === "source_lang"
        ? { ...currentSettings, source_lang: lang }
        : { ...currentSettings, target_lang: lang };
    return (async (): Promise<void> => {
      try {
        const saved = await settings.set(next);
        if (disposed) return;
        currentSettings = saved;
        applyTheme(saved.theme);
        render();
      } catch (error) {
        if (disposed) return;
        railError = `未能保存语言：${errorText(error)}`;
        renderRightRail();
      }
    })();
  }

  async function approveJobModelDownload(projection: JobProjection): Promise<void> {
    const approval = modelApproval;
    const consent = modelAction(projection);
    if (approval === null || approval.submitting || consent === null || !("decision" in consent)) return;
    const license = consent.license;
    const needsLicense = license?.requires_acceptance && !license.accepted;
    const declaration = needsLicense ? approval.declaration : null;
    if (needsLicense && declaration === null) return;
    approval.submitting = true;
    railError = null;
    renderJobCard(projection);
    try {
      const summary = unwrap(await ipc.call("approve_job_model_download", {
        job_id: projection.id,
        declaration,
      }));
      if (disposed || modelApproval !== approval) return;
      await startJob(summary);
    } catch (error) {
      if (disposed || modelApproval !== approval) return;
      approval.submitting = false;
      renderJobCard(jobProjection);
      railError = `未能继续模型下载：${errorText(error)}`;
      renderRightRail();
    }
  }
  async function stopConsentWait(job: JobSummary): Promise<void> {
    try {
      const summary = unwrap(await ipc.call("cancel_job", { job_id: job.id }));
      if (activeJob?.id === summary.id) handleJobProjection(projectJobSnapshot(summary));
      await refreshJobs();
    } catch (error) {
      railError = `未能停止任务：${errorText(error)}`;
      renderRightRail();
    }
  }


  async function onJobAction(action: string | undefined): Promise<void> {
    if (disposed) return;
    railError = null;
    if (action === "open_models" || action === "open_settings") {
      renderRightRail();
      await context.openPreferences(action === "open_models" ? "models" : "providers");
      return;
    }
    const job = selectedJob();
    if (job === null) return;
    if (action === "reimport") {
      workspaceMode = modeOfJob(job);
      onNewTask();
      return;
    }
    if (action === "details" && jobProjection !== null) {
      jobErrorOpen = true;
      renderJobCard(jobProjection);
      renderRightRail();
      return;
    }
    if (action !== "resume" && action !== "pause") return;
    runAction.disabled = true;
    if (action === "resume") return resumeJob(job);
    try {
      const summary = unwrap(await ipc.call("cancel_job", { job_id: job.id }));
      if (activeJob?.id === summary.id) {
        handleJobProjection(projectJobSnapshot(summary));
      }
      await refreshJobs();
    } catch (error) {
      railError = `未能更新任务：${errorText(error)}`;
      renderRightRail();
    }
  }

  async function onRetranslateSelected(): Promise<void> {
    const job = selectedJob();
    if (
      disposed ||
      job === null ||
      job.document_id === null ||
      edits === undefined
    ) {
      return;
    }
    railError = null;
    retranslateAction.disabled = true;
    try {
      const summary = await edits.retranslate(job.document_id, { rerunNonce: newId() });
      await startJob(summary);
    } catch (error) {
      railError = `未能重新翻译：${errorText(error)}`;
      renderRightRail();
    }
  }

  async function deleteJobById(jobId: string): Promise<boolean> {
    if (disposed || edits === undefined) return false;
    const job = jobs.find((item) => item.id === jobId);
    if (job === undefined) return false;
    railError = null;
    deleteAction.disabled = true;
    try {
      await edits.deleteJob(jobId);
      jobs = jobs.filter((item) => item.id !== jobId);
      if (workspaceJobId === jobId) {
        workspaceJobId = null;
        center = "empty";
        resetJob();
      }
      render();
      await refreshJobs();
      return true;
    } catch (error) {
      railError = `未能删除任务：${errorText(error)}`;
      // The swipe already removed the row visually; put it back.
      render();
      return false;
    }
  }

  function onDeleteSelected(): void {
    const job = selectedJob();
    if (job !== null) void deleteJobById(job.id);
  }

  function growInput(): void {
    textarea.style.height = "auto";
    // One line is 22px. A taller empty field would top-align the text and sit
    // above the composer's centre; the field only grows past one line on wrap.
    textarea.style.height = `${Math.min(Math.max(textarea.scrollHeight || 22, 22), 120)}px`;
  }

  // --- listeners ---
  const runListener = () => void onRun();
  /**
   * ⌘↵ / Ctrl+↵ is the shortcut the submit button prints, so it belongs to the
   * focused window instead of the composer's caret. It stays inert whenever the
   * composer is off screen (workspace) or covered (an overlay), so it never
   * submits text the user cannot see.
   */
  const submitKeyListener = (event: KeyboardEvent): void => {
    if (event.key !== "Enter" || event.isComposing) return;
    if (!event.metaKey && !event.ctrlKey) return;
    if (view !== "home" || overlayVisible()) return;
    event.preventDefault();
    if (runButton.disabled) return;
    void onRun();
  };
  const cancelListener = () => void onCancel();
  const titleListener = () => onHome();
  const titleKeyListener = (event: KeyboardEvent): void => {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    onHome();
  };
  const settingsListener = () => {
    void context.openPreferences();
  };
  const barListener = () => {
    // The bar mounts whatever result document the workspace has open; with
    // none open it starts at the idle loader instead of an invented document.
    const documentId = center === "document" ? jobStore?.documentId : undefined;
    void context.speech?.barOpen(documentId).catch(() => {
      /* a failed open leaves the launcher view as it was */
    });
  };
  const updateInstallListener = () => void installFromPrompt();
  const updateManualListener = (): void => {
    const update = context.update;
    if (update === undefined || updateBusy) return;
    void update.openRelease().catch(() => {
      /* a failed open leaves the manual download path as it was */
    });
  };
  const updateDismissListener = () => closeUpdatePrompt();
  const updateKeyListener = (event: KeyboardEvent): void => {
    if (event.key !== "Escape" || updateDialog.hidden) return;
    event.preventDefault();
    closeUpdatePrompt();
  };
  const historyListener = () => toggleOverlay("history");
  const jobErrorListener = () => {
    if (jobProjection === null) return;
    jobErrorOpen = !jobErrorOpen;
    renderJobCard(jobProjection);
  };
  const jobLogsToggleListener = () => toggleJobLogs();
  const jobErrorDetailListener = (event: Event) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const action = target.closest<HTMLElement>("[data-action]")?.dataset["action"];
    if (action === "logs") {
      toggleJobLogs();
    } else if (action === "close") {
      jobErrorOpen = false;
      if (jobProjection !== null) renderJobCard(jobProjection);
    } else if (action === "stop_job") {
      const job = selectedJob();
      if (job !== null) void stopConsentWait(job);
    } else if (action === "approve_model_download") {
      if (jobProjection !== null) void approveJobModelDownload(jobProjection);
    } else if (action !== undefined) {
      void onJobAction(action);
    }
  };
  const jobLogsListener = (event: Event) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const action = target.closest<HTMLElement>("[data-action]")?.dataset["action"];
    if (action === "copy") {
      void copyJobLogs();
    } else if (action === "reveal") {
      void revealJobLogs();
    } else if (action === "refresh") {
      void loadJobLogs();
    }
  };
  const railToggleListener = () => {
    rightRailCollapsed = !rightRailCollapsed;
    applyRightRail();
  };
  const railCollapseListener = () => {
    rightRailCollapsed = true;
    applyRightRail();
  };
  const railLeftCollapseListener = () => {
    leftRailCollapsed = true;
    applyLeftRail();
  };
  const railLeftExpandListener = () => {
    leftRailCollapsed = false;
    applyLeftRail();
  };
  const inputListener = () => {
    clearLinkPreview();
    growInput();
  };
  const videoPickListener = () => void onVideoPick();
  const videoRunListener = () => void onVideoRun();
  const videoUrlListener = () => onVideoUrlInput();
  const linkRunListener = () => void onLinkRun();
  const confirmLinkListener = () => {
    if (preview?.input === linkUrl) void onLinkRun();
    else if (preview?.input === textarea) void onRun();
  };
  const linkUrlListener = () => {
    clearLinkPreview();
    linkError.hidden = true;
  };
  const screenShotListener = () => void onScreen("screenshot", "截图翻译");
  const screenSelectionListener = () => void onScreen("selection", "划词翻译");
  const imagePickListener = () => void onImagePick("image");
  const imagePdfPickListener = () => void onImagePick("pdf");
  const imageRunListener = () => void onImageRun();
  const imageUrlListener = () => onImageUrlInput();
  const subtitlePickListener = () => void onPickFile("subtitle");
  const subtitleRunListener = () => void onSubmitFileJob("subtitle");
  const audioPickListener = () => void onPickFile("audio");
  const audioRunListener = () => void onSubmitFileJob("audio");
  const taskClickListener = (event: Event) => onTaskClick(event);
  const newTaskListener = () => onNewTask();
  const cancelCreateListener = () => onCancelCreate();
  const sourceLangListeners = new Map<string, () => void>();
  for (const lang of sourceLangButtons.keys()) {
    sourceLangListeners.set(lang, () => void onLanguage("source_lang", lang));
  }
  const targetLangListeners = new Map<string, () => void>();
  for (const lang of targetLangButtons.keys()) {
    targetLangListeners.set(lang, () => void onLanguage("target_lang", lang));
  }
  const sourceSelectListener = () => void onLanguage("source_lang", sourceSelect.value);
  const targetSelectListener = () => void onLanguage("target_lang", targetSelect.value);
  const runActionListener = () => void onJobAction(runAction.dataset["action"]);
  const retranslateListener = () => void onRetranslateSelected();
  const deleteListener = () => onDeleteSelected();

  textarea.addEventListener("paste", onPaste);
  disposers.push(() => textarea.removeEventListener("paste", onPaste));
  runButton.addEventListener("click", runListener);
  confirmLink.addEventListener("click", confirmLinkListener);
  cancelButton.addEventListener("click", cancelListener);
  titlebarLabel.addEventListener("click", titleListener);
  titlebarLabel.addEventListener("keydown", titleKeyListener);
  barButton.addEventListener("click", barListener);
  historyButton.addEventListener("click", historyListener);
  jobError.addEventListener("click", jobErrorListener);
  jobLogsToggle.addEventListener("click", jobLogsToggleListener);
  jobErrorDetail.addEventListener("click", jobErrorDetailListener);
  jobLogs.addEventListener("click", jobLogsListener);
  railToggle.addEventListener("click", railToggleListener);
  railCollapse.addEventListener("click", railCollapseListener);
  railCollapseLeft.addEventListener("click", railLeftCollapseListener);
  railExpand.addEventListener("click", railLeftExpandListener);
  settingsButton.addEventListener("click", settingsListener);
  updateInstallButton.addEventListener("click", updateInstallListener);
  updateManualButton.addEventListener("click", updateManualListener);
  updateLaterButton.addEventListener("click", updateDismissListener);
  updateScrim.addEventListener("click", updateDismissListener);
  document.addEventListener("keydown", updateKeyListener);
  textarea.addEventListener("input", inputListener);
  document.addEventListener("keydown", submitKeyListener);
  videoPick.addEventListener("click", videoPickListener);
  videoRun.addEventListener("click", videoRunListener);
  videoUrl.addEventListener("input", videoUrlListener);
  linkRun.addEventListener("click", linkRunListener);
  linkUrl.addEventListener("input", linkUrlListener);
  screenShot.addEventListener("click", screenShotListener);
  screenSelection.addEventListener("click", screenSelectionListener);
  imagePick.addEventListener("click", imagePickListener);
  imagePdfPick.addEventListener("click", imagePdfPickListener);
  imageRun.addEventListener("click", imageRunListener);
  imageUrl.addEventListener("input", imageUrlListener);
  subtitleFile.pick.addEventListener("click", subtitlePickListener);
  subtitleRun.addEventListener("click", subtitleRunListener);
  audioFile.pick.addEventListener("click", audioPickListener);
  audioRun.addEventListener("click", audioRunListener);
  homeList.addEventListener("click", taskClickListener);
  railScroll.addEventListener("click", taskClickListener);
  newTaskButton.addEventListener("click", newTaskListener);
  emptyCreate.addEventListener("click", newTaskListener);
  cancelCreateButton.addEventListener("click", cancelCreateListener);
  for (const [lang, button] of sourceLangButtons) {
    const listener = sourceLangListeners.get(lang);
    if (listener !== undefined) button.addEventListener("click", listener);
  }
  for (const [lang, button] of targetLangButtons) {
    const listener = targetLangListeners.get(lang);
    if (listener !== undefined) button.addEventListener("click", listener);
  }
  sourceSelect.addEventListener("change", sourceSelectListener);
  targetSelect.addEventListener("change", targetSelectListener);
  runAction.addEventListener("click", runActionListener);
  retranslateAction.addEventListener("click", retranslateListener);
  deleteAction.addEventListener("click", deleteListener);
  disposers.push(
    () => runButton.removeEventListener("click", runListener),
    () => confirmLink.removeEventListener("click", confirmLinkListener),
    () => cancelButton.removeEventListener("click", cancelListener),
    () => titlebarLabel.removeEventListener("click", titleListener),
    () => titlebarLabel.removeEventListener("keydown", titleKeyListener),
    () => barButton.removeEventListener("click", barListener),
    () => historyButton.removeEventListener("click", historyListener),
    () => jobError.removeEventListener("click", jobErrorListener),
    () => jobErrorDetail.removeEventListener("click", jobErrorDetailListener),
    () => jobLogs.removeEventListener("click", jobLogsListener),
    () => jobLogsToggle.removeEventListener("click", jobLogsToggleListener),
    () => railToggle.removeEventListener("click", railToggleListener),
    () => railCollapse.removeEventListener("click", railCollapseListener),
    () => railCollapseLeft.removeEventListener("click", railLeftCollapseListener),
    () => railExpand.removeEventListener("click", railLeftExpandListener),
    () => settingsButton.removeEventListener("click", settingsListener),
    () => updateInstallButton.removeEventListener("click", updateInstallListener),
    () => updateManualButton.removeEventListener("click", updateManualListener),
    () => updateLaterButton.removeEventListener("click", updateDismissListener),
    () => updateScrim.removeEventListener("click", updateDismissListener),
    () => document.removeEventListener("keydown", updateKeyListener),
    () => textarea.removeEventListener("input", inputListener),
    () => document.removeEventListener("keydown", submitKeyListener),
    () => videoPick.removeEventListener("click", videoPickListener),
    () => videoRun.removeEventListener("click", videoRunListener),
    () => videoUrl.removeEventListener("input", videoUrlListener),
    () => linkRun.removeEventListener("click", linkRunListener),
    () => linkUrl.removeEventListener("input", linkUrlListener),
    () => screenShot.removeEventListener("click", screenShotListener),
    () => screenSelection.removeEventListener("click", screenSelectionListener),
    () => imagePick.removeEventListener("click", imagePickListener),
    () => imagePdfPick.removeEventListener("click", imagePdfPickListener),
    () => imageRun.removeEventListener("click", imageRunListener),
    () => imageUrl.removeEventListener("input", imageUrlListener),
    () => subtitleFile.pick.removeEventListener("click", subtitlePickListener),
    () => subtitleRun.removeEventListener("click", subtitleRunListener),
    () => audioFile.pick.removeEventListener("click", audioPickListener),
    () => audioRun.removeEventListener("click", audioRunListener),
    () => homeList.removeEventListener("click", taskClickListener),
    () => railScroll.removeEventListener("click", taskClickListener),
    () => newTaskButton.removeEventListener("click", newTaskListener),
    () => emptyCreate.removeEventListener("click", newTaskListener),
    () => cancelCreateButton.removeEventListener("click", cancelCreateListener),
    () => {
      for (const [lang, button] of sourceLangButtons) {
        const listener = sourceLangListeners.get(lang);
        if (listener !== undefined) button.removeEventListener("click", listener);
      }
      for (const [lang, button] of targetLangButtons) {
        const listener = targetLangListeners.get(lang);
        if (listener !== undefined) button.removeEventListener("click", listener);
      }
    },
    () => sourceSelect.removeEventListener("change", sourceSelectListener),
    () => targetSelect.removeEventListener("change", targetSelectListener),
    () => runAction.removeEventListener("click", runActionListener),
    () => retranslateAction.removeEventListener("click", retranslateListener),
    () => deleteAction.removeEventListener("click", deleteListener),
  );

  for (const [id, button] of modeButtons) {
    const listener = () => onModeClick(id);
    button.addEventListener("click", listener);
    disposers.push(() => button.removeEventListener("click", listener));
  }

  /**
   * Start the gesture this wheel event belongs to. A swipe that starts on a
   * task row is a delete; any other rightward swipe is the back edge. Returns
   * false when it starts somewhere with nothing to go back to.
   */
  function beginGesture(event: WheelEvent): boolean {
    const target = event.target;
    const row =
      target instanceof Element ? target.closest<HTMLButtonElement>("[data-job-id]") : null;
    const jobId = row?.dataset["jobId"];
    if (row !== null && jobId !== undefined) {
      const item = row.closest<HTMLElement>(".launcher-task") ?? row;
      item.classList.add("is-swiping");
      row.style.transition = "none";
      gesture = {
        kind: "row",
        jobId,
        item,
        row,
        travel: 0,
        armed: false,
        native: nativeStream,
        settle: null,
      };
      lockList();
      return true;
    }
    if (openStep() === null && view !== "workspace") return false;
    gesture = {
      kind: "back",
      jobId: null,
      item: null,
      row: null,
      travel: 0,
      armed: false,
      native: nativeStream,
      settle: null,
    };
    lockList();
    return true;
  }

  /** Drop the fallback timer without touching the visuals. */
  function clearSettle(current: HorizontalGesture): void {
    if (current.settle === null) return;
    window.clearTimeout(current.settle);
    current.settle = null;
  }

  /** Release without a commit: the row springs back, the page glides home. */
  function cancelGesture(animateBack = true): void {
    const current = gesture;
    if (current === null) return;
    gesture = null;
    stopWatchdog();
    clearSettle(current);
    nativeStream = false;
    if (current.kind === "back") {
      void resetBackVisual(animateBack).then(unlockList);
      return;
    }
    const { item, row, travel } = current;
    if (item === null || row === null) {
      unlockList();
      return;
    }
    const settle = (): void => {
      item.classList.remove("is-swiping", "is-armed", "is-deleting");
      row.style.transform = "";
      row.style.transition = "";
      unlockList();
    };
    if (
      !animateBack ||
      travel <= 0 ||
      typeof row.animate !== "function" ||
      prefersReducedMotion()
    ) {
      settle();
      return;
    }
    void animate(
      row,
      [{ transform: `translateX(${travel}px)` }, { transform: "translateX(0)" }],
      { duration: SPRING_MS, easing: "cubic-bezier(.23,1,.32,1)" },
    ).then(settle);
  }

  /** Release past the threshold: leave the workspace, or delete the row. */
  function commitGesture(current: HorizontalGesture): void {
    if (current.kind === "back") {
      gesture = null;
      stopWatchdog();
      clearSettle(current);
      nativeStream = false;
      // goBack slides from wherever the gesture left the workspace.
      void goBack().finally(unlockList);
      return;
    }
    void playRowOut(current);
  }

  /**
   * The row delete, in one lock: the row slides out, the item collapses, then
   * the backend delete runs. Nothing deletes before either animation finishes.
   */
  async function playRowOut(current: HorizontalGesture): Promise<void> {
    gesture = null;
    stopWatchdog();
    clearSettle(current);
    nativeStream = false;
    const { item, row, jobId, travel } = current;
    if (item === null || row === null || jobId === null) {
      unlockList();
      return;
    }
    item.classList.add("is-deleting");
    const start = Math.max(travel, 24);
    const homeScroll = homeList.scrollTop;
    const railScrollTop = railScroll.scrollTop;
    try {
      await animate(
        row,
        [
          { transform: `translateX(${start}px)`, opacity: 1 },
          { transform: "translateX(110%)", opacity: 0 },
        ],
        { duration: 300, easing: "cubic-bezier(.32,.72,0,1)", fill: "forwards" },
      );
      const height = row.getBoundingClientRect().height;
      await animate(
        item,
        [
          { height: `${height}px`, opacity: 1 },
          { height: "0px", opacity: 0 },
        ],
        { duration: 240, easing: "ease-out", fill: "forwards" },
      );
      const removed = await deleteJobById(jobId);
      if (!removed) {
        // A delete can be refused before it renders (no edit client, stale
        // row). The row already played out, so put it back.
        stopAnimations(item);
        item.classList.remove("is-swiping", "is-armed", "is-deleting");
        item.style.height = "";
        item.style.opacity = "";
        row.style.transform = "";
        row.style.transition = "";
      }
    } finally {
      unlockList();
      // The rebuilt list starts at the top; keep the reader where they were.
      homeList.scrollTop = homeScroll;
      railScroll.scrollTop = railScrollTop;
    }
  }

  /** The release edge, from the native stream or the fallback timer. */
  function releaseGesture(phase: "ended" | "cancelled"): void {
    const current = gesture;
    nativeStream = false;
    stopWatchdog();
    // AppKit keeps sending momentum wheels after the release; they must not
    // start a second gesture on the row under the cursor.
    startCoast();
    if (current === null) return;
    current.native = true;
    clearSettle(current);
    if (phase === "cancelled" || !current.armed) {
      cancelGesture();
      return;
    }
    commitGesture(current);
  }

  const onShellWheel = (event: WheelEvent): void => {
    if (Math.abs(event.deltaX) <= Math.abs(event.deltaY) * 1.25) return;
    // Momentum after a release is the coast, not a new swipe.
    if (performance.now() < ignoreWheelUntil) return;
    // Only a rightward movement starts a gesture; an active gesture follows
    // either direction so a swipe back toward the origin disarms the delete.
    if (gesture === null) {
      if (event.deltaX >= 0 || backNavigating) return;
      if (!beginGesture(event)) return;
    }
    const current = gesture;
    if (current === null) return;
    restartWatchdog();
    const max = current.kind === "row" ? ROW_TRAVEL_MAX : BACK_TRAVEL_MAX;
    current.travel = Math.min(Math.max(current.travel - event.deltaX, 0), max);
    current.armed = current.travel >= SWIPE_COMMIT;
    if (current.kind === "row") {
      if (current.row !== null && current.item !== null) {
        current.row.style.transform = `translateX(${current.travel}px)`;
        current.item.classList.toggle("is-armed", current.armed);
      }
    } else {
      paintBack(current.travel);
    }
    clearSettle(current);
    // A native stream owns the release edge, so holding never commits.
    if (current.native) return;
    current.settle = window.setTimeout(() => {
      if (gesture !== current) return;
      current.settle = null;
      if (current.armed) commitGesture(current);
      else cancelGesture();
    }, SETTLE_MS);
  };
  shell.addEventListener("wheel", onShellWheel, { passive: true });
  disposers.push(() => shell.removeEventListener("wheel", onShellWheel));

  /**
   * The native scroll-phase stream decides release. A wheel can arrive first,
   * so `nativeStream` seeds the gesture and the first phase event upgrades it.
   */
  const onTrackpadPhase = (event: Event): void => {
    const detail = (event as CustomEvent<{ phase?: string; momentum?: string }>).detail;
    if (detail === null || typeof detail !== "object") return;
    const phase = detail.phase;
    const momentum = detail.momentum ?? "none";
    // A terminal edge wins even when the same event starts momentum.
    if (phase === "ended" || phase === "cancelled") {
      releaseGesture(phase);
      return;
    }
    if (momentum !== "none") {
      // Coasting after the fingers lift is never the release edge.
      startCoast();
      if (gesture !== null) cancelGesture();
      return;
    }
    // `mayBegin` is a finger touch with no scroll yet: it starts nothing.
    if (phase === "began" || phase === "changed" || phase === "stationary") {
      restartWatchdog();
      nativeStream = true;
      if (gesture !== null) {
        gesture.native = true;
        clearSettle(gesture);
      }
    }
  };
  window.addEventListener("transly:trackpad-phase", onTrackpadPhase);
  disposers.push(() =>
    window.removeEventListener("transly:trackpad-phase", onTrackpadPhase),
  );

  // The Rust bridge emits a Tauri event; re-dispatch it on `window` so the
  // gesture machine has one input and the tests drive that same input.
  let phaseUnlisten: (() => void) | null = null;
  void import("@tauri-apps/api/event")
    .then(({ listen }) =>
      listen<{ phase: string; momentum: string }>("transly:trackpad-phase", (event) => {
        window.dispatchEvent(
          new CustomEvent("transly:trackpad-phase", { detail: event.payload }),
        );
      }),
    )
    .then((stop) => {
      if (disposed) stop();
      else phaseUnlisten = stop;
    })
    .catch(() => {
      /* Browser/test mounts drive the DOM event directly. */
    });
  disposers.push(() => {
    phaseUnlisten?.();
    phaseUnlisten = null;
  });

  // The hint line is honest: these two shortcuts open what it names.
  const onKeydown = (event: KeyboardEvent): void => {
    if (!event.metaKey && !event.ctrlKey) return;
    if (event.key === "j" || event.key === "J") {
      if (!overlays.some((overlay) => overlay.spec.id === "history")) return;
      event.preventDefault();
      toggleOverlay("history");
      return;
    }
    if (event.key === "p" || event.key === "P") {
      event.preventDefault();
      toggleFeatures();
      return;
    }
    if (event.key === ",") {
      event.preventDefault();
      settingsListener();
    }
  };
  document.addEventListener("keydown", onKeydown);
  disposers.push(() => document.removeEventListener("keydown", onKeydown));

  // The native drag-drop event is the only path that carries image paths. The
  // document capture phase stops the WebView from navigating to the file; the
  // shell-level bubble listener alone was too late. The same handlers drive the
  // drop sheet so a drag has a visible enter state.
  const onDocumentDrag = (event: DragEvent): void => {
    event.preventDefault();
    if (event.type === "drop") {
      setDragging(false);
      return;
    }
    if (event.type === "dragleave" && event.relatedTarget !== null) return;
    setDragging(true);
  };
  for (const type of ["dragenter", "dragover", "dragleave", "drop"] as const) {
    document.addEventListener(type, onDocumentDrag, true);
    disposers.push(() => document.removeEventListener(type, onDocumentDrag, true));
  }

  // A native drop arrives through one of two events with the same payload: the
  // built-in `onDragDropEvent` on macOS, and `transly:drop` from the Windows drop
  // target, which reads the OLE data object itself because wry only accepts
  // drops that carry file paths. Both run the same creator.
  type DragPayload = {
    type?: string;
    paths?: string[];
    url?: string | null;
    text?: string | null;
  };
  const applyNativeDrag = (payload: DragPayload): void => {
    if (payload.type === "drop") {
      setDragging(false);
      // The drop lands on a window macOS has not made key yet, and an
      // unfocused WKWebView keeps painting the pre-drop frame: the
      // composer's placeholder and the error text stay blank until the
      // window is clicked. Activating here repaints and matches what the
      // drop means anyway. It waits past the drag session because macOS
      // ignores an activation made while it is still ending the drag.
      window.setTimeout(() => {
        void focusWindow?.().catch(() => {
          /* Browser/test mounts have no native window. */
        });
      }, 120);
      const paths = payload.paths ?? [];
      if (paths.length > 0) {
        void onDroppedPaths(paths);
        return;
      }
      // A dragged link or a selection is what a paste would be: put it in the
      // composer and run the same submit. Windows has no pathless pasteboard
      // route, so the drop target carries the text itself.
      const dropped = payload.url ?? payload.text;
      if (typeof dropped === "string" && dropped.trim() !== "") {
        if (view !== "home") onHome();
        clearLinkPreview();
        inputError.hidden = true;
        textarea.value = dropped;
        growInput();
        void onRun();
        return;
      }
      void onDroppedPaths([]);
      return;
    }
    setDragging(payload.type !== "leave");
  };

  let dragUnlisten: (() => void) | null = null;
  let dropEventUnlisten: (() => void) | null = null;
  let focusWindow: (() => Promise<void>) | null = null;
  void import("@tauri-apps/api/webview")
    .then(async ({ getCurrentWebview }) => {
      const unlisten = await getCurrentWebview().onDragDropEvent((event) => {
        applyNativeDrag(event.payload);
      });
      if (disposed) unlisten();
      else dragUnlisten = unlisten;
    })
    .catch(() => {
      /* Browser/test mounts have no native drag-drop. */
    });
  disposers.push(() => {
    dragUnlisten?.();
    dragUnlisten = null;
  });
  void import("@tauri-apps/api/event")
    .then(({ listen }) =>
      listen<DragPayload>("transly:drop", (event) => applyNativeDrag(event.payload)),
    )
    .then((stop) => {
      if (disposed) stop();
      else dropEventUnlisten = stop;
    })
    .catch(() => {
      /* Browser/test mounts have no Tauri event bus. */
    });
  disposers.push(() => {
    dropEventUnlisten?.();
    dropEventUnlisten = null;
  });

  // A macOS three-finger drag reaches the WebView as a normal pointer drag, so
  // a drag that starts on any non-interactive surface moves the window. Inputs,
  // buttons, task rows, the document and sheets keep their own gestures.
  const DRAG_EXEMPT = [
    "button",
    "a",
    "input",
    "textarea",
    "select",
    "label",
    "[role='button']",
    "[role='textbox']",
    "[contenteditable='true']",
    ".launcher-task-list",
    ".launcher-document",
    ".launcher-overlay",
    ".launcher-features",
    ".speech-surface",
    // The title bar drags through Tauri's own `data-tauri-drag-region` handler,
    // which also owns double-click maximize; a second `startDragging` here
    // would race that handler.
    ".launcher-header",
  ].join(", ");
  let startWindowDrag: (() => Promise<void>) | null = null;
  void import("@tauri-apps/api/window")
    .then(({ getCurrentWindow }) => {
      if (disposed) return;
      const window = getCurrentWindow();
      startWindowDrag = () => window.startDragging();
      if (typeof window.setFocus === "function") {
        focusWindow = () => window.setFocus();
      }
    })
    .catch(() => {
      /* Browser/test mounts have no native window. */
    });
  const onShellPointerDown = (event: PointerEvent): void => {
    if (event.button !== 0 || event.isPrimary === false) return;
    const target = event.target;
    if (!(target instanceof Element)) return;
    if (target.closest(DRAG_EXEMPT) !== null) return;
    void startWindowDrag?.();
  };
  shell.addEventListener("pointerdown", onShellPointerDown);
  disposers.push(() => shell.removeEventListener("pointerdown", onShellPointerDown));

  // The theme lives in Settings, but this window is mounted before the
  // preferences window opens. Re-read it when this window regains focus so a
  // theme switch lands on the open launcher without a restart.
  const onFocus = (): void => {
    void refreshSettings();
    void refreshJobs();
    void loadProviderProfiles();
  };
  window.addEventListener("focus", onFocus);
  disposers.push(() => window.removeEventListener("focus", onFocus));

  // Preferences is a separate WebView; this is the live theme signal, while
  // `focus` above remains the fallback for an older preferences build.
  const stopThemeWatch = watchTheme((theme) => {
    applyTheme(theme);
    if (currentSettings !== null) currentSettings = { ...currentSettings, theme };
  });
  disposers.push(stopThemeWatch);

  // The elapsed line is the one thing that advances without an event. One
  // local interval repaints only that text node: it never re-renders the card,
  // never reads the store, and stops at a terminal state (where the line is
  // frozen at `updated_at - created_at`).
  const elapsedTimer = window.setInterval(() => {
    if (disposed || jobProjection === null || center !== "job") return;
    const clock = clockOf(jobProjection);
    if (clock.terminal) return;
    const next = elapsedText(jobProjection);
    if (next !== "" && jobElapsed.textContent !== next) jobElapsed.textContent = next;
    if (jobProjection.progress.unit === "byte") {
      const summary = jobProgressText(jobProjection, Date.now());
      if (jobProgress.textContent !== summary) jobProgress.textContent = summary;
    }
  }, 1000);
  disposers.push(() => window.clearInterval(elapsedTimer));

  // The canonical list is polled in both views; it only repaints the lists and
  // never restarts the selected Job store. The active Job still repaints from
  // its own events between polls.
  const jobsTimer = window.setInterval(() => {
    if (!disposed) void refreshJobs();
  }, 1500);
  disposers.push(() => window.clearInterval(jobsTimer));

  // One check per launch, and only once a token exists: without it the check
  // never reaches the private feed, so the prompt simply stays closed.
  void (async () => {
    const update = context.update;
    if (update === undefined) return;
    try {
      const status = await update.status();
      if (disposed || !status.has_token) return;
      const report = await update.check();
      if (disposed || !report.update_available) return;
      openUpdatePrompt(report);
    } catch {
      // Offline, an invalid token or no published release: no prompt, no error
      // banner. The preferences surface owns the actionable message.
    }
  })();

  render();
  growInput();

  void refreshSettings();
  void refreshJobs();
  void loadProviderProfiles();

  return () => {
    disposed = true;
    stopWatchdog();
    stopUpdateProgress?.();
    stopUpdateProgress = null;
    resetJob();
    cancelGesture(false);
    void resetBackVisual(false);
    setDragging(false);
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
