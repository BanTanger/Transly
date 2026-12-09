/**
 * User-action audit log.
 *
 * One click and every command it runs share an `activity_id`, so the log reads
 * as a chain: control → command → canonical target → outcome. Recording is
 * best effort; a failed write never changes what the action does.
 *
 * The activity is scoped to the synchronous turn of the click. A command
 * invoked before the first `await` carries the id; an async continuation after
 * it does not. That is deliberate: a module-level "current action" that
 * survived awaits would attribute background commands to the last click.
 */

export type ActivityOutcome = "ok" | "failed" | "cancelled";

export type TargetKind =
  | "job"
  | "document"
  | "asset"
  | "settings"
  | "model"
  | "profile"
  | "update";

export interface Activity {
  readonly id: string;
  readonly action: string;
}

export interface ActivityDetail {
  readonly targetKind?: TargetKind;
  readonly targetId?: string;
  readonly errorCode?: string;
}

/** One event as the Rust sink accepts it. All values are closed shapes. */
export interface ActivityEvent {
  readonly code: "click" | "command";
  readonly level?: "info" | "warn" | "error";
  readonly action?: string;
  readonly activity_id?: string;
  readonly command?: string;
  readonly outcome?: ActivityOutcome;
  readonly window?: string;
  readonly target_kind?: TargetKind;
  readonly target_id?: string;
  readonly duration_ms?: number;
  readonly error_code?: string;
}

export interface ActivityLog {
  readonly current: Activity | undefined;
  /** Start one user action and make it current for this turn. */
  begin(action: string): Activity;
  recordClick(activity: Activity): void;
  recordCommand(
    activity: Activity | undefined,
    command: string,
    started: number,
    outcome: ActivityOutcome,
    detail?: ActivityDetail,
  ): void;
  /** The action that last produced this Job, for the log viewer's first query. */
  activityForJob(jobId: string): string | undefined;
  /** Capture every click in `root` and log a stable control name. */
  bindClicks(root: Document): () => void;
}

function now(): number {
  return typeof performance === "undefined" ? Date.now() : performance.now();
}

/** A version 4 UUID, with a browser fallback for non-secure WebView contexts. */
function uuid(): string {
  const crypto = globalThis.crypto;
  if (typeof crypto?.randomUUID === "function") {
    return crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  crypto?.getRandomValues(bytes);
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/**
 * A stable action name: the window label, then the control descriptor with
 * non-identifier characters folded to `_`. The window prefix is stripped when
 * the descriptor already repeats it, so `launcher-run` becomes `launcher.run`.
 */
export function actionName(windowLabel: string, descriptor: string): string {
  const window = windowLabel.replace(/[^a-z0-9_]+/g, "_").slice(0, 16) || "app";
  const lower = descriptor.toLowerCase();
  const stem = lower.startsWith(`${window}-`) ? lower.slice(window.length + 1) : lower;
  const control = stem
    .replace(/[^a-z0-9_.]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 48);
  return `${window}.${control || "control"}`.slice(0, 64);
}

export function createActivityLog(
  emit: (event: ActivityEvent) => void,
  windowLabel: string,
): ActivityLog {
  let current: Activity | undefined;
  const jobActivities = new Map<string, string>();

  function begin(action: string): Activity {
    const activity: Activity = { id: uuid(), action };
    current = activity;
    // Only the synchronous turn belongs to the click. A microtask runs after
    // the handler's first await, so late commands are not misattributed.
    queueMicrotask(() => {
      if (current === activity) current = undefined;
    });
    return activity;
  }

  function recordClick(activity: Activity): void {
    emit({
      code: "click",
      level: "info",
      action: activity.action,
      activity_id: activity.id,
      window: windowLabel,
    });
  }

  function recordCommand(
    activity: Activity | undefined,
    command: string,
    started: number,
    outcome: ActivityOutcome,
    detail?: ActivityDetail,
  ): void {
    if (detail?.targetKind === "job" && detail.targetId !== undefined && activity !== undefined) {
      jobActivities.set(detail.targetId, activity.id);
    }
    emit({
      code: "command",
      level: outcome === "ok" ? "info" : "error",
      ...(activity === undefined ? {} : { action: activity.action, activity_id: activity.id }),
      command,
      outcome,
      window: windowLabel,
      ...(detail?.targetKind === undefined ? {} : { target_kind: detail.targetKind }),
      ...(detail?.targetId === undefined ? {} : { target_id: detail.targetId }),
      ...(detail?.errorCode === undefined ? {} : { error_code: detail.errorCode }),
      duration_ms: Math.max(0, Math.round(now() - started)),
    });
  }

  function bindClicks(root: Document): () => void {
    const listener = (event: Event): void => {
      const target =
        event.target instanceof Element
          ? event.target.closest<HTMLElement>(
              "[data-testid], [data-action], button, a, [role='button']",
            )
          : null;
      if (target === null) return;
      const descriptor =
        target.getAttribute("data-testid") ??
        target.getAttribute("data-action") ??
        target.id ??
        target.tagName.toLowerCase();
      recordClick(begin(actionName(windowLabel, descriptor)));
    };
    root.addEventListener("click", listener, true);
    return () => root.removeEventListener("click", listener, true);
  }

  return {
    get current() {
      return current;
    },
    begin,
    recordClick,
    recordCommand,
    activityForJob(jobId: string) {
      return jobActivities.get(jobId);
    },
    bindClicks,
  };
}
