import { afterEach, describe, expect, it } from "vitest";

import {
  mountQuickResultFeature,
  type QuickResultMountContext,
} from "../../src/features/quick-result/mount";
import type { MountContext, Unmount } from "../../src/app/mount-contract";
import type { Settings } from "../../src/generated/types";
import type { SettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createIpc } from "../../src/ipc/adapter";
import { ok } from "../../src/ipc/envelope";
import { createQuickResultClient } from "../../src/ipc/quick-result-client";
import type { QuickResultSnapshot } from "../../src/ipc/quick-result-client";
import { FakeTransport, settle } from "../ipc/fake-transport";
import {
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
  uuid,
} from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

const ASSET_ID = uuid(0xaa);

function snapshot(patch: Partial<QuickResultSnapshot> = {}): QuickResultSnapshot {
  return {
    session_id: 1,
    phase: "running",
    trigger: "selection",
    text: "今日は晴れです。",
    job_id: JOB_ID,
    warnings: [],
    cancelled: false,
    ...patch,
  };
}

function translatedSegment(index: number, text: string) {
  return makeSegmentSummary(index, {
    selected_translation: {
      id: uuid(0x50 + index),
      target_lang: "zh-Hans",
      version: 1,
      text,
      text_ref: null,
      quality: "standard",
      origin: "model",
      input_fingerprint: "sha256:1111111111111111111111111111111111111111111111111111111111111111",
      execution_fingerprint: "sha256:2222222222222222222222222222222222222222222222222222222222222222",
    },
  });
}

function context(
  root: HTMLElement,
  ipc: MountContext["ipc"],
  quickResult: QuickResultMountContext["quickResult"],
): QuickResultMountContext {
  const unused = async (): Promise<never> => {
    throw new Error("unused");
  };
  const providers: ProviderClient = {
    list: unused,
    get: unused,
    upsert: unused,
    setSecret: unused,
    clearSecret: unused,
    test: unused,
  };
  const settings: SettingsClient = {
    get: async () => defaultSettings as Settings,
    set: async (value) => value,
    reset: async () => defaultSettings as Settings,
  };
  return {
    root,
    ipc,
    settings,
    providers,
    openPreferences: async () => {},
    windowLabel: "quick-result",
    title: "Transly",
    quickResult,
  };
}

interface Harness {
  transport: FakeTransport;
  root: HTMLElement;
  unmount: Unmount;
}

function mount(setup: (transport: FakeTransport) => void): Harness {
  const transport = new FakeTransport();
  setup(transport);
  const root = document.createElement("div");
  const ipc = createIpc(transport);
  const quickResult = createQuickResultClient(transport);
  const unmount = mountQuickResultFeature(context(root, ipc, quickResult));
  return { transport, root, unmount };
}

function query<T extends Element>(root: HTMLElement, selector: string): T {
  const element = root.querySelector<T>(selector);
  if (element === null) throw new Error(`missing ${selector}`);
  return element;
}

function scriptReadHandlers(transport: FakeTransport): void {
  transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
  transport.on("list_segments", () =>
    ok({
      document_id: DOCUMENT_ID,
      document_revision: 4,
      items: [translatedSegment(0, "今天天气晴朗。")],
      next_cursor: null,
    }),
  );
}

const runningJob = makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID });

afterEach(() => {
  document.body.innerHTML = "";
});

