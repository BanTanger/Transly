/**
 * Event subscription, ack batching and cursor recovery for the WebView side.
 *
 * Responsibilities from `docs/design/21-frontend-architecture.md` §2 and
 * `docs/design/20-desktop-integration.md` §2:
 *
 * - establish a subscription together with its snapshot, so no event between
 *   the snapshot read and the subscription is lost;
 * - drop events that do not advance `(generation, event_seq)`;
 * - ack at most once per frame, with the largest applied `event_seq`;
 * - on `EVENT_GAP` resubscribe and take a fresh snapshot instead of replaying;
 * - on `CURSOR_STALE` drop the cursor and re-read the first page.
 *
 * The transport is injected so the same code runs against Tauri `invoke` and a
 * replaying fake. No business data is cached here; the projection store owns
 * that.
 */

import type { JobEvent, JobSummary, SegmentPage } from "../generated/types";
import type { RegisteredCommand } from "./command-routes.generated";
import type { CommandArgs, CommandData, CommandName } from "./commands.generated";
import { EnvelopeError, isFailure, parseResult, unwrap } from "./envelope";
import type { Result } from "./envelope";

/**
 * Host-side stream cap from §2: a subscription may hold 64 unacked events and
 * closes when a 65th would be queued. That cap is a legal maximum, not a
 * threshold, so the local backstop fires one above it; the host's own
 * `EVENT_GAP` is the authoritative signal either way.
 */
export const MAX_UNACKED_EVENTS = 64;

/** Subscriptions the adapter opens by name; `job.progress | job.state` share one channel. */
export const JOB_CHANNEL = "job";

/**
 * Tauri `Channel`-shaped handle. `onmessage` receives the payload Rust sent,
 * unwrapped: Tauri delivers the deserialized value itself, not a DOM-style
 * `MessageEvent` with a `data` field.
 */
export interface IpcChannel {
  onmessage: ((payload: unknown) => void) | null;
  close?(): void;
}

/**
 * Every name the WebView may hand the transport.
 *
 * `RegisteredCommand` is generated from `command_specs`; `ui_invoke` and
 * `ui_status` are the dispatch bridge. A raw literal outside this union is a
 * compile error, so a name cannot dodge the generated table the way
 * `update_install` did when it was only registered in Rust.
 */
export type TransportCommand = RegisteredCommand | "ui_invoke" | "ui_status";

/** The single seam that knows how to reach Rust. */
export interface IpcTransport {
  invoke(command: TransportCommand, args: Readonly<Record<string, unknown>>): Promise<unknown>;
  channel(): IpcChannel;
}

/** Coalesces patches and acks into one callback per frame. */
export type FrameScheduler = (callback: () => void) => () => void;

export interface SubscribeOptions {
  /**
   * Canonical Job the snapshot and stream belong to. The Rust side reads the
   * snapshot under the same lock that opens the receiver, so this is the only
   * identity the subscription needs.
   */
  readonly jobId?: string;
  /** Resume point for a re-established subscription; the snapshot wins when newer. */
  readonly afterEventSeq?: number;
  readonly onEvent?: (event: JobEvent) => void;
  /**
   * Every snapshot the subscription adopts: the one from `ready`, and the fresh
   * one that closes an `EVENT_GAP`. The host's snapshot is authoritative after
   * a gap, so the projection store replaces its job from it.
   */
  readonly onSnapshot?: (snapshot: JobSummary) => void;
  readonly onGap?: (reason: string) => void;
  readonly scheduleFrame?: FrameScheduler;
}

export interface JobSubscriptionStats {
  received: number;
  applied: number;
  dropped: number;
  acks: number;
  ackFailures: number;
  gaps: number;
  unacked: number;
  maxUnacked: number;
  /** 0 or 1; a frame is pending only while an ack is queued. */
  pendingFrame: number;
}

export interface Subscription {
  /** Snapshot taken when the subscription was established; `null` until `ready`. */
  readonly snapshot: JobSummary | null;
  readonly ready: Promise<JobSummary>;
  readonly stats: Readonly<JobSubscriptionStats>;
  /** Mark `eventSeq` applied. The frame flusher sends the maximum, never more than once per frame. */
  ack(eventSeq: number): void;
  close(): void;
  resubscribe(): Promise<void>;
}

export interface DocumentIpc {
  call<C extends CommandName>(
    command: C,
    args: CommandArgs<C>,
  ): Promise<Result<CommandData<C>>>;
  subscribe(channel: string, options: SubscribeOptions): Subscription;
}

