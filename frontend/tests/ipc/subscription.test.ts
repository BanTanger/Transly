import { afterEach, describe, expect, it, vi } from "vitest";

import { failure, ok } from "../../src/ipc/envelope";
import type { JobEvent } from "../../src/generated/types";
import { SegmentPager, subscribeJob } from "../../src/ipc/subscription";
import { createIpc } from "../../src/ipc/adapter";
import { FakeTransport, manualFrames, settle } from "./fake-transport";
import { DOCUMENT_ID, makeDocumentSummary, makeJobEvent, makeJobSummary } from "./fixtures";

function deferred<T>(): { readonly promise: Promise<T>; resolve(value: T): void } {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function snapshotPayload(subscriptionId: string, overrides: Parameters<typeof makeJobSummary>[0]) {
  return ok({ subscription_id: subscriptionId, snapshot: makeJobSummary(overrides), event_seq: 0 });
}

afterEach(() => {
  vi.useRealTimers();
});

describe("job subscription", () => {
  it("drops events that do not advance generation or event_seq", async () => {
    const transport = new FakeTransport()
      .on("desktop_subscribe", () => snapshotPayload("sub-1", { generation: 2, event_seq: 10 }))
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const applied: JobEvent[] = [];
    const subscription = subscribeJob(transport, {
      scheduleFrame: frames.schedule,
      onEvent: (event) => applied.push(event),
    });

    await subscription.ready;

    const channel = transport.latestChannel;
    channel.emit(makeJobEvent({ generation: 2, event_seq: 10 }));
    channel.emit(makeJobEvent({ generation: 1, event_seq: 99 }));
    channel.emit(makeJobEvent({ generation: 2, event_seq: 11 }));

    expect(applied.map((event) => event.event_seq)).toEqual([11]);
    expect(subscription.stats.dropped).toBe(2);
    expect(subscription.stats.received).toBe(3);
    expect(subscription.stats.applied).toBe(1);
    subscription.close();
  });

  it("acks at most once per frame with the largest applied event_seq", async () => {
    const transport = new FakeTransport()
      .on("desktop_subscribe", () => snapshotPayload("sub-1", { generation: 2, event_seq: 10 }))
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const subscription = subscribeJob(transport, { scheduleFrame: frames.schedule });
    await subscription.ready;

    const channel = transport.latestChannel;
    for (let offset = 1; offset <= 20; offset += 1) {
      channel.emit(makeJobEvent({ generation: 2, event_seq: 10 + offset }));
    }

    expect(frames.pending).toBe(1);
    expect(subscription.stats.pendingFrame).toBe(1);
    expect(transport.acks).toHaveLength(0);

    frames.runFrame();
    await settle();

    expect(transport.acks).toHaveLength(1);
    expect(transport.acks[0]).toEqual({ subscription_id: "sub-1", event_seq: 30 });
    expect(subscription.stats.acks).toBe(1);
    expect(subscription.stats.unacked).toBe(0);
    expect(subscription.stats.maxUnacked).toBeLessThanOrEqual(64);

    frames.runFrame();
    await settle();
    expect(transport.acks).toHaveLength(1);
    subscription.close();
  });

  it("resubscribes after EVENT_GAP and aligns to the fresh snapshot", async () => {
    let subscribeCalls = 0;
    const resumedAfter: unknown[] = [];
    const transport = new FakeTransport()
      .on("desktop_subscribe", (args) => {
        subscribeCalls += 1;
        resumedAfter.push(args["after_event_seq"]);
        return subscribeCalls === 1
          ? snapshotPayload("sub-1", { generation: 2, event_seq: 10, state: "running" })
          : snapshotPayload("sub-2", { generation: 2, event_seq: 20, state: "succeeded" });
      })
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const applied: JobEvent[] = [];
    const gaps: string[] = [];
    const subscription = subscribeJob(transport, {
      scheduleFrame: frames.schedule,
      onEvent: (event) => applied.push(event),
      onGap: (reason) => gaps.push(reason),
    });
    await subscription.ready;

    const first = transport.latestChannel;
    first.emit(makeJobEvent({ generation: 2, event_seq: 11 }));
    frames.runFrame();
    await settle();

    first.emit({ type: "EVENT_GAP", reason: "queue_full" });
    await settle();

    expect(gaps).toEqual(["queue_full"]);
    expect(first.closed).toBe(true);
    expect(transport.channels).toHaveLength(2);
    expect(transport.calls.filter((call) => call.command === "desktop_subscribe")).toHaveLength(2);
    expect(resumedAfter).toEqual([undefined, 11]);
    expect(subscription.snapshot?.state).toBe("succeeded");
    expect(subscription.snapshot?.event_seq).toBe(20);

    const second = transport.latestChannel;
    second.emit(makeJobEvent({ generation: 2, event_seq: 19 }));
    second.emit(makeJobEvent({ generation: 2, event_seq: 21 }));
    frames.runFrame();
    await settle();

    expect(applied.map((event) => event.event_seq)).toEqual([11, 21]);
    expect(subscription.stats.gaps).toBe(1);
    subscription.close();
  });

  it("buffers events until the snapshot resolves and never dispatches before ready", async () => {
    const gate = deferred<void>();
    const transport = new FakeTransport()
      .on("desktop_subscribe", async () => {
        await gate.promise;
        return snapshotPayload("sub-1", { generation: 2, event_seq: 10 });
      })
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const applied: JobEvent[] = [];
    const subscription = subscribeJob(transport, {
      scheduleFrame: frames.schedule,
      onEvent: (event) => applied.push(event),
    });

    const channel = transport.latestChannel;
    channel.emit(makeJobEvent({ generation: 2, event_seq: 9 }));
    channel.emit(makeJobEvent({ generation: 2, event_seq: 11 }));
    expect(applied).toEqual([]);

    gate.resolve();
    await subscription.ready;
    await settle();

    expect(applied.map((event) => event.event_seq)).toEqual([11]);
    expect(subscription.stats.dropped).toBe(1);
    subscription.close();
  });

  it("applies every event buffered while a slow resubscribe is in flight", async () => {
    const gate = deferred<void>();
    let subscribeCalls = 0;
    const transport = new FakeTransport()
      .on("desktop_subscribe", async () => {
        subscribeCalls += 1;
        // The host's reply to the recovery subscribe outlasts the event stream
        // that follows the gap, so these events only exist in the buffer.
        if (subscribeCalls === 2) await gate.promise;
        return snapshotPayload(`sub-${subscribeCalls}`, { generation: 2, event_seq: 10 });
      })
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const applied: number[] = [];
    const subscription = subscribeJob(transport, {
      scheduleFrame: frames.schedule,
      onEvent: (event) => applied.push(event.event_seq),
    });
    await subscription.ready;

    transport.latestChannel.emit({ type: "EVENT_GAP", reason: "queue_full" });
    await settle();
    const second = transport.latestChannel;
    second.emit(makeJobEvent({ generation: 2, event_seq: 11 }));
    second.emit(makeJobEvent({ generation: 2, event_seq: 12 }));
    expect(applied).toEqual([]);

    gate.resolve();
    await settle();
    frames.runFrame();
    await settle();

    expect(applied).toEqual([11, 12]);

    // The stream stays live after the recovery: later events still land.
    second.emit(makeJobEvent({ generation: 2, event_seq: 13 }));
    frames.runFrame();
    await settle();
    frames.runFrame();
    await settle();

    expect(applied).toEqual([11, 12, 13]);
    expect(subscription.stats.applied).toBe(3);
    expect(subscription.stats.dropped).toBe(0);
    expect(transport.acks[transport.acks.length - 1]?.event_seq).toBe(13);
    subscription.close();
  });

  it("handles a gap that arrives while a resubscribe is still in flight", async () => {
    const gate = deferred<void>();
    let subscribeCalls = 0;
    const transport = new FakeTransport()
      .on("desktop_subscribe", async () => {
        subscribeCalls += 1;
        if (subscribeCalls === 2) await gate.promise;
        return snapshotPayload(`sub-${subscribeCalls}`, { generation: 2, event_seq: 10 });
      })
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const gaps: string[] = [];
    const subscription = subscribeJob(transport, {
      scheduleFrame: frames.schedule,
      onGap: (reason) => gaps.push(reason),
    });
    await subscription.ready;

    transport.latestChannel.emit({ type: "EVENT_GAP", reason: "queue_full" });
    await settle();
    // The replacement channel dies before its subscribe reply lands.
    transport.latestChannel.emit({ type: "EVENT_GAP", reason: "ack_timeout" });
    gate.resolve();
    await settle();
    await settle();

    expect(subscribeCalls).toBe(3);
    expect(gaps).toEqual(["queue_full", "ack_timeout"]);
    expect(subscription.stats.gaps).toBe(2);
    expect(transport.latestChannel.onmessage).not.toBeNull();
    subscription.close();
  });

  it("holds the host cap of 64 unacked events and fires the backstop one above it", async () => {
    let subscribeCalls = 0;
    const transport = new FakeTransport()
      .on("desktop_subscribe", () => {
        subscribeCalls += 1;
        return snapshotPayload(`sub-${subscribeCalls}`, { generation: 2, event_seq: 10 });
      })
      .on("desktop_ack", () => ok(null));
    const frames = manualFrames();
    const subscription = subscribeJob(transport, { scheduleFrame: frames.schedule });
    await subscription.ready;

    for (let seq = 11; seq < 11 + 64; seq += 1) {
      transport.latestChannel.emit(makeJobEvent({ generation: 2, event_seq: seq }));
    }
    // 64 unacked is the host's legal maximum; no recovery yet.
    expect(subscription.stats.maxUnacked).toBe(64);
    expect(subscription.stats.gaps).toBe(0);
    expect(subscribeCalls).toBe(1);

    transport.latestChannel.emit(makeJobEvent({ generation: 2, event_seq: 75 }));
    await settle();

    expect(subscription.stats.maxUnacked).toBe(65);
    expect(subscription.stats.gaps).toBe(1);
    expect(subscribeCalls).toBe(2);
    expect(frames.pending).toBeGreaterThan(0);
    subscription.close();
  });

  it("closes without leaving a pending frame or an ack behind", async () => {
    vi.useFakeTimers();
    const transport = new FakeTransport()
      .on("desktop_subscribe", () => snapshotPayload("sub-1", { generation: 2, event_seq: 10 }))
      .on("desktop_ack", () => ok(null));
    const subscription = subscribeJob(transport);
    await subscription.ready;

    const channel = transport.latestChannel;
    channel.emit(makeJobEvent({ generation: 2, event_seq: 11 }));
    expect(subscription.stats.pendingFrame).toBe(1);

    subscription.close();
    expect(subscription.stats.pendingFrame).toBe(0);
    expect(channel.closed).toBe(true);
    expect(vi.getTimerCount()).toBe(0);

    vi.advanceTimersByTime(100);
    await settle();
    expect(transport.acks).toHaveLength(0);
  });
});

describe("segment pager", () => {
  it("drops the cursor and re-reads the first page on CURSOR_STALE", async () => {
    const transport = new FakeTransport();
    transport.on("get_document", () => ok(makeDocumentSummary({ revision: 5 })));
    transport.on("list_segments", (args) => {
      if (args["cursor"] === "page-2") {
        return failure("CURSOR_STALE", "errors.cursor_stale", false);
      }
      return ok({
        document_id: DOCUMENT_ID,
        document_revision: Number(args["document_revision"]),
        items: [],
        next_cursor: "page-2",
      });
    });
    const pager = new SegmentPager(createIpc(transport), DOCUMENT_ID, 4, 2);

    const first = await pager.first();
    expect(first.stale).toBe(false);
    expect(pager.hasNextPage).toBe(true);

    const recovered = await pager.next();

    expect(recovered.stale).toBe(true);
    expect(recovered.page.document_revision).toBe(5);
    expect(pager.revision).toBe(5);
    expect(transport.commands()).toEqual(["list_segments", "list_segments", "get_document", "list_segments"]);
    const lastCall = transport.calls[transport.calls.length - 1];
    expect(lastCall?.args).toMatchObject({ cursor: null, document_revision: 5, limit: 2 });
  });

  it("rejects a page limit outside 1..100", () => {
    const transport = new FakeTransport();
    expect(() => new SegmentPager(createIpc(transport), DOCUMENT_ID, 4, 0)).toThrow(RangeError);
    expect(() => new SegmentPager(createIpc(transport), DOCUMENT_ID, 4, 101)).toThrow(RangeError);
  });
});
