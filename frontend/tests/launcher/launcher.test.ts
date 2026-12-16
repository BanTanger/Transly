import { afterEach, describe, expect, it, vi } from "vitest";

import { mountLauncher, type LauncherMountContext } from "../../src/features/launcher/mount";
import { launcherOverlays, type OverlaySpec } from "../../src/app/launcher-overlays";
import type { MountContext, Unmount } from "../../src/app/mount-contract";
import type { JobError, JobSummary, ProviderProfile, Settings, Theme } from "../../src/generated/types";
import type { SettingsClient } from "../../src/ipc/settings-client";
import type { ProviderClient } from "../../src/ipc/provider-client";
import { createGlossaryClient } from "../../src/ipc/glossary-client";
import { createHistoryClient } from "../../src/ipc/history-client";
import { createIpc } from "../../src/ipc/adapter";
import { createSourceClient } from "../../src/ipc/source-client";
import type { UpdateClient } from "../../src/ipc/update-client";
import * as updateEvents from "../../src/ipc/update-client";
import type { DiagnosticsClient, LogEntry, LogFilter, LogPage } from "../../src/ipc/diagnostics-client";
import type { ActivityLog } from "../../src/app/activity";
import { failure, IpcCallError, ok } from "../../src/ipc/envelope";
import { FakeTransport, settle } from "../ipc/fake-transport";
import {
  CREATED_AT,
  DOCUMENT_ID,
  JOB_ID,
  makeDocumentSummary,
  makeJobEvent,
  makeJobSummary,
  makeSegmentSummary,
  uuid,
} from "../ipc/fixtures";
import { defaultSettings } from "../contracts/default-settings.generated";

function context(
  root: HTMLElement,
  ipc: MountContext["ipc"],
  settings: SettingsClient,
  overlays?: readonly OverlaySpec[],
  sources?: MountContext["sources"],
  update?: UpdateClient,
  openPreferences?: () => Promise<void>,
  diagnostics?: DiagnosticsClient,
  activity?: ActivityLog,
  providers?: ProviderClient,
): LauncherMountContext {
  const unused = async (): Promise<never> => {
    throw new Error("unused");
  };
  const providerClient: ProviderClient = providers ?? {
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
    providers: providerClient,
    openPreferences: openPreferences ?? (async () => {}),
    windowLabel: "launcher",
    title: "Transly",
    ...(overlays === undefined ? {} : { overlays }),
    ...(sources === undefined ? {} : { sources }),
    ...(update === undefined ? {} : { update }),
    ...(diagnostics === undefined ? {} : { diagnostics }),
    ...(activity === undefined ? {} : { activity }),
  };
}

interface Harness {
  transport: FakeTransport;
  root: HTMLElement;
  unmount: Unmount;
}

