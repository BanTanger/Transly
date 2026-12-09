import { describe, expect, it } from "vitest";

import {
  applyJobEvent,
  projectJobEvent,
  projectJobSnapshot,
} from "../../src/app/store/job-projection";
import { CREATED_AT, makeJobEvent, makeJobSummary } from "../ipc/fixtures";

describe("job projection snapshot fields", () => {
  it("carries the snapshot's start time and pipeline", () => {
    const projection = projectJobSnapshot(
      makeJobSummary({ pipeline: "video_link", created_at: CREATED_AT }),
    );
    expect(projection.createdAt).toBe(CREATED_AT);
    expect(projection.pipeline).toBe("video_link");
  });

  it("keeps both when an event patches the projection", () => {
    const snapshot = projectJobSnapshot(makeJobSummary({ pipeline: "capture" }));
    const patched = projectJobEvent(
      makeJobEvent({ event_seq: 12, stage: "ocr", updated_at: "2026-12-04T00:00:09.000Z" }),
      snapshot,
    );
    expect(patched.pipeline).toBe("capture");
    expect(patched.createdAt).toBe(CREATED_AT);
    expect(patched.updatedAt).toBe("2026-12-04T00:00:09.000Z");
    expect(patched.stage).toBe("ocr");
  });

  it("drops an event that has no snapshot to patch: neither field can be invented", () => {
    expect(applyJobEvent(null, makeJobEvent())).toBeNull();
  });

  it("still drops an event that does not advance the sequence", () => {
    const snapshot = projectJobSnapshot(makeJobSummary({ generation: 2, event_seq: 10 }));
    expect(applyJobEvent(snapshot, makeJobEvent({ generation: 2, event_seq: 10 }))).toBeNull();
    expect(applyJobEvent(snapshot, makeJobEvent({ generation: 1, event_seq: 99 }))).toBeNull();
    expect(applyJobEvent(snapshot, makeJobEvent({ generation: 2, event_seq: 11 }))).not.toBeNull();
  });
});
