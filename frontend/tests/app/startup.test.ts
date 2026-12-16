import { afterEach, describe, expect, it, vi } from "vitest";

import { startHost } from "../../src/app/host";
import { MountRegistry } from "../../src/app/mount-registry";
import { invokeCommand } from "../../src/ipc/tauri-invoke";

vi.mock("../../src/ipc/tauri-invoke", () => ({ invokeCommand: vi.fn(), Channel: class {} }));

const invoke = vi.mocked(invokeCommand);
const unavailable = { kind: "unavailable", message_key: "startup.engine_timeout", retries_left: 2 };

function launch() {
  const root = document.createElement("div");
  document.body.append(root);
  const registry = new MountRegistry();
  const mount = vi.spyOn(registry, "mountAll").mockImplementation(() => {});
  const done = startHost(root, registry);
  return { root, registry, mount, done };
}

afterEach(() => {
  invoke.mockReset();
  vi.restoreAllMocks();
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe("desktop startup", () => {
  it("shows a reason, allows diagnostics, and mounts only after a single successful retry", async () => {
    vi.useFakeTimers();
    invoke.mockResolvedValueOnce(unavailable)
      .mockResolvedValueOnce({ schema_version: 1, ok: true, data: null })
      .mockResolvedValueOnce({ kind: "starting" })
      .mockResolvedValueOnce({ kind: "ready" });
    const { root, registry, mount, done } = launch();
    await vi.advanceTimersByTimeAsync(0);
    expect(registry.ids()).toEqual([]);
    expect(root.textContent).toContain("引擎启动超时");
    root.querySelector("button")?.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(invoke).toHaveBeenCalledWith("desktop_reveal_logs", {});
    const retry = root.querySelector<HTMLButtonElement>(".host-retry");
    expect(retry?.textContent).toBe("重试");
    retry?.click();
    retry?.click();
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("正在启动");
    expect(mount).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(250);
    const handle = await done;
    expect(handle.status).toBe("ready");
    expect(registry.ids()).toEqual(["launcher", "speech"]);
    expect(mount).toHaveBeenCalledTimes(1);
    expect(root.querySelector(".host-shell")).toBeNull();
    expect(invoke.mock.calls.map(([command]) => command)).toEqual([
      "ui_status", "desktop_reveal_logs", "engine_retry", "ui_status",
    ]);
    handle.unmount();
  });

  it("stops at the backend limit and keeps log failures visible", async () => {
    invoke.mockResolvedValueOnce({ ...unavailable, retries_left: 0 })
      .mockRejectedValueOnce(new Error("/private/log/path"));
    const { root, registry, done } = launch();
    expect((await done).status).toBe("unavailable");
    expect(registry.ids()).toEqual([]);
    expect(root.textContent).toContain("已达到重试上限");
    expect(root.querySelector(".host-retry")).toBeNull();
    root.querySelector("button")?.click();
    await vi.waitFor(() => expect(root.textContent).toContain("无法打开日志文件夹"));
    expect(root.textContent).not.toContain("/private");
    expect(invoke).toHaveBeenCalledTimes(2);
  });

  it("rechecks a lost status without starting a second engine", async () => {
    invoke.mockRejectedValueOnce(new Error("/private/engine/path"))
      .mockResolvedValueOnce({ kind: "ready" });
    const { root, done } = launch();
    await vi.waitFor(() => expect(root.textContent).toContain("无法连接"));
    expect(root.textContent).not.toContain("/private");
    root.querySelector<HTMLButtonElement>(".host-retry")?.click();
    const handle = await done;
    expect(invoke.mock.calls.map(([command]) => command)).toEqual(["ui_status", "ui_status"]);
    handle.unmount();
  });

  it("stops after two disconnected status rechecks and leaves diagnostics available", async () => {
    vi.useFakeTimers();
    invoke.mockRejectedValue(new Error("/private/engine/path"));
    const { root, mount, done } = launch();
    await vi.advanceTimersByTimeAsync(0);
    for (let attempt = 0; attempt < 2; attempt++) {
      root.querySelector<HTMLButtonElement>(".host-retry")?.click();
      await vi.advanceTimersByTimeAsync(0);
    }
    expect(root.querySelector(".host-retry")).toBeNull();
    expect(root.textContent).toContain("已达到重试上限");
    expect(root.textContent).not.toContain("/private");
    expect((await done).status).toBe("unavailable");
    expect(mount).not.toHaveBeenCalled();
    expect(invoke.mock.calls.map(([command]) => command)).toEqual(["ui_status", "ui_status", "ui_status"]);
    invoke.mockResolvedValueOnce({ schema_version: 1, ok: true, data: null });
    root.querySelector("button")?.click();
    expect(invoke).toHaveBeenLastCalledWith("desktop_reveal_logs", {});
  });

  it("checks status after a lost engine retry reply without replaying the start", async () => {
    vi.useFakeTimers();
    invoke.mockResolvedValueOnce(unavailable)
      .mockRejectedValueOnce(new Error("lost retry reply"))
      .mockRejectedValueOnce(new Error("lost status reply"))
      .mockResolvedValueOnce({ kind: "ready" });
    const { root, mount, done } = launch();
    await vi.advanceTimersByTimeAsync(0);
    for (let click = 0; click < 3; click++) {
      root.querySelector<HTMLButtonElement>(".host-retry")?.click();
      await vi.advanceTimersByTimeAsync(0);
    }
    expect(invoke.mock.calls.map(([command]) => command)).toEqual([
      "ui_status", "engine_retry", "ui_status", "ui_status",
    ]);
    const handle = await done;
    expect(handle.status).toBe("ready");
    expect(mount).toHaveBeenCalledTimes(1);
    handle.unmount();
  });
});
