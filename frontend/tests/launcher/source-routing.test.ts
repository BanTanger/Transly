import { afterEach, expect, it, vi } from "vitest";

import { mountLauncher } from "../../src/features/launcher/mount";
import { createIpc } from "../../src/ipc/adapter";
import { failure, ok } from "../../src/ipc/envelope";
import { createProviderClient } from "../../src/ipc/provider-client";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { createSourceClient } from "../../src/ipc/source-client";
import { invokeCommand } from "../../src/ipc/tauri-invoke";
import { defaultSettings } from "../contracts/default-settings.generated";
import { FakeTransport } from "../ipc/fake-transport";
import { makeJobSummary } from "../ipc/fixtures";

vi.mock("../../src/ipc/tauri-invoke", () => ({ invokeCommand: vi.fn() }));
const drag = vi.hoisted(() => ({ drop: null as null | ((paths: string[]) => void) }));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    async onDragDropEvent(handler: (event: { payload: { type: string; paths: string[] } }) => void) {
      drag.drop = (paths) => handler({ payload: { type: "drop", paths } });
      return () => { drag.drop = null; };
    },
  }),
}));

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  vi.clearAllMocks();
});

function mount() {
  const root = document.createElement("div");
  const transport = new FakeTransport();
  transport.on("list_jobs", () => ok({ items: [], next_cursor: null }));
  transport.on("settings_get", () => ok(defaultSettings));
  transport.on("provider_list", () => ok({ items: [], default_profile_id: null }));
  const openPreferences = vi.fn(async () => {});
  dispose = mountLauncher({
    root, windowLabel: "launcher", title: "Transly", openPreferences,
    ipc: createIpc(transport), settings: createSettingsClient(transport),
    providers: createProviderClient(transport), sources: createSourceClient(transport),
  });
  function byId<T extends HTMLElement>(id: string): T {
    const node = root.querySelector<T>(`[data-testid="${id}"]`);
    if (!node) throw new Error(`Missing ${id}`);
    return node;
  }
  return { root, transport, openPreferences, byId };
}

it.each(["notes.txt", "download.dat", "file"])('names the supported formats when %s is not an image', async (name) => {
  const { root, transport } = mount();
  transport.on("create_image_job", () => failure("INVALID_ARGUMENT", "image.format"));
  await expect.poll(() => drag.drop).not.toBeNull();
  drag.drop?.([`/tmp/${name}`]);
  await expect.poll(() => root.querySelector(".launcher-error")?.textContent)
    .toBe(`不支持「${name}」。支持 SRT、音频、视频、图片或 PDF。`);
  expect(transport.commands()).not.toContain("desktop_subscribe");
});

it.each(["video", "web"])('previews a redirected MP4 and honors a %s selection', async (selection) => {
  const { byId, transport } = mount();
  const url = "https://example.com/post.png?token=fixture";
  transport.on("resolve_link_preview", () => ok({
    target: "video", final_url: "https://cdn.example.com/stream", content_type: "video/mp4", sniffed_format: "mp4",
  }));
  const job = makeJobSummary({ document_id: null, pipeline: selection === "video" ? "video_link" : "web_link" });
  transport.on("create_job", () => ok(job));
  transport.on("create_web_job", () => ok(job));
  transport.on("desktop_subscribe", () => ok({ snapshot: job, subscription_id: "sub-1", event_seq: job.event_seq }));
  byId<HTMLTextAreaElement>("launcher-text").value = url;
  byId("launcher-run").click();
  const select = byId<HTMLSelectElement>("link-target");
  await expect.poll(() => select.value).toBe("video");
  expect(byId("link-preview").hidden).toBe(false);
  expect(byId("link-preview").textContent).toContain("识别为视频");
  expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
  select.value = selection;
  byId("link-confirm").click();
  const command = selection === "video" ? "create_job" : "create_web_job";
  await expect.poll(() => transport.commands().filter((name) => name.startsWith("create_"))).toEqual([command]);
  const preview = transport.calls.filter((call) => call.command === "resolve_link_preview");
  expect(preview).toHaveLength(1);
  const args = transport.calls.find((call) => call.command === command)?.args;
  expect(args?.["client_request_id"]).toBe(preview[0]?.args["client_request_id"]);
  if (selection === "video") expect(args?.["input_ref"]).toMatchObject({ url, media_path: null });
  else expect(args?.["url"]).toBe(url);
});

