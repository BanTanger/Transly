/**
 * The text a live Job shows about itself: progress count with its unit, the
 * pipeline position, elapsed time and the stall hint.
 *
 * `docs/design/21-frontend-architecture.md` §6 forbids timed polling of the
 * store. Both surfaces therefore read these pure helpers once per patch and let
 * one local `setInterval` repaint only the elapsed text node, so the countdown
 * moves without a store read, a projection merge or a redraw.
 */

import { stagePaths } from "../generated/rules";

const UNIT_LABELS: Readonly<Record<string, string>> = {
  segment: "段",
  page: "页",
  byte: "字节",
  millisecond: "毫秒",
  step: "步",
};

/** A unit from a newer host keeps the count and drops the suffix. */
export function progressUnitLabel(unit: string): string {
  return UNIT_LABELS[unit] ?? "";
}

/** `12.4 / 87.6 MiB`: a byte count with one decimal, never a raw 14-digit integer. */
function formatBytes(bytes: number): string {
  const value = Math.max(0, bytes);
  if (value >= 1024 * 1024) {
    const mib = value / (1024 * 1024);
    const shown = mib >= 100 ? mib.toFixed(0) : mib.toFixed(1).replace(/\.0$/, "");
    return `${shown} MiB`;
  }
  if (value >= 1024) return `${(value / 1024).toFixed(0)} KiB`;
  return `${Math.round(value)} B`;
}

/** `128/640 段`: the unit is part of the number, not a separate label. */
export function formatProgress(progress: {
  readonly completed: number;
  readonly total: number | null;
  readonly unit: string;
}): string {
  if (progress.unit === "byte") {
    const written = formatBytes(progress.completed);
    return progress.total === null
      ? written
      : `${written} / ${formatBytes(progress.total)}`;
  }
  const count =
    progress.total === null ? String(progress.completed) : `${progress.completed}/${progress.total}`;
  const unit = progressUnitLabel(progress.unit);
  return unit === "" ? count : `${count} ${unit}`;
}

/** Whole percents, or `null` while the total is unknown. */
export function progressPercent(progress: {
  readonly completed: number;
  readonly total: number | null;
}): number | null {
  if (progress.total === null || progress.total <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((progress.completed / progress.total) * 100)));
}

/** `12.4 / 87.6 MiB · 14% · 预计剩余 00:41`; the ETA drops out when unknown. */
export function progressSummary(
  progress: {
    readonly completed: number;
    readonly total: number | null;
    readonly unit: string;
  },
  etaSeconds: number | null = null,
): string {
  const base = formatProgress(progress);
  const percent = progressPercent(progress);
  const parts = [base];
  if (percent !== null) parts.push(`${percent}%`);
  if (etaSeconds !== null && percent !== null && percent < 100) {
    parts.push(`预计剩余 ${formatElapsed(etaSeconds * 1000)}`);
  }
  return parts.join(" · ");
}

export interface ProgressSample {
  readonly at: number;
  readonly completed: number;
}

/**
 * Seconds left, from the bytes-per-second over the last window.
 *
 * `null` until the window spans at least 5 s of real movement: a two-sample
 * burst right after a stage starts extrapolates nonsense. The caller trims
 * `samples` to a short history so a stall lowers the rate instead of hiding it.
 */
export function estimatedRemainingSeconds(
  samples: readonly ProgressSample[],
  total: number | null,
  now: number,
): number | null {
  if (total === null || total <= 0 || samples.length < 2) return null;
  const first = samples.find((sample) => now - sample.at <= 10_000);
  const last = samples.at(-1);
  if (!first || !last || now - last.at >= 10_000 || last.at - first.at < 5_000) return null;
  const span = (now - first.at) / 1000;
  const gained = last.completed - first.completed;
  if (gained <= 0) return null;
  const remaining = total - last.completed;
  if (remaining <= 0) return 0;
  return Math.ceil(remaining / (gained / span));
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}

/** `02:14` under an hour, `1:00:00` at or above it. */
export function formatElapsed(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = seconds % 60;
  if (hours === 0) return `${pad(minutes)}:${pad(rest)}`;
  return `${hours}:${pad(minutes)}:${pad(rest)}`;
}

export interface PipelineStep {
  /** One-based; the current stage counts as in progress, never as completed. */
  readonly index: number;
  readonly total: number;
}

/**
 * Where the running stage sits on its pipeline.
 *
 * A Job records its `pipeline` but not which of that pipeline's legal paths it
 * ran, and the paths differ in length (`video_link` has 24). The shortest path
 * containing the stage is the only choice that cannot claim a stage the Job
 * skipped; `stagePaths` order breaks a tie. A stage on no path returns `null`,
 * and the caller then shows the bare stage label instead of inventing `0/0`.
 */
export function pipelineStep(pipeline: string, stage: string): PipelineStep | null {
  const paths = stagePaths[pipeline];
  if (paths === undefined) return null;
  let chosen: readonly string[] | null = null;
  for (const path of paths) {
    if (!path.includes(stage)) continue;
    if (chosen === null || path.length < chosen.length) chosen = path;
  }
  if (chosen === null) return null;
  return { index: chosen.indexOf(stage) + 1, total: chosen.length };
}

