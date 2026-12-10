/**
 * The quick-result surface (T32), mounted by the T31 host for the `quick-result`
 * window. One trigger owns one canonical Job: a selection or consented
 * clipboard read is translated as text; a screenshot runs the T13 OCR stages
 * before the same text Job. The surface renders through the reusable
 * `components/quick-result` result view, so T21 mounts the same shape.
 *
 * Rules carried here:
 * - a cancelled session never shows a late success; the latch is local and the
 *   backend session also refuses to commit a stale result;
 * - Esc closes the overlay without cancelling the submitted Job;
 * - a failed screenshot keeps the original image for comparison;
 * - the original/target text comes from the canonical Document, never from an
 *   event payload.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import { assetUrl } from "../../ipc/asset-url";
import { IpcCallError, unwrap } from "../../ipc/envelope";
import type {
  QuickError,
  QuickResultClient,
  QuickResultSnapshot,
} from "../../ipc/quick-result-client";
import type { Subscription } from "../../ipc/subscription";
import type {
  DocumentSummary,
  JobError,
  JobEvent,
  JobState,
  JobSummary,
  SegmentPage,
  SegmentSummary,
  TextRef,
  ProviderProfile,
} from "../../generated/types";
import { mountQuickResult, type QuickSurfaceView } from "../../components/quick-result/result";
import { engineLabel } from "../../components/job-progress";

import "./quick-result.css";

/**
 * The feature's widened mount context. The frozen v1 `MountContext` has no raw
 * transport, so the app host composes the quick-result client (like the T23
 * overlay descriptors) and passes it here.
 */
export interface QuickResultMountContext extends MountContext {
  readonly quickResult: QuickResultClient;
}

const TERMINAL_STATES: ReadonlySet<JobState> = new Set<JobState>([
  "succeeded",
  "failed",
  "cancelled",
]);

interface FeatureState {
  sessionId: number;
  phase: QuickSurfaceView["phase"];
  cancelled: boolean;
  originalText: string | null;
  translationText: string | null;
  imageUrl: string | null;
  progress: QuickSurfaceView["progress"];
  /** Snapshot-carried Job fields; an event patches progress but carries neither. */
  jobBase: { readonly createdAt: string; readonly pipeline: string } | null;
  /** The profile the Job pinned; the engine line names it once loaded. */
  providerProfileId: string | null;
  warnings: QuickSurfaceView["warnings"][number][];
  blockedCount: number;
  error: QuickSurfaceView["error"];
  canCancel: boolean;
  needsInput: boolean;
}

function initialState(): FeatureState {
  return {
    sessionId: -1,
    phase: "idle",
    cancelled: false,
    originalText: null,
    translationText: null,
    imageUrl: null,
    progress: null,
    jobBase: null,
    providerProfileId: null,
    warnings: [],
    blockedCount: 0,
    error: null,
    canCancel: false,
    needsInput: false,
  };
}

function errorOf(error: JobError | null): QuickSurfaceView["error"] {
  if (error === null) return null;
  return {
    code: error.code,
    message_key: error.message_key,
    retryable: error.retryable,
    component: error.details.component,
  };
}

/**
 * The overlay's own failure is an `ApiError`, not a `JobError`; a dependency
 * failure carries its component in the envelope's documented `detail` field.
 * That identity is what lets the remedy name the absent install.
 */
function snapshotErrorOf(error: QuickError | null): QuickSurfaceView["error"] {
  if (error === null) return null;
  return {
    code: error.code,
    message_key: error.message_key,
    retryable: error.retryable,
    component: error.code === "DEPENDENCY_MISSING" ? (error.detail ?? null) : null,
  };
}

function messageOf(error: unknown): string {
  if (error instanceof IpcCallError) return error.messageKey;
  if (error instanceof Error) return error.message;
  return "任务失败";
}

