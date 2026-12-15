import { describe, expect, it, vi } from "vitest";

import { IpcCallError } from "../../src/ipc/envelope";
import type { ModelsClient } from "../../src/ipc/models-client";
import { mountModelsSection } from "../../src/features/preferences/models/section";
import {
  actionsFor,
  progressPercent,
  progressText,
  projectUiState,
} from "../../src/features/preferences/models/projection";
import { projectCapabilities } from "../../src/features/preferences/models/capabilities";
import type { ModelEntry, ModelList, ModelRole } from "../../src/features/preferences/models/types";

function failure(code: string, messageKey: string): IpcCallError {
  return new IpcCallError({ code: code as never, message_key: messageKey as never, retryable: false });
}

const LICENSE = {
  requires_acceptance: true,
  accepted: false,
  text_sha256: "a".repeat(64),
  declaration: null,
} as const;

const ROLE_BY_ID: Readonly<Record<string, ModelRole>> = {
  "qwen3-8b-q4_k_m": "translate",
  "qwen3-4b-q4_k_m": "translate",
  "hunyuan-mt-7b-q4_k_m": "translate",
  "sensevoice-small-int8": "asr",
  "whisper-turbo-ct2": "asr",
  "whisper-turbo-ggml": "asr",
  "silero-vad-onnx": "asr",
  "silero-vad-ggml": "asr",
  "comic-text-detector-onnx": "detect",
  "rapidocr-ppocrv5-onnx": "ocr",
  "manga-ocr-base": "ocr",
  "lama-onnx": "inpaint",
};

const DEPS_BY_ID: Readonly<Record<string, readonly string[]>> = {
  "sensevoice-small-int8": ["silero-vad-onnx"],
  "whisper-turbo-ct2": ["silero-vad-onnx"],
  "whisper-turbo-ggml": ["silero-vad-ggml"],
};

function entry(overrides: Partial<ModelEntry> = {}): ModelEntry {
  const catalogId = overrides.catalog_id ?? "qwen3-8b-q4_k_m";
  return {
    catalog_id: catalogId,
    asset_id: null,
    name: "Qwen3 8B",
    role: ROLE_BY_ID[catalogId] ?? "translate",
    dependencies: DEPS_BY_ID[catalogId] ?? [],
    size_bytes: 4_900_000_000,
    installed_bytes: 0,
    downloadable: true,
    license: null,
    install: null,
    runtime: null,
    download_url:
      "https://huggingface.co/Qwen/Qwen3-8B-GGUF/resolve/7c41481f57cb95916b40956ab2f0b139b296d974/Qwen3-8B-Q4_K_M.gguf",
    download_blocked: null,
    loadable: true,
    ...overrides,
  };
}

function list(items: readonly ModelEntry[]): ModelList {
  return { items, capabilities: { runtime: false, import: false, runtime_download_url: null } };
}

function fakeClient(overrides: Partial<ModelsClient> = {}): ModelsClient {
  return {
    list: vi.fn(async () => list([])),
    operation: vi.fn(async () => {
      throw failure("NOT_FOUND", "model.operation_not_found");
    }),
    download: vi.fn(async () => ({
      operation_id: "op-1",
      catalog_id: "qwen3-8b-q4_k_m",
      phase: "downloading",
      seq: 1,
      bytes_done: 0,
      bytes_total: 100,
      partial_retained: true,
      error_code: null,
      retryable: true,
    })),
    pause: vi.fn(async () => ({
      operation_id: "op-1",
      catalog_id: "qwen3-8b-q4_k_m",
      phase: "paused",
      seq: 2,
      bytes_done: 10,
      bytes_total: 100,
      partial_retained: true,
      error_code: null,
      retryable: true,
    })),
    resume: vi.fn(async () => ({
      operation_id: "op-1",
      catalog_id: "qwen3-8b-q4_k_m",
      phase: "downloading",
      seq: 3,
      bytes_done: 10,
      bytes_total: 100,
      partial_retained: true,
      error_code: null,
      retryable: true,
    })),
    cancel: vi.fn(async () => ({
      operation_id: "op-1",
      catalog_id: "qwen3-8b-q4_k_m",
      phase: "cancelled",
      seq: 4,
      bytes_done: 10,
      bytes_total: 100,
      partial_retained: true,
      error_code: null,
      retryable: true,
    })),
    acceptLicense: vi.fn(async () => {}),
    openDownload: vi.fn(async () => {}),
    openRuntimeDownload: vi.fn(async () => {}),
    remove: vi.fn(async () => {}),
    load: vi.fn(async () => ({ asset_id: "asset-1", profile_id: "profile-1", state: "ready" })),
    unload: vi.fn(async () => ({ asset_id: "asset-1", profile_id: null, state: "stopped" })),
    ...overrides,
  };
}