interface SubscribePayload {
  readonly subscription_id: string;
  readonly snapshot: JobSummary;
  readonly event_seq: number;
}

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Default frame: `requestAnimationFrame`, or a 16 ms timer where rAF does not exist. */
export const scheduleFrame: FrameScheduler = (callback) => {
  const requestFrame = globalThis.requestAnimationFrame;
  if (typeof requestFrame === "function") {
    const handle = requestFrame(() => callback());
    return () => globalThis.cancelAnimationFrame(handle);
  }
  const handle = setTimeout(callback, 16);
  return () => clearTimeout(handle);
};

/** Structural check for one `job.*` event; the envelope does not re-validate the payload. */
export function isJobEvent(value: unknown): value is JobEvent {
  if (!isRecord(value)) return false;
  const eventSeq = value["event_seq"];
  const generation = value["generation"];
  const kind = value["event"];
  if (typeof eventSeq !== "number" || !Number.isInteger(eventSeq) || eventSeq < 0) return false;
  if (typeof generation !== "number" || !Number.isInteger(generation) || generation < 1) return false;
  if (typeof value["job_id"] !== "string") return false;
  return kind === "job.progress" || kind === "job.state";
}

function gapReason(raw: unknown): string | null {
  if (!isRecord(raw) || raw["type"] !== "EVENT_GAP") return null;
  const reason = raw["reason"];
  return typeof reason === "string" && reason.length > 0 ? reason : "EVENT_GAP";
}

function readSubscribePayload(raw: unknown): SubscribePayload {
  const payload = unwrap(parseResult<SubscribePayload>(raw));
  if (!isRecord(payload)) throw new EnvelopeError("desktop_subscribe data must be an object");
  const subscriptionId = payload["subscription_id"];
  const snapshot = payload["snapshot"];
  const eventSeq = payload["event_seq"];
  if (typeof subscriptionId !== "string" || subscriptionId.length === 0) {
    throw new EnvelopeError("subscription_id must be a non-empty string");
  }
  if (!isRecord(snapshot)) throw new EnvelopeError("snapshot must be a JobSummary");
  if (typeof eventSeq !== "number" || !Number.isInteger(eventSeq)) {
    throw new EnvelopeError("snapshot event_seq must be an integer");
  }
  return { subscription_id: subscriptionId, snapshot: snapshot as unknown as JobSummary, event_seq: eventSeq };
}

/**
 * Subscribe to a job channel. Events that arrive before the snapshot resolves
 * are buffered, never dispatched; after `ready` they are drained through the
 * same monotonic guard, so an event the snapshot already covers is dropped.
 */
