import { describe, expect, it, vi } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { DocumentEditClient } from "../../src/ipc/document-edit-client";
import type { Settings } from "../../src/generated/types";
import { createSettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createIpc } from "../../src/ipc/adapter";
import { ok } from "../../src/ipc/envelope";
import { FakeTransport } from "../ipc/fake-transport";
import { DOCUMENT_ID, JOB_ID, makeDocumentSummary, makeJobSummary } from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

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
    expect(query<HTMLElement>(root, ".launcher-home").hidden).toBe(false);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "p", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="features-overlay"]').hidden).toBe(true);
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