function mount(client: ModelsClient, host?: { openPrivacy: (pane: never) => Promise<void> }) {
  const container = document.createElement("div");
  const unmount = mountModelsSection(container, client, host as never);
  return { container, unmount };
}

async function settled(container: HTMLElement): Promise<void> {
  await vi.waitFor(() => expect(container.querySelector('[data-testid="models-section"]')).not.toBeNull());
  // The first list() resolves in a microtask; wait for its render.
  await new Promise((done) => setTimeout(done, 0));
}

describe("six-state projection", () => {
  it("maps every machine state to exactly one UI state", () => {
    expect(projectUiState(entry())).toBe("not_downloaded");
    expect(
      projectUiState(entry({ install: { phase: "downloading", operation_id: "op", bytes_done: 1, bytes_total: 2, file_index: 0, file_count: 1, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } })),
    ).toBe("downloading");
    expect(
      projectUiState(entry({ install: { phase: "verifying", operation_id: "op", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 2 } })),
    ).toBe("verifying");
    expect(
      projectUiState(entry({ install: { phase: "installed", operation_id: "op", bytes_done: 2, bytes_total: 2, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 3 } })),
    ).toBe("ready");
    expect(
      projectUiState(entry({ install: { phase: "installed", operation_id: "op", bytes_done: 2, bytes_total: 2, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 3 }, runtime: { state: "busy", detail: null, error_code: null } })),
    ).toBe("running");
    expect(
      projectUiState(entry({ install: { phase: "failed", operation_id: "op", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: "CHECKSUM_MISMATCH", retryable: false, seq: 4 } })),
    ).toBe("failed");
  });

  it("applies the documented priority: failure, download, runtime, ready", () => {
    const active = {
      phase: "downloading" as const,
      operation_id: "op",
      bytes_done: 1,
      bytes_total: 2,
      file_index: null,
      file_count: null,
      partial_retained: true,
      queue_position: 3,
      error_code: null,
      retryable: true,
      seq: 1,
    };
    const failed = { ...active, phase: "failed" as const, error_code: "NETWORK_OFFLINE" };
    expect(
      projectUiState(entry({ install: failed, runtime: { state: "busy", detail: null, error_code: null } })),
    ).toBe("failed");
    expect(
      projectUiState(entry({ install: active, runtime: { state: "busy", detail: null, error_code: null } })),
    ).toBe("downloading");
    expect(
      projectUiState(entry({ install: { ...active, phase: "installed" }, runtime: { state: "starting", detail: null, error_code: null } })),
    ).toBe("running");
  });

  it("grants only actions the delivered commands can execute", () => {
    const downloading = entry({ install: { phase: "downloading", operation_id: "op", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } });
    const downloadingSnapshot = downloading.install!;
    expect(actionsFor("downloading", downloading)).toEqual(["pause", "cancel"]);
    expect(actionsFor("verifying", downloading)).toEqual(["cancel"]);
    expect(actionsFor("ready", entry({ installed_bytes: 10 }))).toEqual(["refresh"]);
    expect(actionsFor("running", entry({ runtime: { state: "ready", detail: null, error_code: null } }))).toEqual([]);
    expect(actionsFor("failed", entry({ install: { ...downloadingSnapshot, phase: "failed" } }))).toEqual(["retry", "open_system_settings", "refresh"]);
    const partial = entry({ install: { ...downloadingSnapshot, phase: "paused" } });
    expect(actionsFor("not_downloaded", partial)).toEqual(["resume", "remove"]);
    expect(actionsFor("not_downloaded", entry({ license: { ...LICENSE } }))).toEqual([
      "accept_license",
      "download",
    ]);
  });

  it("requires an installed runtime for loading but not for releasing the profile", () => {
    const ready = entry({
      asset_id: "asset-1",
      installed_bytes: 10,
      install: { phase: "installed", operation_id: "op", bytes_done: 10, bytes_total: 10, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 1 },
    });
    // No runtime in this build: a load button would be dead.
    expect(actionsFor("ready", ready, false)).toEqual(["remove"]);
    expect(actionsFor("ready", ready, true)).toEqual(["load", "remove"]);
    // An OCR/ASR entry is installed for another stage and is not loadable.
    expect(actionsFor("ready", { ...ready, loadable: false }, true)).toEqual(["remove"]);
    const running = entry({
      asset_id: "asset-1",
      runtime: { state: "ready", detail: null, error_code: null },
    });
    expect(actionsFor("running", running, true)).toEqual(["unload"]);
    expect(actionsFor("running", running, false)).toEqual(["unload"]);
    expect(actionsFor("ready", { ...ready, license: LICENSE }, true)).toEqual(["accept_license", "remove"]);
    expect(actionsFor("ready", {
      ...ready, runtime: { state: "stopped", detail: null, error_code: null },
    }, true)).toEqual(["load", "unload"]);
  });

  it("withholds every fetching action from a row this build cannot download", () => {
    const offline = entry({ download_blocked: "offline_package", download_url: null });
    expect(actionsFor("not_downloaded", offline)).toEqual([]);
    // A failure after an earlier install keeps its diagnostic actions but never
    // regains a retry the build cannot run.
    expect(
      actionsFor(
        "failed",
        entry({
          download_blocked: "offline_package",
          install: { phase: "failed", operation_id: "op", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: "CHECKSUM_MISMATCH", retryable: false, seq: 4 },
        }),
      ),
    ).toEqual(["open_system_settings", "refresh"]);
  });

  it("never invents progress when the total is unknown", () => {
    const install = {
      phase: "downloading" as const,
      operation_id: "op",
      bytes_done: 120,
      bytes_total: null,
      file_index: null,
      file_count: null,
      partial_retained: true,
      queue_position: null,
      error_code: null,
      retryable: true,
      seq: 1,
    };
    expect(progressPercent(install)).toBeNull();
    expect(progressText(install)).toBeNull();
    expect(progressPercent({ ...install, bytes_total: 0 })).toBeNull();
    expect(progressPercent({ ...install, bytes_total: 200 })).toBe(60);
  });
});

