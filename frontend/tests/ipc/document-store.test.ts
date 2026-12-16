import { afterEach, describe, expect, it, vi } from "vitest";

import { DocumentStore } from "../../src/app/store/document-store";
import type { Patch } from "../../src/app/store/document-store";
import { projectJobSnapshot } from "../../src/app/store/job-projection";
import { ok } from "../../src/ipc/envelope";
import { createIpc } from "../../src/ipc/adapter";
import { FakeTransport, manualFrames, settle } from "./fake-transport";
import {
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
  uuid,
} from "./fixtures";

interface HarnessOptions {
  readonly jobId?: string | null;
  /** Page cursors in load order; `""` is the first page. */
  readonly pages?: Record<string, number[]>;
}

interface Harness {
  readonly transport: FakeTransport;
  readonly store: DocumentStore;
  readonly frames: ReturnType<typeof manualFrames>;
  readonly patches: Patch[];
}

function harness(options: HarnessOptions = {}): Harness {
  const pages = options.pages ?? { "": [0, 1, 2] };
  const cursors = Object.keys(pages);
  const transport = new FakeTransport();
  transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
  transport.on("list_segments", (args) => {
    const cursor = (args["cursor"] as string | null) ?? "";
    const index = cursors.indexOf(cursor);
    const next = index >= 0 && index + 1 < cursors.length ? (cursors[index + 1] ?? null) : null;
    return ok({
      document_id: DOCUMENT_ID,
      document_revision: Number(args["document_revision"] ?? 4),
      items: (pages[cursor] ?? []).map((ordinal) => makeSegmentSummary(ordinal)),
      next_cursor: next,
    });
  });
  transport.on("desktop_subscribe", () =>
    ok({ subscription_id: "sub-1", snapshot: makeJobSummary(), event_seq: 0 }),
  );
  transport.on("desktop_ack", () => ok(null));

  const frames = manualFrames();
  const store = new DocumentStore({
    ipc: createIpc(transport),
    documentId: DOCUMENT_ID,
    jobId: options.jobId === undefined ? JOB_ID : options.jobId,
    scheduleFrame: frames.schedule,
  });
  const patches: Patch[] = [];
  store.subscribe((patch) => patches.push(patch));
  return { transport, store, frames, patches };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("document projection store", () => {
  it("replaces fields from the snapshot and emits one patch per frame", async () => {
    const { transport, store, frames, patches } = harness();

    await store.open();

    expect(store.projection.summary?.revision).toBe(4);
    expect(store.projection.segments).toHaveLength(3);
    expect(store.projection.job?.state).toBe("running");
    expect(patches).toHaveLength(0);

    expect(frames.runFrame()).toBe(true);
    expect(patches).toEqual([{ pages: 1, job: true, state: true, committed: 3 }]);

    const channel = transport.latestChannel;
    channel.emit(
      makeJobEvent({ event_seq: 11, progress: { completed: 1, total: 1200, unit: "segment" } }),
    );
    channel.emit(
      makeJobEvent({ event_seq: 12, progress: { completed: 2, total: 1200, unit: "segment" } }),
    );

    // One animation frame runs the coalesced patch; the ack frame is the adapter's.
    while (frames.runFrame()) {
      /* drain the frame queue */
    }
    expect(patches).toHaveLength(2);
    expect(patches[1]).toMatchObject({ job: true, state: false, committed: 0 });
    expect(store.projection.job?.eventSeq).toBe(12);
    expect(frames.pending).toBe(0);

    store.close();
  });

  it("sorts by (ordinal, id) and drops duplicate rows", async () => {
    const { store, frames } = harness({
      pages: { "": [2, 0], "page-2": [1, 0] },
    });

    await store.open();
    frames.runFrame();
    await store.loadNextPage();
    frames.runFrame();

    expect(store.projection.segments.map((row) => row.ordinal)).toEqual([0, 1, 2]);
    expect(new Set(store.projection.segments.map((row) => row.id)).size).toBe(3);
    expect(store.projection.nextCursor).toBeNull();

    store.close();
  });

  it("drops a job event whose generation or event_seq does not advance", async () => {
    const { store, frames, patches } = harness();
    await store.open();
    frames.runFrame();
    patches.length = 0;

    store.applyJobEvent(makeJobEvent({ generation: 1, event_seq: 99 }));
    store.applyJobEvent(makeJobEvent({ generation: 2, event_seq: 0 }));

    expect(frames.pending).toBe(0);
    expect(patches).toHaveLength(0);
    expect(store.projection.job?.generation).toBe(2);

    store.close();
  });

  it("never writes batch temporary text into a committed row", async () => {
    const { store, frames } = harness();
    await store.open();
    frames.runFrame();
    const rowsBefore = store.projection.segments.map((row) => row.id);

    const unitResult = {
      type: "unit_result",
      request_id: uuid(9),
      job_id: JOB_ID,
      generation: 2,
      unit_key: `sha256:${"a".repeat(64)}`,
      stage: "translate",
      result: { segments: [{ segment_id: uuid(2), text: "批次临时译文" }] },
    };
    // @ts-expect-error a unit result is not a JobEvent and must not be projected
    store.applyJobEvent(unitResult);

    expect(store.projection.segments.map((row) => row.id)).toEqual(rowsBefore);
    expect(JSON.stringify(store.projection)).not.toContain("批次临时译文");
    expect(frames.pending).toBe(0);

    store.close();
  });

  it("re-reads committed pages after the terminal state", async () => {
    const { store, frames, transport } = harness();
    await store.open();
    frames.runFrame();
    const listCallsBefore = transport.calls.filter((call) => call.command === "list_segments").length;

    store.applyJobEvent(makeJobEvent({ event_seq: 13, state: "succeeded" }));
    frames.runFrame();
    await settle();

    const listCalls = transport.calls.filter((call) => call.command === "list_segments");
    expect(listCalls.length).toBe(listCallsBefore + 1);
    expect(listCalls[listCalls.length - 1]?.args).toMatchObject({
      document_revision: 4,
      cursor: null,
    });
    expect(store.stats.reloads).toBe(1);
    expect(store.projection.job?.state).toBe("succeeded");

    store.close();
  });

  it("adopts the post-gap snapshot, terminal state included, without replaying lost events", async () => {
    const transport = new FakeTransport();
    let subscribeCalls = 0;
    const authoritative = makeJobSummary({
      event_seq: 20,
      generation: 2,
      state: "failed",
      stage: "translate",
      progress: { completed: 7, total: 1200, unit: "segment" },
      error: {
        code: "LOCAL_INFERENCE_FAILED",
        details: {
          asset_id: null,
          component: null,
          model_download: null,
          model_install_error: null,
          segment_id: null,
        },
        domain: null,
        domain_code: null,
        message_key: "errors.provider_failed",
        retryable: true,
        stage: "translate",
      },
      warnings_count: 2,
    });
    transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
    transport.on("list_segments", () =>
      ok({
        document_id: DOCUMENT_ID,
        document_revision: 4,
        items: [makeSegmentSummary(0)],
        next_cursor: null,
      }),
    );
    transport.on("desktop_subscribe", () => {
      subscribeCalls += 1;
      return subscribeCalls === 1
        ? ok({
            subscription_id: "sub-1",
            snapshot: makeJobSummary({ event_seq: 10, generation: 2, state: "running" }),
            event_seq: 10,
          })
        : ok({ subscription_id: "sub-2", snapshot: authoritative, event_seq: 20 });
    });
    transport.on("desktop_ack", () => ok(null));

    const frames = manualFrames();
    const store = new DocumentStore({
      ipc: createIpc(transport),
      documentId: DOCUMENT_ID,
      jobId: JOB_ID,
      scheduleFrame: frames.schedule,
    });
    const patches: Patch[] = [];
    store.subscribe((patch) => patches.push(patch));
    await store.open();
    while (frames.runFrame()) {
      /* flush the snapshot patch */
    }
    patches.length = 0;

    const first = transport.latestChannel;
    first.emit(makeJobEvent({ generation: 2, event_seq: 11 }));
    while (frames.runFrame()) {
      /* flush the event patch */
    }
    expect(store.projection.job?.eventSeq).toBe(11);
    patches.length = 0;

    // The host dropped 12..20, the terminal failure among them. Only the
    // recovery snapshot can describe the job now.
    first.emit({ type: "EVENT_GAP", reason: "queue_full" });
    await settle();
    while (frames.runFrame()) {
      /* flush the snapshot patch */
    }

    expect(subscribeCalls).toBe(2);
    expect(store.projection.job).toEqual(projectJobSnapshot(authoritative));
    expect(store.projection.job?.state).toBe("failed");
    expect(store.projection.job?.error?.message_key).toBe("errors.provider_failed");
    expect(patches).toHaveLength(1);
    expect(patches[0]).toMatchObject({ job: true, state: true });

    // A stale event on the replacement channel cannot pull the projection back.
    transport.latestChannel.emit(makeJobEvent({ generation: 2, event_seq: 15, state: "running" }));
    while (frames.runFrame()) {
      /* nothing should be queued */
    }
    expect(store.projection.job).toEqual(projectJobSnapshot(authoritative));

    // The terminal snapshot re-reads committed pages, as a terminal event does.
    await settle();
    expect(store.stats.reloads).toBe(1);

    store.close();
  });

  it("cancels the pending frame and the subscription on close", async () => {
    const { store, frames, transport } = harness();
    await store.open();
    expect(frames.pending).toBe(1);

    store.close();

    expect(frames.pending).toBe(0);
    expect(transport.latestChannel.closed).toBe(true);
    expect(store.projection.segments).toHaveLength(3);

    store.applyJobEvent(makeJobEvent({ event_seq: 14 }));
    expect(frames.pending).toBe(0);
  });
});
