import { describe, expect, it, vi } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import type { MountContext } from "../../src/app/mount-contract";
import { createDocumentEditClient, type DocumentEditClient } from "../../src/ipc/document-edit-client";
import type { JobError, JobSummary, Settings } from "../../src/generated/types";
import { createSettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createIpc } from "../../src/ipc/adapter";
import { createSourceClient, type SourceClient } from "../../src/ipc/source-client";
import { failure, ok } from "../../src/ipc/envelope";
import { invokeCommand } from "../../src/ipc/tauri-invoke";
import { FakeTransport, settle } from "../ipc/fake-transport";
import {
  CREATED_AT,
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobSummary,
  uuid,
} from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

vi.mock("../../src/ipc/tauri-invoke", () => ({ invokeCommand: vi.fn() }));

const drag = vi.hoisted(() => ({
  handler: null as ((event: any) => void) | null,
}));

const bus = vi.hoisted(() => ({
  listeners: new Map<string, (event: any) => void>(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: any) => void) => {
    bus.listeners.set(name, handler);
    return () => {
      bus.listeners.delete(name);
    };
  },
}));

const windowDrag = vi.hoisted(() => ({
  startDragging: vi.fn(async () => {}),
  setFocus: vi.fn(async () => {}),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async (handler: (event: any) => void) => {
      drag.handler = handler;
      return () => {};
    },
  }),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    startDragging: windowDrag.startDragging,
    setFocus: windowDrag.setFocus,
  }),
}));

function query<T extends Element>(root: ParentNode, selector: string): T {
  const node = root.querySelector<T>(selector);
  if (node === null) throw new Error(`missing ${selector}`);
  return node;
}

function unused(): Promise<never> {
  return Promise.reject(new Error("unused"));
}

function providers(): ProviderClient {
  return {
    list: unused,
    get: unused,
    upsert: unused,
    setSecret: unused,
    clearSecret: unused,
    test: unused,
  };
}

function edits(onDelete: (jobId: string) => void): DocumentEditClient {
  return {
    editSource: unused,
    submitManual: unused,
    selectTranslation: unused,
    retranslate: async () => makeJobSummary({ id: "retranslate-job", state: "queued" }),
    deleteJob: async (jobId) => {
      onDelete(jobId);
    },
  };
}

function context(
  root: HTMLElement,
  ipc: MountContext["ipc"],
  settings: MountContext["settings"],
  editClient: DocumentEditClient,
  sources?: SourceClient,
): LauncherMountContext {
  return {
    root,
    ipc,
    settings,
    providers: providers(),
    openPreferences: async () => {},
    windowLabel: "launcher",
    title: "Transly",
    edits: editClient,
    sources,
  };
}

function script(transport: FakeTransport, jobs: () => ReturnType<typeof makeJobSummary>[]): void {
  transport.on("list_jobs", () => ok({ items: jobs(), next_cursor: null }));
  transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
  transport.on("list_segments", () =>
    ok({
      document_id: DOCUMENT_ID,
      document_revision: 4,
      items: [],
      next_cursor: null,
    }),
  );
  transport.on("settings_get", () => ok(defaultSettings as Settings));
  transport.on("settings_set", (args) =>
    ok({ ...defaultSettings, ...(args["value"] as Partial<Settings>) } as Settings),
  );
}

