import { afterEach, describe, expect, it, vi } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import { launcherOverlays, type OverlaySpec } from "../../src/app/launcher-overlays";
import type { MountContext, Unmount } from "../../src/app/mount-contract";
import type { Settings, Theme } from "../../src/generated/types";
import type { SettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createGlossaryClient } from "../../src/ipc/glossary-client";
import { createHistoryClient } from "../../src/ipc/history-client";
import { createIpc } from "../../src/ipc/adapter";
import { ok } from "../../src/ipc/envelope";
import { FakeTransport } from "../ipc/fake-transport";
import {
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
} from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

function context(
  root: HTMLElement,
  ipc: MountContext["ipc"],
  settings: SettingsClient,
  overlays?: readonly OverlaySpec[],
): LauncherMountContext {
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
    ...(overlays === undefined ? {} : { overlays }),
  };
}

interface Harness {
  transport: FakeTransport;
  root: HTMLElement;
  unmount: Unmount;
}

/** `setup` registers command handlers before the feature mounts and fetches history. */
function mount(setup: (transport: FakeTransport) => void): Harness {
  const transport = new FakeTransport();
  setup(transport);
  const root = document.createElement("div");
  const ipc = createIpc(transport);
  const settings: SettingsClient = {
    get: async () => defaultSettings as Settings,
    set: async (value) => value,
    reset: async () => defaultSettings as Settings,
  };
  const unmount = mountLauncher(context(root, ipc, settings));
  return { transport, root, unmount };
}

function scriptReadHandlers(transport: FakeTransport): void {
  transport.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
  transport.on("list_segments", () =>
    ok({
      document_id: DOCUMENT_ID,
      document_revision: 4,
      items: [makeSegmentSummary(0)],
      next_cursor: null,
    }),
  );
  transport.on("desktop_subscribe", () =>
    ok({ subscription_id: "sub-1", snapshot: makeJobSummary(), event_seq: 0 }),
  );
  transport.on("desktop_ack", () => ok(null));
}

function query<T extends Element>(root: HTMLElement, selector: string): T {
  const element = root.querySelector<T>(selector);
  if (element === null) throw new Error(`missing ${selector}`);
  return element;
}

function runJobArgs(transport: FakeTransport): Readonly<Record<string, unknown>> {
  const call = transport.calls.find((entry) => entry.command === "create_text_job");
  if (call === undefined) throw new Error("create_text_job was not called");
  return call.args;
}

afterEach(() => {
  delete document.documentElement.dataset.theme;
});