/** `setup` registers command handlers before the feature mounts and fetches the job list. */
function mount(
  setup: (transport: FakeTransport) => void,
  options: {
    readonly sources?: boolean;
    readonly update?: UpdateClient;
    readonly openPreferences?: () => Promise<void>;
    readonly diagnostics?: DiagnosticsClient;
    readonly activity?: ActivityLog;
    readonly providers?: ProviderClient;
  } = {},
): Harness {
  const transport = new FakeTransport();
  setup(transport);
  const root = document.createElement("div");
  const ipc = createIpc(transport);
  const settings: SettingsClient = {
    get: async () => defaultSettings as Settings,
    set: async (value) => value,
    reset: async () => defaultSettings as Settings,
  };
  const sources = options.sources === true ? createSourceClient(transport) : undefined;
  const unmount = mountLauncher(
    context(
      root,
      ipc,
      settings,
      undefined,
      sources,
      options.update,
      options.openPreferences,
      options.diagnostics,
      options.activity,
      options.providers,
    ),
  );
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

function listJobsArgs(transport: FakeTransport): Readonly<Record<string, unknown>> {
  const call = transport.calls.find((entry) => entry.command === "list_jobs");
  if (call === undefined) throw new Error("list_jobs was not called");
  return call.args;
}

function failedJob(error: JobError): JobSummary {
  return makeJobSummary({
    document_id: null,
    error,
    stage: error.stage,
    state: "failed",
  });
}

/** Mount with a Job that already failed, run it, and open the error detail. */
async function mountFailedJobDetail(
  error: JobError,
  options: {
    readonly openPreferences?: () => Promise<void>;
    readonly diagnostics?: DiagnosticsClient;
    readonly activity?: ActivityLog;
  } = {},
): Promise<Harness & { detail: HTMLElement }> {
  const harness = mount((t) => {
    t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
    t.on("create_text_job", () => ok(failedJob(error)));
    t.on("desktop_subscribe", () =>
      ok({ subscription_id: "sub-1", snapshot: failedJob(error), event_seq: 0 }),
    );
    t.on("desktop_ack", () => ok(null));
  }, options);
  query<HTMLTextAreaElement>(harness.root, '[data-testid="launcher-text"]').value = "文本";
  query<HTMLButtonElement>(harness.root, '[data-testid="launcher-run"]').click();
  const card = query<HTMLElement>(harness.root, '[data-testid="job-card"]');
  await expect.poll(() => card.dataset["state"]).toBe("failed");
  query<HTMLButtonElement>(harness.root, '[data-testid="job-error"]').click();
  const detail = query<HTMLElement>(harness.root, '[data-testid="job-error-detail"]');
  expect(detail.hidden).toBe(false);
  return { ...harness, detail };
}

function jobErrorDetails(component: string | null = null): JobError["details"] {
  return { asset_id: null, component, model_download: null, model_install_error: null, segment_id: null };
}

function jobError(patch: Partial<JobError>): JobError {
  return {
    code: "INTERNAL_ERROR",
    details: jobErrorDetails(),
    domain: null,
    domain_code: null,
    message_key: "stage.engine_failed",
    retryable: false,
    stage: "transcribe",
    ...patch,
  };
}

afterEach(() => {
  delete document.documentElement.dataset.theme;
});

describe("launcher surface", () => {
  it("collapses and restores the right settings rail from the header", async () => {
    const { root } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");

    const toggle = query<HTMLButtonElement>(root, '[data-testid="launcher-rail-toggle"]');
    const workspace = query<HTMLElement>(root, ".launcher-workspace");
    const rail = query<HTMLElement>(root, ".launcher-rail-right");
    expect(toggle.hidden).toBe(false);
    expect(rail.hidden).toBe(false);

    toggle.click();
    expect(workspace.dataset["rail"]).toBe("collapsed");
    expect(rail.hidden).toBe(true);
    expect(toggle.getAttribute("aria-pressed")).toBe("true");

    toggle.click();
    expect(workspace.dataset["rail"]).toBe("open");
    expect(rail.hidden).toBe(false);
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
  });

  it("collapses and restores the left task rail from its own head", async () => {
    const { root } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");

    const workspace = query<HTMLElement>(root, ".launcher-workspace");
    const collapse = query<HTMLButtonElement>(root, '[data-testid="workspace-rail-left-collapse"]');
    const expand = query<HTMLButtonElement>(root, '[data-testid="workspace-rail-left-expand"]');
    expect(workspace.dataset["railLeft"]).toBe("open");
    expect(expand.hidden).toBe(true);

    collapse.click();
    expect(workspace.dataset["railLeft"]).toBe("collapsed");
    expect(expand.hidden).toBe(false);
    expect(collapse.getAttribute("aria-expanded")).toBe("false");

    expand.click();
    expect(workspace.dataset["railLeft"]).toBe("open");
    expect(expand.hidden).toBe(true);
    expect(collapse.getAttribute("aria-expanded")).toBe("true");
  });

  it("makes the title bar the window drag region", () => {
    const { root } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
    });
    const header = query<HTMLElement>(root, "header.launcher-header");
    // Tauri's injected script owns dragging and double-click maximize for a
    // `data-tauri-drag-region`; the app must not also start its own drag.
    expect(header.getAttribute("data-tauri-drag-region")).toBe("deep");
  });

  it("keeps the keyboard hints on the window's bottom edge, not in the scrolling home column", async () => {
    const { root } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    const shell = query<HTMLElement>(root, ".launcher");
    const bar = query<HTMLElement>(root, ".launcher-hint-bar");
    // A sibling of the views, so the hint row stays pinned to the window
    // bottom while the task list scrolls above it.
    expect(bar.parentElement).toBe(shell);
    expect(root.querySelector(".launcher-main-inner .launcher-hint")).toBeNull();
    expect(bar.hidden).toBe(false);

    // The workspace owns the bottom edge, so the home hints leave with home.
    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => shell.dataset["view"]).toBe("workspace");
    expect(bar.hidden).toBe(true);
  });

  function newerReport() {
    return {
      current_version: "0.1.2",
      latest_version: "0.1.3",
      update_available: true,
      installable: true,
      install_block: null,
      release_url: "https://github.com/BanTanger/Transly/releases/tag/v0.1.3",
      published_at: null,
      notes: "## What's Changed\n- launcher 底部提示",
    };
  }

  function updateClient(overrides: Partial<UpdateClient> = {}): UpdateClient {
    return {
      status: async () => ({ current_version: "0.1.2", has_token: true }),
      check: async () => newerReport(),
      setToken: async () => ({ has_token: true }),
      clearToken: async () => ({ has_token: false }),
      install: async () => ({
        current_version: "0.1.2",
        installed_version: "0.1.3",
        backup: "backup-1",
        restarting: true,
      }),
      openRelease: async () => {},
      ...overrides,
    };
  }

  it("shows download and verification progress before restarting from the update prompt", async ({ onTestFinished }) => {
    const watch = vi.spyOn(updateEvents, "watchUpdateProgress").mockReturnValue(() => {});
    onTestFinished(() => watch.mockRestore());
    const install = vi.fn(async () => ({
      current_version: "0.1.2",
      installed_version: "0.1.3",
      backup: "backup-1",
      restarting: true,
    }));
    const { root } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      },
      { update: updateClient({ install }) },
    );

    const dialog = query<HTMLElement>(root, '[data-testid="launcher-update-dialog"]');
    await expect.poll(() => dialog.hidden).toBe(false);
    expect(dialog.textContent).toContain("发现新版本 0.1.3");
    expect(dialog.textContent).toContain("launcher 底部提示");

    const notes = query(root, ".launcher-update-notes");
    expect(notes.querySelector("h4") ?? notes.querySelector("h5")).not.toBeNull();
    expect(notes.querySelector("ul li")?.textContent).toBe("launcher 底部提示");
    expect(notes.textContent).not.toContain("##");
    expect(notes.textContent).not.toContain("* ");
    expect(notes.textContent).not.toContain("- launcher 底部提示");

    query<HTMLButtonElement>(root, '[data-testid="launcher-update-install"]').click();
    const [reportProgress] = watch.mock.calls[0]!;
    const status = query(root, '[data-testid="launcher-update-status"]');
    reportProgress({ stage: "download", received: 1024, total: 4096 });
    expect(status.textContent).toBe("正在下载 25%（1 KB / 4 KB）");
    reportProgress({ stage: "verify", received: 0, total: 0 });
    expect(status.textContent).toBe("正在校验安装包…");
    await vi.waitFor(() => expect(install).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(status.textContent).toContain("正在重启"));
  });

  it("dismisses the update prompt for this launch without installing", async () => {
    const install = vi.fn(async () => ({
      current_version: "0.1.2",
      installed_version: "0.1.3",
      backup: "backup-1",
      restarting: true,
    }));
    const { root } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      },
      { update: updateClient({ install }) },
    );

    const dialog = query<HTMLElement>(root, '[data-testid="launcher-update-dialog"]');
    await expect.poll(() => dialog.hidden).toBe(false);
    query<HTMLButtonElement>(root, '[data-testid="launcher-update-later"]').click();
    expect(dialog.hidden).toBe(true);
    expect(install).not.toHaveBeenCalled();
  });

  it("offers a manual download when the install command is unknown", async () => {
    const openRelease = vi.fn(async () => {});
    const install = vi.fn(async () => {
      throw new IpcCallError({
        code: "INVALID_ARGUMENT",
        message_key: "command.unknown",
        retryable: false,
      });
    });
    const { root } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      },
      { update: updateClient({ install, openRelease }) },
    );

    const dialog = query<HTMLElement>(root, '[data-testid="launcher-update-dialog"]');
    await expect.poll(() => dialog.hidden).toBe(false);
    const manual = query<HTMLButtonElement>(root, '[data-testid="launcher-update-manual"]');
    expect(manual.hidden).toBe(true);

    query<HTMLButtonElement>(root, '[data-testid="launcher-update-install"]').click();
    await vi.waitFor(() =>
      expect(query(root, '[data-testid="launcher-update-status"]').textContent).toContain(
        "无法识别的命令",
      ),
    );

    expect(manual.hidden).toBe(false);
    manual.click();
    expect(openRelease).toHaveBeenCalledTimes(1);
  });

  it("offers the manual download when this copy cannot replace itself", async () => {
    const install = vi.fn(async () => ({
      current_version: "0.1.2",
      installed_version: "0.1.3",
      backup: "backup-1",
      restarting: true,
    }));
    const { root } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      },
      {
        update: updateClient({
          check: async () => ({
            ...newerReport(),
            installable: false,
            install_block: "update.translocated",
          }),
          install,
        }),
      },
    );

    const dialog = query<HTMLElement>(root, '[data-testid="launcher-update-dialog"]');
    await expect.poll(() => dialog.hidden).toBe(false);
    const installButton = query<HTMLButtonElement>(
      root,
      '[data-testid="launcher-update-install"]',
    );
    expect(installButton.disabled).toBe(true);
    expect(
      query<HTMLElement>(root, '[data-testid="launcher-update-status"]').textContent,
    ).toContain("只读副本");
    expect(
      query<HTMLButtonElement>(root, '[data-testid="launcher-update-manual"]').hidden,
    ).toBe(false);

    installButton.click();
    expect(install).not.toHaveBeenCalled();
  });

  it("stays quiet while no read-only feed token is stored", async () => {
    const check = vi.fn(async () => {
      throw new Error("a token-less launch must not check");
    });
    const { root } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      },
      {
        update: updateClient({
          status: async () => ({ current_version: "0.1.2", has_token: false }),
          check,
        }),
      },
    );

    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(check).not.toHaveBeenCalled();
    expect(
      query<HTMLElement>(root, '[data-testid="launcher-update-dialog"]').hidden,
    ).toBe(true);
  });

  it("creates a text job with the exact argument shape and opens the document in the workspace", async () => {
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
    // Running a job moves the view into the workspace with the card in the center.
    expect(query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");
    expect(card.hidden).toBe(false);

    // Exact argument shape, no extra or missing keys.
    const args = runJobArgs(transport);
    expect(Object.keys(args).sort()).toEqual(["client_request_id", "options", "source_lang", "text"]);
    expect(args["client_request_id"]).toEqual(expect.any(String));
    expect(args["client_request_id"]).not.toBe("");
    expect(args["text"]).toBe("こんにちは");
    expect(args["source_lang"]).toBe("auto");
    expect(args["options"]).toEqual({ target_lang: "zh-Hans" });

    // The snapshot (0/1200) painted the progress row.
    const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
    expect(progress.textContent).toBe("0/1200 段 · 0%");

    // A progress event advances the projection and the card in one frame.
    transport.latestChannel.emit(
      makeJobEvent({ event_seq: 11, progress: { completed: 12, total: 1200, unit: "segment" } }),
    );
    await expect.poll(() => progress.textContent).toBe("12/1200 段 · 1%");
    await expect
      .poll(() => transport.calls.some((call) => call.command === "desktop_ack"))
      .toBe(true);

    // Success mounts the result document in the workspace center.
    transport.latestChannel.emit(
      makeJobEvent({
        event_seq: 12,
        state: "succeeded",
        progress: { completed: 1200, total: 1200, unit: "segment" },
      }),
    );
    await expect.poll(() => root.querySelector('[data-testid="document-view"]')).not.toBeNull();
    expect(card.hidden).toBe(true);
    expect(query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");
    expect(root.querySelector('[data-testid="launcher-source-lang"]')).toBeNull();

    unmount();
  });

  it("submits from ⌘↵ with the window focused, not the composer caret", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = "こんにちは";
    expect(document.activeElement).not.toBe(textarea);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true }));

    await expect.poll(() => transport.commands().includes("create_text_job")).toBe(true);
    expect(runJobArgs(transport)["text"]).toBe("こんにちは");
    // One window listener, one job: the shortcut never double-submits.
    expect(transport.commands().filter((command) => command === "create_text_job")).toHaveLength(
      1,
    );
    unmount();
  });

  it("keeps ⌘↵ inert while an overlay covers the composer", async () => {
    const transport = new FakeTransport()
      .on("list_jobs", () => ok({ items: [], next_cursor: null }))
      .on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      )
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

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    expect(query<HTMLElement>(root, '[data-testid="launcher-history-panel"]').hidden).toBe(false);

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true }));
    expect(transport.commands()).not.toContain("create_text_job");

    // Closing the overlay returns the shortcut to the composer.
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "j", metaKey: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", metaKey: true }));
    await expect.poll(() => transport.commands().includes("create_text_job")).toBe(true);
    unmount();
  });

  it("keeps ⌘↵ inert on the workspace surface where no composer is shown", async () => {
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("create_text_job", () =>
          ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
        );
      },
      { sources: true },
    );

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="mode-subtitle"]').click();
    expect(query<HTMLElement>(root, ".launcher").dataset["view"]).toBe("workspace");

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }));
    expect(transport.commands()).not.toContain("create_text_job");
    unmount();
  });

  it("shows the pipeline step and the unit beside the stage", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-card"]').dataset["state"])
      .toBe("running");

    // subtitle: ingest, parse_subtitle, segment, screen_keywords, translate, ...
    expect(query<HTMLElement>(root, '[data-testid="job-step"]').textContent).toBe("第 5/8 步");
    expect(query<HTMLElement>(root, '[data-testid="job-stage"]').textContent).toBe("翻译中");
    expect(query<HTMLElement>(root, '[data-testid="job-progress"]').textContent).toBe("0/1200 段 · 0%");

    // One row per legal step: the four already run, the live translate step,
    // then the remaining steps. The live row carries the moving percentage.
    const steps = [...root.querySelectorAll('[data-testid="job-steps"] li')];
    expect(steps.map((item) => item.getAttribute("data-status"))).toEqual([
      "done",
      "done",
      "done",
      "done",
      "active",
      "pending",
      "pending",
      "pending",
    ]);
    expect(steps[4]?.textContent).toContain("翻译中 · 进行中 0%");

    // A progress event keeps the step and moves only the count.
    transport.latestChannel.emit(makeJobEvent({ event_seq: 11 }));
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-progress"]').textContent)
      .toBe("1/1200 段 · 0%");
    expect(query<HTMLElement>(root, '[data-testid="job-step"]').textContent).toBe("第 5/8 步");
    unmount();
  });

  it("names the local engine and keeps an indeterminate bar before the total is known", async () => {
    const profile = {
      id: "019ba100-0000-7000-8000-0000000000aa",
      kind: "local",
      models: { fast: null, structured: null, translate: "qwen3-4b-q4_k_m", vision: null },
      name: "本地翻译 · qwen3-4b-q4_k_m",
    } as unknown as ProviderProfile;
    const unused = async (): Promise<never> => {
      throw new Error("unused");
    };
    const providers: ProviderClient = {
      list: async () => ({ items: [profile], default_profile_id: profile.id }),
      get: unused,
      upsert: unused,
      setSecret: unused,
      clearSecret: unused,
      test: unused,
    };
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("create_text_job", () =>
          ok(
            makeJobSummary({
              id: JOB_ID,
              state: "running",
              document_id: DOCUMENT_ID,
              progress: { completed: 0, total: null, unit: "segment" },
              provider_profile_id: profile.id,
            }),
          ),
        );
        scriptReadHandlers(t);
      },
      { providers },
    );

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-engine"]').textContent)
      .toBe("本地模型 · qwen3-4b-q4_k_m");

    const bar = query<HTMLElement>(root, '[data-testid="job-card"] .launcher-job-bar');
    expect(bar.hidden).toBe(false);
    expect(bar.getAttribute("data-indeterminate")).toBe("true");
    expect(bar.getAttribute("aria-valuetext")).toBe("正在执行，进度未知");

    transport.latestChannel.emit(
      makeJobEvent({ event_seq: 11, progress: { completed: 2, total: 8, unit: "segment" } }),
    );
    await expect.poll(() => bar.getAttribute("data-indeterminate")).toBeNull();
    expect(bar.getAttribute("aria-valuenow")).toBe("2");
    unmount();
  });

  it("opens the stage log while the job runs and refreshes it on a stage change", async () => {
    const read = vi.fn(async (_filter: LogFilter) => ({
      entries: [
        {
          component: "jobs",
          code: "stage_started",
          level: "info",
          stage: "translate",
          timestamp: 1_765_000_000,
        },
      ],
      truncated: false,
      log_dir: "/tmp/logs",
    }));
    const diagnostics: DiagnosticsClient = { read, reveal: async () => {} };
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("create_text_job", () =>
          ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
        );
        scriptReadHandlers(t);
      },
      { diagnostics },
    );

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    const logs = query<HTMLElement>(root, '[data-testid="job-logs"]');
    await expect.poll(() => read.mock.calls.length).toBe(1);
    expect(logs.hidden).toBe(false);
    expect(read.mock.calls[0]?.[0]).toMatchObject({ jobId: JOB_ID, limit: 200 });
    expect(query<HTMLElement>(root, '[data-testid="job-logs-list"]').textContent).toContain(
      "stage_started",
    );

    transport.latestChannel.emit(makeJobEvent({ event_seq: 11, stage: "export" }));
    await expect.poll(() => read.mock.calls.length).toBe(2);
    expect(read.mock.calls[1]?.[0]).toMatchObject({ jobId: JOB_ID });
    unmount();
  });

  it("clears the step label once a job reaches a terminal state", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: null })),
      );
      t.on("desktop_subscribe", () =>
        ok({
          subscription_id: "sub-1",
          snapshot: makeJobSummary({ id: JOB_ID, state: "running", document_id: null }),
          event_seq: 0,
        }),
      );
      t.on("desktop_ack", () => ok(null));
    });

    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    const card = query<HTMLElement>(root, '[data-testid="job-card"]');
    await expect.poll(() => card.dataset["state"]).toBe("running");
    expect(query<HTMLElement>(root, '[data-testid="job-step"]').textContent).toBe("第 5/8 步");

    transport.latestChannel.emit(
      makeJobEvent({ document_id: null, event_seq: 20, state: "failed", stage: "cleanup" }),
    );
    await expect.poll(() => card.dataset["state"]).toBe("failed");
    expect(query<HTMLElement>(root, '[data-testid="job-step"]').textContent).toBe("");
    expect(query<HTMLElement>(root, '[data-testid="job-stage"]').textContent).toBe("");

    transport.latestChannel.emit(
      makeJobEvent({ document_id: null, event_seq: 21, state: "succeeded", stage: "cleanup" }),
    );
    await expect.poll(() => card.dataset["state"]).toBe("succeeded");
    expect(query<HTMLElement>(root, '[data-testid="job-step"]').textContent).toBe("");
    expect(query<HTMLElement>(root, '[data-testid="job-stage"]').textContent).toBe("");

    unmount();
  });

  it("retires a playback ETA on the timer, without another event, then resets it on fallback", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      vi.setSystemTime(new Date(CREATED_AT));
      const snapshot = makeJobSummary({
        document_id: null, state: "running", pipeline: "video_link", stage: "probe_media",
        progress: { completed: 0, total: 90 * 1024 * 1024, unit: "byte" },
      });
      const { root, transport, unmount } = mount((t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("create_text_job", () => ok(snapshot));
        t.on("desktop_subscribe", () => ok({ subscription_id: "sub-1", snapshot, event_seq: 0 }));
        t.on("desktop_ack", () => ok(null));
      });
      query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "视频";
      query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
      const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
      const elapsed = query<HTMLElement>(root, '[data-testid="job-elapsed"]');
      await expect.poll(() => query<HTMLElement>(root, '[data-testid="job-stage"]').textContent).toBe("下载视频");
      vi.advanceTimersByTime(5_000);
      transport.latestChannel.emit(makeJobEvent({
        document_id: null, event_seq: 11, stage: "probe_media",
        progress: { completed: 9 * 1024 * 1024, total: 90 * 1024 * 1024, unit: "byte" },
      }));
      await expect.poll(() => progress.textContent).toContain("10% · 预计剩余 00:45");
      vi.advanceTimersByTime(10_000);
      expect(progress.textContent).not.toContain("预计剩余");
      expect(elapsed.textContent).toContain("已 10 秒无新字节");
      vi.advanceTimersByTime(60_000);
      expect(elapsed.textContent).not.toContain("无新事件");
      transport.latestChannel.emit(makeJobEvent({
        document_id: null, event_seq: 12, stage: "download_subtitle",
        progress: { completed: 0, total: 0, unit: "byte" },
      }));
      await expect.poll(() => progress.textContent).toBe("跳过");
      transport.latestChannel.emit(makeJobEvent({
        document_id: null, event_seq: 13, stage: "download_audio",
        progress: { completed: 8192, total: null, unit: "byte" },
      }));
      await expect.poll(() => progress.textContent).toBe("8 KiB");
      expect(elapsed.textContent).not.toContain("无新字节");
      expect(query<HTMLElement>(root, ".launcher-job-bar").dataset["indeterminate"]).toBe("true");
      expect(query<HTMLElement>(root, '[data-stage="download_subtitle"]').dataset["status"]).toBe("skipped");
      const skipped = query<HTMLElement>(root, '[data-stage="ocr_hardsub"]');
      expect(skipped.textContent).toContain("跳过");
      expect(skipped.textContent).not.toContain("%");
      const step = query<HTMLElement>(root, '[data-testid="job-step"]');
      expect(query<HTMLElement>(root, '[aria-current="step"]').textContent).toContain(step.textContent);
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("retains the PDF page total when the unit changes to pending translations", async () => {
    const snapshot = makeJobSummary({
      document_id: null, state: "running", pipeline: "capture", stage: "render_pages",
      progress: { completed: 2, total: 12, unit: "page" },
    });
    const { root, transport, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () => ok(snapshot));
      t.on("desktop_subscribe", () => ok({ subscription_id: "sub-1", snapshot, event_seq: 0 }));
      t.on("desktop_ack", () => ok(null));
    });
    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "文件";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
    await expect.poll(() => progress.textContent).toContain("第 3/12 页");
    transport.latestChannel.emit(makeJobEvent({
      document_id: null, event_seq: 11, stage: "translate",
      progress: { completed: 3, total: 30, unit: "segment" },
    }));
    await expect.poll(() => progress.textContent).toContain("共 12 页 · 还剩 27 段待翻译");
    unmount();
  });

  it("advances the elapsed line on a local timer without re-rendering the card", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      vi.setSystemTime(new Date(CREATED_AT));
      const { transport, root, unmount } = mount((t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("create_text_job", () =>
          ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
        );
        scriptReadHandlers(t);
      });
      await settle();

      query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "こんにちは";
      query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();

      const card = query<HTMLElement>(root, '[data-testid="job-card"]');
      await expect.poll(() => card.dataset["state"]).toBe("running");
      const elapsed = query<HTMLElement>(root, '[data-testid="job-elapsed"]');
      const progress = query<HTMLElement>(root, '[data-testid="job-progress"]');
      const head = query<HTMLElement>(root, ".launcher-job-head");
      // A node no render creates; a full card redraw would drop it.
      const sentinel = document.createElement("i");
      card.append(sentinel);
      expect(elapsed.textContent).toBe("已用 00:00");

      // No event arrives: only the local tick moves the clock.
      vi.advanceTimersByTime(3_000);
      expect(elapsed.textContent).toBe("已用 00:03");
      expect(card.contains(sentinel)).toBe(true);
      expect(query<HTMLElement>(root, '[data-testid="job-progress"]')).toBe(progress);
      expect(query<HTMLElement>(root, ".launcher-job-head")).toBe(head);

      // A terminal state freezes the line at updated_at - created_at.
      transport.latestChannel.emit(makeJobEvent({ event_seq: 11, state: "succeeded" }));
      await expect.poll(() => card.dataset["state"]).toBe("succeeded");
      const frozen = elapsed.textContent;
      vi.advanceTimersByTime(5_000);
      expect(elapsed.textContent).toBe(frozen);
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a video stage by its Chinese name, not the raw stage id", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () =>
        ok(makeJobSummary({ id: JOB_ID, state: "running", document_id: DOCUMENT_ID })),
      );
      scriptReadHandlers(t);
    });

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = "こんにちは";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-card"]').dataset["state"])
      .toBe("running");

    transport.latestChannel.emit(makeJobEvent({ event_seq: 12, stage: "download_audio" }));
    await expect
      .poll(() => query<HTMLElement>(root, '[data-testid="job-stage"]').textContent)
      .toBe("下载音频");
    unmount();
  });

  it("sends a pasted video link to the video pipeline instead of translating the URL", async () => {
    const url =
      "https://www.bilibili.com/video/BV1Wb1czGEh2/?spm_id_from=333.1387.homepage.video_card.click";
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("resolve_link_preview", (args) => ok({ target: "web", final_url: args["url"] }));
        t.on("create_job", () =>
          ok(makeJobSummary({ id: JOB_ID, pipeline: "video_link", stage: "probe_media" })),
        );
        scriptReadHandlers(t);
      },
      { sources: true },
    );

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = url;
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => query<HTMLSelectElement>(root, '[data-testid="link-target"]').value).toBe("video");
    const confirm = query<HTMLButtonElement>(root, '[data-testid="link-confirm"]');
    await expect.poll(() => !confirm.hidden && !confirm.disabled).toBe(true);
    expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
    confirm.click();

    await expect
      .poll(() => transport.calls.some((call) => call.command === "create_job"))
      .toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_job");
    if (call === undefined) throw new Error("create_job was not called");
    expect(call.args["pipeline"]).toBe("video_link");
    expect(call.args["input_ref"]).toEqual({
      type: "video",
      url,
      browser: "none",
      profile_ref: "none",
      media_path: null,
    });
    expect(call.args["source_lang"]).toBe("auto");
    expect(call.args["options"]).toEqual({ target_lang: "zh-Hans" });
    expect(transport.calls.some((entry) => entry.command === "create_text_job")).toBe(false);
    expect(textarea.value).toBe("");
    unmount();
  });

  it.each([
    "https://cdn.example.com/shots/page.png",
    "https://cdn.example.com/render/123?token=fixture",
    "https://example.com/photo.html",
  ])("sends an image response at %s to the image pipeline", async (url) => {
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("resolve_link_preview", (args) => ok({ target: "image", final_url: args["url"] }));
        t.on("create_image_job", () =>
          ok(makeJobSummary({ id: JOB_ID, pipeline: "capture", stage: "detect_text" })),
        );
        scriptReadHandlers(t);
      },
      { sources: true },
    );

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = url;
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => query<HTMLSelectElement>(root, '[data-testid="link-target"]').value).toBe("image");
    const confirm = query<HTMLButtonElement>(root, '[data-testid="link-confirm"]');
    await expect.poll(() => !confirm.hidden && !confirm.disabled).toBe(true);
    expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
    confirm.click();

    await expect
      .poll(() => transport.calls.some((call) => call.command === "create_image_job"))
      .toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_image_job");
    if (call === undefined) throw new Error("create_image_job was not called");
    expect(call.args["image_path"]).toBe(url);
    expect(transport.calls.some((entry) => entry.command === "create_web_job")).toBe(false);
    expect(transport.calls.some((entry) => entry.command === "create_text_job")).toBe(false);
    expect(textarea.value).toBe("");
    unmount();
  });

  it.each([
    "https://example.com/slow-mornings",
    "https://example.com/photo.png",
  ])("sends a page response at %s to the page pipeline", async (url) => {
    const { transport, root, unmount } = mount(
      (t) => {
        t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
        t.on("resolve_link_preview", (args) => ok({ target: "web", final_url: args["url"] }));
        t.on("create_web_job", () =>
          ok(makeJobSummary({ id: JOB_ID, pipeline: "web_link", stage: "resolve_link" })),
        );
        scriptReadHandlers(t);
      },
      { sources: true },
    );

    const textarea = query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]');
    textarea.value = url;
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await expect.poll(() => query<HTMLSelectElement>(root, '[data-testid="link-target"]').value).toBe("web");
    const confirm = query<HTMLButtonElement>(root, '[data-testid="link-confirm"]');
    await expect.poll(() => !confirm.hidden && !confirm.disabled).toBe(true);
    expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
    confirm.click();

    await expect
      .poll(() => transport.calls.some((call) => call.command === "create_web_job"))
      .toBe(true);
    const call = transport.calls.find((entry) => entry.command === "create_web_job");
    if (call === undefined) throw new Error("create_web_job was not called");
    expect(transport.calls.find((entry) => entry.command === "resolve_link_preview")?.args["url"]).toBe(url);
    expect(transport.commands()).not.toContain("create_image_job");
    expect(call.args["url"]).toBe(url);
    expect(transport.calls.some((entry) => entry.command === "create_text_job")).toBe(false);
    unmount();
  });

  it("names a missing dependency and offers its install instead of a retry", async () => {
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({
        code: "DEPENDENCY_MISSING",
        details: jobErrorDetails("ffprobe"),
        message_key: "stage.dependency_missing",
      }),
    );

    expect(detail.textContent).toContain("缺失组件");
    expect(detail.textContent).toContain("ffprobe");
    expect(detail.textContent).toContain("brew install ffmpeg");
    expect(detail.textContent).toContain("winget install Gyan.FFmpeg");
    // A deterministic install problem never resolves by retrying the stage.
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();
    // The media binary is installed outside the app, so no model manager.
    expect(detail.querySelector('[data-testid="job-error-open-models"]')).toBeNull();

    unmount();
  });

  it("names a missing inference runtime without offering the model manager", async () => {
    const openPreferences = vi.fn(async () => {});
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({
        code: "DEPENDENCY_MISSING",
        details: jobErrorDetails("onnxruntime"),
        message_key: "stage.dependency_missing",
      }),
      { openPreferences },
    );

    // The runtime ships inside the app, so no install in the model manager can
    // create it: the copy names a reinstall and the card offers no action that
    // could not work.
    expect(detail.textContent).toContain("缺少推理运行时 onnxruntime");
    expect(detail.textContent).toContain("重新安装应用");
    expect(detail.textContent).not.toContain("模型权重");
    expect(detail.textContent).not.toContain("模型管理");
    expect(detail.querySelector('[data-testid="job-error-open-models"]')).toBeNull();
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();

    unmount();
  });

  it("names an unshipped runtime without promising a reinstall", async () => {
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({
        code: "DEPENDENCY_MISSING",
        details: jobErrorDetails("faster-whisper"),
        message_key: "stage.dependency_missing",
      }),
    );

    // The engine emits this component when the CT2 variant is attempted; this
    // build cannot ship faster-whisper, so a reinstall would change nothing.
    expect(detail.textContent).toContain("缺少推理运行时 faster-whisper");
    expect(detail.textContent).toContain("重新安装也不会补上");
    expect(detail.textContent).not.toContain("模型权重");
    expect(detail.querySelector('[data-testid="job-error-open-models"]')).toBeNull();
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();

    unmount();
  });

  it("routes a rejected first job to cloud or local setup without resending it", async () => {
    const openPreferences = vi.fn(async () => {});
    const { root, transport, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () => failure("PROVIDER_DISABLED", "provider.cloud_disabled"));
    }, { openPreferences });
    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "文本";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    const detail = query<HTMLElement>(root, '[data-testid="job-error-detail"]');
    await expect.poll(() => detail.hidden).toBe(false);
    expect(query(root, '[data-testid="job-error"]').textContent).toContain("云端翻译已关闭");
    query<HTMLButtonElement>(detail, '[data-testid="job-error-open-settings"]').click();
    expect(openPreferences).toHaveBeenCalledWith("providers");
    query<HTMLButtonElement>(detail, '[data-testid="job-error-open-models"]').click();
    expect(openPreferences).toHaveBeenCalledWith("models");
    expect(transport.commands().filter((cmd) => cmd === "create_text_job")).toHaveLength(1);
    expect(transport.commands()).not.toContain("settings_set");
    unmount();
  });

  it("replaces the stage retry with the settings repair for a provider failure", async () => {
    const openPreferences = vi.fn(async () => {});
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({ code: "PROVIDER_DISABLED", message_key: "error.provider_disabled" }),
      { openPreferences },
    );

    // Retrying the stage would fail the same way until a provider is selected.
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();
    expect(detail.textContent).toContain("请打开设置");

    const settings = detail.querySelector<HTMLButtonElement>(
      '[data-testid="job-error-open-settings"]',
    );
    expect(settings).not.toBeNull();
    settings?.click();
    expect(openPreferences).toHaveBeenCalledTimes(1);
    unmount();
  });

  it("keeps the retry when the provider failed for a reason settings cannot fix", async () => {
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({ code: "CLOUD_REQUEST_FAILED", message_key: "error.cloud_timeout", retryable: true }),
    );

    // A timeout is transient: retrying the stage is the correct action.
    expect(detail.textContent).toContain("翻译服务响应超时");
    expect(detail.textContent).not.toContain("自动重试");
    expect(detail.querySelector('[data-testid="job-error-resume"]')).not.toBeNull();
    expect(detail.querySelector('[data-testid="job-error-open-settings"]')).toBeNull();
    unmount();
  });

  it("opens the model manager for a missing model component", async () => {
    const openPreferences = vi.fn(async () => {});
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({
        code: "DEPENDENCY_MISSING",
        details: jobErrorDetails("silero-vad-onnx"),
        message_key: "stage.dependency_missing",
      }),
      { openPreferences },
    );

    expect(detail.textContent).toContain("silero-vad-onnx");
    expect(detail.textContent).toContain("模型权重");
    expect(detail.textContent).toContain("模型管理");
    expect(detail.textContent).not.toContain("brew install ffmpeg");
    // A stage retry can never install the weights; only the model manager can.
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();

    const button = detail.querySelector<HTMLButtonElement>(
      '[data-testid="job-error-open-models"]',
    );
    expect(button).not.toBeNull();
    button?.click();
    expect(openPreferences).toHaveBeenCalledTimes(1);

    unmount();
  });

  it("keeps the stage retry for a retryable engine failure", async () => {
    const { detail, unmount } = await mountFailedJobDetail(
      jobError({
        code: "MODEL_UNAVAILABLE",
        message_key: "stage.engine_not_ready",
        retryable: true,
      }),
    );

    expect(detail.querySelector('[data-testid="job-error-resume"]')).not.toBeNull();
    expect(detail.textContent).not.toContain("缺失组件");
    expect(detail.textContent).toContain("重试会从失败阶段继续");

    unmount();
  });

  it("replaces the stage retry with reimport for a failed video link job", async () => {
    const failedVideo = makeJobSummary({
      document_id: null,
      error: jobError({ stage: "probe_media", message_key: "stage.engine_failed" }),
      pipeline: "video_link",
      stage: "cleanup",
      state: "failed",
    });
    const harness = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () => ok(failedVideo));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: failedVideo, event_seq: 0 }),
      );
      t.on("desktop_ack", () => ok(null));
    });

    query<HTMLTextAreaElement>(harness.root, '[data-testid="launcher-text"]').value = "文本";
    query<HTMLButtonElement>(harness.root, '[data-testid="launcher-run"]').click();
    const card = query<HTMLElement>(harness.root, '[data-testid="job-card"]');
    await expect.poll(() => card.dataset["state"]).toBe("failed");
    expect(query<HTMLElement>(harness.root, '[data-testid="job-step"]').textContent).toBe("");
    expect(query<HTMLElement>(harness.root, '[data-testid="job-stage"]').textContent).toBe(
      "探测媒体",
    );
    expect(query<HTMLElement>(harness.root, '[data-stage="probe_media"]').dataset["status"]).toBe("failed");
    expect(query<HTMLElement>(harness.root, '[data-stage="cleanup"]').dataset["status"]).toBe("pending");
    query<HTMLButtonElement>(harness.root, '[data-testid="job-error"]').click();
    const detail = query<HTMLElement>(harness.root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);

    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();
    const reimport = detail.querySelector<HTMLButtonElement>(
      '[data-testid="job-error-reimport"]',
    );
    expect(reimport).not.toBeNull();
    expect(detail.textContent).toContain("重新导入");

    reimport?.click();
    // Reimporting reopens the create panel for the job's own mode.
    expect(query<HTMLElement>(harness.root, ".launcher-center").dataset["center"]).toBe("create");
    const cancelCreate = query<HTMLButtonElement>(
      harness.root,
      '[data-testid="workspace-cancel-create"]',
    );
    expect(cancelCreate.parentElement?.hidden).toBe(false);
    expect(query<HTMLElement>(harness.root, '[data-testid="mode-panel-video"]').hidden).toBe(
      false,
    );

    harness.unmount();
  });

  it("keeps the dependency install guidance for a failed video link job", async () => {
    const failedVideo = makeJobSummary({
      document_id: null,
      error: jobError({
        code: "DEPENDENCY_MISSING",
        details: jobErrorDetails("ffprobe"),
        message_key: "stage.dependency_missing",
        stage: "probe_media",
      }),
      pipeline: "video_link",
      stage: "probe_media",
      state: "failed",
    });
    const harness = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () => ok(failedVideo));
      t.on("desktop_subscribe", () =>
        ok({ subscription_id: "sub-1", snapshot: failedVideo, event_seq: 0 }),
      );
      t.on("desktop_ack", () => ok(null));
    });

    query<HTMLTextAreaElement>(harness.root, '[data-testid="launcher-text"]').value = "文本";
    query<HTMLButtonElement>(harness.root, '[data-testid="launcher-run"]').click();
    const card = query<HTMLElement>(harness.root, '[data-testid="job-card"]');
    await expect.poll(() => card.dataset["state"]).toBe("failed");
    query<HTMLButtonElement>(harness.root, '[data-testid="job-error"]').click();
    const detail = query<HTMLElement>(harness.root, '[data-testid="job-error-detail"]');
    expect(detail.hidden).toBe(false);

    // The reimport sentence stays, and the media-binary install guidance the
    // reimport branch used to swallow is still attached after it.
    expect(detail.textContent).toContain("重新导入");
    expect(detail.textContent).toContain("brew install ffmpeg");
    expect(detail.textContent).toContain("winget install Gyan.FFmpeg");
    expect(detail.querySelector('[data-testid="job-error-reimport"]')).not.toBeNull();
    expect(detail.querySelector('[data-action="close"]')).not.toBeNull();
    expect(detail.querySelector('[data-testid="job-error-resume"]')).toBeNull();
    expect(detail.querySelector('[data-testid="job-error-open-models"]')).toBeNull();

    harness.unmount();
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
    await expect.poll(() => progress.textContent).toBe("1200/1200 段 · 100%");
    expect(card.dataset["state"]).toBe("cancelling");
    expect(root.querySelector('[data-testid="document-view"]')).toBeNull();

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
      .poll(() => root.querySelectorAll('[data-testid="home-task"]').length)
      .toBe(1);

    query<HTMLElement>(root, '[data-testid="home-task"]').click();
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

  it("lists every known job on the home and opens the clicked task in the workspace", async () => {
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () =>
        ok({
          items: Array.from({ length: 8 }, (_, index) =>
            makeJobSummary({ id: `job-${index}`, document_id: DOCUMENT_ID, state: "succeeded" }),
          ),
          next_cursor: null,
        }),
      );
      t.on("get_document", () => ok(makeDocumentSummary({ revision: 4 })));
      t.on("list_segments", () =>
        ok({
          document_id: DOCUMENT_ID,
          document_revision: 4,
          items: [makeSegmentSummary(0)],
          next_cursor: null,
        }),
      );
      t.on("desktop_ack", () => ok(null));
    });

    await expect
      .poll(() => root.querySelectorAll('[data-testid="home-task"]').length)
      .toBe(8);
    // The full list is requested, not the old three-card preview.
    expect(listJobsArgs(transport)).toEqual({ limit: 100 });
    expect(query<HTMLElement>(root, ".launcher-tasks-count").textContent).toBe("8 条");
    expect(root.querySelectorAll('[data-testid="history-item"]').length).toBe(0);
    expect(root.querySelectorAll(".launcher-recent-card").length).toBe(0);

    const items = [...root.querySelectorAll<HTMLElement>('[data-testid="home-task"]')];
    for (const item of items) {
      expect(item.querySelector(".launcher-task-meta")?.textContent).toBeTruthy();
      expect(item.querySelector(".launcher-task-title")?.textContent).toBeTruthy();
      expect(item.querySelector("svg")).not.toBeNull();
      expect(item.querySelector(".launcher-task-state")?.textContent).toBeTruthy();
    }

    items[0]?.click();
    await expect
      .poll(() => query<HTMLElement>(root, ".launcher").dataset["view"])
      .toBe("workspace");
    await expect
      .poll(() => root.querySelectorAll('[data-testid="workspace-task"]').length)
      .toBe(8);
    const selected = query<HTMLElement>(root, '[data-testid="workspace-task"][aria-current="true"]');
    expect(selected.dataset["jobId"]).toBe("job-0");
    expect(selected.classList.contains("is-selected")).toBe(true);

    unmount();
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
    // The home no longer carries the UI-language chip.
    expect(root.querySelector(".launcher-lang-chip")).toBeNull();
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

