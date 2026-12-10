import { describe, expect, it, vi } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { DocumentEditClient } from "../../src/ipc/document-edit-client";
import type { Settings } from "../../src/generated/types";
import { createSettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createIpc } from "../../src/ipc/adapter";
import { createSourceClient, type SourceClient } from "../../src/ipc/source-client";
import { ok } from "../../src/ipc/envelope";
import { FakeTransport } from "../ipc/fake-transport";
import {
  CREATED_AT,
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobSummary,
  uuid,
} from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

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
    transport.on("create_web_job", () =>
      ok(makeJobSummary({ id: "windows-link-job", state: "queued" })),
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
    transport.on("create_web_job", () => ok(makeJobSummary({ id: "web-job", state: "queued" })));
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
      payload: { type: "drop", paths: ["/tmp/notes.avif"], position: { x: 0, y: 0 } },
    });

    await expect
      .poll(() => query<HTMLElement>(root, ".launcher-error").textContent)
      .toContain("notes.avif");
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
