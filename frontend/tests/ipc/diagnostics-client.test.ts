import { describe, expect, it } from "vitest";

import { createDiagnosticsClient } from "../../src/ipc/diagnostics-client";
import { ok } from "../../src/ipc/envelope";
import { FakeTransport } from "../ipc/fake-transport";

describe("diagnostics client", () => {
  it("maps camelCase filters to snake_case command arguments", async () => {
    const transport = new FakeTransport();
    transport.on("get_diagnostics_log", (args) => {
      expect(args).toEqual({
        job_id: "019ba100-0000-7000-8000-0000000000aa",
        activity_id: "019ba100-0000-7000-8000-0000000000bb",
        limit: 10,
      });
      return ok({ entries: [], truncated: true, log_dir: "/tmp/logs" });
    });

    const page = await createDiagnosticsClient(transport).read({
      jobId: "019ba100-0000-7000-8000-0000000000aa",
      activityId: "019ba100-0000-7000-8000-0000000000bb",
      limit: 10,
    });

    expect(page).toEqual({ entries: [], truncated: true, log_dir: "/tmp/logs" });
  });

  it("omits a filter that was not asked for", async () => {
    const transport = new FakeTransport();
    transport.on("get_diagnostics_log", (args) => {
      expect(args).toEqual({});
      return ok({ entries: [], truncated: false, log_dir: "" });
    });

    await createDiagnosticsClient(transport).read({});
  });

  it("raises a classified failure from a failed reveal", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_reveal_logs", () => ({
      schema_version: 1,
      ok: false,
      error: {
        code: "INTERNAL_ERROR",
        message_key: "error.logs_unavailable",
        retryable: true,
      },
    }));

    await expect(createDiagnosticsClient(transport).reveal()).rejects.toMatchObject({
      code: "INTERNAL_ERROR",
      messageKey: "error.logs_unavailable",
    });
  });
});
