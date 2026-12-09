import { describe, expect, it, vi } from "vitest";

import { mountUpdateSection } from "../../src/features/preferences/update/section";
import { IpcCallError } from "../../src/ipc/envelope";
import type { UpdateClient, UpdateReport } from "../../src/ipc/update-client";
import { progressText } from "../../src/ipc/update-client";

const LATEST: UpdateReport = {
  current_version: "0.1.2",
  latest_version: "0.1.2",
  update_available: false,
  installable: true,
  install_block: null,
  release_url: "https://github.com/BanTanger/Transly/releases/tag/v0.1.2",
  published_at: "2026-12-08T02:00:00Z",
  notes: null,
};

const NEWER: UpdateReport = {
  ...LATEST,
  latest_version: "0.1.3",
  update_available: true,
  release_url: "https://github.com/BanTanger/Transly/releases/tag/v0.1.3",
  notes: "- launcher 底部提示",
};

function client(overrides: Partial<UpdateClient> = {}): UpdateClient {
  return {
    status: async () => ({ current_version: "0.1.2", has_token: false }),
    setToken: async () => ({ has_token: true }),
    clearToken: async () => ({ has_token: false }),
    check: async () => LATEST,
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

function query(root: HTMLElement, selector: string): HTMLElement {
  const node = root.querySelector<HTMLElement>(selector);
  if (node === null) throw new Error(`missing ${selector}`);
  return node;
}

describe("version update block", () => {
  it("shows the running version and never spends a check just by mounting", async () => {
    const check = vi.fn(async () => LATEST);
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({ status: async () => ({ current_version: "0.1.2", has_token: true }), check }),
    );

    await vi.waitFor(() => expect(query(root, '[data-testid="update-current"]').textContent).toBe("0.1.2"));
    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toBe(
        "已配置只读令牌，点「检查更新」读取最新版本。",
      ),
    );
    expect(check).not.toHaveBeenCalled();
    unmount();
  });

  it("saves a pasted read-only token without echoing it and reports a newer release", async () => {
    const setToken = vi.fn(async (_token: string) => ({ has_token: true }));
    const check = vi.fn(async () => NEWER);
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({ status: async () => ({ current_version: "0.1.2", has_token: false }), setToken, check }),
    );

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').dataset["state"]).toBe("idle"),
    );
    const input = query(root, '[data-testid="update-token"]') as HTMLInputElement;
    input.value = "ghp_read_only";
    query(root, '[data-testid="update-save"]').click();

    await vi.waitFor(() => expect(setToken).toHaveBeenCalledWith("ghp_read_only"));
    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toContain("有新版本 0.1.3"),
    );
    expect(check).toHaveBeenCalledTimes(1);
    expect(input.value).toBe("");
    expect(input.type).toBe("password");
    expect(query(root, ".prefs-update-notes").hidden).toBe(false);
    unmount();
  });

  it("stores one token when Enter fires again while the first write is pending", async () => {
    let release: (value: { has_token: boolean }) => void = () => {};
    const setToken = vi.fn(
      () => new Promise<{ has_token: boolean }>((resolve) => {
        release = resolve;
      }),
    );
    const check = vi.fn(async () => LATEST);
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({ status: async () => ({ current_version: "0.1.2", has_token: false }), setToken, check }),
    );

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').dataset["state"]).toBe("idle"),
    );
    const input = query(root, '[data-testid="update-token"]') as HTMLInputElement;
    input.value = "ghp_read_only";
    const enter = () =>
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    enter();
    enter();

    await vi.waitFor(() => expect(setToken).toHaveBeenCalledTimes(1));
    release({ has_token: true });
    await vi.waitFor(() => expect(check).toHaveBeenCalledTimes(1));
    expect(setToken).toHaveBeenCalledTimes(1);
    unmount();
  });

  it("installs the newer release in place and reports the restart", async () => {
    const install = vi.fn(async () => ({
      current_version: "0.1.2",
      installed_version: "0.1.3",
      backup: "backup-1",
      restarting: true,
    }));
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({
        status: async () => ({ current_version: "0.1.2", has_token: true }),
        check: async () => NEWER,
        install,
      }),
    );

    const checkButton = query(root, '[data-testid="update-check"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(checkButton.disabled).toBe(false));
    checkButton.click();
    const button = query(root, '[data-testid="update-install"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(button.hidden).toBe(false));
    button.click();

    await vi.waitFor(() => expect(install).toHaveBeenCalledTimes(1));
    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toContain(
        "已安装 0.1.3，正在重启",
      ),
    );
    unmount();
  });

  it("keeps the update button available when the install fails", async () => {
    const install = vi.fn(async () => {
      throw new IpcCallError({
        code: "STORAGE_ERROR",
        message_key: "update.backup_failed",
        retryable: false,
      });
    });
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({
        status: async () => ({ current_version: "0.1.2", has_token: true }),
        check: async () => NEWER,
        install,
      }),
    );

    const checkButton = query(root, '[data-testid="update-check"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(checkButton.disabled).toBe(false));
    checkButton.click();
    const button = query(root, '[data-testid="update-install"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(button.hidden).toBe(false));
    button.click();

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toContain(
        "更新前的本地备份失败",
      ),
    );
    expect(button.hidden).toBe(false);
    expect(button.disabled).toBe(false);
    unmount();
  });

  it("disables the install when this copy cannot replace itself", async () => {
    const install = vi.fn(async () => ({
      current_version: "0.1.2",
      installed_version: "0.1.3",
      backup: "backup-1",
      restarting: true,
    }));
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({
        status: async () => ({ current_version: "0.1.2", has_token: true }),
        check: async () => ({
          ...NEWER,
          installable: false,
          install_block: "update.translocated",
        }),
        install,
      }),
    );

    const checkButton = query(root, '[data-testid="update-check"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(checkButton.disabled).toBe(false));
    checkButton.click();
    const button = query(root, '[data-testid="update-install"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(button.hidden).toBe(false));
    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toContain("只读副本"),
    );
    expect(button.disabled).toBe(true);

    button.click();
    expect(install).not.toHaveBeenCalled();
    unmount();
  });

  it("reports download bytes so a slow install is visibly progressing", () => {
    expect(progressText({ stage: "download", received: 0, total: 0 })).toBe("正在下载安装包…");
    expect(
      progressText({
        stage: "download",
        received: 90 * 1024 * 1024,
        total: 180 * 1024 * 1024,
      }),
    ).toContain("50%");
    expect(progressText({ stage: "verify", received: 0, total: 0 })).toBe("正在校验安装包…");
    expect(progressText({ stage: "backup", received: 0, total: 0 })).toBe("正在备份本地数据…");
    expect(progressText({ stage: "install", received: 0, total: 0 })).toBe("正在替换应用…");
  });

  it("names a token that cannot read Releases instead of a generic failure", async () => {
    const check = vi.fn(async () => {
      throw new IpcCallError({
        code: "PERMISSION_DENIED",
        message_key: "update.token_invalid",
        retryable: false,
      });
    });
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({ status: async () => ({ current_version: "0.1.2", has_token: true }), check }),
    );

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').dataset["state"]).toBe("idle"),
    );
    query(root, '[data-testid="update-check"]').click();

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-status"]').textContent).toContain(
        "Contents: Read",
      ),
    );
    expect(query(root, '[data-testid="update-status"]').dataset["state"]).toBe("error");
    unmount();
  });

  it("disables checking after the token is cleared", async () => {
    const clearToken = vi.fn(async () => ({ has_token: false }));
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({ status: async () => ({ current_version: "0.1.2", has_token: true }), clearToken }),
    );

    await vi.waitFor(() =>
      expect(query(root, '[data-testid="update-clear"]').hidden).toBe(false),
    );
    query(root, '[data-testid="update-clear"]').click();

    await vi.waitFor(() => expect(clearToken).toHaveBeenCalledTimes(1));
    expect(query(root, '[data-testid="update-clear"]').hidden).toBe(true);
    expect((query(root, '[data-testid="update-check"]') as HTMLButtonElement).disabled).toBe(true);
    expect(query(root, '[data-testid="update-status"]').textContent).toBe(
      "已清除令牌，更新检查停止。",
    );
    unmount();
  });

  it("renders release notes as a heading and list instead of raw markdown", async () => {
    const root = document.createElement("div");
    const unmount = mountUpdateSection(
      root,
      client({
        status: async () => ({ current_version: "0.1.2", has_token: true }),
        check: async () => ({
          ...NEWER,
          notes: "## 标题\n- 条目",
        }),
      }),
    );

    const checkButton = query(root, '[data-testid="update-check"]') as HTMLButtonElement;
    await vi.waitFor(() => expect(checkButton.disabled).toBe(false));
    checkButton.click();

    await vi.waitFor(() => expect(query(root, ".prefs-update-notes").hidden).toBe(false));
    const notes = query(root, ".prefs-update-notes");
    expect(notes.querySelector("h4") ?? notes.querySelector("h5")).not.toBeNull();
    expect(notes.querySelector("ul li")?.textContent).toBe("条目");
    expect(notes.textContent).not.toContain("##");
    expect(notes.textContent).not.toContain("- 条目");
    unmount();
  });
});