describe("model section", () => {
  const ready = entry({
    catalog_id: "r",
    asset_id: "asset-1",
    name: "Ready",
    installed_bytes: 10,
    install: { phase: "installed", operation_id: "op-r", bytes_done: 10, bytes_total: 10, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 3 },
  });

  it("renders six rows, one projected state each, with their real actions", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([
          entry(),
          entry({ catalog_id: "d", name: "Downloading", install: { phase: "downloading", operation_id: "op-d", bytes_done: 50, bytes_total: 100, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } }),
          entry({ catalog_id: "v", name: "Verifying", install: { phase: "verifying", operation_id: "op-v", bytes_done: 100, bytes_total: 100, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: null, retryable: false, seq: 2 } }),
          ready,
          entry({ catalog_id: "u", name: "Running", installed_bytes: 10, runtime: { state: "busy", detail: "busy", error_code: null } }),
          entry({ catalog_id: "f", name: "Failed", install: { phase: "failed", operation_id: "op-f", bytes_done: 5, bytes_total: 10, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: "CHECKSUM_MISMATCH", retryable: false, seq: 4 } }),
        ]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const rows = [...container.querySelectorAll<HTMLElement>('[data-testid="model-row"]')];
    expect(rows.map((row) => row.dataset["state"])).toEqual([
      "not_downloaded",
      "downloading",
      "verifying",
      "ready",
      "running",
      "failed",
    ]);
    expect(rows[1]!.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("50");
    expect(rows[0]!.querySelector('[data-action="download"]')).not.toBeNull();
    expect(rows[1]!.querySelector('[data-action="pause"]')).not.toBeNull();
    expect(rows[1]!.querySelector('[data-action="cancel"]')).not.toBeNull();
    expect(rows[2]!.querySelector('[data-action="cancel"]')).not.toBeNull();
    expect(rows[3]!.querySelector('[data-action="remove"]')).not.toBeNull();
    expect(rows[3]!.querySelector('[data-action="unload"]')).toBeNull();
    expect(rows[5]!.querySelector('[data-action="retry"]')).not.toBeNull();
    unmount();
  });

  it("refreshes an unregistered install before allowing actions on the reconciled asset", async () => {
    const capabilities = { runtime: true, import: false, runtime_download_url: null };
    const client = fakeClient({
      list: vi.fn<ModelsClient["list"]>()
        .mockResolvedValueOnce({ items: [{ ...ready, asset_id: null, loadable: false }], capabilities })
        .mockResolvedValue({ items: [ready], capabilities }),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    const action = (name: string) => container.querySelector<HTMLButtonElement>(
      `[data-testid="model-row"][data-state="ready"] [data-action="${name}"]`,
    );
    expect(action("load")).toBeNull();
    expect(action("remove")).toBeNull();
    expect(action("unload")).toBeNull();
    action("refresh")!.click();
    await vi.waitFor(() => expect(action("load")).not.toBeNull());
    expect(action("refresh")).toBeNull();
    expect(action("remove")).not.toBeNull();
    action("load")!.click();
    await vi.waitFor(() => expect(client.load).toHaveBeenCalledWith("asset-1"));
    unmount();
  });

  it("pauses and cancels through the real operation id", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ install: { phase: "downloading", operation_id: "op-1", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } })]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    container.querySelector<HTMLButtonElement>('[data-action="pause"]')!.click();
    await vi.waitFor(() => expect(client.pause).toHaveBeenCalledWith("op-1"));
    unmount();
  });

  it("closing the settings surface never cancels the download", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ install: { phase: "downloading", operation_id: "op-1", bytes_done: 1, bytes_total: 2, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } })]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    unmount();
    expect(client.cancel).not.toHaveBeenCalled();
    expect(client.pause).not.toHaveBeenCalled();
  });

  it("accepts a license with the shown digest and the chosen declaration, then downloads", async () => {
    const client = fakeClient({
      list: vi.fn(async () => list([entry({ license: { ...LICENSE } })])),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    container.querySelector<HTMLButtonElement>('[data-action="accept_license"]')!.click();
    await vi.waitFor(() => expect(container.querySelector('[data-testid="model-license"]')).not.toBeNull());
    const select = container.querySelector<HTMLSelectElement>('[data-testid="license-declaration"]')!;
    select.value = "private_use";
    container.querySelector<HTMLButtonElement>('[data-action="license_confirm"]')!.click();

    await vi.waitFor(() => expect(client.acceptLicense).toHaveBeenCalled());
    expect(client.acceptLicense).toHaveBeenCalledWith("qwen3-8b-q4_k_m", LICENSE.text_sha256, "private_use");
    expect(client.download).toHaveBeenCalledWith(
      expect.objectContaining({
        catalog_id: "qwen3-8b-q4_k_m",
        license: { text_sha256: LICENSE.text_sha256, declaration: "private_use" },
      }),
    );
    unmount();
  });

  it("keeps the license selector stable while another install polls", async () => {
    vi.useFakeTimers();
    try {
      const client = fakeClient({
        list: vi.fn(async () =>
          list([
            entry({ catalog_id: "comic-text-detector-onnx", name: "Comic", license: { ...LICENSE } }),
            entry({
              catalog_id: "hunyuan-mt-7b-q4_k_m",
              name: "Hunyuan",
              install: {
                phase: "downloading",
                operation_id: "op-2",
                bytes_done: 1,
                bytes_total: 2,
                file_index: null,
                file_count: null,
                partial_retained: false,
                queue_position: null,
                error_code: null,
                retryable: true,
                seq: 1,
              },
            }),
          ]),
        ),
      });
      const { container, unmount } = mount(client);
      await vi.advanceTimersByTimeAsync(0);

      container.querySelector<HTMLButtonElement>('[data-action="accept_license"]')!.click();
      const select = container.querySelector<HTMLSelectElement>(
        '[data-testid="license-declaration"]',
      )!;
      expect(select).not.toBeNull();

      // The install poll runs every second. It must not rebuild the list while
      // the license form is open, or the select closes under the cursor.
      await vi.advanceTimersByTimeAsync(1_100);

      expect(container.querySelector('[data-testid="license-declaration"]')).toBe(select);
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a download failure inline with a working continue action, not a toast", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ install: { phase: "paused", operation_id: "op-1", bytes_done: 10, bytes_total: 100, file_index: null, file_count: null, partial_retained: true, queue_position: null, error_code: null, retryable: true, seq: 1 } })]),
      ),
      resume: vi.fn(async () => {
        throw failure("NETWORK_OFFLINE", "model.network_offline");
      }),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    container.querySelector<HTMLButtonElement>('[data-action="resume"]')!.click();

    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="model-remedy"]')?.textContent).toContain("网络不可用"),
    );
    const remedy = container.querySelector('[data-testid="model-remedy"]')!;
    expect(remedy.textContent).toContain("继续");
    expect(remedy.textContent).not.toMatch(/Error:|NETWORK_OFFLINE|model\.network_offline|\/Users\/|sk-/);
    unmount();
  });

  it("routes a denied permission to System Settings", async () => {
    const openPrivacy = vi.fn(async () => {});
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ install: { phase: "failed", operation_id: "op-1", bytes_done: 0, bytes_total: 10, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: "PERMISSION_DENIED", retryable: true, seq: 1 } })]),
      ),
    });
    const { container, unmount } = mount(client, { openPrivacy: openPrivacy as never });
    await settled(container);
    container
      .querySelector<HTMLButtonElement>('[data-action="open_system_settings"]')!
      .click();
    await vi.waitFor(() => expect(openPrivacy).toHaveBeenCalledWith("screen"));
    unmount();
  });

  it("offers a download for a missing model and a retry for a corrupt one", async () => {
    const failed = (code: string, id: string) =>
      entry({
        catalog_id: id,
        install: { phase: "failed", operation_id: `op-${id}`, bytes_done: 0, bytes_total: 10, file_index: null, file_count: null, partial_retained: false, queue_position: null, error_code: code, retryable: true, seq: 1 },
      });
    const client = fakeClient({
      list: vi.fn(async () =>
        list([failed("MODEL_MISSING", "missing"), failed("MODEL_CORRUPT", "corrupt")]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    const rows = [...container.querySelectorAll<HTMLElement>('[data-testid="model-row"]')];
    const missing = rows.find((row) => row.dataset["catalogId"] === "missing")!;
    const corrupt = rows.find((row) => row.dataset["catalogId"] === "corrupt")!;
    expect(missing.textContent).toContain("模型文件缺失");
    expect(missing.querySelector('[data-action="download"]')).not.toBeNull();
    expect(corrupt.textContent).toContain("模型文件损坏");
    expect(corrupt.querySelector('[data-action="retry"]')).not.toBeNull();
    for (const row of [missing, corrupt]) {
      expect(row.textContent).not.toMatch(/MODEL_MISSING|MODEL_CORRUPT|\/Users\/|sk-/);
    }
    unmount();
  });

  it("shows the pinned download URL and hands it to the browser through the command", async () => {
    const url =
      "https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/Qwen3-4B-Q4_K_M.gguf";
    const client = fakeClient({
      list: vi.fn(async () => list([entry({ download_url: url })])),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const row = container.querySelector<HTMLElement>('[data-testid="model-row"]')!;
    expect(row.textContent).toContain(url);
    row.querySelector<HTMLButtonElement>('[data-action="open_download"]')!.click();
    await vi.waitFor(() => expect(client.openDownload).toHaveBeenCalledWith("qwen3-8b-q4_k_m"));
    unmount();
  });

  it("offers the pinned runtime download when the installer ships no llama-server", async () => {
    const url =
      "https://github.com/ggml-org/llama.cpp/releases/download/b8360/llama-b8360-bin-macos-arm64.tar.gz";
    const client = fakeClient({
      list: vi.fn(async () => ({
        items: [entry()],
        capabilities: { runtime: false, import: false, runtime_download_url: url },
      })),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const banner = container.querySelector<HTMLElement>(
      '[data-testid="model-runtime-download"]',
    )!;
    expect(banner.textContent).toContain("本地推理组件未随安装包提供");
    expect(banner.textContent).toContain("<模型根>/runtime/llama/metal/");
    banner.querySelector<HTMLButtonElement>('[data-action="open_runtime_download"]')!.click();
    await vi.waitFor(() => expect(client.openRuntimeDownload).toHaveBeenCalledTimes(1));
    unmount();
  });

  it("states why an offline-only model cannot be downloaded and offers no download", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([
          entry({
            catalog_id: "lama-onnx",
            name: "LaMa",
            download_url: null,
            download_blocked: "offline_package",
          }),
        ]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const row = container.querySelector<HTMLElement>('[data-testid="model-row"]')!;
    expect(row.textContent).toContain("该模型只随离线包发布，本版本不能直接下载");
    expect(row.querySelector('[data-action="download"]')).toBeNull();
    unmount();
  });

  it("states why a model whose runtime is not shipped cannot be downloaded", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([
          entry({
            catalog_id: "whisper-turbo-ct2",
            name: "Whisper Large-v3 Turbo (CTranslate2)",
            download_url: "https://huggingface.co/deepdml/faster-whisper-large-v3-turbo-ct2/resolve/4df90f75321148c3a29a9e2351b7ddf8f5b115a8/model.bin",
            download_blocked: "runtime_missing",
          }),
        ]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const row = container.querySelector<HTMLElement>('[data-testid="model-row"]')!;
    expect(row.textContent).toContain(
      "该模型需要的运行组件不在本版本安装包内，无法运行；可以移除以释放空间",
    );
    expect(row.querySelector('[data-action="download"]')).toBeNull();
    unmount();
  });

  it("offers accept-and-download for a restricted license the user has not accepted", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([
          entry({
            catalog_id: "hunyuan-mt-7b-q4_k_m",
            name: "Hunyuan-MT-7B Q4_K_M",
            license: { ...LICENSE },
          }),
        ]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const row = container.querySelector<HTMLElement>('[data-testid="model-row"]')!;
    expect(row.querySelector('[data-action="accept_license"]')).not.toBeNull();
    expect(row.querySelector('[data-action="download"]')).not.toBeNull();
    expect(row.textContent).not.toContain("许可限制，本版本不可启用");
    unmount();
  });

  it("explains an empty catalog without offering an action that cannot run", async () => {
    const { container, unmount } = mount(fakeClient());
    await settled(container);
    const remedy = container.querySelector('[data-testid="model-remedy"]');
    expect(remedy?.textContent).toContain("还没有可用的模型");
    expect(remedy?.querySelector('[data-action="refresh"]')).not.toBeNull();
    // A section-level remedy has no row to act on: an install or import click
    // here would return before any command reaches the host.
    expect(remedy?.querySelector('[data-action="install"]')).toBeNull();
    expect(remedy?.querySelector('[data-action="import"]')).toBeNull();
    unmount();
  });

  it("turns a missing list command into a persistent, actionable remedy", async () => {
    const client = fakeClient({
      list: vi.fn(async () => {
        throw failure("INVALID_ARGUMENT", "command.unknown");
      }),
    });
    const { container, unmount } = mount(client);
    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="model-remedy"]')).not.toBeNull(),
    );
    const text = container.querySelector('[data-testid="model-remedy"]')!.textContent ?? "";
    expect(text).toContain("模型服务未连接");
    expect(text).toContain("重新检测");
    expect(text).not.toMatch(/command\.unknown|Error:/);
    unmount();
  });

  it("shows a retry-only remedy when the model service is down, and the retry reaches a working list", async () => {
    // The service start failed. The backend classifies it with its own key, so
    // the section must offer the retry, not an install of a model this build
    // cannot fetch.
    let attempts = 0;
    const client = fakeClient({
      list: vi.fn(async () => {
        attempts += 1;
        if (attempts === 1) {
          throw failure("MODEL_UNAVAILABLE", "error.model_service_unavailable");
        }
        return list([entry()]);
      }),
    });
    const { container, unmount } = mount(client);
    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="model-remedy"]')).not.toBeNull(),
    );

    const remedy = container.querySelector('[data-testid="model-remedy"]')!;
    expect(remedy.textContent).toContain("模型服务未连接");
    expect(remedy.textContent).toContain("重新检测");
    expect(container.querySelector('[data-action="download"]')).toBeNull();
    expect(remedy.textContent).not.toMatch(
      /MODEL_UNAVAILABLE|MODEL_SERVICE_UNAVAILABLE|error\.model_service_unavailable|Error:/,
    );

    container.querySelector<HTMLButtonElement>('[data-action="refresh"]')!.click();
    await vi.waitFor(() => expect(container.querySelector('[data-testid="model-row"]')).not.toBeNull());
    expect(container.querySelector('[data-testid="model-remedy"]')).toBeNull();
    unmount();
  });

  it("removes a ready model through the plan then the confirmation token", async () => {
    const client = fakeClient({
      list: vi.fn(async () => list([entry({ asset_id: "asset-1", installed_bytes: 10 })])),
    });
    const { container, unmount } = mount(client);
    await settled(container);
    container.querySelector<HTMLButtonElement>('[data-action="remove"]')!.click();
    await vi.waitFor(() => expect(client.remove).toHaveBeenCalledWith("asset-1"));
    unmount();
  });

  it("opens the license step instead of sending a download the backend must refuse", async () => {
    const client = fakeClient({
      list: vi.fn(async () => list([entry({ license: { ...LICENSE } })])),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    container.querySelector<HTMLButtonElement>('[data-action="download"]')!.click();
    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="model-license"]')).not.toBeNull(),
    );
    expect(client.download).not.toHaveBeenCalled();
    expect(container.textContent).not.toContain("本地模型不可用");
    unmount();
  });

  it("never offers a download for an entry with no remote source", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ catalog_id: "lama-onnx", name: "LaMa", size_bytes: 205_687_765, downloadable: false })]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const row = container.querySelector<HTMLElement>('[data-testid="model-row"]')!;
    expect(row.dataset["state"]).toBe("not_downloaded");
    expect(row.querySelector('[data-action="download"]')).toBeNull();
    expect(row.querySelector('[data-action="retry"]')).toBeNull();
    expect(row.textContent).toContain("没有下载来源");
    unmount();
  });

  it("keeps a row failure on its row instead of blaming the whole list", async () => {
    const paused = {
      phase: "paused" as const,
      operation_id: "op-1",
      bytes_done: 0,
      bytes_total: 100,
      file_index: null,
      file_count: null,
      partial_retained: true,
      queue_position: null,
      error_code: null,
      retryable: true,
      seq: 1,
    };
    const client = fakeClient({
      list: vi.fn(async () =>
        list([entry({ catalog_id: "broken", install: paused }), entry({ catalog_id: "fine" })]),
      ),
      resume: vi.fn(async () => {
        throw failure("MODEL_UNAVAILABLE", "error.model_operation");
      }),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    container
      .querySelector<HTMLButtonElement>(
        '[data-testid="model-row"][data-catalog-id="broken"] [data-action="resume"]',
      )!
      .click();
    await vi.waitFor(() =>
      expect(
        container.querySelector(
          '[data-testid="model-row"][data-catalog-id="broken"] [data-testid="model-remedy"]',
        ),
      ).not.toBeNull(),
    );
    const row = container.querySelector<HTMLElement>(
      '[data-testid="model-row"][data-catalog-id="broken"]',
    )!;
    expect(row.querySelector('[data-testid="model-remedy"]')!.textContent).toContain("操作未完成");
    expect(container.querySelector('[data-testid="models-section"]')!.textContent).not.toContain(
      "本地模型不可用",
    );
    unmount();
  });

  it("names a missing model backend instead of claiming no model is installed", async () => {
    const client = fakeClient({
      list: vi.fn(async () => {
        throw failure("MODEL_UNAVAILABLE", "error.model_service_unavailable");
      }),
    });
    const { container, unmount } = mount(client);
    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="model-remedy"]')).not.toBeNull(),
    );
    const text = container.querySelector('[data-testid="model-remedy"]')!.textContent ?? "";
    expect(text).toContain("模型服务未连接");
    expect(text).not.toContain("本地模型不可用");
    unmount();
  });
});

