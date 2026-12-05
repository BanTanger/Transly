/**
 * Per-document projection store.
 *
 * `docs/design/21-frontend-architecture.md` §3: one instance per open Document,
 * a snapshot replaces the fields it covers, events only patch, and one frame
 * produces one patch through `requestAnimationFrame`. Rows are sorted by
 * `(ordinal, id)` and de-duplicated by `id`; an event that does not advance
 * `(generation, event_seq)` is dropped.
 *
 * Batch temporary output never reaches the view: `JobEvent` carries no text,
 * only committed pages do. `applyJobEvent` therefore cannot create a row, and a
 * unit result passed by mistake is rejected by the type system and ignored at
 * runtime.
 */

import type {
  DocumentSummary,
  JobEvent,
  JobSummary,
  SegmentPage,
  SegmentSummary,
} from "../../generated/types";
import type {
  DocumentIpc,
  FrameScheduler,
  JobSubscriptionStats,
  Subscription,
} from "../../ipc/subscription";
import {
  SegmentPager,
  isJobEvent,
  scheduleFrame as defaultScheduleFrame,
} from "../../ipc/subscription";
import { unwrap } from "../../ipc/envelope";
import type { JobProjection } from "./job-projection";
import {
  applyJobEvent as applyJobEventToProjection,
  isStaleJobEvent,
  isTerminalState,
  projectJobSnapshot,
} from "./job-projection";

export const DEFAULT_JOB_CHANNEL = "job";
export const DEFAULT_PAGE_LIMIT = 50;

/** One frame of view changes; `pages` is the loaded page count, `committed` the new rows. */
export interface Patch {
  readonly pages: number;
  readonly job: boolean;
  readonly state: boolean;
  readonly committed: number;
}

export interface DocumentProjectionState {
  summary: DocumentSummary | null;
  segments: SegmentSummary[];
  byId: Map<string, number>;
  revision: number;
  nextCursor: string | null;
  job: JobProjection | null;
}

export interface DocumentStoreOptions {
  readonly ipc: DocumentIpc;
  readonly documentId: string;
  readonly jobId?: string | null;
  readonly jobChannel?: string;
  readonly pageLimit?: number;
  readonly scheduleFrame?: FrameScheduler;
}

export interface DocumentStoreStats {
  patches: number;
  pageLoads: number;
  reloads: number;
  /** Wall time of each patch flush, in milliseconds; the p95 gate reads this. */
  patchDurations: number[];
}

function compareSegments(left: SegmentSummary, right: SegmentSummary): number {
  if (left.ordinal !== right.ordinal) return left.ordinal - right.ordinal;
  return left.id < right.id ? -1 : left.id > right.id ? 1 : 0;
}

function mergeSegments(
  current: readonly SegmentSummary[],
  incoming: readonly SegmentSummary[],
): SegmentSummary[] {
  const byId = new Map<string, SegmentSummary>();
  for (const row of current) byId.set(row.id, row);
  for (const row of incoming) byId.set(row.id, row);
  return [...byId.values()].sort(compareSegments);
}