export function subscribeJob(
  transport: IpcTransport,
  options: SubscribeOptions = {},
): Subscription {
  const frameScheduler = options.scheduleFrame ?? scheduleFrame;
  const stats: JobSubscriptionStats = {
    received: 0,
    applied: 0,
    dropped: 0,
    acks: 0,
    ackFailures: 0,
    gaps: 0,
    unacked: 0,
    maxUnacked: 0,
    pendingFrame: 0,
  };

  let channel = transport.channel();
  let snapshot: JobSummary | null = null;
  let subscriptionId: string | null = null;
  let generation = -1;
  let lastSeq = -1;
  let ackedSeq = -1;
  let pendingAck: number | null = null;
  let cancelFrame: (() => void) | null = null;
  let establishing = false;
  let gapInFlight = false;
  let gapRequested = false;
  let pendingGapReason = "EVENT_GAP";
  let establishment: Promise<JobSummary> | null = null;
  let closed = false;
  const buffer: unknown[] = [];

  function scheduleAck(): void {
    if (closed || cancelFrame !== null) return;
    cancelFrame = frameScheduler(() => flush());
    stats.pendingFrame = 1;
  }

  function flush(): void {
    cancelFrame = null;
    stats.pendingFrame = 0;
    if (closed) return;
    const seq = pendingAck;
    pendingAck = null;
    if (seq === null || seq <= ackedSeq) return;
    ackedSeq = seq;
    stats.acks += 1;
    // Every applied event up to `seq` is covered by this ack.
    stats.unacked = 0;
    if (subscriptionId === null) return;
    void transport
      .invoke("desktop_ack", { subscription_id: subscriptionId, event_seq: seq })
      .then((raw) => {
        const result = parseResult<unknown>(raw);
        if (isFailure(result) && result.error.code === "EVENT_GAP") handleGap("ack");
      })
      .catch(() => {
        stats.ackFailures += 1;
      });
  }

  function noteUnacked(eventSeq: number): void {
    stats.unacked += 1;
    if (stats.unacked > stats.maxUnacked) stats.maxUnacked = stats.unacked;
    pendingAck = pendingAck === null ? eventSeq : Math.max(pendingAck, eventSeq);
    scheduleAck();
    // One past the cap, matching the host's cut: 64 unacked is still legal.
    if (stats.unacked > MAX_UNACKED_EVENTS) handleGap("unacked");
  }

  function accept(event: JobEvent): boolean {
    if (event.generation < generation) return false;
    if (event.generation > generation) {
      // A new generation restarts the sequence; older events are already stale.
      generation = event.generation;
      lastSeq = -1;
    }
    if (event.event_seq <= lastSeq) return false;
    lastSeq = event.event_seq;
    return true;
  }

  function applyEvent(raw: unknown): void {
    if (!isJobEvent(raw)) {
      stats.dropped += 1;
      return;
    }
    const event = raw;
    stats.received += 1;
    if (!accept(event)) {
      stats.dropped += 1;
      return;
    }
    stats.applied += 1;
    options.onEvent?.(event);
    noteUnacked(event.event_seq);
  }

  /**
   * Apply buffered events in order. Stops as soon as a gap starts, because the
   * resubscribe that follows owns the rest of the buffer: its snapshot decides
   * which of them are already covered.
   */
  function drain(): void {
    while (!closed && !gapInFlight && buffer.length > 0) {
      applyEvent(buffer.shift());
    }
  }

  function handleMessage(data: unknown): void {
    if (closed) return;
    const reason = gapReason(data);
    if (reason !== null) {
      handleGap(reason);
      return;
    }
    if (establishing || snapshot === null) {
      buffer.push(data);
      return;
    }
    applyEvent(data);
  }

  function bind(next: IpcChannel): void {
    next.onmessage = (payload) => handleMessage(payload);
  }

  function detach(): void {
    channel.onmessage = null;
    channel.close?.();
  }

  async function runEstablish(afterEventSeq: number | undefined): Promise<JobSummary> {
    establishing = true;
    bind(channel);
    try {
      const args: Record<string, unknown> = { channel };
      if (options.jobId !== undefined) args["job_id"] = options.jobId;
      if (afterEventSeq !== undefined) args["after_event_seq"] = afterEventSeq;
      const payload = readSubscribePayload(await transport.invoke("desktop_subscribe", args));
      subscriptionId = payload.subscription_id;
      if (snapshot !== null && snapshot.generation > payload.snapshot.generation) {
        // A host response older than what we already projected must not regress it.
        stats.dropped += 1;
        return snapshot;
      }
      if (snapshot !== null && snapshot.generation === payload.snapshot.generation) {
        snapshot = payload.snapshot;
        lastSeq = Math.max(lastSeq, payload.snapshot.event_seq);
      } else {
        snapshot = payload.snapshot;
        generation = payload.snapshot.generation;
        lastSeq = payload.snapshot.event_seq;
      }
      options.onSnapshot?.(snapshot);
      return snapshot;
    } finally {
      establishing = false;
    }
  }

  /**
   * Coalesce gaps into one resubscribe at a time. A gap that lands while a
   * resubscribe is in flight queues another round: the channel that reported it
   * is the replacement one, so ignoring it would strand the subscription on a
   * stream the host already closed.
   */
  function handleGap(reason: string): void {
    if (closed) return;
    gapRequested = true;
    pendingGapReason = reason;
    if (gapInFlight) return;
    void driveGaps();
  }

  async function driveGaps(): Promise<void> {
    gapInFlight = true;
    try {
      while (gapRequested && !closed) {
        const reason = pendingGapReason;
        gapRequested = false;
        stats.gaps += 1;
        pendingAck = null;
        stats.unacked = 0;
        options.onGap?.(reason);
        try {
          await resubscribe();
        } catch {
          stats.ackFailures += 1;
        }
      }
    } finally {
      gapInFlight = false;
    }
    // The buffer only drains once no resubscribe owns it; the fresh snapshot has
    // already moved `lastSeq`, so replayed events are dropped, not applied twice.
    drain();
  }

  async function resubscribe(): Promise<void> {
    if (closed) throw new Error("subscription is closed");
    if (establishment !== null) {
      await establishment.catch(() => undefined);
      return;
    }
    detach();
    channel = transport.channel();
    const task = runEstablish(lastSeq >= 0 ? lastSeq : options.afterEventSeq);
    establishment = task;
    try {
      await task;
      drain();
    } finally {
      establishment = null;
    }
  }

  function close(): void {
    if (closed) return;
    closed = true;
    if (cancelFrame !== null) {
      cancelFrame();
      cancelFrame = null;
    }
    stats.pendingFrame = 0;
    pendingAck = null;
    buffer.length = 0;
    detach();
  }

  const subscription: Subscription = {
    get snapshot() {
      return snapshot;
    },
    get ready() {
      const task = establishment ?? initialEstablishment;
      return task;
    },
    stats,
    ack(eventSeq: number): void {
      if (closed) return;
      if (!Number.isInteger(eventSeq) || eventSeq < 0) {
        throw new RangeError("ack requires a non-negative integer event_seq");
      }
      if (eventSeq <= ackedSeq) return;
      pendingAck = pendingAck === null ? eventSeq : Math.max(pendingAck, eventSeq);
      scheduleAck();
    },
    close,
    resubscribe,
  };

  const initialEstablishment = runEstablish(options.afterEventSeq);
  establishment = initialEstablishment;
  initialEstablishment
    .then(() => {
      if (establishment === initialEstablishment) establishment = null;
      drain();
    })
    .catch(() => {
      if (establishment === initialEstablishment) establishment = null;
    });

  return subscription;
}

