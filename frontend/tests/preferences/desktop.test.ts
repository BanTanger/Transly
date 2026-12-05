import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { mountPreferences } from "../../src/features/preferences/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { Settings, Theme } from "../../src/generated/types";
import { IpcCallError } from "../../src/ipc/envelope";
import type { DesktopClient } from "../../src/ipc/desktop-client";
import type { SettingsClient } from "../../src/ipc/settings-client";
import { THEMES } from "../../src/features/preferences/desktop/theme";
import { defaultSettings } from "../contracts/default-settings.generated";

const SIX_THEMES: readonly Theme[] = ["quiet", "liquid", "paper", "swiss", "terminal", "bento"];

function failure(code: string, messageKey: string): IpcCallError {
  return new IpcCallError({ code: code as never, message_key: messageKey as never, retryable: false });
}

function fakeDesktop(overrides: Partial<DesktopClient> = {}): DesktopClient {
  return {
    sync: vi.fn(async () => ({ floating_ball: false, auto_selection: false })),
    trayStatus: vi.fn(async () => ({ available: true, message_key: null })),
    openPrivacy: vi.fn(async () => {}),
    showLauncher: vi.fn(async () => {}),
    showBallMenu: vi.fn(async () => {}),
    saveBallPosition: vi.fn(async () => {}),
    state: vi.fn(async () => ({
      permissions: {},
      shortcuts: {
        launcher: defaultSettings.desktop.shortcuts.launcher,
        selection: defaultSettings.desktop.shortcuts.selection,
        screenshot: null,
        speech: null,
      },
    })),
    ...overrides,
  };
}

function context(options: {
  get?: SettingsClient["get"];
  set?: SettingsClient["set"];
  desktop?: DesktopClient;
}): MountContext {
  const called: string[] = [];
  const ipc = {
    call: async (command: string) => {
      called.push(command);
      throw new Error("unused");
    },
    subscribe: () => {
      throw new Error("unused");
    },
  };
  const unused = async (): Promise<never> => {
    throw new Error("unused");
  };
  const settings: SettingsClient = {
    get: options.get ?? (async () => defaultSettings),
    set: options.set ?? (async (value) => value),
    reset: async () => defaultSettings,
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
    desktop: options.desktop ?? fakeDesktop(),
    // Expose the recorded commands through a symbol-free property for asserts.
    ...({ recorded: called } as object),
  } as MountContext;
}

function recorded(context: MountContext): string[] {
  return (context as unknown as { recorded: string[] }).recorded;
}

function category(ctx: MountContext, id: string): void {
  ctx.root.querySelector<HTMLButtonElement>(`[data-category="${id}"]`)!.click();
}

afterEach(() => {
  delete document.documentElement.dataset["theme"];
  delete document.documentElement.dataset["motion"];
  vi.restoreAllMocks();
});

