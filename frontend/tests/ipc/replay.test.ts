import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

import type { JobState, SegmentSummary } from "../../src/generated/types";
import { DocumentStore } from "../../src/app/store/document-store";
import type { Patch } from "../../src/app/store/document-store";
import { projectJobSnapshot } from "../../src/app/store/job-projection";
import { failure, ok, unwrap } from "../../src/ipc/envelope";
import { SegmentPager } from "../../src/ipc/subscription";
import { createIpc } from "../../src/ipc/adapter";
import { FakeTransport, manualFrames, settle } from "./fake-transport";
import {
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
} from "./fixtures";

/** F03 gate: 600 events at 10 Hz over 60 s of simulated wall clock. */
const EVENTS = 600;
const DURATION_MS = 60_000;
const SEGMENTS = 1200;
const PAGE_SIZE = 50;
const GAP_AT = 300;
const REVISION_BUMP_AT = 400;

/** F03 numeric gates from `docs/implementation-frontend.md`. */
const MAX_ACKS_PER_FRAME = 1;
const MAX_UNACKED = 64;
const MAX_PATCH_P95_MS = 2;
const MAX_HEAP_GROWTH_MB = 10;

interface ReplayMetrics {
  readonly events: number;
  readonly durationMs: number;
  readonly frames: number;
  readonly acks: number;
  readonly maxAcksPerFrame: number;
  readonly maxUnacked: number;
  readonly patchCount: number;
  readonly patchP50Ms: number;
  readonly patchP95Ms: number;
  readonly patchP99Ms: number;
  readonly patchMaxMs: number;
  readonly heapGrowthMB: number;
  readonly heapGc: boolean;
  readonly pagesLoaded: number;
  readonly resubscribes: number;
}

function deferred<T>(): { readonly promise: Promise<T>; resolve(value: T): void } {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function quantile(values: readonly number[], fraction: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.floor(fraction * (sorted.length - 1))] ?? 0;
}

function sortedRows(rows: readonly SegmentSummary[]): SegmentSummary[] {
  return [...new Map(rows.map((row) => [row.id, row])).values()].sort((left, right) =>
    left.ordinal !== right.ordinal ? left.ordinal - right.ordinal : left.id < right.id ? -1 : 1,
  );
}