function fakeActivity(activityId: string): ActivityLog {
  return {
    current: undefined,
    begin: () => ({ id: activityId, action: "launcher.run" }),
    recordClick: () => {},
    recordCommand: () => {},
    activityForJob: () => activityId,
    bindClicks: () => () => {},
  };
}

function logPage(entries: LogEntry[], truncated = false, logDir = "/tmp/logs"): LogPage {
  return { entries, truncated, log_dir: logDir };
}

function delayedLogs(next: LogPage) {
  let finish: (page: LogPage) => void;
  const first = new Promise<LogPage>((resolve) => { finish = resolve; });
  const read = vi.fn<DiagnosticsClient["read"]>().mockResolvedValue(next).mockReturnValueOnce(first);
  return { read, reveal: async () => {}, finish: (page: LogPage) => finish(page) };
}

describe("job log lifetime", () => {
  it.each(["workspace-new", "workspace-resume", "job-error-resume"])(
    "discards the old job's pending page on %s",
    async (action) => {
      const diagnostics = delayedLogs(logPage([{ code: "job_failed", job_id: uuid(42) }]));
      const { transport, root, unmount } = await mountFailedJobDetail(jobError({ retryable: true }), { diagnostics });
      const next = { ...failedJob(jobError({})), id: uuid(42) };
      transport.on("resume_job", () => ok(next));
      transport.on("create_text_job", () => ok(next));
      transport.on("desktop_subscribe", () => ok({ subscription_id: "sub-2", snapshot: next, event_seq: 0 }));
      query<HTMLButtonElement>(root, `[data-testid="${action}"]`).click();
      if (action === "workspace-new") {
        query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "新任务";
        query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
      }
      await settle();
      expect(transport.channels).toHaveLength(2);
      expect(diagnostics.read).toHaveBeenCalledTimes(1);
      diagnostics.finish(logPage([{ code: "old_job" }, { code: "old_stage" }]));
      await settle();
      expect(diagnostics.read).toHaveBeenLastCalledWith(expect.objectContaining({ jobId: next.id }));
      const panel = query<HTMLElement>(root, '[data-testid="job-logs"]');
      expect(panel.textContent).toContain("job_failed");
      expect(panel.textContent).not.toContain("old_");
      expect(query(root, '[data-testid="job-logs-meta"]').textContent).toBe("1 条");
      unmount();
    },
  );

  it("coalesces in-flight stage and terminal changes into a final read", async () => {
    const diagnostics = delayedLogs(logPage([
      { code: "stage_finished", level: "error", stage: "export" },
      { code: "job_failed", level: "error" },
    ]));
    const job = makeJobSummary({ document_id: null });
    const { transport, root, unmount } = mount((t) => {
      t.on("list_jobs", () => ok({ items: [], next_cursor: null }));
      t.on("create_text_job", () => ok(job));
      t.on("desktop_subscribe", () => ok({ subscription_id: "sub-1", snapshot: job, event_seq: 10 }));
    }, { diagnostics });
    query<HTMLTextAreaElement>(root, '[data-testid="launcher-text"]').value = "文本";
    query<HTMLButtonElement>(root, '[data-testid="launcher-run"]').click();
    await settle();
    transport.latestChannel.emit(makeJobEvent({ document_id: null, stage: "export" }));
    transport.latestChannel.emit(makeJobEvent({
      document_id: null, stage: "export", event_seq: 12, event: "job.state", state: "failed",
      error: jobError({ stage: "export" }),
    }));
    await settle();
    expect(query<HTMLElement>(root, '[data-testid="job-card"]').dataset.state).toBe("failed");
    expect(diagnostics.read).toHaveBeenCalledTimes(1);
    diagnostics.finish(logPage([{ code: "stage_started" }]));
    await settle();
    expect(diagnostics.read).toHaveBeenCalledTimes(2);
    const rows = root.querySelectorAll('.launcher-log-row[data-level="error"]');
    expect(rows[0]?.textContent).toContain("stage_finished");
    expect(rows[1]?.textContent).toContain("job_failed");
    unmount();
  });

  it("never overlaps reads when repeatedly reopening the same job", async () => {
    const diagnostics = delayedLogs(logPage([{ code: "job_failed" }]));
    const { root, unmount } = await mountFailedJobDetail(jobError({}), { diagnostics });
    const toggle = query<HTMLButtonElement>(root, '[data-testid="job-logs-toggle"]');
    for (let i = 0; i < 4; i++) toggle.click();
    expect(diagnostics.read).toHaveBeenCalledTimes(1);
    diagnostics.finish(logPage([{ code: "stale" }]));
    await settle();
    expect(diagnostics.read).toHaveBeenCalledTimes(2);
    const list = query(root, '[data-testid="job-logs-list"]');
    expect(list.textContent).toContain("job_failed");
    expect(list.textContent).not.toContain("stale");
    unmount();
  });
});

