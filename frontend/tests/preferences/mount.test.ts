import { describe, expect, it, vi } from "vitest";

import { mountPreferences } from "../../src/features/preferences/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { Settings } from "../../src/generated/types";
import type { SettingsClient } from "../../src/ipc/settings-client";
import { defaultSettings } from "../contracts/default-settings.generated";
import type { UpdateClient } from "../../src/ipc/update-client";

function context(
  get: SettingsClient["get"],
  set: SettingsClient["set"],
  update?: UpdateClient,
): MountContext {
  const ipc = {
    call: async () => {
      throw new Error("unused");
    },
    subscribe: () => {
      throw new Error("unused");
    },
  };
  const settings: SettingsClient = { get, set, reset: async () => defaultSettings };
  const unused = async (): Promise<never> => {
    throw new Error("unused");
  };
  const providers = {
    list: async () => ({ items: [], default_profile_id: null }),
    get: unused,
    upsert: unused,
    setSecret: unused,
    clearSecret: unused,
    test: unused,
  };
  return {
    root: document.createElement("div"),
    ipc,
    settings,
    providers,
    openPreferences: async () => {},
    windowLabel: "preferences",
    title: "Transly",
    ...(update === undefined ? {} : { update }),
  };
}

describe("preferences surface", () => {
  it("opens the requested repair section without changing consent", async () => {
    const set = vi.fn(async (value: Settings) => value);
    const ctx = context(async () => defaultSettings, set);
    window.localStorage.setItem("transly.preferences.target", "providers");
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelector('[data-testid="cloud-toggle"]')).not.toBeNull());
    expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("语言");
    window.localStorage.setItem("transly.preferences.target", "models");
    window.dispatchEvent(new Event("storage"));
    expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("通用");
    expect(set).not.toHaveBeenCalled();
    unmount();
  });

  it("renders five categories and six theme swatches, then unmounts cleanly", async () => {
    const ctx = context(
      async () => defaultSettings,
      async (value) => value,
    );
    const unmount = mountPreferences(ctx);

    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5),
    );
    expect(ctx.root.querySelectorAll(".theme-swatch")).toHaveLength(6);
    expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("通用");

    unmount();
    expect(ctx.root.childElementCount).toBe(0);
  });

  it("applies a theme immediately and persists the full settings", async () => {
    const set = vi.fn(async (value: Settings) => value);
    const ctx = context(async () => defaultSettings, set);
    const unmount = mountPreferences(ctx);

    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".theme-swatch")).toHaveLength(6),
    );
    ctx.root
      .querySelector<HTMLButtonElement>('.theme-swatch[data-theme="liquid"]')!
      .click();

    await vi.waitFor(() => expect(document.documentElement.dataset.theme).toBe("liquid"));
    expect(set).toHaveBeenCalledTimes(1);
    expect(set.mock.calls[0]![0]!.theme).toBe("liquid");

    unmount();
  });

  it("shows the version block in 通用 when the update client is wired", async () => {
    const update: UpdateClient = {
      status: async () => ({ current_version: "0.1.2", has_token: false }),
      setToken: async () => ({ has_token: true }),
      clearToken: async () => ({ has_token: false }),
      check: async () => {
        throw new Error("no token, no check");
      },
      install: async () => {
        throw new Error("no token, no install");
      },
      openRelease: async () => {},
    };
    const ctx = context(
      async () => defaultSettings,
      async (value) => value,
      update,
    );
    const unmount = mountPreferences(ctx);

    await vi.waitFor(() =>
      expect(ctx.root.querySelector('[data-testid="update-current"]')?.textContent).toBe("0.1.2"),
    );
    expect(ctx.root.querySelector(".prefs-update .prefs-section-title")?.textContent).toBe(
      "版本更新",
    );
    unmount();
  });

  it("switches the visible category title", async () => {
    const ctx = context(
      async () => defaultSettings,
      async (value) => value,
    );
    const unmount = mountPreferences(ctx);

    await vi.waitFor(() =>
      expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("通用"),
    );
    ctx.root.querySelector<HTMLButtonElement>('[data-category="capture"]')!.click();
    expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("捕获");

    unmount();
  });
});