describe("60 s job event replay", () => {
  it("holds the ack, unacked, patch and heap gates and matches the final snapshot", async () => {
    const frames = manualFrames();
    const transport = new FakeTransport();
    const ipc = createIpc(transport);
    const gate = deferred<void>();

    let revision = 4;
    let lastSeq = 0;
    let jobState: JobState = "running";
    let jobProgress = 0;
    let subscribeCalls = 0;

    transport.on("get_document", () =>
      ok(makeDocumentSummary({ revision, segment_count: SEGMENTS })),
    );
    transport.on("list_segments", (args) => {
      const cursor = (args["cursor"] as string | null) ?? null;
      const requestedRevision = Number(args["document_revision"]);
      if (cursor !== null && requestedRevision !== revision) {
        return failure("CURSOR_STALE", "errors.cursor_stale", false);
      }
      const offset = cursor === null ? 0 : Number(cursor.split("-")[1] ?? 0);
      const end = Math.min(SEGMENTS, offset + PAGE_SIZE);
      const items = Array.from({ length: end - offset }, (_, index) =>
        makeSegmentSummary(offset + index),
      );
      return ok({
        document_id: DOCUMENT_ID,
        document_revision: revision,
        items,
        next_cursor: end < SEGMENTS ? `page-${end}` : null,
      });
    });
    transport.on("get_job", () =>
      ok(
        makeJobSummary({
          event_seq: lastSeq,
          generation: 2,
          progress: { completed: jobProgress, total: SEGMENTS, unit: "segment" },
          state: jobState,
        }),
      ),
    );
    transport.on("desktop_subscribe", async () => {
      subscribeCalls += 1;
      if (subscribeCalls === 1) await gate.promise;
      return ok({
        subscription_id: `sub-${subscribeCalls}`,
        snapshot: makeJobSummary({
          event_seq: lastSeq,
          generation: 2,
          progress: { completed: jobProgress, total: SEGMENTS, unit: "segment" },
          state: jobState,
        }),
        event_seq: lastSeq,
      });
    });
    transport.on("desktop_ack", () => ok(null));

    const store = new DocumentStore({
      ipc,
      documentId: DOCUMENT_ID,
      jobId: JOB_ID,
      pageLimit: PAGE_SIZE,
      scheduleFrame: frames.schedule,
    });
    const patches: Patch[] = [];
    store.subscribe((patch) => patches.push(patch));

    const gc = (globalThis as { gc?: () => void }).gc;
    const readHeap = (): number => {
      gc?.();
      return process.memoryUsage().heapUsed;
    };

    const opening = store.open();
    await settle();
    await settle();
    let current = transport.latestChannel;

    const emit = (seq: number, state: JobState = "running"): void => {
      lastSeq = seq;
      jobProgress = seq;
      jobState = state;
      current.emit(
        makeJobEvent({
          event_seq: seq,
          generation: 2,
          progress: { completed: seq, total: SEGMENTS, unit: "segment" },
          state,
        }),
      );
    };

    // Events that arrive before the snapshot resolves must not be dispatched.
    for (let seq = 1; seq <= 5; seq += 1) emit(seq);
    expect(store.projection.job).toBeNull();
    expect(patches).toHaveLength(0);

    const heapBefore = readHeap();
    gate.resolve();
    await opening;
    expect(store.projection.job?.eventSeq).toBe(5);

    let maxAcksPerFrame = 0;
    let framesRun = 0;
    let resubscribes = 0;

    const tick = async (): Promise<void> => {
      const acksBefore = transport.acks.length;
      const ran = frames.runFrame();
      if (!ran) return;
      framesRun += 1;
      maxAcksPerFrame = Math.max(maxAcksPerFrame, transport.acks.length - acksBefore);
      await settle();
    };

    await store.loadNextPage();
    await tick();

    for (let seq = 6; seq <= EVENTS; seq += 1) {
      if (seq === GAP_AT) {
        current.emit({ type: "EVENT_GAP", reason: "queue_full" });
        await settle();
        resubscribes += 1;
        current = transport.latestChannel;
      }
      if (seq === REVISION_BUMP_AT) {
        revision = 5;
        // The pager still holds a revision-4 cursor; the host answers CURSOR_STALE.
        await store.loadNextPage();
      }
      emit(seq, seq === EVENTS ? "succeeded" : "running");
      if (seq % 100 === 0 && seq !== EVENTS) await store.loadNextPage();
      await tick();
    }

    // Let the terminal committed-page re-read settle, then flush its patch.
    await store.reloadLoadedPages();
    while (frames.runFrame()) await settle();

    const heapAfter = readHeap();
    const patchDurations = store.stats.patchDurations;
    const pagesLoaded = patches[patches.length - 1]?.pages ?? 0;
    const subscriptionStats = store.subscriptionStats;

    const metrics: ReplayMetrics = {
      events: EVENTS,
      durationMs: DURATION_MS,
      frames: framesRun,
      acks: transport.acks.length,
      maxAcksPerFrame,
      maxUnacked: subscriptionStats?.maxUnacked ?? 0,
      patchCount: patchDurations.length,
      patchP50Ms: quantile(patchDurations, 0.5),
      patchP95Ms: quantile(patchDurations, 0.95),
      patchP99Ms: quantile(patchDurations, 0.99),
      patchMaxMs: quantile(patchDurations, 1),
      heapGrowthMB: Math.max(0, heapAfter - heapBefore) / (1024 * 1024),
      heapGc: gc !== undefined,
      pagesLoaded,
      resubscribes,
    };
    console.log(`f03 replay metrics ${JSON.stringify(metrics)}`);

    const evidenceDir = process.env["F03_EVIDENCE_DIR"];
    if (evidenceDir !== undefined && evidenceDir.length > 0) {
      mkdirSync(evidenceDir, { recursive: true });
      writeFileSync(
        resolve(evidenceDir, "replay.json"),
        `${JSON.stringify(metrics, null, 2)}\n`,
        "utf8",
      );
    }

    expect(metrics.maxAcksPerFrame).toBeLessThanOrEqual(MAX_ACKS_PER_FRAME);
    expect(metrics.acks).toBeLessThanOrEqual(metrics.frames);
    expect(metrics.maxUnacked).toBeLessThanOrEqual(MAX_UNACKED);
    expect(metrics.patchP95Ms).toBeLessThanOrEqual(MAX_PATCH_P95_MS);
    expect(metrics.heapGrowthMB).toBeLessThanOrEqual(MAX_HEAP_GROWTH_MB);
    expect(metrics.resubscribes).toBe(1);
    expect(metrics.pagesLoaded).toBeGreaterThan(1);
    expect(store.projection.job?.state).toBe("succeeded");
    expect(store.projection.job?.eventSeq).toBe(EVENTS);

    // Final projection equals a fresh read of the same committed pages and job.
    const freshDocument = unwrap(await ipc.call("get_document", { document_id: DOCUMENT_ID }));
    expect(store.projection.summary).toEqual(freshDocument);
    expect(store.projection.revision).toBe(freshDocument.revision);

    const pager = new SegmentPager(ipc, DOCUMENT_ID, freshDocument.revision, PAGE_SIZE);
    const first = await pager.first();
    const expected: SegmentSummary[] = [...first.page.items];
    let lastPage = first.page;
    for (let index = 1; index < pagesLoaded; index += 1) {
      const next = await pager.next();
      lastPage = next.page;
      expected.push(...next.page.items);
    }
    expect(store.projection.segments).toEqual(sortedRows(expected));
    expect(store.projection.nextCursor).toBe(lastPage.next_cursor);

    const freshJob = projectJobSnapshot(unwrap(await ipc.call("get_job", { job_id: JOB_ID })));
    expect(store.projection.job).toEqual(freshJob);

    expect(store.subscriptionStats?.gaps).toBe(1);
    expect(store.subscriptionStats?.acks).toBeLessThanOrEqual(metrics.frames);

    // Closing leaves no frame behind.
    store.close();
    expect(frames.pending).toBe(0);
    expect(current.closed).toBe(true);
  }, 120_000);
});