it.each(["home", "link"])("offers a hint in %s only after an unavailable probe and honors the selection", async (mode) => {
  const { byId, transport } = mount();
  if (mode === "link") {
    byId("mode-link").click();
    byId("workspace-new").click();
  }
  const url = "https://example.com/stream.mp4?token=fixture";
  const job = makeJobSummary({ document_id: null, pipeline: "web_link" });
  transport.on("resolve_link_preview", () => failure("SOURCE_UNAVAILABLE", "error.source_unavailable"));
  transport.on("create_web_job", () => ok(job));
  transport.on("desktop_subscribe", () => ok({ snapshot: job, subscription_id: "sub-1", event_seq: job.event_seq }));
  const input = byId<HTMLInputElement | HTMLTextAreaElement>(mode === "link" ? "link-url" : "launcher-text");
  input.value = url;
  byId(mode === "link" ? "link-run" : "launcher-run").click();
  const preview = byId("link-preview");
  await expect.poll(() => preview.textContent).toContain("未能读取链接，请选择处理方式");
  expect(preview.closest("[hidden]")).toBeNull();
  const select = byId<HTMLSelectElement>("link-target");
  expect(select.value).toBe("video");
  expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
  select.value = "web";
  byId("link-confirm").click();
  await expect.poll(() => transport.commands().filter((name) => name.startsWith("create_"))).toEqual(["create_web_job"]);
  const probes = transport.calls.filter((call) => call.command === "resolve_link_preview");
  expect(probes).toHaveLength(1);
  expect(transport.calls.find((call) => call.command === "create_web_job")?.args).toMatchObject({
    url, client_request_id: probes[0]?.args["client_request_id"],
  });
});

it("discards an explicit fallback on edit and does not offer it for a non-public redirect", async () => {
  const { byId, transport } = mount();
  byId("mode-link").click();
  byId("workspace-new").click();
  const input = byId<HTMLInputElement>("link-url");
  input.value = "https://example.com/photo.png";
  transport.on("resolve_link_preview", () => failure("SOURCE_UNAVAILABLE", "error.source_unavailable"));
  byId("link-run").click();
  await expect.poll(() => byId("link-confirm").closest("[hidden]")).toBeNull();
  expect(byId<HTMLSelectElement>("link-target").value).toBe("image");
  input.value = "https://example.com/redirect";
  input.dispatchEvent(new Event("input"));
  expect(byId("link-preview").hidden).toBe(true);
  transport.on("resolve_link_preview", () => failure("INVALID_ARGUMENT", "image_path"));
  byId("link-run").click();
  await expect.poll(() => byId("link-error").textContent).toContain("公开访问");
  expect(byId("link-preview").hidden).toBe(true);
  expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
});

it("ignores an explicit probe if the link was edited and restored while waiting", async () => {
  const { byId, transport } = mount();
  byId("mode-link").click();
  byId("workspace-new").click();
  const input = byId<HTMLInputElement>("link-url");
  const url = "https://example.com/page";
  input.value = url;
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => { finish = resolve; });
  transport.on("resolve_link_preview", async () => {
    await pending;
    return ok({ target: "web", final_url: url });
  });
  const run = byId<HTMLButtonElement>("link-run");
  run.click();
  input.value = "https://example.com/changed";
  input.dispatchEvent(new Event("input"));
  input.value = url;
  input.dispatchEvent(new Event("input"));
  finish();
  await expect.poll(() => run.disabled).toBe(false);
  expect(byId("link-preview").hidden).toBe(true);
  expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
});