describe("quick-result feature", () => {
  it("renders the original text immediately and the translation after the canonical Job succeeds", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot()));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("get_job", () =>
        ok(
          makeJobSummary({
            id: JOB_ID,
            state: "succeeded",
            document_id: DOCUMENT_ID,
            stage: "cleanup",
            progress: { completed: 1, total: 1, unit: "segment" },
          }),
        ),
      );
      scriptReadHandlers(t);
    });

    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="quick-result-original"]').textContent)
      .toContain("今日は晴れです。");

    transport.latestChannel.emit(
      makeJobEvent({ state: "succeeded", stage: "cleanup", event_seq: 12 }),
    );

    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="quick-result-translation"]').textContent)
      .toContain("今天天气晴朗。");
    expect(query<HTMLElement>(root, '[data-testid="quick-result"]').dataset["phase"]).toBe(
      "succeeded",
    );
    expect(query<HTMLElement>(root, '[data-testid="quick-result-cancel"]').hidden).toBe(true);
    unmount();
  });

  it("keeps the frozen terminal duration after the document hydrates", async () => {
    const createdAt = "2026-12-04T00:00:00.000Z";
    const updatedAt = "2026-12-04T00:01:30.000Z";
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot()));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("get_job", () =>
        ok(
          makeJobSummary({
            id: JOB_ID,
            state: "succeeded",
            document_id: DOCUMENT_ID,
            stage: "cleanup",
            created_at: createdAt,
            updated_at: updatedAt,
            progress: { completed: 1, total: 1, unit: "segment" },
          }),
        ),
      );
      scriptReadHandlers(t);
    });

    await settle();
    transport.latestChannel.emit(
      makeJobEvent({ state: "succeeded", stage: "cleanup", event_seq: 12 }),
    );

    // Hydration finishes when the canonical translation is on screen; the
    // snapshot's terminal timestamps must still drive a frozen 00:90 total.
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="quick-result-translation"]').textContent)
      .toContain("今天天气晴朗。");
    expect(query<HTMLElement>(root, '[data-testid="quick-result-progress"]').hidden).toBe(false);
    expect(query<HTMLElement>(root, '[data-testid="quick-result-elapsed"]').textContent).toBe(
      "已用 01:30",
    );
    unmount();
  });

  it("hydrates a keyword-blocked document with the rendered count and original text", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot()));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("get_job", () =>
        ok(
          makeJobSummary({
            id: JOB_ID,
            state: "succeeded",
            document_id: DOCUMENT_ID,
            stage: "cleanup",
          }),
        ),
      );
      t.on("get_document", () =>
        ok(
          makeDocumentSummary({
            revision: 4,
            flags: { keyword_blocked: true, blocked_count: 2, keyword_rules_version: "1" },
          }),
        ),
      );
      t.on("list_segments", () =>
        ok({
          document_id: DOCUMENT_ID,
          document_revision: 4,
          items: [translatedSegment(0, "今天天气晴朗。")],
          next_cursor: null,
        }),
      );
    });

    await settle();
    transport.latestChannel.emit(
      makeJobEvent({ state: "succeeded", stage: "cleanup", event_seq: 12 }),
    );

    const blocked = query<HTMLElement>(root, '[data-testid="quick-result-blocked"]');
    await expect.poll(() => blocked.textContent).toContain("2 段命中关键词拦截");
    expect(blocked.hidden).toBe(false);

    const original = query<HTMLElement>(root, '[data-testid="quick-result-original"]');
    await expect.poll(() => original.textContent).toContain("今日は晴れです。");
    expect(original.hidden).toBe(false);

    const warnings = query<HTMLElement>(root, '[data-testid="quick-result-warnings"]');
    expect(warnings.hidden).toBe(false);
    expect(warnings.querySelector('[data-code="KEYWORD_BLOCKED"]')).not.toBeNull();
    unmount();
  });

  it("cancels with the session latch and ignores a late success snapshot", async () => {
    let cancelled = false;
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot()));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("desktop_quick_result_cancel", () => {
        cancelled = true;
        // Failure injection: the backend replays a success for the same
        // generation after the cancel. The surface must keep the latch.
        return ok(snapshot({ phase: "succeeded", cancelled: false, text: "今日は晴れです。" }));
      });
    });

    await settle();
    query<HTMLButtonElement>(root, '[data-testid="quick-result-cancel"]').click();
    await settle();

    expect(cancelled).toBe(true);
    expect(query<HTMLElement>(root, '[data-testid="quick-result"]').dataset["phase"]).toBe(
      "cancelled",
    );
    expect(query<HTMLElement>(root, '[data-testid="quick-result-cancelled"]').hidden).toBe(false);
    expect(query<HTMLElement>(root, '[data-testid="quick-result-translation"]').hidden).toBe(true);
    expect(transport.commands()).not.toContain("get_document");
    unmount();
  });

  it("closes on Esc without cancelling the submitted job", async () => {
    const { transport, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot()));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("quick_result_close_window", () => ok(null));
    });

    await settle();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await settle();

    expect(transport.commands()).toContain("quick_result_close_window");
    expect(transport.commands()).not.toContain("desktop_quick_result_cancel");
    unmount();
  });

  it("asks for explicit consent before the clipboard path and never on mount", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () =>
        ok(
          snapshot({
            phase: "needs_input",
            trigger: "selection",
            text: undefined,
            job_id: undefined,
            error: {
              code: "INPUT_REQUIRED",
              message_key: "capture.selection_unavailable",
              retryable: false,
            },
          }),
        ),
      );
      t.on("quick_result_trigger", () =>
        ok(snapshot({ text: "copied text", trigger: "clipboard" })),
      );
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-2", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
    });

    await settle();
    expect(transport.commands()).not.toContain("quick_result_trigger");

    query<HTMLButtonElement>(root, '[data-testid="quick-result-copy"]').click();
    await settle();

    const trigger = transport.calls.find((call) => call.command === "quick_result_trigger");
    expect(trigger).toBeDefined();
    expect(trigger?.args).toEqual({ kind: "clipboard", options: { consent: true } });
    unmount();
  });

  it("keeps the captured image visible when OCR fails", async () => {
    const { root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () =>
        ok(
          snapshot({
            phase: "failed",
            trigger: "screenshot",
            text: undefined,
            asset_id: ASSET_ID,
            job_id: undefined,
            error: {
              code: "MODEL_UNAVAILABLE",
              message_key: "error.model_unavailable",
              retryable: false,
            },
          }),
        ),
      );
    });

    await settle();
    const image = query<HTMLImageElement>(root, '[data-testid="quick-result-image"]');
    expect(image.hidden).toBe(false);
    expect(image.getAttribute("src")).toBe(`transly://asset/${ASSET_ID}/original`);
    expect(query<HTMLElement>(root, '[data-testid="quick-result-remedy"]').textContent).toBe(
      "打开设置安装模型",
    );
    expect(query<HTMLElement>(root, '[data-testid="quick-result"]').dataset["phase"]).toBe(
      "failed",
    );
    unmount();
  });

  it("renders the missing-component remedy for a direct OCR dependency failure", async () => {
    const { root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () =>
        ok(
          snapshot({
            phase: "failed",
            trigger: "screenshot",
            text: undefined,
            asset_id: ASSET_ID,
            job_id: undefined,
            error: {
              code: "DEPENDENCY_MISSING",
              message_key: "stage.dependency_missing",
              retryable: false,
              detail: "onnxruntime",
            },
          }),
        ),
      );
    });

    await settle();
    const error = query<HTMLElement>(root, '[data-testid="quick-result-error"]');
    expect(error.textContent).toContain("缺少推理运行时 onnxruntime");
    expect(error.textContent).toContain("安装已损坏");
    expect(error.textContent).not.toContain("stage.dependency_missing");
    const remedy = query<HTMLElement>(root, '[data-testid="quick-result-remedy"]');
    expect(remedy.textContent).toBe("安装后重新运行");
    expect(remedy.dataset["settings"]).toBe("false");
    expect(query<HTMLImageElement>(root, '[data-testid="quick-result-image"]').hidden).toBe(false);
    unmount();
  });

  it("hydrates a long source text through read_text_range", async () => {
    const ref = {
      entity_kind: "segment" as const,
      entity_id: uuid(1),
      field: "source_text" as const,
      version: 1,
      total_scalars: 8,
    };
    const { transport, root, unmount } = mount((t) => {
      t.on("desktop_quick_result_status", () => ok(snapshot({ text: undefined })));
      t.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
      t.on("list_segments", () =>
        ok({
          document_id: DOCUMENT_ID,
          document_revision: 4,
          items: [
            makeSegmentSummary(0, { source_text: null, source_text_ref: ref }),
            translatedSegment(1, "长文译文"),
          ],
          next_cursor: null,
        }),
      );
      t.on("read_text_range", () =>
        ok({ text: "长文原文", next_offset: null, total_scalars: 8, version: 1 }),
      );
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-3", snapshot: runningJob, event_seq: runningJob.event_seq }),
      );
      t.on("desktop_ack", () => ok(null));
      t.on("get_job", () =>
        ok(
          makeJobSummary({
            id: JOB_ID,
            state: "succeeded",
            document_id: DOCUMENT_ID,
            stage: "cleanup",
          }),
        ),
      );
    });

    await settle();
    transport.latestChannel.emit(
      makeJobEvent({ state: "succeeded", stage: "cleanup", event_seq: 12 }),
    );
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="quick-result-original"]').textContent)
      .toContain("长文原文");
    const read = transport.calls.find((call) => call.command === "read_text_range");
    expect(read?.args["field"]).toBe("source_text");
    expect(read?.args["max_bytes"]).toBe(262_144);
    unmount();
  });
});