export class DocumentStore {
  readonly #options: DocumentStoreOptions;
  readonly #pageLimit: number;
  readonly #jobChannel: string;
  readonly #frameScheduler: FrameScheduler;
  readonly #listeners = new Set<(patch: Patch) => void>();
  readonly #stats: DocumentStoreStats = {
    patches: 0,
    pageLoads: 0,
    reloads: 0,
    patchDurations: [],
  };
  readonly #state: DocumentProjectionState = {
    summary: null,
    segments: [],
    byId: new Map(),
    revision: 0,
    nextCursor: null,
    job: null,
  };
  readonly #pending = { job: false, state: false, committed: 0, dirty: false };

  #pager: SegmentPager | null = null;
  #subscription: Subscription | null = null;
  #cancelFrame: (() => void) | null = null;
  #reload: Promise<void> | null = null;
  #pagesLoaded = 0;
  #opened = false;
  #closed = false;

  constructor(options: DocumentStoreOptions) {
    this.#options = options;
    this.#pageLimit = options.pageLimit ?? DEFAULT_PAGE_LIMIT;
    this.#jobChannel = options.jobChannel ?? DEFAULT_JOB_CHANNEL;
    this.#frameScheduler = options.scheduleFrame ?? defaultScheduleFrame;
  }

  get documentId(): string {
    return this.#options.documentId;
  }

  /** Live read-only projection. It is replaced in place; subscribe for patches. */
  get projection(): Readonly<DocumentProjectionState> {
    return this.#state;
  }

  get stats(): Readonly<DocumentStoreStats> {
    return this.#stats;
  }

  /** Ack/gap counters of the job subscription, or `null` before it is established. */
  get subscriptionStats(): Readonly<JobSubscriptionStats> | null {
    return this.#subscription?.stats ?? null;
  }

  /** Load the summary, the first page and (optionally) the job snapshot. Idempotent. */
  async open(): Promise<void> {
    if (this.#closed) throw new Error("store is closed");
    if (this.#opened) return;
    const ipc = this.#options.ipc;
    const summary = unwrap(await ipc.call("get_document", { document_id: this.#options.documentId }));
    this.#state.summary = summary;
    this.#state.revision = summary.revision;

    const pager = new SegmentPager(ipc, this.#options.documentId, summary.revision, this.#pageLimit);
    const { page } = await pager.first();
    this.#pager = pager;
    this.#replaceWithFirstPage(page);

    const jobId = this.#options.jobId ?? null;
    if (jobId !== null) {
      this.#subscription = ipc.subscribe(this.#jobChannel, {
        jobId,
        scheduleFrame: this.#frameScheduler,
        onEvent: (event) => this.applyJobEvent(event),
        onSnapshot: (snapshot) => this.#applyJobSnapshot(snapshot),
      });
      this.#applyJobSnapshot(await this.#subscription.ready);
    }
    this.#opened = true;
  }

  /** Append the next committed page. Stale cursors replace the rows with the re-read first page. */
  async loadNextPage(): Promise<void> {
    if (this.#closed) throw new Error("store is closed");
    const pager = this.#pager;
    if (pager === null) throw new Error("store is not open");
    if (!pager.hasNextPage) return;
    const { page, stale } = await pager.next();
    this.#stats.pageLoads += 1;
    if (stale) {
      this.#replaceWithFirstPage(page);
      return;
    }
    this.#appendPage(page);
    this.#schedulePatch();
  }

  /**
   * Re-read every loaded page in one pass. Used after the terminal state so the
   * view shows committed translations instead of replaying events (§3).
   */
  async reloadLoadedPages(): Promise<void> {
    if (this.#closed) throw new Error("store is closed");
    if (this.#reload !== null) return this.#reload;
    const pager = this.#pager;
    if (pager === null || this.#state.summary === null) return;
    const pages = Math.max(1, this.#pagesLoaded);
    const task = this.#reloadPages(pages);
    this.#reload = task;
    try {
      await task;
    } finally {
      if (this.#reload === task) this.#reload = null;
    }
  }

  async #reloadPages(pages: number): Promise<void> {
    const ipc = this.#options.ipc;
    const fresh = new SegmentPager(
      ipc,
      this.#options.documentId,
      this.#state.revision,
      this.#pageLimit,
    );
    const first = await fresh.first();
    this.#replaceWithFirstPage(first.page);
    for (let index = 1; index < pages; index += 1) {
      if (!fresh.hasNextPage) break;
      const { page, stale } = await fresh.next();
      if (stale) {
        this.#replaceWithFirstPage(page);
        break;
      }
      this.#appendPage(page);
    }
    this.#pager = fresh;
    this.#stats.reloads += 1;
    this.#schedulePatch();
  }

  /**
   * Apply one job event. A unit result (temporary text) is not a `JobEvent`, so
   * it cannot become a committed row; the store only moves progress and state.
   */
  applyJobEvent(event: JobEvent): void {
    if (this.#closed || !isJobEvent(event)) return;
    const change = applyJobEventToProjection(this.#state.job, event);
    if (change === null) return;
    this.#state.job = change.projection;
    if (change.progressChanged) this.#pending.job = true;
    if (change.stateChanged) this.#pending.state = true;
    this.#pending.dirty = true;
    this.#schedulePatch();
    if (isTerminalState(change.projection.state)) {
      void this.reloadLoadedPages().catch(() => {
        // The committed-page re-read is best effort; the projection stays valid.
      });
    }
  }

  /**
   * Replace the job from a host snapshot. The snapshot is authoritative at open
   * and after `EVENT_GAP`, where the events it skipped never arrive. It still
   * cannot rewind a newer projection.
   */
  #applyJobSnapshot(snapshot: JobSummary): void {
    if (this.#closed || isStaleJobEvent(this.#state.job, snapshot)) return;
    const next = projectJobSnapshot(snapshot);
    this.#state.job = next;
    this.#pending.job = true;
    this.#pending.state = true;
    this.#pending.dirty = true;
    this.#schedulePatch();
    if (isTerminalState(next.state)) {
      void this.reloadLoadedPages().catch(() => {
        // The committed-page re-read is best effort; the projection stays valid.
      });
    }
  }

  subscribe(listener: (patch: Patch) => void): () => void {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  }

  /** Stop subscriptions and any pending frame. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    if (this.#cancelFrame !== null) {
      this.#cancelFrame();
      this.#cancelFrame = null;
    }
    this.#pending.dirty = false;
    this.#subscription?.close();
    this.#subscription = null;
    this.#listeners.clear();
    this.#pager = null;
  }

  #replaceWithFirstPage(page: SegmentPage): void {
    const rows = mergeSegments([], page.items);
    this.#state.segments = rows;
    this.#state.byId = new Map(rows.map((row, index) => [row.id, index]));
    this.#state.revision = page.document_revision;
    this.#state.nextCursor = page.next_cursor;
    this.#pagesLoaded = 1;
    this.#pending.committed += rows.length;
    this.#pending.dirty = true;
    const summary = this.#state.summary;
    if (summary !== null && summary.revision !== page.document_revision) {
      this.#state.summary = { ...summary, revision: page.document_revision };
    }
    this.#schedulePatch();
  }

  #appendPage(page: SegmentPage): void {
    const rows = mergeSegments(this.#state.segments, page.items);
    const added = rows.length - this.#state.segments.length;
    this.#state.segments = rows;
    this.#state.byId = new Map(rows.map((row, index) => [row.id, index]));
    this.#state.nextCursor = page.next_cursor;
    this.#pagesLoaded += 1;
    this.#pending.committed += Math.max(added, 0);
    this.#pending.dirty = true;
    this.#schedulePatch();
  }

  #schedulePatch(): void {
    if (this.#closed || this.#cancelFrame !== null) return;
    this.#cancelFrame = this.#frameScheduler(() => this.#flushPatch());
  }

  #flushPatch(): void {
    this.#cancelFrame = null;
    if (this.#closed || !this.#pending.dirty) {
      this.#pending.dirty = false;
      return;
    }
    const started = performance.now();
    const patch: Patch = {
      pages: this.#pagesLoaded,
      job: this.#pending.job,
      state: this.#pending.state,
      committed: this.#pending.committed,
    };
    this.#pending.job = false;
    this.#pending.state = false;
    this.#pending.committed = 0;
    this.#pending.dirty = false;
    for (const listener of [...this.#listeners]) listener(patch);
    this.#stats.patches += 1;
    this.#stats.patchDurations.push(performance.now() - started);
  }
}
