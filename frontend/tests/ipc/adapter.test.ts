import { describe, expect, it } from "vitest";

import { createIpc } from "../../src/ipc/adapter";
import { failure, isFailure, ok } from "../../src/ipc/envelope";
import { FakeTransport } from "./fake-transport";
import { JOB_ID, makeJobSummary } from "./fixtures";

describe("ipc adapter", () => {
  it("rejects a command outside the frozen table without reaching the transport", async () => {
    const transport = new FakeTransport();
    const ipc = createIpc(transport);

    const result = await ipc.call("drop_tables" as never, {} as never);

    expect(isFailure(result)).toBe(true);
    expect(result).toMatchObject({ error: { code: "INVALID_ARGUMENT" } });
    expect(transport.calls).toHaveLength(0);
  });

  it("returns the parsed envelope and forwards arguments unchanged", async () => {
    const transport = new FakeTransport().on("get_job", () => ok(makeJobSummary()));
    const ipc = createIpc(transport);

    const result = await ipc.call("get_job", { job_id: JOB_ID });

    expect(result.ok).toBe(true);
    expect(transport.calls[0]).toMatchObject({ command: "get_job", args: { job_id: JOB_ID } });
  });

  it("keeps a failure envelope as data instead of throwing", async () => {
    const transport = new FakeTransport().on("get_document", () =>
      failure("NOT_FOUND", "errors.not_found", false),
    );
    const ipc = createIpc(transport);

    const result = await ipc.call("get_document", { document_id: JOB_ID });

    expect(result).toMatchObject({ ok: false, error: { code: "NOT_FOUND" } });
  });
});