describe("capability checklist", () => {
  const installed = {
    phase: "installed" as const,
    operation_id: "op",
    bytes_done: 1,
    bytes_total: 1,
    file_index: null,
    file_count: null,
    partial_retained: false,
    queue_position: null,
    error_code: null,
    retryable: false,
    seq: 1,
  };

  it("derives feature rows from catalog roles and dependencies", () => {
    const features = projectCapabilities([
      entry({ catalog_id: "qwen3-4b-q4_k_m", name: "Qwen3 4B" }),
      entry({ catalog_id: "sensevoice-small-int8", name: "SenseVoice" }),
      entry({ catalog_id: "silero-vad-onnx", name: "Silero" }),
      entry({ catalog_id: "comic-text-detector-onnx", name: "Detector" }),
      entry({ catalog_id: "rapidocr-ppocrv5-onnx", name: "PP-OCR" }),
      entry({ catalog_id: "lama-onnx", name: "LaMA" }),
    ]);
    expect(features.map((feature) => feature.id)).toEqual([
      "translate",
      "speech_asr",
      "image_ocr",
    ]);
    expect(features.every((feature) => feature.status === "missing")).toBe(true);
    expect(features.find((feature) => feature.id === "speech_asr")!.installCatalogId).toBe(
      "sensevoice-small-int8",
    );
    expect(
      features
        .find((feature) => feature.id === "speech_asr")!
        .requirements.some((requirement) => requirement.id === "ffmpeg"),
    ).toBe(true);
  });

  it("offers RapidOCR and LaMA, not an installed OCR model with no runtime", () => {
    const image = projectCapabilities([
      entry({ catalog_id: "rapidocr-ppocrv5-onnx", name: "PP-OCR" }),
      entry({ catalog_id: "lama-onnx", name: "LaMA" }),
      entry({
        catalog_id: "manga-ocr-base",
        name: "Manga OCR",
        installed_bytes: 10,
        install: installed,
        downloadable: false,
        download_blocked: "runtime_missing",
        download_url: null,
      }),
    ]).find((feature) => feature.id === "image_ocr");
    expect(image?.installCatalogId).toBe("rapidocr-ppocrv5-onnx");
    expect(image?.requirements.map((item) => item.installCatalogId)).toEqual([
      "rapidocr-ppocrv5-onnx",
      "lama-onnx",
    ]);
  });

  it("marks speech ready only when ASR and its VAD dependency are installed", () => {
    const missingVad = projectCapabilities([
      entry({
        catalog_id: "sensevoice-small-int8",
        name: "SenseVoice",
        installed_bytes: 10,
        install: installed,
      }),
      entry({ catalog_id: "silero-vad-onnx", name: "Silero" }),
      entry({ catalog_id: "qwen3-4b-q4_k_m", name: "Qwen3 4B" }),
    ]);
    expect(missingVad.find((feature) => feature.id === "speech_asr")!.status).toBe("partial");

    const ready = projectCapabilities([
      entry({
        catalog_id: "sensevoice-small-int8",
        name: "SenseVoice",
        installed_bytes: 10,
        install: installed,
      }),
      entry({
        catalog_id: "silero-vad-onnx",
        name: "Silero",
        installed_bytes: 1,
        install: installed,
      }),
      entry({
        catalog_id: "qwen3-4b-q4_k_m",
        name: "Qwen3 4B",
        installed_bytes: 10,
        install: installed,
      }),
    ]);
    expect(ready.find((feature) => feature.id === "speech_asr")!.status).toBe("ready");
    expect(ready.find((feature) => feature.id === "translate")!.status).toBe("ready");
  });

  it("renders the checklist above the model rows with an install CTA", async () => {
    const client = fakeClient({
      list: vi.fn(async () =>
        list([
          entry({ catalog_id: "qwen3-4b-q4_k_m", name: "Qwen3 4B" }),
          entry({ catalog_id: "sensevoice-small-int8", name: "SenseVoice" }),
          entry({ catalog_id: "silero-vad-onnx", name: "Silero" }),
          entry({ catalog_id: "comic-text-detector-onnx", name: "Detector" }),
          entry({ catalog_id: "rapidocr-ppocrv5-onnx", name: "PP-OCR" }),
        ]),
      ),
    });
    const { container, unmount } = mount(client);
    await settled(container);

    const panel = container.querySelector('[data-testid="models-capabilities"]');
    expect(panel).not.toBeNull();
    expect(panel!.textContent).toContain("功能要靠对应模型才能跑");
    const cards = container.querySelectorAll('[data-testid="models-capability"]');
    expect(cards.length).toBe(3);
    const install = container.querySelector<HTMLButtonElement>(
      '[data-action="install_capability"][data-feature="translate"]',
    );
    expect(install).not.toBeNull();
    install!.click();
    await vi.waitFor(() => expect(client.download).toHaveBeenCalled());
    expect(client.download).toHaveBeenCalledWith(
      expect.objectContaining({ catalog_id: "qwen3-4b-q4_k_m" }),
    );
    unmount();
  });
});