/** Read one long text behind its `text_ref`, page by page (Unicode scalars). */
async function readRef(
  context: QuickResultMountContext,
  reference: TextRef,
  field: "source_text" | "text",
): Promise<string> {
  let offset = 0;
  let text = "";
  for (let page = 0; page < 64; page += 1) {
    const part = unwrap(
      await context.ipc.call("read_text_range", {
        entity_kind: reference.entity_kind,
        entity_id: reference.entity_id,
        field,
        version: reference.version,
        offset,
        max_bytes: 262_144,
      }),
    );
    text += part.text;
    if (part.next_offset === null) return text;
    offset = part.next_offset;
  }
  return text;
}

/** All committed Segments of one Document, in ordinal order. */
async function readSegments(
  context: QuickResultMountContext,
  document: DocumentSummary,
): Promise<SegmentSummary[]> {
  const items: SegmentSummary[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < 100; page += 1) {
    const pageResult: SegmentPage = unwrap(
      await context.ipc.call("list_segments", {
        document_id: document.id,
        cursor,
        limit: 100,
        document_revision: document.revision,
      }),
    );
    items.push(...pageResult.items);
    cursor = pageResult.next_cursor;
    if (cursor === null) break;
  }
  return items;
}

async function originalOf(
  context: QuickResultMountContext,
  segment: SegmentSummary,
): Promise<string> {
  if (segment.source_text !== null) return segment.source_text;
  if (segment.source_text_ref === null) return "";
  return readRef(context, segment.source_text_ref, "source_text");
}

async function translationOf(
  context: QuickResultMountContext,
  segment: SegmentSummary,
): Promise<string | null> {
  const selected = segment.selected_translation;
  if (selected === null) return null;
  if (selected.text !== null) return selected.text;
  if (selected.text_ref === null) return null;
  return readRef(context, selected.text_ref, "text");
}

