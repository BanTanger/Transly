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
import { DOCUMENT_ID, JOB_ID, makeDocumentSummary, makeJobSummary } from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

const drag = vi.hoisted(() => ({
  handler: null as ((event: any) => void) | null,
}));

const windowDrag = vi.hoisted(() => ({
  startDragging: vi.fn(async () => {}),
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
  getCurrentWindow: () => ({ startDragging: windowDrag.startDragging }),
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

  it("returns home on a two-finger left swipe and opens the Cmd+P sheet", async () => {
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
    shell.dispatchEvent(
      new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaX: 80, deltaY: 0 }),
    );
    await expect
      .poll(() => query<HTMLElement>(root, ".launcher-home").hidden)
      .toBe(false);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(true);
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

  it("slides a row over the delete affordance before the swipe commits", async () => {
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
    row.dispatchEvent(
      new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaX: -20, deltaY: 0 }),
    );
    expect(item?.classList.contains("is-swiping")).toBe(true);
    expect(row.style.transform).toBe("translateX(20px)");
    expect(deleted).toEqual([]);

    await expect.poll(() => row.style.transform).toBe("");
    expect(item?.classList.contains("is-swiping")).toBe(false);
    expect(deleted).toEqual([]);
    unmount();
  });

  it("deletes a task from a two-finger right swipe on its row", async () => {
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
    row.dispatchEvent(
      new WheelEvent("wheel", { bubbles: true, cancelable: true, deltaX: -80, deltaY: 0 }),
    );

    await expect.poll(() => deleted).toEqual([JOB_ID]);
    await expect.poll(() => root.querySelector('[data-testid="home-task"]')).toBeNull();
    unmount();
  });
});
