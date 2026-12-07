/**
 * F03 gap replay: 600 events, a mid-stream `EVENT_GAP`, and a recovery
 * subscribe whose reply lands after the tail of the event stream. The store
 * must lose no event the snapshot does not already cover, must adopt that
 * snapshot, and must end on the host's authoritative job.
 */

import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

import { DocumentStore } from "../../src/app/store/document-store";
import type { Patch } from "../../src/app/store/document-store";
import { projectJobSnapshot } from "../../src/app/store/job-projection";
import type { JobState, JobSummary } from "../../src/generated/types";
import { createIpc } from "../../src/ipc/adapter";
import type { CommandArgs, CommandName } from "../../src/ipc/commands.generated";
import { ok } from "../../src/ipc/envelope";
import type { DocumentIpc, SubscribeOptions } from "../../src/ipc/subscription";
import { FakeTransport, manualFrames, settle } from "./fake-transport";
import {
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
} from "./fixtures";

const EVENTS = 600;
const GAP_AT = 300;
/** Events the host dropped; its recovery snapshot is authoritative up to here. */
const RECOVERY_SNAPSHOT_SEQ = 320;
const SEGMENTS = 1200;

/** F03 numeric gates from `docs/implementation-frontend.md`. */
const MAX_ACKS_PER_FRAME = 1;
const MAX_UNACKED = 64;
const MAX_PATCH_P95_MS = 2;
const MAX_HEAP_GROWTH_MB = 10;