export function mountQuickResultFeature(context: QuickResultMountContext): Unmount {
  const { root, ipc, quickResult } = context;
  root.textContent = "";
  root.dataset["feature"] = "quick-result";

  let state = initialState();
  let subscription: Subscription | null = null;
  let trackedJob: string | null = null;
  let hydratedJob: string | null = null;
  let mounted = true;
  /** `null` until the one provider list call answers. */
  let providers: readonly ProviderProfile[] | null = null;

  const surface = mountQuickResult({
    root,
    actions: {
      cancel: () => {
        cancel();
      },
      close: () => {
        close();
      },
      consentCopy: () => {
        consentCopy();
      },
      openPreferences: () => {
        void context.openPreferences();
      },
    },
  });

  void (async () => {
    try {
      const list = await context.providers.list();
      if (!mounted) return;
      providers = list.items;
    } catch {
      if (!mounted) return;
      providers = [];
    }
    render();
  })();

  function engineOf(): string {
    if (state.progress === null) return "";
    const profile =
      state.providerProfileId === null || providers === null
        ? null
        : providers.find((item) => item.id === state.providerProfileId) ?? null;
    return engineLabel({
      profileId: state.providerProfileId,
      profile,
      profilesLoaded: providers !== null,
    });
  }

  function buildView(): QuickSurfaceView {
    return {
      phase: state.phase,
      engine: engineOf(),
      originalText: state.originalText,
      translationText: state.translationText,
      imageUrl: state.imageUrl,
      progress: state.progress,
      warnings: state.warnings,
      blockedCount: state.blockedCount,
      error: state.error,
      cancelled: state.cancelled,
      canCancel: state.canCancel,
      needsInput: state.needsInput,
    };
  }

  function render(): void {
    if (!mounted) return;
    surface.update(buildView());
  }

  function closeSubscription(): void {
    subscription?.close();
    subscription = null;
    trackedJob = null;
  }

  function reset(): void {
    closeSubscription();
    hydratedJob = null;
    state = initialState();
  }

  function phaseOfJob(summary: JobSummary): QuickSurfaceView["phase"] {
    switch (summary.state) {
      case "succeeded":
        return "succeeded";
      case "failed":
        return "failed";
      case "cancelled":
        return "cancelled";
      default:
        return "running";
    }
  }

  function applyJob(summary: JobSummary): void {
    if (!mounted || state.cancelled) return;
    state.phase = phaseOfJob(summary);
    state.canCancel = !TERMINAL_STATES.has(summary.state);
    state.jobBase = { createdAt: summary.created_at, pipeline: summary.pipeline };
    state.providerProfileId = summary.provider_profile_id;
    state.progress = {
      state: summary.state,
      stage: summary.stage,
      completed: summary.progress.completed,
      total: summary.progress.total,
      unit: summary.progress.unit,
      pipeline: summary.pipeline,
      createdAt: summary.created_at,
      updatedAt: summary.updated_at,
    };
    if (summary.state === "failed") {
      state.error = errorOf(summary.error);
      state.phase = "failed";
    }
    if (summary.state === "cancelled") {
      state.cancelled = true;
      state.phase = "cancelled";
      state.translationText = null;
      state.progress = null;
    }
    render();
    if (summary.state === "succeeded" && summary.document_id !== null) {
      void hydrate(summary.document_id, summary.id);
    }
  }

  async function hydrate(documentId: string, jobId: string): Promise<void> {
    if (!mounted || state.cancelled) return;
    const key = `${jobId}:${documentId}`;
    if (hydratedJob === key) return;
    hydratedJob = key;
    try {
      const document = unwrap(
        await ipc.call("get_document", { document_id: documentId }),
      );
      const segments = await readSegments(context, document);
      if (!mounted || state.cancelled) return;
      const originals: string[] = [];
      const translations: string[] = [];
      for (const segment of segments) {
        originals.push(await originalOf(context, segment));
        const translated = await translationOf(context, segment);
        if (translated !== null) translations.push(translated);
      }
      if (!mounted || state.cancelled) return;
      if (state.originalText === null) state.originalText = originals.join("\n");
      state.translationText = translations.length > 0 ? translations.join("\n") : null;
      state.blockedCount = document.flags.blocked_count;
      if (
        document.flags.blocked_count > 0 &&
        !state.warnings.some((warning) => warning.code === "KEYWORD_BLOCKED")
      ) {
        state.warnings = [...state.warnings, { code: "KEYWORD_BLOCKED", message: "" }];
      }
      state.phase = "succeeded";
      state.canCancel = false;
      // The succeeded snapshot already carries the terminal timestamps. Keeping
      // it freezes the elapsed total (#74) instead of hiding it once the
      // document finishes hydrating.
      if (state.progress !== null) {
        state.progress = { ...state.progress, state: "succeeded" };
      }
      state.error = null;
      render();
    } catch (error) {
      if (!mounted || state.cancelled) return;
      hydratedJob = null;
      state.phase = "failed";
      state.error = {
        code: "INTERNAL_ERROR",
        message_key: messageOf(error),
        retryable: true,
        component: null,
      };
      render();
    }
  }

  function trackJob(jobId: string): void {
    if (trackedJob === jobId || state.cancelled) return;
    closeSubscription();
    trackedJob = jobId;
    const sub = ipc.subscribe("job", {
      jobId,
      onSnapshot: (snapshot) => {
        if (trackedJob === jobId) applyJob(snapshot);
      },
      onEvent: (event: JobEvent) => {
        if (trackedJob !== jobId || state.cancelled) return;
        if (
          event.state === "succeeded" ||
          event.state === "failed" ||
          event.state === "cancelled" ||
          event.event !== "job.progress"
        ) {
          // Terminal transitions carry the final progress/error; re-read the
          // canonical Job instead of trusting a merged event.
          if (TERMINAL_STATES.has(event.state)) {
            void refreshJob(jobId);
            return;
          }
        }
        state.phase = "running";
        state.canCancel = true;
        // The event carries no `created_at` and no pipeline; without a snapshot
        // there is no honest step or duration to show, so the snapshot wins.
        if (state.jobBase !== null) {
          state.progress = {
            state: event.state,
            stage: event.stage,
            completed: event.progress.completed,
            total: event.progress.total,
            unit: event.progress.unit,
            pipeline: state.jobBase.pipeline,
            createdAt: state.jobBase.createdAt,
            updatedAt: event.updated_at,
          };
        }
        render();
      },
    });
    subscription = sub;
    void sub.ready.then((snapshot) => {
      if (mounted && trackedJob === jobId) applyJob(snapshot);
    });
  }

  async function refreshJob(jobId: string): Promise<void> {
    try {
      const summary = unwrap(await ipc.call("get_job", { job_id: jobId }));
      if (mounted && trackedJob === jobId) applyJob(summary);
    } catch {
      /* the subscription snapshot or the next event carries the state */
    }
  }

  function applySnapshot(snapshot: QuickResultSnapshot): void {
    if (!mounted) return;
    if (snapshot.session_id < state.sessionId) return;
    const newGeneration = snapshot.session_id !== state.sessionId;
    if (newGeneration) reset();
    state.sessionId = snapshot.session_id;

    const sessionCancelled =
      snapshot.cancelled || snapshot.phase === "cancelled" || state.cancelled;
    // A late snapshot for the cancelled generation never revives it.
    if (state.cancelled && !sessionCancelled) return;
    state.cancelled = sessionCancelled;

    state.phase = snapshot.phase;
    state.needsInput = snapshot.phase === "needs_input" && !state.cancelled;
    state.error = snapshotErrorOf(snapshot.error ?? null);
    state.canCancel = !state.cancelled && snapshot.phase === "running";
    if (snapshot.text !== undefined) state.originalText = snapshot.text;
    if (snapshot.text !== undefined) state.imageUrl = snapshot.asset_id
      ? assetUrl(snapshot.asset_id)
      : null;
    if (snapshot.asset_id !== undefined && state.imageUrl === null) {
      state.imageUrl = assetUrl(snapshot.asset_id);
    }
    state.warnings = [...snapshot.warnings];
    if (snapshot.phase === "cancelled") {
      state.translationText = null;
      state.progress = null;
    }
    render();
    if (snapshot.job_id !== undefined && snapshot.job_id !== "") {
      trackJob(snapshot.job_id);
    }
  }

  async function refreshStatus(): Promise<void> {
    try {
      applySnapshot(await quickResult.status());
    } catch (error) {
      if (!mounted) return;
      state.phase = "failed";
      state.error = {
        code: "INTERNAL_ERROR",
        message_key: messageOf(error),
        retryable: true,
        component: null,
      };
      render();
    }
  }

  function cancel(): void {
    if (!mounted || state.cancelled) return;
    if (state.phase === "succeeded" || state.phase === "failed") return;
    // Latch before the command returns: a terminal event that is already in
    // flight must not repaint this as a success.
    state.cancelled = true;
    state.phase = "cancelled";
    state.translationText = null;
    state.progress = null;
    state.error = null;
    state.canCancel = false;
    closeSubscription();
    render();
    void quickResult
      .cancel()
      .then((snapshot) => {
        if (!mounted) return;
        // The session id is unchanged; the cancel snapshot confirms the latch.
        if (snapshot.session_id === state.sessionId) render();
      })
      .catch((error: unknown) => {
        if (!mounted) return;
        state.error = {
          code: "INTERNAL_ERROR",
          message_key: messageOf(error),
          retryable: true,
          component: null,
        };
        render();
      });
  }

  function close(): void {
    void quickResult.closeWindow().catch(() => {
      // The window may already be gone; nothing is left to clean up.
    });
  }

  function consentCopy(): void {
    void quickResult
      .trigger("clipboard", { consent: true })
      .then(applySnapshot)
      .catch((error: unknown) => {
        if (!mounted) return;
        state.error = {
          code: "INVALID_ARGUMENT",
          message_key: messageOf(error),
          retryable: false,
          component: null,
        };
        render();
      });
  }

  function onKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
  }
  window.addEventListener("keydown", onKeydown);

  render();
  void refreshStatus();

  return () => {
    mounted = false;
    window.removeEventListener("keydown", onKeydown);
    closeSubscription();
    surface.destroy();
  };
}

const quickResultFeature: FeatureMount = {
  id: "quick_result",
  version: 1,
  mount(context: MountContext) {
    const widened = context as QuickResultMountContext;
    if (widened.quickResult === undefined) {
      throw new Error("quick-result mount requires the quickResult client");
    }
    return mountQuickResultFeature(widened);
  },
};

export default quickResultFeature;
