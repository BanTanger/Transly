import { describe, expect, it } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import type { MountContext, Unmount } from "../../src/app/mount-contract";
import type { Settings } from "../../src/generated/types";
import { createSettingsClient } from "../../src/ipc/settings-client";
import type { SettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createIpc } from "../../src/ipc/adapter";
import { failure, ok } from "../../src/ipc/envelope";
import { createSourceClient, type SourceKind, type SourcePicker } from "../../src/ipc/source-client";
import { FakeTransport } from "../ipc/fake-transport";
import { createSpeechClient } from "../../src/ipc/speech-client";
import { DOCUMENT_ID, JOB_ID, makeDocumentSummary, makeJobSummary } from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

function baseContext(
  root: HTMLElement,
  ipc: MountContext["ipc"],
  settings: SettingsClient,
): MountContext {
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
  return {
    root,
    ipc,
    settings,
    providers,
    openPreferences: async () => {},
    windowLabel: "launcher",
    title: "Transly",
  };
}

const settingsClient: SettingsClient = {
  get: async () => defaultSettings as Settings,
  set: async (value) => value,
  reset: async () => defaultSettings as Settings,
};

/** Every command the launcher can reach once a Job has been created. */
function scriptCommands(transport: FakeTransport): void {
  transport.on("list_jobs", () => ok({ items: [], next_cursor: null }));
  transport.on("get_job", (args) =>
    ok(makeJobSummary({ id: String(args["job_id"]), state: "queued", document_id: DOCUMENT_ID })),
  );
  transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
  transport.on("list_segments", () =>
    ok({
      document_id: DOCUMENT_ID,
      document_revision: 4,
      items: [],
      next_cursor: null,
    }),
  );
  transport.on("desktop_subscribe", () =>
    ok({
      subscription_id: "sub-1",
      snapshot: makeJobSummary({ state: "queued", document_id: DOCUMENT_ID }),
      event_seq: 0,
    }),
  );
  transport.on("desktop_ack", () => ok(null));
  transport.on("create_subtitle_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued" })));
  transport.on("create_audio_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued" })));
  transport.on("create_web_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued" })));
  transport.on("create_image_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued", pipeline: "capture" })));
  transport.on("create_pdf_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued", pipeline: "capture" })));
  transport.on("create_job", () => ok(makeJobSummary({ id: JOB_ID, state: "queued" })));
  transport.on("settings_get", () => ok(defaultSettings as Settings));
  transport.on("settings_set", (args) =>
    ok({ ...defaultSettings, ...(args["value"] as Partial<Settings>) } as Settings),
  );
  transport.on("speech_bar_open_region", () => ok(null));
  transport.on("desktop_quick_result_start", () =>
    ok({
      session_id: 1,
      phase: "needs_input",
      warnings: [],
      cancelled: false,
      error: {
        code: "INPUT_REQUIRED",
        message_key: "quick_result.region_required",
        retryable: false,
      },
    }),
  );
}

interface Harness {
  readonly transport: FakeTransport;
  readonly root: HTMLElement;
  readonly unmount: Unmount;
  readonly picks: SourceKind[];
}

function mountWithSources(pick: (kind: SourceKind) => Promise<string | null>): Harness {
  const transport = new FakeTransport();
  scriptCommands(transport);
  const picks: SourceKind[] = [];
  const picker: SourcePicker = (kind) => {
    picks.push(kind);
    return pick(kind);
  };
  const root = document.createElement("div");
  const ipc = createIpc(transport);
  const context: LauncherMountContext = {
    ...baseContext(root, ipc, settingsClient),
    sources: createSourceClient(transport, picker),
  };
  const unmount = mountLauncher(context);
  return { transport, root, unmount, picks };
}

function mountWithoutSources(): Harness {
  const transport = new FakeTransport();
  scriptCommands(transport);
  const root = document.createElement("div");
  const ipc = createIpc(transport);
  const unmount = mountLauncher({ ...baseContext(root, ipc, settingsClient), sources: undefined });
  return { transport, root, unmount, picks: [] };
}