describe("six themes", () => {
  it("offers exactly the six ids, defaults to quiet and has no light/dark switch", async () => {
    const ctx = context({});
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelectorAll(".theme-swatch")).toHaveLength(6));

    expect(THEMES.map((theme) => theme.id)).toEqual([...SIX_THEMES]);
    expect(document.documentElement.dataset["theme"]).toBe("quiet");
    expect(ctx.root.querySelector("[data-theme-mode]")).toBeNull();
    expect(ctx.root.querySelector('[class*="dark"], [class*="light"]')).toBeNull();
    unmount();
  });

  it("switches through all six without losing the category, a toggle or focus order", async () => {
    let current: Settings = structuredClone(defaultSettings);
    const set = vi.fn(async (value: Settings) => {
      current = value;
      return value;
    });
    const ctx = context({ get: async () => current, set });
    document.body.append(ctx.root);
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelectorAll(".theme-swatch")).toHaveLength(6));

    // A live Job marker outside the preferences surface must survive every
    // theme switch untouched: theming is one attribute, not a re-mount.
    const job = document.createElement("div");
    job.dataset["jobState"] = "running";
    document.body.append(job);
    const caret = document.createElement("input");
    caret.value = "正在翻译的草稿";
    document.body.append(caret);

    // Turn a capture toggle on, then switch theme from general.
    category(ctx, "capture");
    ctx.root.querySelector<HTMLInputElement>('[data-focus-key="auto-selection"]')!.click();
    await vi.waitFor(() => expect(current.desktop.auto_selection_enabled).toBe(true));
    category(ctx, "general");

    const order = [...ctx.root.querySelectorAll(".prefs-category")].map((node) => node.textContent);
    for (const theme of SIX_THEMES) {
      const swatch = ctx.root.querySelector<HTMLButtonElement>(`.theme-swatch[data-theme="${theme}"]`)!;
      swatch.focus();
      swatch.click();
      await vi.waitFor(() => expect(document.documentElement.dataset["theme"]).toBe(theme));
      expect((document.activeElement as HTMLElement).dataset["theme"]).toBe(theme);
      expect(ctx.root.querySelector(".prefs-title")?.textContent).toBe("通用");
      expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5);
      expect([...ctx.root.querySelectorAll(".prefs-category")].map((node) => node.textContent)).toEqual(order);
      expect(job.dataset["jobState"]).toBe("running");
      expect(caret.value).toBe("正在翻译的草稿");
    }

    category(ctx, "capture");
    expect(
      ctx.root.querySelector<HTMLInputElement>('[data-focus-key="auto-selection"]')!.checked,
    ).toBe(true);
    // No job command was ever issued by a settings write.
    expect(recorded(ctx).filter((command) => command.includes("job"))).toEqual([]);

    unmount();
    ctx.root.remove();
    job.remove();
    caret.remove();
  });

  it("ships no hardcoded colour outside the token file", () => {
    const files = [
      "src/features/preferences/preferences.css",
      "src/features/preferences/providers/providers.css",
      "src/features/preferences/models/models.css",
      "src/features/preferences/desktop/ball.css",
      "src/styles/shell.css",
    ];
    for (const file of files) {
      const css = readFileSync(resolve(process.cwd(), file), "utf8");
      expect(css, file).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
      expect(css, file).not.toMatch(/rgba?\(/);
    }

    const tokens = readFileSync(resolve(process.cwd(), "src/styles/tokens.css"), "utf8");
    const themeBlocks = [...tokens.matchAll(/\[data-theme="([a-z]+)"\]/g)].map((match) => match[1]);
    expect(themeBlocks).toEqual([...SIX_THEMES]);
    // Themes are an explicit choice; the system colour scheme never overrides
    // them, so there is no light/dark switch anywhere in the token file.
    expect(tokens).not.toMatch(/prefers-color-scheme/);
  });
});

describe("reduced motion", () => {
  it("marks the document reduced when the system asks for it and follows changes", async () => {
    let matches = true;
    const listeners: ((event: { matches: boolean }) => void)[] = [];
    const matchMedia = vi.fn(() => ({
      matches,
      addEventListener: (_: string, listener: (event: { matches: boolean }) => void) => {
        listeners.push(listener);
      },
      removeEventListener: () => {},
    }));
    vi.stubGlobal("matchMedia", matchMedia);
    const ctx = context({});
    const unmount = mountPreferences(ctx);

    expect(document.documentElement.dataset["motion"]).toBe("reduced");
    matches = false;
    for (const listener of listeners) listener({ matches: false });
    expect(document.documentElement.dataset["motion"]).toBe("full");

    const tokens = readFileSync(resolve(process.cwd(), "src/styles/tokens.css"), "utf8");
    expect(tokens).toMatch(/@media \(prefers-reduced-motion: reduce\)/);
    expect(tokens).toMatch(/--dur-enter: 0ms/);

    unmount();
    vi.unstubAllGlobals();
  });
});