it("invalidates a preview on edit and refuses a non-public redirect", async () => {
  const { byId, transport, root } = mount();
  transport.on("resolve_link_preview", () => ok({ target: "image", final_url: "https://example.com/file" }));
  const input = byId<HTMLTextAreaElement>("launcher-text");
  input.value = "https://example.com/file";
  byId("launcher-run").click();
  await expect.poll(() => byId<HTMLButtonElement>("link-confirm").disabled).toBe(false);
  expect(byId("link-preview").hidden).toBe(false);
  input.value = "https://example.com/redirect";
  input.dispatchEvent(new Event("input"));
  expect(byId("link-preview").hidden).toBe(true);
  transport.on("resolve_link_preview", () => failure("INVALID_ARGUMENT", "image_path"));
  byId("launcher-run").click();
  await expect.poll(() => root.querySelector(".launcher-error")?.textContent).toContain("公开访问");
  expect(transport.commands().filter((name) => name.startsWith("create_"))).toEqual([]);
});

it("confirms model trash cleanup and uses a native directory grant for migration", async () => {
  const { byId, transport, openPreferences } = mount();
  const job = makeJobSummary({
    document_id: null, state: "interrupted",
    error: {
      code: "MODEL_UNAVAILABLE", domain: null, domain_code: null, message_key: "model.disk_full",
      stage: "translate", retryable: true,
      details: {
        component: "fixture", asset_id: null, segment_id: null, model_download: null,
        model_install_error: {
          action_ids: ["model.cleanup", "model.choose_root"], code: "DISK_FULL", dependency: null,
          diagnostic_id: "disk-1", message_key: "model.disk_full", retryable: true,
        },
      },
    },
  });
  transport.on("create_text_job", () => ok(job));
  transport.on("desktop_subscribe", () => ok({ snapshot: job, subscription_id: "sub-1", event_seq: job.event_seq }));
  transport.on("models_cleanup_plan", () => ok({ files: ["trash"], bytes: 123, confirmation_token: "plan-1" }));
  transport.on("models_cleanup", () => ok({ files_removed: 1, bytes_removed: 123 }));
  transport.on("models_migrate_root", () => ok({}));
  byId<HTMLTextAreaElement>("launcher-text").value = "text";
  byId("launcher-run").click();
  const detail = byId("job-error-detail");
  const button = (name: string) => Array.from(detail.querySelectorAll("button")).find((item) => item.textContent === name);
  await expect.poll(() => detail.textContent).toContain("磁盘空间不足");
  expect(detail.hidden).toBe(false);
  button("清理空间")?.click();
  await expect.poll(() => detail.textContent).toContain("123 字节");
  expect(transport.commands()).not.toContain("models_cleanup");
  button("确认清理")?.click();
  await expect.poll(() => detail.textContent).toContain("已清理模型回收站");
  expect(transport.calls.find((call) => call.command === "models_cleanup")?.args).toEqual({ confirmation_token: "plan-1" });
  vi.mocked(invokeCommand).mockResolvedValueOnce(null).mockResolvedValueOnce({ scope_id: "scope", handle: "grant" });
  button("更换目录")?.click();
  await expect.poll(() => detail.textContent).toContain("已取消选择目录");
  expect(transport.commands()).not.toContain("models_migrate_root");
  button("更换目录")?.click();
  await expect.poll(() => detail.textContent).toContain("已更换模型目录");
  expect(invokeCommand).toHaveBeenCalledWith("desktop_pick_model_root");
  expect(transport.calls.find((call) => call.command === "models_migrate_root")?.args).toEqual({
    scope_id: "scope", handle: "grant", intent_key: expect.any(String),
  });
  expect(openPreferences).not.toHaveBeenCalled();
});