describe("workspace job recovery", () => {
  const transient: JobError = {
    code: "CLOUD_REQUEST_FAILED",
    message_key: "error.cloud_timeout",
    stage: "translate",
    domain: null,
    domain_code: null,
    retryable: true,
    details: {
      asset_id: null,
      component: null,
      model_download: null,
      model_install_error: null,
      segment_id: null,
    },
  };

  async function select(job: JobSummary) {
    const transport = new FakeTransport();
    script(transport, () => [job]);
    transport.on("get_job", () => ok(job));
    transport.on("desktop_subscribe", () =>
      ok({ subscription_id: "sub-1", snapshot: job, event_seq: job.event_seq }),
    );
    transport.on("desktop_ack", () => ok(null));
    const root = document.createElement("div");
    const openPreferences = vi.fn(async () => {});
    const unmount = mountLauncher({
      ...context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        createDocumentEditClient(transport),
        createSourceClient(transport),
      ),
      openPreferences,
    });
    await expect.poll(() => root.querySelector('[data-testid="home-task"]')).not.toBeNull();
    query<HTMLElement>(root, '[data-testid="job-card"]').scrollIntoView = vi.fn();
    query<HTMLElement>(root, '[data-testid="home-task"]').click();
    await expect.poll(() => query<HTMLElement>(root, '[data-testid="job-card"]').dataset["state"])
      .toBe(job.state);
    await settle();
    return { root, transport, openPreferences, unmount };
  }

  it.each([
    ["web_link", "failed", "link"],
    ["video_link", "failed", "video"],
    ["web_link", "interrupted", "link"],
    ["video_link", "interrupted", "video"],
    ["video_link", "cancelled", "video"],
  ] as const)("offers reimport on both surfaces for %s %s", async (pipeline, state, mode) => {
    const { root, transport, unmount } = await select(makeJobSummary({
      document_id: null, pipeline, state, error: state === "failed" ? transient : null,
    }));
    if (state === "failed") query<HTMLButtonElement>(root, '[data-testid="job-error"]').click();
    const detail = query<HTMLElement>(root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);
    expect(detail.querySelector('[data-testid="job-error-reimport"]')).not.toBeNull();
    expect(detail.textContent).not.toMatch(/不需要重新上传|都会保留/);
    if (pipeline === "web_link") expect(detail.textContent).not.toContain("探测媒体");
    expect(root.querySelector('[data-testid="job-error-resume"]')).toBeNull();
    expect(root.querySelector('[data-testid="workspace-resume"]')).toBeNull();
    expect(query<HTMLButtonElement>(root, '[data-testid="job-cancel"]').hidden).toBe(true);
    query<HTMLButtonElement>(root, '[data-testid="workspace-reimport"]').click();
    expect(query<HTMLElement>(root, `[data-testid="mode-panel-${mode}"]`).hidden).toBe(false);
    expect(transport.commands()).not.toContain("resume_job");
    unmount();
  });

  it("opens install guidance instead of resuming a missing dependency", async () => {
    const { root, transport, unmount } = await select(makeJobSummary({
      state: "failed",
      error: {
        ...transient, code: "DEPENDENCY_MISSING", retryable: false,
        message_key: "error.dependency_missing",
        details: { ...transient.details, component: "ffprobe" },
      },
    }));
    expect(root.querySelector('[data-testid="workspace-resume"]')).toBeNull();
    query<HTMLButtonElement>(root, '[data-testid="workspace-details"]').click();
    const detail = query<HTMLElement>(root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);
    expect(detail.textContent).toContain("ffprobe");
    expect(transport.commands()).not.toContain("resume_job");
    unmount();
  });
  it("prioritizes dependency guidance over reimport for a linked video", async () => {
    const { root, transport, unmount } = await select(makeJobSummary({
      document_id: null,
      pipeline: "video_link",
      state: "failed",
      error: {
        ...transient,
        code: "DEPENDENCY_MISSING",
        message_key: "error.dependency_missing",
        details: { ...transient.details, component: "silero-vad-onnx" },
      },
    }));
    expect(root.querySelector('[data-testid="workspace-resume"]')).toBeNull();
    query<HTMLButtonElement>(root, '[data-testid="workspace-details"]').click();
    expect(query<HTMLElement>(root, '[data-testid="job-error-detail"]').textContent)
      .toContain("silero-vad-onnx");
    query<HTMLButtonElement>(root, '[data-testid="job-error-open-models"]').click();
    expect(transport.commands()).not.toContain("resume_job");
    unmount();
  });

  it("shows consent, defer, and approval actions for interrupted model downloads", async () => {
    const consentJob = makeJobSummary({
      document_id: null,
      generation: 1,
      pipeline: "video_link",
      state: "interrupted",
      error: {
        ...transient,
        code: "MODEL_UNAVAILABLE",
        message_key: "error.model_unavailable",
        details: {
          ...transient.details,
          model_download: {
            catalog_id: "comic-text-detector-onnx",
            decision: "pending",
            generation: 1,
            license: {
              accepted: false,
              name: "Example License",
              requires_acceptance: true,
              restrictions: ["仅限个人使用"],
              text_sha256: "a".repeat(64),
            },
            size_bytes: 94_672_774,
            source_url: "https://example.com/model",
          },
        },
      },
    });
    const { root, transport, unmount } = await select(consentJob);
    transport.on("approve_job_model_download", () =>
      ok({ ...consentJob, state: "queued", error: null }),
    );

    const detail = query<HTMLElement>(root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);
    expect(detail.textContent).toContain("comic-text-detector-onnx");
    expect(detail.textContent).toContain("90.3 MiB");
    expect(detail.textContent).toContain("https://example.com/model");
    expect(root.querySelector('[data-testid="workspace-resume"]')).toBeNull();
    expect(root.querySelector('[data-testid="workspace-reimport"]')).toBeNull();
    expect(detail.textContent).toContain("Example License");
    expect(detail.textContent).toContain("仅限个人使用");
    expect(detail.querySelector('[data-action="stop_job"]')).not.toBeNull();
    const declaration = query<HTMLSelectElement>(root, '[data-testid="job-model-license-declaration"]');
    const approve = query<HTMLButtonElement>(root, '[data-testid="job-model-download-approve"]');
    expect(approve.disabled).toBe(true);
    declaration.value = "private_use";
    declaration.dispatchEvent(new Event("change", { bubbles: true }));
    expect(approve.disabled).toBe(false);

    query<HTMLButtonElement>(root, '[data-testid="job-model-download-later"]').click();
    expect(detail.hidden).toBe(true);
    expect(query<HTMLElement>(root, '[data-testid="job-card"]').dataset["state"]).toBe("interrupted");
    expect(transport.commands()).not.toContain("approve_job_model_download");
    expect(transport.commands()).not.toContain("resume_job");
    expect(transport.commands()).not.toContain("cancel_job");
    query<HTMLButtonElement>(root, '[data-testid="workspace-details"]').click();
    expect(detail.hidden).toBe(false);
    query<HTMLButtonElement>(root, '[data-testid="job-model-download-later"]').click();
    expect(detail.hidden).toBe(true);
    query<HTMLButtonElement>(root, '[data-testid="job-error"]').click();
    expect(detail.hidden).toBe(false);
    expect(query<HTMLSelectElement>(root, '[data-testid="job-model-license-declaration"]').value)
      .toBe("private_use");
    expect(transport.commands()).not.toContain("approve_job_model_download");
    query<HTMLButtonElement>(root, '[data-testid="job-model-download-approve"]').click();
    await expect.poll(() => transport.commands().includes("approve_job_model_download")).toBe(true);
    expect(transport.commands().filter((command) => command === "approve_job_model_download")).toHaveLength(1);
    expect(transport.commands()).not.toContain("resume_job");
    expect(transport.calls.find((entry) => entry.command === "approve_job_model_download")?.args)
      .toMatchObject({ job_id: consentJob.id, declaration: "private_use" });
    unmount();
  });

  it("shows model install diagnostics and the supplied recovery actions", async () => {
    const job = makeJobSummary({
      state: "failed",
      error: {
        ...transient,
        code: "MODEL_UNAVAILABLE",
        message_key: "error.model_unavailable",
        details: {
          ...transient.details,
          model_install_error: {
            action_ids: ["model.resume", "model.choose_source"],
            code: "SOURCE_UNAUTHORIZED",
            dependency: null,
            diagnostic_id: "model-install-7",
            message_key: "model.source_unauthorized",
            retryable: true,
          },
        },
      },
    });
    const { root, unmount } = await select(job);
    const detail = query<HTMLElement>(root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);
    expect(detail.textContent).toContain("来源不可访问");
    expect(detail.textContent).toContain("model-install-7");
    expect(detail.querySelector('[data-action="resume"]')).not.toBeNull();
    expect(detail.querySelector('[data-action="open_models"]')).not.toBeNull();
    unmount();
  });

  it("routes provider configuration failures to settings from the rail", async () => {
    const { root, openPreferences, unmount } = await select(makeJobSummary({
      state: "failed",
      error: { ...transient, code: "PROVIDER_DISABLED", message_key: "error.provider_disabled" },
    }));
    expect(root.querySelector('[data-testid="workspace-resume"]')).toBeNull();
    query<HTMLButtonElement>(root, '[data-testid="workspace-open-settings"]').click();
    expect(openPreferences).toHaveBeenCalledWith("providers");
    unmount();
  });

  it.each([
    ["resume", "resume_job", "failed", "未能继续任务"],
    ["pause", "cancel_job", "running", "未能更新任务"],
    ["retranslate", "retranslate", "interrupted", "未能重新翻译"],
    ["delete", "delete_job", "interrupted", "未能删除任务"],
  ] as const)("keeps a %s error through background refresh until the next action", async (
    action, command, state, prefix,
  ) => {
    const { root, transport, unmount } = await select(makeJobSummary({
      state, error: state === "failed" ? transient : null,
    }));
    transport.on(command, () => failure("STORAGE_ERROR", "error.storage_error"));
    const button = query<HTMLButtonElement>(root, `[data-testid="workspace-${action}"]`);
    const status = query<HTMLElement>(root, '[data-testid="workspace-lang-status"]');
    button.click();
    await expect.poll(() => status.textContent).toBe(`${prefix}：存储不可用`);
    expect(transport.commands()).toContain(command);
    expect(button.disabled).toBe(false);
    window.dispatchEvent(new Event("focus"));
    await settle();
    expect(status.textContent).toBe(`${prefix}：存储不可用`);
    query<HTMLButtonElement>(root, '[data-testid="workspace-source-ja"]').click();
    await expect.poll(() => status.textContent).toMatch(/^新任务：/);
    unmount();
  });
});

