import { messageText } from "../../app/messages";
import type { JobProjection } from "../../app/store/job-projection";
import type { LogEntry, LogPage } from "../../ipc/diagnostics-client";

declare const __TRANSLY_BUILD__: {
  version: string;
  id: string;
  platform: string;
  arch: string;
};

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const identifier = /^[a-z][a-z0-9_]{0,63}$/;
const action = /^[a-z][a-z0-9_.]{0,63}$/;
const errorCode = /^[A-Z][A-Z0-9_]{0,63}$/;
const buildId = /^[a-z0-9]{1,16}(?:-[a-z0-9]{1,24}){0,4}$/i;
const component = /^[a-z0-9][a-z0-9._+-]{0,63}$/i;
const timestamp = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$/;

// Log files can outlive the writer. Only export named fields of the expected shape.
const textFields = [
  ["component", identifier], ["stage", identifier], ["error_code", errorCode],
  ["missing_component", component], ["action", action], ["command", action],
  ["outcome", identifier], ["window", identifier], ["target_kind", identifier],
  ["build_id", buildId], ["session_id", uuid], ["job_id", uuid],
  ["activity_id", uuid], ["target_id", uuid],
] as const satisfies readonly (readonly [keyof LogEntry, RegExp])[];
const numberFields = ["generation", "duration_ms", "byte_count", "exit_code", "http_status"] as const;

function safe(value: unknown, pattern: RegExp): string | undefined {
  if (typeof value !== "string" || !pattern.test(value)) return undefined;
  if (/^(?:sk-|gh[pousr]_|github_pat_|bearer[_.-]|eyJ)/i.test(value)) return undefined;
  return value;
}

function logTime(entry: LogEntry): string {
  const seconds = entry.timestamp;
  if (typeof seconds !== "number" || !Number.isFinite(seconds)) return "—";
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime()) ? "—" : date.toISOString();
}

function logLine(entry: LogEntry): string {
  const parts = [logTime(entry), safe(entry.level, identifier) ?? "info", safe(entry.code, identifier) ?? "log"];
  for (const [key, pattern] of textFields) {
    const value = safe(entry[key], pattern);
    if (value !== undefined) parts.push(`${key}=${value}`);
  }
  for (const key of numberFields) {
    if (Number.isSafeInteger(entry[key])) parts.push(`${key}=${entry[key]}`);
  }
  if (entry.message_key !== undefined) {
    const message = messageText(entry.message_key, "");
    if (typeof message === "string" && message !== entry.message_key) parts.push(message);
  }
  return parts.join(" | ");
}

export function jobLogReport(job: JobProjection, mode: string, page: LogPage | null): string {
  const entries = page?.entries ?? [];
  const build = __TRANSLY_BUILD__;
  const recordedBuild = entries.reduce<string | undefined>(
    (latest, entry) => safe(entry.build_id, buildId) ?? latest, undefined,
  );
  const id = recordedBuild ?? safe(build.id, buildId) ?? "—";
  const platform = safe(build.platform, component) ?? "—";
  const arch = safe(build.arch, component) ?? "—";
  const lines = [
    "任务摘要",
    `Transly ${build.version} | build_id=${id} | platform=${platform} | arch=${arch}`,
    `job_id=${safe(job.id, uuid) ?? "—"} | mode=${safe(mode, identifier) ?? "—"} | pipeline=${safe(job.pipeline, identifier) ?? "—"}`,
    `时间范围：${safe(job.createdAt, timestamp) ?? "—"} 至 ${safe(job.updatedAt, timestamp) ?? "—"}`,
    `状态：${safe(job.state, identifier) ?? "—"} | stage=${safe(job.stage, identifier) ?? "—"} | generation=${Number.isSafeInteger(job.generation) ? job.generation : "—"}`,
  ];
  const error = job.error;
  if (error !== null) {
    const code = safe(error.code, errorCode) ?? "—";
    const message = messageText(error.message_key, code);
    const reason = safe(error.domain_code, errorCode);
    const missing = safe(error.details.component, component);
    lines.push(
      `失败阶段：${safe(error.stage, identifier) ?? "—"} | code=${code}`,
      `错误说明：${typeof message === "string" && message !== error.message_key ? message : "未知错误"}`,
      `可自动重试：${error.retryable ? "是" : "否"}`,
    );
    if (reason !== undefined) lines.push(`domain_code=${reason}`);
    if (missing !== undefined) lines.push(`缺失组件：${missing}`);
  }

  const timeline: string[] = [];
  for (const entry of entries) {
    const stage = safe(entry.stage, identifier);
    if (stage === undefined || (entry.code !== "stage_started" && entry.code !== "stage_finished")) continue;
    const event = entry.code === "stage_started" ? "开始" : "结束";
    const generation = Number.isSafeInteger(entry.generation) ? ` | generation=${entry.generation}` : "";
    const duration = Number.isSafeInteger(entry.duration_ms) ? ` | duration_ms=${entry.duration_ms}` : "";
    timeline.push(`${logTime(entry)} | ${stage} ${event}${generation}${duration}`);
  }
  const truncated = page?.truncated === true;
  if (timeline.length > 0) {
    lines.push("", truncated ? "阶段时间线（日志已截断，可能不完整）" : "阶段时间线", ...timeline);
  } else if (truncated) {
    lines.push("日志已截断，未读到阶段起止记录。");
  }
  if (entries.length === 0) lines.push("无日志行");
  else lines.push("", truncated ? "日志行（已截断）" : "日志行", ...entries.map(logLine));
  return lines.join("\n");
}