/** `第 3/8 步`, or nothing when the stage is on no legal path. */
export function stepLabel(pipeline: string, stage: string): string {
  const step = pipelineStep(pipeline, stage);
  return step === null ? "" : `第 ${step.index}/${step.total} 步`;
}

export type StepStatus = "done" | "active" | "pending" | "skipped" | "failed";

export interface PipelineStepEntry {
  readonly stage: string;
  readonly status: StepStatus;
  readonly index: number;
}

const videoSources = [
  "select_subtitle", "download_subtitle", "parse_subtitle",
  "extract_bitmap_subtitle", "ocr_bitmap_subtitle",
  "detect_region", "sample_frames", "ocr_hardsub",
  "download_audio", "extract_audio", "vad", "transcribe", "merge_cues",
];

export function pipelineStages(
  pipeline: string,
  stage: string,
  seen: readonly string[] = [],
): readonly PipelineStepEntry[] | null {
  const paths = stagePaths[pipeline];
  if (paths === undefined) return null;
  let chosen: readonly string[] | null = null;
  let bestMatches = -1;
  for (const path of paths) {
    const current = path.indexOf(stage);
    if (current < 0) continue;
    const matches = seen.filter((entry) => path.includes(entry)).length;
    if (matches > bestMatches || (matches === bestMatches && path.length < (chosen?.length ?? Infinity))) {
      chosen = path;
      bestMatches = matches;
    }
  }
  if (chosen === null) return null;
  let stages = chosen;
  if (pipeline === "video_link" && seen.includes("probe_media")) {
    const tail = chosen.slice(chosen.indexOf("segment"));
    if (!tail.includes("polish_translation")) tail.splice(tail.indexOf("translate") + 1, 0, "polish_translation");
    const local = stage === "extract_audio" || seen.includes("extract_audio");
    const unusedAudio = local ? "download_audio" : "extract_audio";
    stages = ["probe_media", ...videoSources.filter((source) => source !== unusedAudio), ...tail];
  }
  const current = stages.indexOf(stage);
  const firstSeen = stages.indexOf(seen[0] ?? "");
  return stages.map((entryStage, index) => {
    let status: StepStatus = "pending";
    if (index === current) status = "active";
    if (index < current) {
      status = firstSeen >= 0 && index > firstSeen && !seen.includes(entryStage) ? "skipped" : "done";
    }
    return { stage: entryStage, index: index + 1, status };
  });
}

/** A Job that has shown no event for this long says so instead of hanging silently. */
export const STALL_AFTER_MS = 60_000;

/**
 * The facts the launcher and the quick-result surface need to name the engine a
 * Job uses. `profileId` comes from the Job snapshot; `profile` is the matching
 * provider row and `profilesLoaded` says whether the list request has answered.
 */
export interface EngineFacts {
  readonly profileId: string | null;
  readonly profile: {
    readonly kind: string;
    readonly name: string;
    readonly models: { readonly translate: string | null };
  } | null;
  readonly profilesLoaded: boolean;
}

/**
 * `本地模型 · qwen3-8b-q4_k_m` or `云端服务 · DeepSeek`. A Job without a
 * pinned profile (a render-only PDF pass) says so; an id that no longer resolves
 * is named as unavailable instead of pretending the translation was local.
 */
export function engineLabel(facts: EngineFacts): string {
  if (facts.profileId === null) return "翻译引擎未指定";
  if (!facts.profilesLoaded) return "";
  if (facts.profile === null) return "翻译引擎不可用";
  if (facts.profile.kind === "local") {
    return `本地模型 · ${facts.profile.models.translate ?? facts.profile.name}`;
  }
  const model = facts.profile.models.translate;
  return model !== null && model !== facts.profile.name
    ? `云端服务 · ${facts.profile.name}（${model}）`
    : `云端服务 · ${facts.profile.name}`;
}

export interface JobClock {
  readonly createdAt: string;
  readonly updatedAt: string;
  /** Terminal Jobs receive no further event, so the shown time freezes. */
  readonly terminal: boolean;
}

/**
 * `已用 02:14`, plus `· 60 秒无新事件` once a live Job has gone quiet for a
 * minute. A terminal Job freezes at `updated_at - created_at`; an unparsable
 * timestamp shows nothing rather than a made-up duration.
 */
export function elapsedLabel(clock: JobClock, now: number, showEventStall = true): string {
  const created = Date.parse(clock.createdAt);
  if (!Number.isFinite(created)) return "";
  const updated = Date.parse(clock.updatedAt);
  const end = clock.terminal
    ? Number.isFinite(updated)
      ? updated
      : created
    : Math.max(created, now);
  const label = `已用 ${formatElapsed(end - created)}`;
  if (showEventStall && !clock.terminal && Number.isFinite(updated) && now - updated > STALL_AFTER_MS) {
    return `${label} · 60 秒无新事件`;
  }
  return label;
}