function query<T extends Element>(root: HTMLElement, selector: string): T {
  const element = root.querySelector<T>(selector);
  if (element === null) throw new Error(`missing ${selector}`);
  return element;
}

function modeButtons(root: HTMLElement): HTMLButtonElement[] {
  return [...root.querySelectorAll<HTMLButtonElement>('button[data-testid^="mode-"]')];
}

function workspaceRows(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>('[data-testid="workspace-task"]')];
}

function callArgs(
  transport: FakeTransport,
  command: string,
): Readonly<Record<string, unknown>> {
  const call = transport.calls.find((entry) => entry.command === command);
  if (call === undefined) throw new Error(`${command} was not called`);
  return call.args;
}

describe("launcher modes", () => {
  it("shows all seven modes enabled when the source client is wired", () => {
    const { root, unmount } = mountWithSources(async () => null);
    const chips = modeButtons(root);
    expect(chips.map((chip) => chip.textContent)).toEqual([
      "字幕",
      "音频",
      "链接",
      "图片",
      "语音",
      "屏幕",
      "视频",
    ]);
    for (const chip of chips) {
      expect(chip.disabled).toBe(false);
      expect(chip.dataset["disabled"]).toBeUndefined();
    }
    unmount();
  });

  it("keeps the composer affordances: placeholder and the ⌘↵ submit", () => {
    const { root, unmount } = mountWithSources(async () => null);
    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    expect(textarea.placeholder).toBe("粘贴链接、拖入文件，或按住说话");
    const run = query<HTMLButtonElement>(root, '[data-testid="launcher-run"]');
    expect(run.textContent).toBe("⌘↵");
    unmount();
  });

  it("requests the full canonical job list for the home and the workspace rails", async () => {
    const { transport, unmount } = mountWithSources(async () => null);
    await expect.poll(() => transport.commands().includes("list_jobs")).toBe(true);
    expect(callArgs(transport, "list_jobs")).toEqual({ limit: 100 });
    unmount();
  });

  it("opens a mode workspace, then its create panel for a picked subtitle file", async () => {
    const { transport, root, picks, unmount } = mountWithSources(async () => "/media/剧集.srt");
    query<HTMLButtonElement>(root, '[data-testid="mode-subtitle"]').click();

    // Opening the mode never starts a task or opens a native picker.
    expect(query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");
    expect(query<HTMLElement>(root, '[data-testid="workspace-empty"]').hidden).toBe(false);
    expect(picks).toEqual([]);
    expect(transport.commands()).not.toContain("create_subtitle_job");

    // 新建任务 shows the subtitle create panel with nothing selected.
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    expect(query<HTMLElement>(root, '[data-testid="mode-panel-subtitle"]').hidden).toBe(false);
    const run = query<HTMLButtonElement>(root, '[data-testid="subtitle-run"]');
    expect(run.disabled).toBe(true);

    query<HTMLButtonElement>(root, '[data-testid="subtitle-pick"]').click();
    await expect.poll(() => picks).toEqual(["subtitle"]);
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="subtitle-source"]').textContent ?? "")
      .toContain("剧集.srt");
    expect(transport.commands()).not.toContain("create_subtitle_job");

    run.click();
    await expect.poll(() => transport.commands().includes("create_subtitle_job")).toBe(true);

    const args = callArgs(transport, "create_subtitle_job");
    expect(Object.keys(args).sort()).toEqual([
      "client_request_id",
      "options",
      "source_lang",
      "srt_path",
    ]);
    expect(args["srt_path"]).toBe("/media/剧集.srt");
    expect(args["source_lang"]).toBe("auto");
    expect(args["options"]).toEqual({ target_lang: "zh-Hans" });
    expect(args["client_request_id"]).toEqual(expect.any(String));

    // The Job card takes the center as soon as the task exists.
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-card"]').dataset["state"])
      .toBe("queued");
    expect(query<HTMLElement>(root, '[data-testid="mode-panel-subtitle"]').hidden).toBe(true);
    unmount();
  });

  it("opens the audio create panel and creates the audio Job after submit", async () => {
    const { transport, root, picks, unmount } = mountWithSources(async () => "/media/录音.mp3");
    query<HTMLButtonElement>(root, '[data-testid="mode-audio"]').click();
    expect(picks).toEqual([]);
    expect(transport.commands()).not.toContain("create_audio_job");

    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLButtonElement>(root, '[data-testid="audio-pick"]').click();
    await expect.poll(() => picks).toEqual(["audio"]);
    const run = query<HTMLButtonElement>(root, '[data-testid="audio-run"]');
    expect(run.disabled).toBe(false);

    run.click();
    await expect.poll(() => transport.commands().includes("create_audio_job")).toBe(true);

    const args = callArgs(transport, "create_audio_job");
    expect(Object.keys(args).sort()).toEqual([
      "audio_path",
      "client_request_id",
      "options",
      "source_lang",
    ]);
    expect(args["audio_path"]).toBe("/media/录音.mp3");
    expect(args["source_lang"]).toBe("auto");
    expect(args["options"]).toEqual({ target_lang: "zh-Hans" });
    unmount();
  });

  it("routes an extensionless URL response to the image Job", async () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    transport.on("resolve_link_preview", (args) => ok({ target: "image", final_url: args["url"] }));
    query<HTMLButtonElement>(root, '[data-testid="mode-link"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="link-url"]').value =
      "https://cdn.example.com/render/123?token=fixture";
    query<HTMLButtonElement>(root, '[data-testid="link-run"]').click();

    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    expect(callArgs(transport, "create_image_job")["image_path"]).toBe(
      "https://cdn.example.com/render/123?token=fixture",
    );
    expect(transport.commands()).not.toContain("create_web_job");
    unmount();
  });

  it("routes a non-image URL response to the web Job", async () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    transport.on("resolve_link_preview", (args) => ok({ target: "web", final_url: args["url"] }));
    query<HTMLButtonElement>(root, '[data-testid="mode-link"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="link-url"]').value =
      "https://example.com/post?id=1";
    query<HTMLButtonElement>(root, '[data-testid="link-run"]').click();

    await expect.poll(() => transport.commands().includes("create_web_job")).toBe(true);
    const preview = callArgs(transport, "resolve_link_preview");
    const webArgs = callArgs(transport, "create_web_job");
    expect(preview["url"]).toBe("https://example.com/post?id=1");
    expect(transport.commands()).not.toContain("create_image_job");
    expect(webArgs["url"]).toBe("https://example.com/post?id=1");
    unmount();
  });

  it("refuses a non-http link without issuing a command", () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    query<HTMLButtonElement>(root, '[data-testid="mode-link"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="link-url"]').value = "example.com/post";
    query<HTMLButtonElement>(root, '[data-testid="link-run"]').click();

    const error = query<HTMLElement>(root, '[data-testid="link-error"]');
    expect(error.hidden).toBe(false);
    expect(error.textContent).toContain("http");
    expect(transport.commands()).not.toContain("create_web_job");
    unmount();
  });

  it("creates an image Job from a picked local file", async () => {
    const { transport, root, picks, unmount } = mountWithSources(async () => "/media/page.png");
    query<HTMLButtonElement>(root, '[data-testid="mode-image"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLButtonElement>(root, '[data-testid="image-pick"]').click();
    await expect.poll(() => picks).toEqual(["image"]);
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="image-source"]').textContent ?? "")
      .toContain("page.png");
    query<HTMLButtonElement>(root, '[data-testid="image-run"]').click();
    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    const args = callArgs(transport, "create_image_job");
    expect(args["image_path"]).toBe("/media/page.png");
    expect(args["options"]).toEqual({ target_lang: "zh-Hans" });
    unmount();
  });

  it("creates an image Job from a pasted image URL in 图片 mode", async () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    query<HTMLButtonElement>(root, '[data-testid="mode-image"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="image-url"]').value =
      "https://cdn.example.com/shots/page.png";
    query<HTMLButtonElement>(root, '[data-testid="image-run"]').click();
    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    expect(callArgs(transport, "create_image_job")["image_path"]).toBe(
      "https://cdn.example.com/shots/page.png",
    );
    expect(transport.commands()).not.toContain("create_web_job");
    unmount();
  });
  it("lets the image downloader determine whether an extensionless URL serves an image", async () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    query<HTMLButtonElement>(root, '[data-testid="mode-image"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="image-url"]').value = "https://cdn.example.com/render/123";
    query<HTMLButtonElement>(root, '[data-testid="image-run"]').click();
    await expect.poll(() => transport.commands().includes("create_image_job")).toBe(true);
    expect(callArgs(transport, "create_image_job")["image_path"]).toBe(
      "https://cdn.example.com/render/123",
    );
    unmount();
  });

  it("sends a picked local video as media_path with an empty url", async () => {
    const { transport, root, picks, unmount } = mountWithSources(async () => "/media/片段.mp4");
    query<HTMLButtonElement>(root, '[data-testid="mode-video"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLButtonElement>(root, '[data-testid="video-pick"]').click();

    await expect.poll(() => picks).toEqual(["video"]);
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="video-source"]').textContent ?? "")
      .toContain("片段.mp4");

    query<HTMLButtonElement>(root, '[data-testid="video-run"]').click();
    await expect.poll(() => transport.commands().includes("create_job")).toBe(true);

    const args = callArgs(transport, "create_job");
    expect(Object.keys(args).sort()).toEqual([
      "client_request_id",
      "input_ref",
      "options",
      "pipeline",
      "source_lang",
    ]);
    expect(args["pipeline"]).toBe("video_link");
    expect(args["input_ref"]).toEqual({
      type: "video",
      url: "",
      browser: "none",
      profile_ref: "none",
      media_path: "/media/片段.mp4",
    });
    expect(args["options"]).toEqual({ target_lang: "zh-Hans" });
    unmount();
  });

  it.each([
    ["https://example.com/watch?v=9", "https://example.com/watch?v=9"],
    ["http://example.com/watch?v=9", "http://example.com/watch?v=9"],
    ["b23.tv", "https://b23.tv"],
    [
      "  cdn.example.com:8443/a%2Fb.mp4?t=1#start  ",
      "https://cdn.example.com:8443/a%2Fb.mp4?t=1#start",
    ],
    [
      "bilibili.com/video/BV1piCwzBEgh/?spm_id_from=333.1387",
      "https://bilibili.com/video/BV1piCwzBEgh/?spm_id_from=333.1387",
    ],
  ])("submits %s as a video link with a null media_path", async (input, expected) => {
    const { transport, root, picks, unmount } = mountWithSources(async () => null);
    query<HTMLButtonElement>(root, '[data-testid="mode-video"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLInputElement>(root, '[data-testid="video-url"]').value = input;
    query<HTMLButtonElement>(root, '[data-testid="video-run"]').click();

    await expect.poll(() => transport.commands().includes("create_job")).toBe(true);
    expect(picks).toEqual([]);
    const args = callArgs(transport, "create_job");
    expect(args["pipeline"]).toBe("video_link");
    expect(args["input_ref"]).toEqual({
      type: "video",
      url: expected,
      browser: "none",
      profile_ref: "none",
      media_path: null,
    });
    unmount();
  });

  it.each([
    "not-a-link",
    "ftp://example.com/clip.mp4",
  ])("keeps %s editable and shows the video rejection in Chinese", async (input) => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    transport.on("create_job", () => failure("INVALID_ARGUMENT", "input_ref.video"));
    query<HTMLButtonElement>(root, '[data-testid="mode-video"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    const field = query<HTMLInputElement>(root, '[data-testid="video-url"]');
    const run = query<HTMLButtonElement>(root, '[data-testid="video-run"]');
    const error = query<HTMLElement>(root, '[data-testid="video-error"]');
    field.value = input;
    run.click();

    await expect.poll(() => error.hidden).toBe(false);
    expect(callArgs(transport, "create_job")["input_ref"]).toMatchObject({ url: input });
    expect(error.textContent).toContain("视频链接无效");
    expect(error.textContent).not.toContain("input_ref.video");
    expect(field.value).toBe(input);
    expect(run.disabled).toBe(false);
    unmount();
  });

  it("opens the region picker for screenshots and keeps selection on the direct route", async () => {
    const transport = new FakeTransport();
    scriptCommands(transport);
    const root = document.createElement("div");
    const sources = createSourceClient(transport, async () => null);
    const unmount = mountLauncher({
      ...baseContext(root, createIpc(transport), settingsClient),
      sources,
      speech: createSpeechClient(transport),
      onScreenRegionSelected: async () => {},
    });
    query<HTMLButtonElement>(root, '[data-testid="mode-screen"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();

    query<HTMLButtonElement>(root, '[data-testid="screen-shot"]').click();
    await expect.poll(() => transport.commands().includes("speech_bar_open_region")).toBe(true);
    expect(callArgs(transport, "speech_bar_open_region")).toEqual({ screenshot: true });
    expect(transport.commands()).not.toContain("desktop_quick_result_start");
    expect(transport.commands()).not.toContain("quick_result_trigger");
    expect(query<HTMLElement>(root, '[data-testid="screen-status"]').textContent).toContain("框选");

    query<HTMLButtonElement>(root, '[data-testid="screen-selection"]').click();
    await expect
      .poll(() => transport.commands().filter((command) => command === "desktop_quick_result_start").length)
      .toBe(1);
    expect(callArgs(transport, "desktop_quick_result_start")).toEqual({ kind: "selection" });
    unmount();
  });
  it("explains when screenshot region selection is unavailable", () => {
    const { transport, root, unmount } = mountWithSources(async () => null);
    query<HTMLButtonElement>(root, '[data-testid="mode-screen"]').click();
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    query<HTMLButtonElement>(root, '[data-testid="screen-shot"]').click();
    expect(query<HTMLElement>(root, '[data-testid="screen-status"]').textContent)
      .toContain("请导入图片");
    expect(transport.commands()).not.toContain("desktop_quick_result_start");
    expect(transport.commands()).not.toContain("quick_result_trigger");
    expect(transport.commands()).not.toContain("speech_bar_open_region");
    unmount();
  });

  it("groups only the clicked mode's tasks under 今天 and 更早 and returns from create", async () => {
    const today = new Date().toISOString();
    const transport = new FakeTransport();
    scriptCommands(transport);
    transport.on("list_jobs", () =>
      ok({
        items: [
          makeJobSummary({
            id: "job-sub-done",
            pipeline: "subtitle",
            document_id: "doc-sub",
            state: "succeeded",
            updated_at: today,
          }),
          makeJobSummary({
            id: "job-sub-running",
            pipeline: "subtitle",
            document_id: "doc-sub",
            state: "running",
            updated_at: "2020-01-01T00:00:00.000Z",
          }),
          makeJobSummary({
            id: "job-web",
            pipeline: "web_link",
            document_id: "doc-web",
            state: "succeeded",
            updated_at: today,
          }),
        ],
        next_cursor: null,
      }),
    );
    transport.on("get_document", (args) =>
      ok(
        makeDocumentSummary({
          id: String(args["document_id"]),
          revision: 4,
          kind: args["document_id"] === "doc-sub" ? "subtitle" : "web",
          title: args["document_id"] === "doc-sub" ? "harbor-morning.srt" : "示例文章",
        }),
      ),
    );
    const root = document.createElement("div");
    const ipc = createIpc(transport);
    const context: LauncherMountContext = {
      ...baseContext(root, ipc, settingsClient),
      sources: createSourceClient(transport, async () => null),
    };
    const unmount = mountLauncher(context);

    await expect.poll(() => root.querySelectorAll('[data-testid="home-task"]').length).toBe(3);

    query<HTMLButtonElement>(root, '[data-testid="mode-subtitle"]').click();
    await expect.poll(() => workspaceRows(root).length).toBe(2);

    // Running and finished tasks of the mode are both listed; the other mode is not.
    const rows = workspaceRows(root);
    expect(rows.map((row) => row.dataset["jobId"]).sort()).toEqual([
      "job-sub-done",
      "job-sub-running",
    ]);
    expect(rows.map((row) => row.dataset["state"]).sort()).toEqual(["running", "succeeded"]);
    expect(root.querySelector('[data-testid="workspace-task"][data-job-id="job-web"]')).toBeNull();

    // The two local-day groups render, and the newest task is selected.
    expect(query<HTMLElement>(root, '[data-testid="workspace-group-today"]').closest("section")?.hidden).toBe(false);
    expect(query<HTMLElement>(root, '[data-testid="workspace-group-earlier"]').closest("section")?.hidden).toBe(false);
    const selected = query<HTMLElement>(root, '[data-testid="workspace-task"][aria-current="true"]');
    expect(selected.dataset["jobId"]).toBe("job-sub-done");
    expect(selected.textContent).toContain("harbor-morning.srt");

    // 新建任务 replaces the center with the create panel; 取消 returns to the newest task.
    query<HTMLButtonElement>(root, '[data-testid="workspace-new"]').click();
    expect(query<HTMLElement>(root, '[data-testid="mode-panel-subtitle"]').hidden).toBe(false);
    query<HTMLButtonElement>(root, '[data-testid="workspace-cancel-create"]').click();
    await expect
      .poll(
        () =>
          query<HTMLElement>(root, '[data-testid="workspace-task"][aria-current="true"]').dataset[
            "jobId"
          ],
      )
      .toBe("job-sub-done");
    expect(query<HTMLElement>(root, '[data-testid="mode-panel-subtitle"]').hidden).toBe(true);

    unmount();
  });

  it("stores the right-rail target language through settings_set", async () => {
    const transport = new FakeTransport();
    scriptCommands(transport);
    const root = document.createElement("div");
    const ipc = createIpc(transport);
    const context: LauncherMountContext = {
      ...baseContext(root, ipc, createSettingsClient(transport)),
      sources: createSourceClient(transport, async () => null),
    };
    const unmount = mountLauncher(context);

    query<HTMLButtonElement>(root, '[data-testid="mode-subtitle"]').click();
    await expect
      .poll(
        () =>
          query<HTMLElement>(root, '[data-testid="workspace-target-zh-Hans"]').dataset["active"],
      )
      .toBe("true");

    query<HTMLButtonElement>(root, '[data-testid="workspace-target-ja"]').click();
    await expect.poll(() => transport.commands().includes("settings_set")).toBe(true);
    const value = callArgs(transport, "settings_set")["value"] as Readonly<Record<string, unknown>>;
    expect(value["target_lang"]).toBe("ja");
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="workspace-target-ja"]').dataset["active"])
      .toBe("true");
    unmount();
  });

  it("marks client-backed modes unavailable without hiding them when no source client is wired", () => {
    const { transport, root, unmount } = mountWithoutSources();
    const chips = modeButtons(root);
    expect(chips.length).toBe(7);
    for (const chip of chips) {
      const mode = chip.dataset["mode"];
      if (mode === "speech") {
        expect(chip.disabled).toBe(false);
        continue;
      }
      expect(chip.disabled).toBe(true);
      expect(chip.dataset["disabled"]).toBe("true");
      expect(chip.title).toBe("接入中");
    }

    for (const chip of chips) chip.click();
    expect(transport.commands()).not.toContain("create_subtitle_job");
    expect(transport.commands()).not.toContain("create_audio_job");
    expect(transport.commands()).not.toContain("create_web_job");
    expect(transport.commands()).not.toContain("create_image_job");
    expect(transport.commands()).not.toContain("create_job");
    expect(transport.commands()).not.toContain("desktop_quick_result_start");
    unmount();
  });
});