describe("desktop resident entry", () => {
  it("shows the tray failure entry instead of hiding the window", async () => {
    const desktop = fakeDesktop({
      trayStatus: vi.fn(async () => ({
        available: false,
        message_key: "desktop.tray_unavailable",
      })),
    });
    const ctx = context({ desktop });
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5),
    );
    category(ctx, "capture");
    await vi.waitFor(() =>
      expect(ctx.root.querySelector('[data-testid="tray-unavailable"]')).not.toBeNull(),
    );
    expect(ctx.root.textContent).toContain("关闭主窗口将退出");
    unmount();
  });

  it("turning the floating ball off only writes settings and syncs the window", async () => {
    let current: Settings = structuredClone(defaultSettings);
    current.desktop.floating_ball.enabled = true;
    const set = vi.fn(async (value: Settings) => {
      current = value;
      return value;
    });
    const desktop = fakeDesktop();
    const ctx = context({ get: async () => current, set, desktop });
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5));
    category(ctx, "capture");

    const ball = ctx.root.querySelector<HTMLInputElement>('[data-focus-key="floating-ball"]')!;
    expect(ball.checked).toBe(true);
    ball.click();
    await vi.waitFor(() => expect(current.desktop.floating_ball.enabled).toBe(false));
    expect(desktop.sync).toHaveBeenCalledTimes(1);
    expect(recorded(ctx).filter((command) => command.includes("job"))).toEqual([]);
    unmount();
  });

  it("refuses an invalid shortcut locally and keeps a conflict inline", async () => {
    const set = vi.fn(async (value: Settings) => value);
    set.mockRejectedValueOnce(failure("INVALID_ARGUMENT", "capture.hotkey_conflict"));
    const ctx = context({ set });
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5));
    category(ctx, "shortcuts");

    const input = ctx.root.querySelector<HTMLInputElement>('[data-focus-key="shortcut-launcher"]')!;
    input.value = "not a shortcut";
    input.dispatchEvent(new Event("change"));
    expect(set).not.toHaveBeenCalled();
    expect(ctx.root.querySelector('[data-testid="shortcut-hint-launcher"]')?.textContent).toContain(
      "格式无效",
    );

    input.value = "CmdOrCtrl+Shift+K";
    input.dispatchEvent(new Event("change"));
    await vi.waitFor(() =>
      expect(ctx.root.querySelector('[data-testid="prefs-inline-error"]')).not.toBeNull(),
    );
    expect(ctx.root.textContent).toContain("快捷键冲突");
    expect(ctx.root.textContent).toContain("保留原来的绑定");
    // The canonical value is still what the editor shows.
    expect(
      ctx.root.querySelector<HTMLInputElement>('[data-focus-key="shortcut-launcher"]')!.value,
    ).toBe(defaultSettings.desktop.shortcuts.launcher);

    unmount();
  });

  it("renders an invalid setting as a persistent inline remedy, not a raw exception", async () => {
    const set = vi.fn(async (value: Settings) => value);
    set.mockRejectedValueOnce(failure("INVALID_ARGUMENT", "settings.invalid"));
    const ctx = context({ set });
    const unmount = mountPreferences(ctx);
    await vi.waitFor(() => expect(ctx.root.querySelectorAll(".prefs-category")).toHaveLength(5));
    category(ctx, "output");

    const quality = ctx.root.querySelector<HTMLSelectElement>('[data-focus-key="quality"]')!;
    quality.value = "refined";
    quality.dispatchEvent(new Event("change"));

    await vi.waitFor(() =>
      expect(ctx.root.querySelector('[data-testid="prefs-inline-error"]')).not.toBeNull(),
    );
    const text = ctx.root.querySelector('[data-testid="prefs-inline-error"]')!.textContent ?? "";
    expect(text).toContain("设置未通过校验");
    expect(text).not.toMatch(/Error:|INVALID_ARGUMENT|settings\.invalid|\/Users\/|sk-/);
    // The form is rebuilt from the canonical row; the old node is replaced.
    expect(
      ctx.root.querySelector<HTMLSelectElement>('[data-focus-key="quality"]')!.value,
    ).toBe("standard");
    unmount();
  });
});
