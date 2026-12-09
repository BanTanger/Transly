import { afterEach, describe, expect, it, vi } from "vitest";

import {
  actionName,
  createActivityLog,
  type ActivityEvent,
} from "../../src/app/activity";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("activity audit log", () => {
  it("names a control from its window and stable descriptor", () => {
    expect(actionName("launcher", "launcher-run")).toBe("launcher.run");
    expect(actionName("preferences", "model-download")).toBe("preferences.model_download");
    expect(actionName("launcher", "job-error-logs")).toBe("launcher.job_error_logs");
    expect(actionName("launcher", "  ")).toBe("launcher.control");
  });

  it("links one click to the command it runs and to the Job it creates", () => {
    const events: ActivityEvent[] = [];
    const log = createActivityLog((event) => events.push(event), "launcher");
    const root = document.createElement("div");
    const button = document.createElement("button");
    button.dataset["testid"] = "launcher-run";
    root.append(button);
    document.body.append(root);
    const dispose = log.bindClicks(document);

    button.click();

    expect(events).toHaveLength(1);
    expect(events[0]).toMatchObject({
      code: "click",
      action: "launcher.run",
      window: "launcher",
    });

    const click = events[0]!;
    const jobId = "019ba100-0000-7000-8000-0000000000aa";
    log.recordCommand(log.current, "create_text_job", 0, "ok", {
      targetKind: "job",
      targetId: jobId,
    });

    expect(events[1]).toMatchObject({
      code: "command",
      action: "launcher.run",
      activity_id: click.activity_id,
      command: "create_text_job",
      outcome: "ok",
      target_kind: "job",
      target_id: jobId,
    });
    expect(log.activityForJob(jobId)).toBe(click.activity_id);

    dispose();
    root.remove();
  });

  it("clears the current activity after the click turn", async () => {
    const log = createActivityLog(() => {}, "launcher");
    const root = document.createElement("div");
    const button = document.createElement("button");
    button.dataset["testid"] = "launcher-run";
    root.append(button);
    document.body.append(root);
    const dispose = log.bindClicks(document);

    button.click();
    expect(log.current).toBeDefined();
    await Promise.resolve();
    expect(log.current).toBeUndefined();

    dispose();
    root.remove();
  });

  it("logs a failed command at error level with its classified code", () => {
    const events: ActivityEvent[] = [];
    const log = createActivityLog((event) => events.push(event), "launcher");
    log.recordCommand(undefined, "create_text_job", 0, "failed", {
      errorCode: "DEPENDENCY_MISSING",
    });

    expect(events[0]).toMatchObject({
      code: "command",
      level: "error",
      command: "create_text_job",
      outcome: "failed",
      error_code: "DEPENDENCY_MISSING",
    });
    expect(events[0]?.activity_id).toBeUndefined();
  });
});