describe("launcher surface", () => {
  it("creates a text job with the exact argument shape and paints progress from snapshot and events", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(
          makeJobSummary({
            id: JOB_ID,
            state: "running",
            document_id: DOCUMENT_ID,
            progress: { completed: 0, total: 1200, unit: "segment" },
          }),
        ),
      );
      scriptReadHandlers(t);
    });

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();

    const card = query<HTMLElement>(root, '[data-testid="job-card"]');
    await expect.poll(() => card.dataset["state"]).toBe("running");

    // Exact argument shape, no extra or missing keys.
    const args = runJobArgs(transport);
    expect(Object.keys(args).sort()).toEqual(["client_request_id", "options", "source_lang", "text"]);
    expect(args["client_request_id"]).toEqual(expect.any(String));
    expect(args["client_request_id"]).not.toBe("");
    expect(args["text"]).toBe("こんにちは");
    expect(args["source_lang"]).toBe("auto");
    expect(args["options"]).toEqual({});

    // The snapshot (0/1200) painted the progress row.
    const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
    expect(progress.textContent).toBe("0/1200");

    // A progress event advances the projection and the card in one frame.
    transport.latestChannel.emit(
      makeJobEvent({ event_seq: 11, progress: { completed: 12, total: 1200, unit: "segment" } }),
    );
    await expect.poll(() => progress.textContent).toBe("12/1200");
    await expect
      .poll(() => transport.calls.some((call) => call.command === "desktop_ack"))
      .toBe(true);

    unmount();
  });

  it("never renders success after cancel, including a late succeeded event", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      t.on("cancel_job", () => ok(makeJobSummary({ id: JOB_ID, state: "cancelling" })));
      scriptReadHandlers(t);
    });

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "文本";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();

    const card = query<HTMLElement>(root, '[data-testid="job-card"]');
    await expect.poll(() => card.dataset["state"]).toBe("running");

    query<HTMLButtonElement>(root, '[data-testid="job-cancel"]').click();
    // The card flips to 取消中 before any canonical event arrives.
    expect(card.dataset["state"]).toBe("cancelling");

    // A late success event advances progress but must not paint "succeeded".
    transport.latestChannel.emit(
      makeJobEvent({
        event_seq: 20,
        state: "succeeded",
        progress: { completed: 1200, total: 1200, unit: "segment" },
      }),
    );
    const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
    await expect.poll(() => progress.textContent).toBe("1200/1200");
    expect(card.dataset["state"]).toBe("cancelling");

    // The canonical cancellation arrives and pins 已取消.
    transport.latestChannel.emit(
      makeJobEvent({
        event_seq: 21,
        state: "cancelled",
        progress: { completed: 1200, total: 1200, unit: "segment" },
      }),
    );
    await expect.poll(() => card.dataset["state"]).toBe("cancelled");

    unmount();
  });

  it("pages more than 100 segments page by page and never duplicates rows", async () => {
    const cursors = ["", "c1", "c2"];
    const pages: Record<string, number[]> = {
      "": Array.from({ length: 50 }, (_, index) => index),
      c1: Array.from({ length: 50 }, (_, index) => 50 + index),
      c2: Array.from({ length: 20 }, (_, index) => 100 + index),
    };
    const { root, unmount } = mount((t) => {
      t.on("list_jobs", () =>
        ok({
          items: [makeJobSummary({ id: JOB_ID, document_id: DOCUMENT_ID, state: "succeeded" })],
          next_cursor: null,
        }),
      );
      t.on("get_document", () => ok(makeDocumentSummary({ revision: 4, segment_count: 120 })));
      t.on("list_segments", (args) => {
        const cursor = (args["cursor"] as string | null) ?? "";
        const index = cursors.indexOf(cursor);
        const next = index >= 0 && index + 1 < cursors.length ? (cursors[index + 1] ?? null) : null;
        return ok({
          document_id: DOCUMENT_ID,
          document_revision: Number(args["document_revision"] ?? 4),
          items: (pages[cursor] ?? []).map((ordinal) => makeSegmentSummary(ordinal)),
          next_cursor: next,
        });
      });
      t.on("desktop_ack", () => ok(null));
    });

    await expect
      .poll(() => root.querySelectorAll('[data-testid="history-item"]').length)
      .toBe(1);

    query<HTMLElement>(root, '[data-testid="history-item"]').click();
    await expect
      .poll(() => root.querySelectorAll('[data-testid="segment-row"]').length)
      .toBe(50);

    const more = query<HTMLButtonElement>(root, '[data-testid="document-more"]');
    more.click();
    await expect
      .poll(() => root.querySelectorAll('[data-testid="segment-row"]').length)
      .toBe(100);

    more.click();
    await expect
      .poll(() => root.querySelectorAll('[data-testid="segment-row"]').length)
      .toBe(120);

    const ids = [...root.querySelectorAll<HTMLElement>('[data-testid="segment-row"]')].map(
      (row) => row.dataset["segmentId"],
    );
    expect(new Set(ids).size).toBe(120);
    expect(more.hidden).toBe(true);

    unmount();
  });

  it("renders at most the recent three and a reopen shows the previous job", async () => {
    const first = mount((t) => {
      t.on("list_jobs", () =>
        ok({
          items: Array.from({ length: 8 }, (_, index) =>
            makeJobSummary({ id: `job-${index}`, document_id: DOCUMENT_ID, state: "succeeded" }),
          ),
          next_cursor: null,
        }),
      );
      t.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
    });

    await expect
      .poll(() => first.root.querySelectorAll('[data-testid="history-item"]').length)
      .toBe(3);
    const items = [...first.root.querySelectorAll<HTMLElement>('[data-testid="history-item"]')];
    expect(items.length).toBe(3);
    await expect
      .poll(() =>
        items.filter((item) => (item.querySelector(".launcher-task-title")?.textContent ?? "") !== "")
          .length,
      )
      .toBe(3);
    for (const item of items) {
      expect(item.querySelector(".launcher-task-meta")?.textContent).toBeTruthy();
      expect(item.querySelector(".launcher-task-title")?.textContent).toBeTruthy();
    }
    first.unmount();

    // A fresh mount, whose list_jobs fixture contains the previous job, shows it.
    const second = mount((t) => {
      t.on("list_jobs", () =>
        ok({
          items: [makeJobSummary({ id: "job-7", document_id: DOCUMENT_ID, state: "succeeded" })],
          next_cursor: null,
        }),
      );
      t.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
    });

    await expect
      .poll(() => second.root.querySelectorAll('[data-testid="history-item"]').length)
      .toBe(1);
    const reopened = second.root.querySelector<HTMLElement>('[data-testid="history-item"]');
    expect(reopened?.dataset["jobId"]).toBe("job-7");
    expect(reopened?.dataset["state"]).toBe("succeeded");
    second.unmount();
  });

  it("refuses empty text without issuing a command", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
    });

    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();

    const error = query<HTMLElement>(root, ".launcher-error");
    await expect.poll(() => error.hidden).toBe(false);
    expect(error.textContent).toContain("请输入");
    expect(transport.commands()).not.toContain("create_text_job");

    unmount();
  });

  it("mounts wired overlays and keeps history on ⌘J", () => {
    const transport = new FakeTransport()
      .on("list_jobs", () => ok({ items: [], next_cursor: null }))
      .on("glossary_list", () => ok({ items: [] }))
      .on("history_list", () => ok({ items: [] }));
    const root = document.createElement("div");
    const ipc = createIpc(transport);
    const settings: SettingsClient = {
      get: async () => defaultSettings as Settings,
      set: async (value) => value,
      reset: async () => defaultSettings as Settings,
    };
    const launcherContext: LauncherMountContext = {
      ...context(root, ipc, settings),
      overlays: launcherOverlays({
        glossary: createGlossaryClient(transport),
        history: createHistoryClient(transport),
      }),
    };
    const unmount = mountLauncher(launcherContext);

    expect(root.querySelector('[data-testid="launcher-glossary-toggle"]')).toBeNull();
    expect(root.querySelector(".launcher-demo-badge")).toBeNull();
    expect(root.querySelector('[data-testid="launcher-history"]')).not.toBeNull();
    expect(root.querySelector(".launcher-lang-chip")?.textContent).toBe("中文");
    const glossarySection = query<HTMLElement>(root, '[data-testid="launcher-glossary"]');
    const historySection = query<HTMLElement>(root, '[data-testid="launcher-history-panel"]');
    expect(glossarySection.hidden).toBe(true);
    expect(historySection.hidden).toBe(true);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    expect(historySection.hidden).toBe(false);
    expect(glossarySection.hidden).toBe(true);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    expect(historySection.hidden).toBe(true);

    unmount();
  });

  it("renders no overlay when the host wires no client", () => {
    const { root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
    });

    expect(root.querySelector('[data-testid="launcher-history-panel"]')).toBeNull();
    expect(root.querySelector('[data-testid="launcher-glossary"]')).toBeNull();
    expect(query<HTMLButtonElement>(root, '[data-testid="launcher-history"]').hidden).toBe(true);

    unmount();
  });

  it("opens the wired history overlay from the keyboard", () => {
    const transport = new FakeTransport()
      .on("list_jobs", () => ok({ items: [], next_cursor: null }))
      .on("history_list", () => ok({ items: [] }));
    const root = document.createElement("div");
    const ipc = createIpc(transport);
    const settings: SettingsClient = {
      get: async () => defaultSettings as Settings,
      set: async (value) => value,
      reset: async () => defaultSettings as Settings,
    };
    const unmount = mountLauncher({
      ...context(root, ipc, settings),
      overlays: launcherOverlays({ history: createHistoryClient(transport) }),
    });

    expect(root.querySelector('[data-testid="launcher-glossary"]')).toBeNull();
    expect(root.querySelector('[data-testid="launcher-history"]')).not.toBeNull();
    const historySection = query<HTMLElement>(root, '[data-testid="launcher-history-panel"]');
    expect(historySection.hidden).toBe(true);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    expect(historySection.hidden).toBe(false);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    expect(historySection.hidden).toBe(true);

    unmount();
  });

  it("opens history from the header clock and keeps settings on the header sliders", () => {
    const transport = new FakeTransport().on("list_jobs", () =>
      ok({ items: [], next_cursor: null }),
    );
    const root = document.createElement("div");
    const ipc = createIpc(transport);
    const settings: SettingsClient = {
      get: async () => defaultSettings as Settings,
      set: async (value) => value,
      reset: async () => defaultSettings as Settings,
    };
    const openPreferences = vi.fn(async () => {});
    const unmount = mountLauncher({
      ...context(root, ipc, settings, launcherOverlays({ history: { list: async () => [] } })),
      openPreferences,
    });

    const historyButton = query<HTMLButtonElement>(root, '[data-testid="launcher-history"]');
    expect(historyButton.hidden).toBe(false);
    expect(historyButton.getAttribute("aria-label")).toBe("历史");
    const historySection = query<HTMLElement>(root, '[data-testid="launcher-history-panel"]');
    expect(historySection.hidden).toBe(true);

    historyButton.click();
    expect(historySection.hidden).toBe(false);
    historyButton.click();
    expect(historySection.hidden).toBe(true);

    const settingsButton = query<HTMLButtonElement>(root, '[data-testid="launcher-settings"]');
    expect(settingsButton.getAttribute("aria-label")).toBe("设置");
    settingsButton.click();
    expect(openPreferences).toHaveBeenCalledTimes(1);

    unmount();
  });

  it("applies the saved theme and refreshes it when the launcher regains focus", async () => {
    let theme: Theme = "liquid";
    const transport = new FakeTransport().on("list_jobs", () =>
      ok({ items: [], next_cursor: null }),
    );
    const root = document.createElement("div");
    const settings: SettingsClient = {
      get: async () => ({ ...defaultSettings, theme }) as Settings,
      set: async (value) => value,
      reset: async () => defaultSettings as Settings,
    };
    const unmount = mountLauncher(context(root, createIpc(transport), settings));

    await expect.poll(() => document.documentElement.dataset.theme).toBe("liquid");

    theme = "paper";
    window.dispatchEvent(new Event("focus"));
    await expect.poll(() => document.documentElement.dataset.theme).toBe("paper");

    unmount();
  });
});