describe("launcher rail and view gestures", () => {
  /** Fingers right is `deltaX < 0`; this is the only committing direction. */
  function swipe(target: EventTarget, deltaX: number): void {
    target.dispatchEvent(
      new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaX, deltaY: 0 }),
    );
  }

  /** The native phase stream the Rust bridge re-dispatches on `window`. */
  function phase(name: string, momentum = "none"): void {
    window.dispatchEvent(
      new CustomEvent("transly:trackpad-phase", { detail: { phase: name, momentum } }),
    );
  }

  it("shows the task creation time instead of the language pair", async () => {
    const transport = new FakeTransport();
    const created = makeJobSummary({
      created_at: new Date().toISOString(),
      state: "succeeded",
    });
    script(transport, () => [created]);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    await expect
      .poll(() => query(root, '[data-testid="home-task"] .launcher-task-meta').textContent)
      .toMatch(/\d{2}:\d{2}/);
    expect(query(root, '[data-testid="home-task"] .launcher-task-meta').textContent).not.toContain(
      "→",
    );
    unmount();
  });

  it("writes the source and target language through settings_set", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    query<HTMLButtonElement>(root, '[data-testid="mode-speech"]').click();
    await expect
      .poll(() => root.querySelector('[data-testid="workspace-source-select"]'))
      .not.toBeNull();

    query<HTMLButtonElement>(root, '[data-testid="workspace-source-ja"]').click();
    await expect
      .poll(() =>
        transport.calls.find((call) => call.command === "settings_set")?.args["value"],
      )
      .toMatchObject({ source_lang: "ja" });

    const target = query<HTMLSelectElement>(root, '[data-testid="workspace-target-select"]');
    target.value = "de";
    target.dispatchEvent(new Event("change", { bubbles: true }));
    await expect
      .poll(() =>
        transport.calls.filter((call) => call.command === "settings_set").at(-1)?.args["value"],
      )
      .toMatchObject({ target_lang: "de" });
    unmount();
  });

  it("returns home from the wordmark and keeps no back button", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    query<HTMLButtonElement>(root, '[data-testid="mode-speech"]').click();
    expect(query<HTMLElement>(root, ".launcher-workspace").hidden).toBe(false);
    expect(root.querySelector('[data-testid="launcher-home"]')).toBeNull();

    query<HTMLElement>(root, '[data-testid="launcher-wordmark"]').click();
    expect(query<HTMLElement>(root, ".launcher-home").hidden).toBe(false);
    expect(query<HTMLElement>(root, ".launcher-workspace").hidden).toBe(true);
    unmount();
  });

  it("returns home on a two-finger right swipe and opens the Cmd+P sheet", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    query<HTMLButtonElement>(root, '[data-testid="mode-speech"]').click();
    const shell = query<HTMLElement>(root, ".launcher");
    swipe(shell, -80);
    phase("ended");
    await expect
      .poll(() => query<HTMLElement>(root, ".launcher-home").hidden)
      .toBe(false);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(true);
    unmount();
  });

  it("ignores a two-finger left swipe", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    query<HTMLButtonElement>(root, '[data-testid="mode-speech"]').click();
    const shell = query<HTMLElement>(root, ".launcher");
    swipe(shell, 80);
    phase("began");
    phase("ended");
    await new Promise((resolve) => window.setTimeout(resolve, 40));
    expect(query<HTMLElement>(root, ".launcher-workspace").hidden).toBe(false);
    expect(query<HTMLElement>(root, ".launcher-home").hidden).toBe(true);
    unmount();
  });

  function paste(image: File | null, via: "files" | "items" = "files") {
    const transport = new FakeTransport();
    const summary = makeDocumentSummary({
      kind: "image", title: "pasted-image", revision: 1, segment_count: 0,
    });
    const job = makeJobSummary({
      document_id: summary.id, pipeline: "capture", stage: "detect_text", state: "queued",
      generation: 1, event_seq: 0, progress: { completed: 0, total: null, unit: "segment" },
    });
    const jobs: JobSummary[] = [];
    script(transport, () => jobs);
    transport.on("create_image_job", () => {
      jobs.push(job);
      return ok(job);
    });
    transport.on("get_document", () => ok(summary));
    transport.on("list_segments", () => ok({
      document_id: summary.id, document_revision: summary.revision, items: [], next_cursor: null,
    }));
    transport.on("desktop_subscribe", () =>
      ok({ subscription_id: "sub-1", snapshot: job, event_seq: job.event_seq }),
    );
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(root, createIpc(transport), createSettingsClient(transport), edits(() => {}), createSourceClient(transport)),
    );
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", {
      value: {
        files: image && via === "files" ? [image] : [],
        items: image && via === "items"
          ? [{ kind: "file", type: image.type, getAsFile: () => image }]
          : image ? [] : [{ kind: "string", type: "text/plain" }],
      },
    });
    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').dispatchEvent(event);
    return { event, root, transport, unmount };
  }

  it.each(["files", "items"] as const)("stages a pasted clipboard image and opens the image workspace via %s", async (via) => {
    vi.mocked(invokeCommand).mockReset().mockResolvedValueOnce("/tmp/pasted-image.png");
    const png = Uint8Array.from(
      atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="),
      (char) => char.charCodeAt(0),
    );
    const image = new File([png], "clipboard.png", { type: "image/png" });
    const { event, root, transport, unmount } = paste(image, via);

    expect(event.defaultPrevented).toBe(true);
    await expect.poll(() => root.querySelector('[data-testid="workspace-task"][aria-current="true"]')?.textContent)
      .toContain("pasted-image");
    expect(query<HTMLElement>(root, '[data-testid="mode-image"]').getAttribute("aria-pressed")).toBe("true");
    expect(invokeCommand).toHaveBeenCalledTimes(1);
    expect(invokeCommand).toHaveBeenCalledWith("desktop_stage_pasted_image", { bytes: Array.from(png) });
    const jobs = transport.calls.filter((entry) => entry.command === "create_image_job");
    expect(jobs).toHaveLength(1);
    expect(jobs[0]?.args["image_path"]).toBe("/tmp/pasted-image.png");
    expect(query<HTMLElement>(root, ".launcher-workspace").hidden).toBe(false);
    expect(query<HTMLElement>(root, '[data-testid="job-card"]').hidden).toBe(false);
    unmount();
  });

  it("leaves plain text paste to the composer without staging an image", () => {
    vi.mocked(invokeCommand).mockReset();
    const { event, transport, unmount } = paste(null);
    expect(event.defaultPrevented).toBe(false);
    expect(invokeCommand).not.toHaveBeenCalled();
    expect(transport.commands()).not.toContain("create_image_job");
    unmount();
  });

  it("offers a way to import the image when clipboard staging fails", async () => {
    vi.mocked(invokeCommand).mockReset().mockRejectedValueOnce("UNSUPPORTED_OR_OVERSIZED_IMAGE");
    const image = new File(["invalid"], "clipboard.png", { type: "image/png" });
    const { event, root, transport, unmount } = paste(image);
    expect(event.defaultPrevented).toBe(true);
    const error = query<HTMLElement>(root, ".launcher-error");
    await expect.poll(() => error.hidden).toBe(false);
    expect(error.textContent).toContain("剪贴板图片");
    expect(error.textContent).toContain("图片格式不受支持或文件过大");
    expect(error.textContent).toContain("拖入");
    expect(invokeCommand).toHaveBeenCalledWith("desktop_stage_pasted_image", { bytes: expect.any(Array) });
    expect(transport.commands()).not.toContain("create_image_job");
    unmount();
  });

  it("creates one supported file from a multi-file drop and names all remaining paths", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_image_job", () =>
      ok(makeJobSummary({ id: "image-job", state: "queued" })),
    );
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher(
      context(root, createIpc(transport), createSettingsClient(transport), edits(() => {}), sources),
    );

    await expect.poll(() => drag.handler).not.toBeNull();
    const fire = drag.handler as unknown as (event: any) => void;
    fire({
      payload: {
        type: "drop",
        paths: ["/tmp/page.png", "/tmp/notes.zip", "/tmp/second.png"],
        position: { x: 0, y: 0 },
      },
    });

    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_image_job");
    expect(call?.args["image_path"]).toBe("/tmp/page.png");
    await expect
      .poll(() => query<HTMLElement>(root, ".launcher-error").textContent ?? "")
      .toContain("notes.zip");
    expect(query<HTMLElement>(root, ".launcher-error").textContent).toContain("其余 2 个未处理");
    expect(transport.calls.filter((entry) => entry.command === "create_image_job")).toHaveLength(1);
    unmount();
  });

  it("routes an extensionless dropped image to byte-sniffed image creation", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_image_job", () => ok(makeJobSummary({ id: "image-job", state: "queued" })));
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher(
      context(root, createIpc(transport), createSettingsClient(transport), edits(() => {}), sources),
    );

    await expect.poll(() => drag.handler).not.toBeNull();
    const fire = drag.handler as unknown as (event: any) => void;
    fire({ payload: { type: "drop", paths: ["/tmp/screenshot"], position: { x: 0, y: 0 } } });
    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    expect(transport.calls.find((entry) => entry.command === "create_image_job")?.args["image_path"])
      .toBe("/tmp/screenshot");
    expect(query<HTMLElement>(root, ".launcher-error").textContent).not.toContain("不支持");
    unmount();
  });

  it("routes a dropped image to create_image_job", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_image_job", () =>
      ok(makeJobSummary({ id: "image-job", state: "queued" })),
    );
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
        sources,
      ),
    );

    await expect.poll(() => drag.handler).not.toBeNull();
    const fire = drag.handler as unknown as (event: any) => void;
    fire({
      payload: { type: "enter", paths: ["/tmp/page.png"], position: { x: 0, y: 0 } },
    });
    expect(query<HTMLElement>(root, ".launcher").classList.contains("is-dragging")).toBe(true);
    fire({
      payload: { type: "drop", paths: ["/tmp/page.png"], position: { x: 0, y: 0 } },
    });
    expect(query<HTMLElement>(root, ".launcher").classList.contains("is-dragging")).toBe(false);

    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_image_job");
    expect(call?.args["image_path"]).toBe("/tmp/page.png");
    expect(call?.args["source_lang"]).toBe("auto");
    expect(call?.args["options"]).toEqual({ target_lang: "zh-Hans" });
    unmount();
  });

  it("routes a Windows dropped image from the transly:drop event", async () => {
    drag.handler = null;
    bus.listeners.clear();
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_image_job", () =>
      ok(makeJobSummary({ id: "windows-image-job", state: "queued" })),
    );
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
        sources,
      ),
    );

    // Windows has no built-in drag-drop event: the OLE target stages the bytes
    // and emits the same payload shape under `transly:drop`.
    await expect.poll(() => bus.listeners.has("transly:drop")).toBe(true);
    const fire = bus.listeners.get("transly:drop") as (event: any) => void;
    fire({ payload: { type: "enter", paths: [] } });
    expect(query<HTMLElement>(root, ".launcher").classList.contains("is-dragging")).toBe(true);
    fire({ payload: { type: "drop", paths: ["C:\\Users\\zz\\drops\\photo.png"] } });
    expect(query<HTMLElement>(root, ".launcher").classList.contains("is-dragging")).toBe(false);

    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_image_job");
    expect(call?.args["image_path"]).toBe("C:\\Users\\zz\\drops\\photo.png");
    unmount();
  });

  it("submits a Windows dropped link through the same composer", async () => {
    drag.handler = null;
    bus.listeners.clear();
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("resolve_link_preview", (args) => ok({ target: "web", final_url: args["url"] }));
    transport.on("create_web_job", () =>
      ok(makeJobSummary({ id: "windows-link-job", pipeline: "web_link", state: "queued" })),
    );
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
        sources,
      ),
    );

    await expect.poll(() => bus.listeners.has("transly:drop")).toBe(true);
    // The mock bus stores handlers under an erased signature; this cast names
    // the only payload shape this test fires.
    const fire = bus.listeners.get("transly:drop") as unknown as (event: {
      payload: { type: string; paths: string[]; url?: string };
    }) => void;
    // The fragment selects page 2 of a reader; the page URL itself is still the
    // link the user dragged, so the composer receives it unchanged.
    fire({
      payload: {
        type: "drop",
        paths: [],
        url: "https://hitomi.la/reader/4349321.html#2",
      },
    });

    await expect.poll(() => query<HTMLSelectElement>(root, '[data-testid="link-target"]').value).toBe("web");
    const confirm = query<HTMLButtonElement>(root, '[data-testid="link-confirm"]');
    await expect.poll(() => !confirm.hidden && !confirm.disabled).toBe(true);
    expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
    confirm.click();
    await expect.poll(() => transport.commands().includes("create_web_job")).toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_web_job");
    expect(call?.args["url"]).toBe("https://hitomi.la/reader/4349321.html#2");
    unmount();
  });

  it("accepts a promised browser image once Rust stages it", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_image_job", () =>
      ok(makeJobSummary({ id: "image-job", state: "queued" })),
    );
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn(async () => ({
      ok: true,
      json: async () => ({ path: "/tmp/transly-drops/drop-1.png" }),
    }));
    globalThis.fetch = fetchMock as unknown as typeof fetch;
    try {
      const root = document.createElement("div");
      const sources = createSourceClient(transport, async () => null);
      const unmount = mountLauncher(
        context(
          root,
          createIpc(transport),
          createSettingsClient(transport),
          edits(() => {}),
          sources,
        ),
      );

      await expect.poll(() => drag.handler).not.toBeNull();
      windowDrag.setFocus.mockClear();
      const fire = drag.handler as unknown as (event: any) => void;
      fire({ payload: { type: "drop", paths: [], position: { x: 0, y: 0 } } });

      await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
      const call = transport.calls.find((entry) => entry.command === "create_image_job");
      expect(fetchMock).toHaveBeenCalledWith("transly://drop/stage", { cache: "no-store" });
      expect(call?.args["image_path"]).toBe("/tmp/transly-drops/drop-1.png");
      // The drop lands on a window the OS has not keyed; the launcher raises it
      // so the WebView repaints the post-drop frame instead of the stale one.
      await vi.waitFor(() => expect(windowDrag.setFocus).toHaveBeenCalled());
      expect(query<HTMLElement>(root, ".launcher-error").hidden).toBe(true);
      unmount();
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("runs a dragged link as the same Job a pasted link creates", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("resolve_link_preview", (args) => ok({ target: "web", final_url: args["url"] }));
    transport.on("create_web_job", () =>
      ok(makeJobSummary({ id: "web-job", pipeline: "web_link", state: "queued" })),
    );
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn(async () => ({
      ok: true,
      json: async () => ({ url: "https://example.com/article" }),
    }));
    globalThis.fetch = fetchMock as unknown as typeof fetch;
    try {
      const root = document.createElement("div");
      const unmount = mountLauncher(
        context(
          root,
          createIpc(transport),
          createSettingsClient(transport),
          edits(() => {}),
          createSourceClient(transport, async () => null),
        ),
      );

      await expect.poll(() => drag.handler).not.toBeNull();
      (drag.handler as unknown as (event: any) => void)({
        payload: { type: "drop", paths: [], position: { x: 0, y: 0 } },
      });

      await expect.poll(() => query<HTMLSelectElement>(root, '[data-testid="link-target"]').value).toBe("web");
      const confirm = query<HTMLButtonElement>(root, '[data-testid="link-confirm"]');
      await expect.poll(() => !confirm.hidden && !confirm.disabled).toBe(true);
      expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
      confirm.click();
      await expect.poll(() => transport.commands().includes("create_web_job")).toBe(true);
      const call = transport.calls.find((entry) => entry.command === "create_web_job");
      expect(call?.args["url"]).toBe("https://example.com/article");
      expect(query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value).toBe("");
      expect(query<HTMLElement>(root, ".launcher-error").hidden).toBe(true);
      unmount();
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("runs dragged text as a text Job instead of rejecting it", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    transport.on("create_text_job", () => ok(makeJobSummary({ id: "text-job", state: "queued" })));
    const originalFetch = globalThis.fetch;
    const fetchMock = vi.fn(async () => ({
      ok: true,
      json: async () => ({ text: "今日はいい天気ですね。" }),
    }));
    globalThis.fetch = fetchMock as unknown as typeof fetch;
    try {
      const root = document.createElement("div");
      const unmount = mountLauncher(
        context(
          root,
          createIpc(transport),
          createSettingsClient(transport),
          edits(() => {}),
          createSourceClient(transport, async () => null),
        ),
      );

      await expect.poll(() => drag.handler).not.toBeNull();
      (drag.handler as unknown as (event: any) => void)({
        payload: { type: "drop", paths: [], position: { x: 0, y: 0 } },
      });

      await expect.poll(() => transport.commands().includes("create_text_job")).toBe(true);
      const call = transport.calls.find((entry) => entry.command === "create_text_job");
      expect(call?.args["text"]).toBe("今日はいい天気ですね。");
      expect(query<HTMLElement>(root, ".launcher-error").hidden).toBe(true);
      unmount();
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("names the rejected file when a drop has no supported extension", async () => {
    drag.handler = null;
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
        createSourceClient(transport, async () => null),
      ),
    );

    await expect.poll(() => drag.handler).not.toBeNull();
    (drag.handler as unknown as (event: any) => void)({
      payload: { type: "drop", paths: ["/tmp/notes.zip"], position: { x: 0, y: 0 } },
    });

    await expect
      .poll(() => query<HTMLElement>(root, ".launcher-error").textContent)
      .toContain("notes.zip");
    expect(transport.commands()).not.toContain("create_image_job");
    unmount();
  });

  it("starts a window drag only from non-interactive surfaces", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );
    windowDrag.startDragging.mockClear();

    const hero = query<HTMLElement>(root, ".launcher-hero");
    await vi.waitFor(() => {
      hero.dispatchEvent(
        new MouseEvent("pointerdown", { bubbles: true, button: 0 }) as PointerEvent,
      );
      expect(windowDrag.startDragging).toHaveBeenCalled();
    });

    windowDrag.startDragging.mockClear();
    query<HTMLButtonElement>(root, '[data-testid="mode-speech"]').dispatchEvent(
      new MouseEvent("pointerdown", { bubbles: true, button: 0 }) as PointerEvent,
    );
    await new Promise((resolve) => window.setTimeout(resolve, 10));
    expect(windowDrag.startDragging).not.toHaveBeenCalled();
    unmount();
  });

  it("keeps the empty composer at one line so the text stays centred", async () => {
    const transport = new FakeTransport();
    script(transport, () => []);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits(() => {}),
      ),
    );

    const field = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    expect(field.style.height).toBe("22px");
    unmount();
  });

  it("slides a row right over the delete affordance, then springs back", async () => {
    const transport = new FakeTransport();
    script(transport, () => [makeJobSummary({ created_at: new Date().toISOString() })]);
    const deleted: string[] = [];
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    const item = row.closest<HTMLElement>(".launcher-task");
    swipe(row, -20);
    expect(item?.classList.contains("is-swiping")).toBe(true);
    expect(item?.classList.contains("is-armed")).toBe(false);
    expect(row.style.transform).toBe("translateX(20px)");
    expect(deleted).toEqual([]);

    // No phase stream: the settle timer is the release, and 20px is short.
    await expect.poll(() => row.style.transform).toBe("");
    expect(item?.classList.contains("is-swiping")).toBe(false);
    expect(deleted).toEqual([]);
    unmount();
  });

  it("deletes a task once on a right swipe released past the threshold", async () => {
    const transport = new FakeTransport();
    let jobs = [makeJobSummary({ created_at: new Date().toISOString(), state: "succeeded" })];
    const deleted: string[] = [];
    script(transport, () => jobs);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
          jobs = jobs.filter((job) => job.id !== jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    swipe(row, -80);
    expect(row.style.transform).toBe("translateX(80px)");
    expect(deleted).toEqual([]);

    phase("ended");
    phase("ended");
    await expect.poll(() => deleted).toEqual([JOB_ID]);
    await expect.poll(() => root.querySelector('[data-testid="home-task"]')).toBeNull();
    await new Promise((resolve) => window.setTimeout(resolve, 30));
    expect(deleted).toEqual([JOB_ID]);
    unmount();
  });

  it("commits through the settle fallback when no phase stream arrives", async () => {
    const transport = new FakeTransport();
    let jobs = [makeJobSummary({ created_at: new Date().toISOString(), state: "succeeded" })];
    const deleted: string[] = [];
    script(transport, () => jobs);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
          jobs = jobs.filter((job) => job.id !== jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    // No phase stream at all: the 260ms settle after the last wheel is release.
    swipe(row, -80);
    expect(deleted).toEqual([]);
    await expect.poll(() => deleted, { timeout: 2000 }).toEqual([JOB_ID]);
    unmount();
  });

  it("never deletes while the gesture is held, only when it ends", async () => {
    const transport = new FakeTransport();
    let jobs = [makeJobSummary({ created_at: new Date().toISOString(), state: "succeeded" })];
    const deleted: string[] = [];
    script(transport, () => jobs);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
          jobs = jobs.filter((job) => job.id !== jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    const item = row.closest<HTMLElement>(".launcher-task");
    // A real trackpad stream is running, so the settle timer is out of play.
    phase("began");
    swipe(row, -80);
    phase("changed");
    expect(item?.classList.contains("is-armed")).toBe(true);
    expect(row.style.transform).toBe("translateX(80px)");

    await new Promise((resolve) => window.setTimeout(resolve, 350));
    expect(deleted).toEqual([]);
    expect(row.style.transform).toBe("translateX(80px)");

    phase("ended");
    await expect.poll(() => deleted).toEqual([JOB_ID]);
    unmount();
  });

  it("does not delete when the swipe moves back toward the origin", async () => {
    const transport = new FakeTransport();
    script(transport, () => [makeJobSummary({ created_at: new Date().toISOString() })]);
    const deleted: string[] = [];
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    const item = row.closest<HTMLElement>(".launcher-task");
    phase("began");
    swipe(row, -80);
    phase("changed");
    expect(item?.classList.contains("is-armed")).toBe(true);
    expect(row.style.transform).toBe("translateX(80px)");

    // A phone-style back gesture: move right, then left past the threshold.
    swipe(row, 80);
    expect(row.style.transform).toBe("translateX(0px)");
    expect(item?.classList.contains("is-armed")).toBe(false);
    phase("ended");
    await new Promise((resolve) => window.setTimeout(resolve, 40));
    expect(deleted).toEqual([]);
    expect(item?.classList.contains("is-swiping")).toBe(false);
    unmount();
  });

  it("never deletes and springs back when the gesture is cancelled", async () => {
    const transport = new FakeTransport();
    script(transport, () => [makeJobSummary({ created_at: new Date().toISOString() })]);
    const deleted: string[] = [];
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    const item = row.closest<HTMLElement>(".launcher-task");
    phase("began");
    swipe(row, -80);
    phase("cancelled");
    expect(row.style.transform).toBe("");
    expect(item?.classList.contains("is-swiping")).toBe(false);
    expect(deleted).toEqual([]);

    // A late release must not revive a cancelled gesture.
    phase("ended");
    await new Promise((resolve) => window.setTimeout(resolve, 40));
    expect(deleted).toEqual([]);
    unmount();
  });

  it("springs back when a native gesture never ends", async () => {
    const transport = new FakeTransport();
    script(transport, () => [makeJobSummary({ created_at: new Date().toISOString() })]);
    const deleted: string[] = [];
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
        }),
      ),
    );

    const row = await vi.waitFor(() => query<HTMLElement>(root, '[data-testid="home-task"]'));
    const item = row.closest<HTMLElement>(".launcher-task");
    phase("began");
    swipe(row, -80);
    expect(row.style.transform).toBe("translateX(80px)");

    // The terminal phase is lost; the watchdog resets it and never deletes.
    await vi.waitFor(() => expect(row.style.transform).toBe(""), { timeout: 3000 });
    expect(item?.classList.contains("is-swiping")).toBe(false);
    expect(deleted).toEqual([]);
    unmount();
  });

  it("ignores coasting wheels right after a release", async () => {
    const transport = new FakeTransport();
    const otherId = uuid(9);
    let jobs = [
      makeJobSummary({ id: JOB_ID, created_at: new Date().toISOString() }),
      makeJobSummary({ id: otherId, created_at: CREATED_AT }),
    ];
    const deleted: string[] = [];
    script(transport, () => jobs);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
          jobs = jobs.filter((job) => job.id !== jobId);
        }),
      ),
    );

    await expect
      .poll(() => root.querySelectorAll('[data-testid="home-task"]').length)
      .toBe(2);
    await new Promise((resolve) => window.setTimeout(resolve, 50));
    const target = query<HTMLElement>(root, `[data-job-id="${JOB_ID}"]`);
    const other = query<HTMLElement>(root, `[data-job-id="${otherId}"]`);
    swipe(target, -80);
    phase("ended");
    // The momentum wheels arrive in the same burst, over the other row.
    swipe(other, -80);

    await expect.poll(() => deleted).toEqual([JOB_ID]);
    await new Promise((resolve) => window.setTimeout(resolve, 320));
    expect(deleted).toEqual([JOB_ID]);
    expect(root.querySelector(`[data-job-id="${otherId}"]`)).not.toBeNull();
    unmount();
  });

  it("keeps the playing-out row through a list render during the delete", async () => {
    const transport = new FakeTransport();
    const otherId = uuid(9);
    let jobs = [
      makeJobSummary({ id: JOB_ID, created_at: new Date().toISOString() }),
      makeJobSummary({ id: otherId, created_at: CREATED_AT }),
    ];
    const deleted: string[] = [];
    script(transport, () => jobs);
    const root = document.createElement("div");
    const unmount = mountLauncher(
      context(
        root,
        createIpc(transport),
        createSettingsClient(transport),
        edits((jobId) => {
          deleted.push(jobId);
          jobs = jobs.filter((job) => job.id !== jobId);
        }),
      ),
    );

    // Hold both delete animations open so a render can land between them.
    const animatable = Element.prototype as { animate?: unknown };
    const original = animatable.animate;
    const frames: { resolve: () => void }[] = [];
    Object.defineProperty(Element.prototype, "animate", {
      configurable: true,
      writable: true,
      value: () => {
        let settleFrame: () => void = () => {};
        const finished = new Promise<void>((done) => {
          settleFrame = done;
        });
        frames.push({ resolve: settleFrame });
        return { finished, cancel() {} };
      },
    });
    try {
      // The mount paints once for the list and once for settings; let both
      // land so the node we grab is the one the gesture will animate.
      await expect
        .poll(() => root.querySelectorAll('[data-testid="home-task"]').length)
        .toBe(2);
      await new Promise((resolve) => window.setTimeout(resolve, 50));
      const homeList = query<HTMLElement>(root, '[data-testid="home-task-list"]');
      const target = query<HTMLElement>(root, `[data-job-id="${JOB_ID}"]`);
      swipe(target, -80);
      phase("ended");
      await vi.waitFor(() => expect(frames.length).toBe(1));

      // A background list refresh lands mid-animation.
      window.dispatchEvent(new Event("focus"));
      await new Promise((resolve) => window.setTimeout(resolve, 20));
      // The same node, still in the list: the render was deferred, not applied.
      expect(root.contains(target)).toBe(true);
      expect(query(root, `[data-job-id="${JOB_ID}"]`)).toBe(target);
      expect(homeList.children.length).toBe(2);
      expect(deleted).toEqual([]);

      frames[0]?.resolve();
      await vi.waitFor(() => expect(frames.length).toBe(2));
      frames[1]?.resolve();

      await expect.poll(() => deleted).toEqual([JOB_ID]);
      await expect.poll(() => homeList.children.length).toBe(1);
      expect(root.querySelector(`[data-job-id="${JOB_ID}"]`)).toBeNull();
      expect(root.querySelector(`[data-job-id="${otherId}"]`)).not.toBeNull();
    } finally {
      if (original === undefined) delete animatable.animate;
      else animatable.animate = original;
      unmount();
    }
  });
});