interface GapReplayMetrics {
  readonly events: number;
  readonly frames: number;
  readonly acks: number;
  readonly maxAcksPerFrame: number;
  readonly maxUnacked: number;
  readonly patchCount: number;
  readonly patchP95Ms: number;
  readonly heapGrowthMB: number;
  readonly heapGc: boolean;
  readonly resubscribes: number;
  readonly appliedAfterSnapshot: number;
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

describe("600 event replay across a slow resubscribe", () => {
  it("loses nothing the recovery snapshot does not cover and ends on the host job", async () => {
    const frames = manualFrames();
    const transport = new FakeTransport();
    const recoveryGate = deferred<void>();
    const applied: number[] = [];

    let subscribeCalls = 0;
    let hostSeq = 0;
    let hostState: JobState = "running";

    const hostSummary = (): JobSummary =>
      makeJobSummary({
        event_seq: hostSeq,
        generation: 2,
        state: hostState,
        progress: { completed: hostSeq, total: SEGMENTS, unit: "segment" },
      });

    transport.on("get_document", () =>
      ok(makeDocumentSummary({ revision: 4, segment_count: SEGMENTS })),
    );
    transport.on("list_segments", () =>
      ok({
        document_id: DOCUMENT_ID,
        document_revision: 4,
        items: [makeSegmentSummary(0)],
        next_cursor: null,
      }),
    );
    transport.on("get_job", () => ok(hostSummary()));
    transport.on("desktop_subscribe", async () => {
      subscribeCalls += 1;
      if (subscribeCalls === 1) {
        return ok({ subscription_id: "sub-1", snapshot: hostSummary(), event_seq: hostSeq });
      }
      // The recovery reply is slower than the event stream behind the gap.
      await recoveryGate.promise;
      return ok({
        subscription_id: "sub-2",
        snapshot: makeJobSummary({
          event_seq: RECOVERY_SNAPSHOT_SEQ,
          generation: 2,
          state: "running",
          progress: { completed: RECOVERY_SNAPSHOT_SEQ, total: SEGMENTS, unit: "segment" },
        }),
        event_seq: RECOVERY_SNAPSHOT_SEQ,
      });
    });
    transport.on("desktop_ack", () => ok(null));

    const base = createIpc(transport);
    const ipc: DocumentIpc = {
      call<C extends CommandName>(command: C, args: CommandArgs<C>) {
        return base.call(command, args);
      },
      subscribe(channel: string, options: SubscribeOptions) {
        return base.subscribe(channel, {
          ...options,
          onEvent: (event) => {
            applied.push(event.event_seq);
            options.onEvent?.(event);
          },
        });
      },
    };

    const store = new DocumentStore({
      ipc,
      documentId: DOCUMENT_ID,
      jobId: JOB_ID,
      scheduleFrame: frames.schedule,
    });
    const patches: Patch[] = [];
    store.subscribe((patch) => patches.push(patch));

    const gc = (globalThis as { gc?: () => void }).gc;
    const readHeap = (): number => {
      gc?.();
      return process.memoryUsage().heapUsed;
    };

    await store.open();
    while (frames.runFrame()) {
      /* flush the open patch */
    }
    patches.length = 0;
    const heapBefore = readHeap();

    let channel = transport.latestChannel;
    const emit = (seq: number, state: JobState = "running"): void => {
      hostSeq = seq;
      hostState = state;
      channel.emit(
        makeJobEvent({
          event_seq: seq,
          generation: 2,
          progress: { completed: seq, total: SEGMENTS, unit: "segment" },
          state,
        }),
      );
    };

    let maxAcksPerFrame = 0;
    let framesRun = 0;
    const tick = async (): Promise<void> => {
      const acksBefore = transport.acks.length;
      if (!frames.runFrame()) return;
      framesRun += 1;
      maxAcksPerFrame = Math.max(maxAcksPerFrame, transport.acks.length - acksBefore);
      await settle();
    };

    for (let seq = 1; seq <= GAP_AT; seq += 1) {
      emit(seq);
      await tick();
    }

    // The host drops the queue and starts a recovery subscribe that outlasts
    // the next burst of events.
    channel.emit({ type: "EVENT_GAP", reason: "queue_full" });
    await settle();
    channel = transport.latestChannel;
    for (let seq = GAP_AT + 1; seq <= RECOVERY_SNAPSHOT_SEQ + 20; seq += 1) {
      emit(seq);
    }
    expect(store.projection.job?.eventSeq).toBe(GAP_AT);

    recoveryGate.resolve();
    await settle();
    await tick();

    expect(store.subscriptionStats?.gaps).toBe(1);

    for (let seq = RECOVERY_SNAPSHOT_SEQ + 21; seq <= EVENTS; seq += 1) {
      emit(seq, seq === EVENTS ? "succeeded" : "running");
      await tick();
    }
    while (frames.runFrame()) await settle();

    // No event after the snapshot boundary was skipped.
    const tail = applied.filter((seq) => seq > RECOVERY_SNAPSHOT_SEQ);
    expect(tail).toHaveLength(EVENTS - RECOVERY_SNAPSHOT_SEQ);
    expect(new Set(tail).size).toBe(tail.length);
    expect(tail[0]).toBe(RECOVERY_SNAPSHOT_SEQ + 1);
    expect(tail[tail.length - 1]).toBe(EVENTS);

    const heapAfter = readHeap();
    const patchDurations = store.stats.patchDurations;
    const subscriptionStats = store.subscriptionStats;
    const metrics: GapReplayMetrics = {
      events: EVENTS,
      frames: framesRun,
      acks: transport.acks.length,
      maxAcksPerFrame,
      maxUnacked: subscriptionStats?.maxUnacked ?? 0,
      patchCount: patchDurations.length,
      patchP95Ms: quantile(patchDurations, 0.95),
      heapGrowthMB: Math.max(0, heapAfter - heapBefore) / (1024 * 1024),
      heapGc: gc !== undefined,
      resubscribes: subscribeCalls - 1,
      appliedAfterSnapshot: tail.length,
    };
    console.log(`f03 gap replay metrics ${JSON.stringify(metrics)}`);

    const evidenceDir = process.env["F03_EVIDENCE_DIR"];
    if (evidenceDir !== undefined && evidenceDir.length > 0) {
      mkdirSync(evidenceDir, { recursive: true });
      writeFileSync(
        resolve(evidenceDir, "replay-gap.json"),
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

    // Acks only ever move forward.
    const acked = transport.acks.map((ack) => ack.event_seq);
    expect(acked).toEqual([...acked].sort((left, right) => left - right));
    expect(acked[acked.length - 1]).toBe(EVENTS);

    // The final projection is the host's job, field for field.
    expect(store.projection.job).toEqual(projectJobSnapshot(hostSummary()));
    expect(store.projection.job?.state).toBe("succeeded");
    expect(store.projection.job?.eventSeq).toBe(EVENTS);

    store.close();
    expect(frames.pending).toBe(0);
    expect(channel.closed).toBe(true);
  }, 120_000);
});