export type PagerPage = {
  readonly page: SegmentPage;
  /** `true` when the cursor was stale and this page is the re-read first page. */
  readonly stale: boolean;
};

/** Optional-parameter defaults and the 1..100 limit window from §2.9. */
const DEFAULT_PAGE_LIMIT = 50;
const MAX_PAGE_LIMIT = 100;

function assertPageLimit(limit: number): void {
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_PAGE_LIMIT) {
    throw new RangeError(`page limit must be an integer in 1..${MAX_PAGE_LIMIT}`);
  }
}

/**
 * Cursor-based paging with `CURSOR_STALE` recovery.
 *
 * `CURSOR_STALE` is produced only by paging. The recovery is fixed by §2.9:
 * drop the cursor, re-read the current Document revision, and return the first
 * page of the new revision instead of mixing two structural versions.
 */
export class SegmentPager {
  readonly #ipc: DocumentIpc;
  readonly #documentId: string;
  readonly #limit: number;
  #revision: number;
  #cursor: string | null = null;

  constructor(ipc: DocumentIpc, documentId: string, revision: number, limit = DEFAULT_PAGE_LIMIT) {
    assertPageLimit(limit);
    if (!Number.isInteger(revision) || revision < 1) {
      throw new RangeError("document revision must be a positive integer");
    }
    this.#ipc = ipc;
    this.#documentId = documentId;
    this.#limit = limit;
    this.#revision = revision;
  }

  get revision(): number {
    return this.#revision;
  }

  get cursor(): string | null {
    return this.#cursor;
  }

  get hasNextPage(): boolean {
    return this.#cursor !== null;
  }

  async #list(revision: number, cursor: string | null): Promise<Result<SegmentPage>> {
    return this.#ipc.call("list_segments", {
      document_id: this.#documentId,
      cursor,
      limit: this.#limit,
      document_revision: revision,
    });
  }

  async #reloadFirstPage(): Promise<PagerPage> {
    const summary = unwrap(
      await this.#ipc.call("get_document", { document_id: this.#documentId }),
    );
    this.#revision = summary.revision;
    this.#cursor = null;
    const page = unwrap(await this.#list(summary.revision, null));
    this.#cursor = page.next_cursor;
    return { page, stale: true };
  }

  async first(revision = this.#revision): Promise<PagerPage> {
    if (!Number.isInteger(revision) || revision < 1) {
      throw new RangeError("document revision must be a positive integer");
    }
    this.#revision = revision;
    this.#cursor = null;
    const result = await this.#list(revision, null);
    if (isFailure(result) && result.error.code === "CURSOR_STALE") {
      return this.#reloadFirstPage();
    }
    const page = unwrap(result);
    if (page.document_revision !== revision) {
      return this.#reloadFirstPage();
    }
    this.#cursor = page.next_cursor;
    return { page, stale: false };
  }

  async next(): Promise<PagerPage> {
    const cursor = this.#cursor;
    if (cursor === null) throw new RangeError("no next page");
    const result = await this.#list(this.#revision, cursor);
    if (isFailure(result) && result.error.code === "CURSOR_STALE") {
      return this.#reloadFirstPage();
    }
    const page = unwrap(result);
    if (page.document_revision !== this.#revision) {
      return this.#reloadFirstPage();
    }
    this.#cursor = page.next_cursor;
    return { page, stale: false };
  }
}
