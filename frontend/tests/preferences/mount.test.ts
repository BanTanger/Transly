import { describe, expect, it, vi } from "vitest";

import { mountPreferences } from "../../src/features/preferences/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { Settings } from "../../src/generated/types";
import type { SettingsClient } from "../../src/ipc/settings-client";
import { defaultSettings } from "../contracts/default-settings.generated";

function context(
  get: SettingsClient["get"],
  set: SettingsClient["set"],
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
  };
}

describe("preferences surface", () => {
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
