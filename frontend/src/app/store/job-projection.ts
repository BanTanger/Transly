/**
 * Job projection: the WebView-side view of one canonical Job.
 *
 * `docs/design/21-frontend-architecture.md` §3: the projection is replaced
 * wholesale from a snapshot and patched from events. It carries no text, no
 * path and no credential, and it refuses an event that does not advance
 * `(generation, event_seq)`.
 */

import type {
  Id,
  JobError,
  JobEvent,
  JobState,
  JobSummary,
  Pipeline,
  Progress,
  Stage,
  Time,
  Warning,
} from "../../generated/types";

export interface JobProjection {
  readonly id: Id;
  readonly state: JobState;
  readonly stage: Stage;
  readonly progress: Progress;
  readonly pipeline: Pipeline;
  /** The provider profile the Job pinned; an event never changes it. */
  readonly providerProfileId: Id | null;
  readonly warnings: readonly Warning[];
  readonly warningsCount: number;
  readonly error: JobError | null;
  readonly generation: number;
  readonly eventSeq: number;
  readonly createdAt: Time;
  readonly updatedAt: Time;
}

/**
 * The fields only a snapshot carries. An event patches everything else on top
 * of them, so a projection is never seeded from an event alone; that would
 * need a placeholder timestamp and a pipeline guess.
 */
export interface JobSnapshotFields {
  readonly createdAt: Time;
  readonly pipeline: Pipeline;
  readonly providerProfileId: Id | null;
}

const TERMINAL_STATES: ReadonlySet<JobState> = new Set<JobState>([
  "succeeded",
  "failed",
  "cancelled",
]);

/** Terminal states never receive another event; the store re-reads committed pages instead. */
export function isTerminalState(state: JobState): boolean {
  return TERMINAL_STATES.has(state);
}

function copyProgress(progress: Progress): Progress {
  return { completed: progress.completed, total: progress.total, unit: progress.unit };
}

export function projectJobSnapshot(summary: JobSummary): JobProjection {
  return {
    id: summary.id,
    state: summary.state,
    stage: summary.stage,
    progress: copyProgress(summary.progress),
    pipeline: summary.pipeline,
    providerProfileId: summary.provider_profile_id,
    warnings: [],
    warningsCount: summary.warnings_count,
    error: summary.error,
    generation: summary.generation,
    eventSeq: summary.event_seq,
    createdAt: summary.created_at,
    updatedAt: summary.updated_at,
  };
}

/** Patch one event over the snapshot-carried fields; the event has neither. */
export function projectJobEvent(event: JobEvent, base: JobSnapshotFields): JobProjection {
  return {
    id: event.job_id,
    state: event.state,
    stage: event.stage,
    progress: copyProgress(event.progress),
    pipeline: base.pipeline,
    providerProfileId: base.providerProfileId,
    warnings: [...event.warnings],
    warningsCount: event.warnings_count,
    error: event.error,
    generation: event.generation,
    eventSeq: event.event_seq,
    createdAt: base.createdAt,
    updatedAt: event.updated_at,
  };
}

function errorKey(error: JobError | null): string {
  return error === null ? "" : `${error.code}|${error.domain ?? ""}|${error.stage}|${error.message_key}`;
}

export function isStaleJobEvent(
  current: JobProjection | null,
  event: Pick<JobEvent, "generation" | "event_seq">,
): boolean {
  if (current === null) return false;
  if (event.generation < current.generation) return true;
  return event.generation === current.generation && event.event_seq <= current.eventSeq;
}

export interface JobProjectionChange {
  readonly projection: JobProjection;
  readonly stateChanged: boolean;
  /** Stage, progress, warnings or error moved; the view repaints the progress card. */
  readonly progressChanged: boolean;
}

/**
 * Apply one event, or `null` when it is stale. Never mutates `current`.
 *
 * An event carries neither `created_at` nor `pipeline`, so it cannot seed a
 * projection: with no snapshot yet the event is dropped and the snapshot that
 * follows carries the whole Job, including its own progress.
 */
export function applyJobEvent(
  current: JobProjection | null,
  event: JobEvent,
): JobProjectionChange | null {
  if (current === null) return null;
  if (isStaleJobEvent(current, event)) return null;
  const projection = projectJobEvent(event, current);
  const stateChanged = current.state !== projection.state;
  const progressChanged =
    stateChanged ||
    current.stage !== projection.stage ||
    current.progress.completed !== projection.progress.completed ||
    current.progress.total !== projection.progress.total ||
    current.progress.unit !== projection.progress.unit ||
    current.warningsCount !== projection.warningsCount ||
    errorKey(current.error) !== errorKey(projection.error);
  return { projection, stateChanged, progressChanged };
}