async function copyLogs(root: HTMLElement): Promise<string> {
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const writeText = vi.fn(async (_text: string) => {});
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  try {
    const copy = query<HTMLButtonElement>(root, '[data-testid="job-logs-copy"]');
    expect(copy.disabled).toBe(false);
    copy.click();
    await settle();
    expect(writeText).toHaveBeenCalledTimes(1);
    return writeText.mock.calls[0]?.[0] ?? "";
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
}

describe("failed job log viewer", () => {
  it("shows the current Job tail and the action that produced it", async () => {
    const read = vi.fn(async () =>
      logPage([
        {
          timestamp: 2,
          level: "info",
          component: "ui",
          code: "click",
          action: "launcher.run",
          activity_id: "019ba100-0000-7000-8000-0000000000ff",
        },
        {
          timestamp: 3,
          level: "info",
          component: "jobs",
          code: "stage_finished",
          job_id: JOB_ID,
          stage: "transcribe",
          duration_ms: 12,
        },
        {
          timestamp: 4,
          level: "error",
          component: "jobs",
          code: "job_failed",
          job_id: JOB_ID,
          error_code: "INTERNAL_ERROR",
        },
      ]),
    );
    const diagnostics: DiagnosticsClient = { read, reveal: vi.fn(async () => {}) };
    const { root, detail, unmount } = await mountFailedJobDetail(jobError({}), {
      diagnostics,
      activity: fakeActivity("019ba100-0000-7000-8000-0000000000ff"),
    });

    const toggle = detail.querySelector<HTMLButtonElement>('[data-testid="job-error-logs"]');
    expect(toggle).not.toBeNull();
    // The running/failed Job opens its own log pane; the detail button collapses it.
    await expect.poll(() => read.mock.calls.length).toBe(1);
    expect(read).toHaveBeenCalledWith(
      expect.objectContaining({
        jobId: JOB_ID,
        activityId: "019ba100-0000-7000-8000-0000000000ff",
      }),
    );

    const panel = query<HTMLElement>(root, '[data-testid="job-logs"]');
    expect(panel.hidden).toBe(false);
    expect(panel.querySelectorAll(".launcher-log-row")).toHaveLength(3);
    expect(panel.textContent).toContain("job_failed");
    expect(panel.textContent).toContain("INTERNAL_ERROR");
    expect(panel.textContent).toContain("stage_finished");

    unmount();
  });

  it("copies a dependency diagnosis and structured rows without private fields", async () => {
    const reveal = vi.fn(async () => {});
    const diagnostics: DiagnosticsClient = {
      read: async () =>
        logPage([
          {
            timestamp: 1,
            level: "error",
            component: "jobs",
            code: "job_failed",
            error_code: "INTERNAL_ERROR",
            stage: "transcribe",
            action: "launcher.run",
            job_id: JOB_ID,
            session_id: uuid(19),
            target_kind: "job",
            target_id: JOB_ID,
            build_id: "test-build",
            exit_code: 0,
            byte_count: 512,
            command: "https://canary.invalid",
            message_key: "Cookie: canary=private",
            missing_component: "sk-canary",
          },
        ], false, "/Users/canary/logs"),
      reveal,
    };
    const { root, unmount } = await mountFailedJobDetail(jobError({
      code: "DEPENDENCY_MISSING",
      domain: "runtime",
      domain_code: "RT_MISSING_FFPROBE",
      message_key: "stage.dependency_missing",
      details: jobErrorDetails("ffprobe"),
    }), { diagnostics });

    const panel = query<HTMLElement>(root, '[data-testid="job-logs"]');
    await expect.poll(() => panel.querySelectorAll(".launcher-log-row").length).toBe(1);

    const report = await copyLogs(root);
    expect(report).toMatch(/Transly \d+\.\d+\.\d+ .*platform=\w+ .*arch=\w+/);
    for (const field of [
      `job_id=${JOB_ID}`, "mode=subtitle", CREATED_AT, "状态：failed", "失败阶段：transcribe",
      "code=DEPENDENCY_MISSING", "缺少运行依赖", "domain_code=RT_MISSING_FFPROBE", "缺失组件：ffprobe",
      "可自动重试：否", "job_failed", "build_id=test-build", "component=jobs", "stage=transcribe",
      `session_id=${uuid(19)}`, "target_kind=job", `target_id=${JOB_ID}`, "exit_code=0", "byte_count=512",
    ]) expect(report).toContain(field);
    expect(report).not.toContain("canary");

    query<HTMLButtonElement>(root, '[data-testid="job-logs-reveal"]').click();
    await expect.poll(() => reveal.mock.calls.length).toBe(1);
    expect(panel.textContent).toContain("已打开日志目录");

    unmount();
  });

  it("marks a truncated timeout timeline without inventing the first retry's missing start", async () => {
    const entries: LogEntry[] = [
      { timestamp: 0, code: "stage_started", stage: "transcribe", generation: 1 },
      ...Array.from({ length: 197 }, () => ({ code: "progress" })),
      { timestamp: 1, code: "stage_finished", stage: "transcribe", generation: 1, duration_ms: 40 },
      { timestamp: 2, code: "stage_started", stage: "transcribe", generation: 2 },
      { timestamp: 3, code: "stage_finished", stage: "transcribe", generation: 2, duration_ms: 1000 },
    ];
    const diagnostics: DiagnosticsClient = {
      read: async ({ limit = entries.length }) => logPage(entries.slice(-limit), entries.length > limit),
      reveal: async () => {},
    };
    const { root, unmount } = await mountFailedJobDetail(
      jobError({ message_key: "stage.engine_timeout", retryable: true }), { diagnostics },
    );
    const report = await copyLogs(root);
    expect(report).toContain("引擎响应超时");
    expect(report).toContain("可自动重试：是");
    expect(report).toContain([
      "阶段时间线（日志已截断，可能不完整）",
      "1970-01-01T00:00:01.000Z | transcribe 结束 | generation=1 | duration_ms=40",
      "1970-01-01T00:00:02.000Z | transcribe 开始 | generation=2",
      "1970-01-01T00:00:03.000Z | transcribe 结束 | generation=2 | duration_ms=1000",
    ].join("\n"));
    expect(report).not.toContain("transcribe 开始 | generation=1");
    expect(report.split("日志行（已截断）\n")[1]?.split("\n")).toHaveLength(200);
    unmount();
  });

  it("does not label an untruncated page at the row limit as partial", async () => {
    const diagnostics: DiagnosticsClient = {
      read: async () => logPage([
        { timestamp: 1, code: "stage_started", stage: "transcribe" },
        ...Array.from({ length: 198 }, () => ({ code: "progress" })),
        { timestamp: 2, code: "stage_finished", stage: "transcribe", duration_ms: 1000 },
      ]),
      reveal: async () => {},
    };
    const { root, unmount } = await mountFailedJobDetail(jobError({}), { diagnostics });
    const report = await copyLogs(root);
    expect(report).toContain("阶段时间线\n1970-01-01T00:00:01.000Z | transcribe 开始");
    expect(report).toContain("transcribe 结束 | duration_ms=1000\n\n日志行\n");
    expect(report).not.toMatch(/已截断|不完整/);
    unmount();
  });

  it("warns when a truncated read contains no usable boundaries and keeps private fields out", async () => {
    const diagnostics: DiagnosticsClient = {
      read: async () => logPage([
        { code: "stage_started", stage: "https://url-marker.invalid" },
        { code: "stage_finished", stage: "/private/path-marker", message_key: "Cookie: id=cookie-marker" },
        { code: "job_failed", stage: "transcribe" },
      ], true),
      reveal: async () => {},
    };
    const { root, unmount } = await mountFailedJobDetail(jobError({}), { diagnostics });
    const report = await copyLogs(root);
    expect(report).toContain("日志已截断，未读到阶段起止记录。\n\n日志行（已截断）");
    expect(report).toContain("job_failed | stage=transcribe");
    expect(report).not.toMatch(/url-marker|path-marker|cookie-marker|transcribe (开始|结束)/);
    unmount();
  });

  it("keeps the truncation warning in a summary when the scan returns no rows", async () => {
    const diagnostics: DiagnosticsClient = { read: async () => logPage([], true), reveal: async () => {} };
    const { root, unmount } = await mountFailedJobDetail(jobError({}), { diagnostics });
    const report = await copyLogs(root);
    expect(report).toContain("日志已截断，未读到阶段起止记录。\n无日志行");
    expect(report).not.toContain("日志行（已截断）");
    unmount();
  });

  it("copies only safe metadata when reading fails and unknown messages contain user text", async () => {
    const diagnostics: DiagnosticsClient = {
      read: async () => { throw new Error("/private/canary/logs"); },
      reveal: async () => {},
    };
    const { root, unmount } = await mountFailedJobDetail(jobError({
      message_key: "canary prompt",
      details: jobErrorDetails("C:\\canary\\video"),
    }), { diagnostics });
    const report = await copyLogs(root);
    expect(report).toContain("无日志行");
    expect(report).toContain("code=INTERNAL_ERROR");
    expect(report).not.toContain("canary");
    unmount();
  });

  it("shows an empty state instead of inventing entries", async () => {
    const diagnostics: DiagnosticsClient = {
      read: async () => logPage([], false, ""),
      reveal: async () => {},
    };
    const { root, unmount } = await mountFailedJobDetail(jobError({}), { diagnostics });

    const empty = query<HTMLElement>(root, '[data-testid="job-logs-empty"]');
    await expect.poll(() => empty.textContent).toContain("日志目录还没有创建");
    const report = await copyLogs(root);
    expect(report).toContain("无日志行");
    expect(report).toContain("引擎执行失败");
    expect(report).not.toContain("阶段时间线");

    unmount();
  });

  it("tells the user when this build has no diagnostics", async () => {
    const { root, detail, unmount } = await mountFailedJobDetail(jobError({}));

    detail.querySelector<HTMLButtonElement>('[data-testid="job-error-logs"]')?.click();
    const panel = query<HTMLElement>(root, '[data-testid="job-logs"]');
    expect(panel.textContent).toContain("此构建没有安装诊断日志");
    expect(await copyLogs(root)).toContain("无日志行");

    unmount();
  });
});
