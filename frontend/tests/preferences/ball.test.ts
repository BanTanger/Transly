import { describe, expect, it, vi } from "vitest";

import { mountFloatingBall } from "../../src/features/preferences/desktop/ball";
import {
  displayAccelerator,
  isPlausibleAccelerator,
  parseAccelerator,
  shortcutErrorText,
} from "../../src/features/preferences/desktop/shortcuts";

describe("floating ball surface", () => {
  it("shows the launcher on a plain click and clears itself on unmount", () => {
    const root = document.createElement("div");
    const showLauncher = vi.fn(async () => {});
    const unmount = mountFloatingBall(root, { showLauncher });

    root.querySelector<HTMLButtonElement>('[data-testid="floating-ball"]')!.click();
    expect(showLauncher).toHaveBeenCalledTimes(1);

    unmount();
    expect(root.childElementCount).toBe(0);
    expect(document.documentElement.dataset["window"]).toBeUndefined();
  });

  it("turns a real drag into a window move, not a launcher open", async () => {
    const root = document.createElement("div");
    const showLauncher = vi.fn(async () => {});
    const startDragging = vi.fn(async () => {});
    const unmount = mountFloatingBall(root, { showLauncher, startDragging });
    const button = root.querySelector<HTMLButtonElement>('[data-testid="floating-ball"]')!;

    button.dispatchEvent(
      new MouseEvent("pointerdown", { bubbles: true, button: 0, screenX: 10, screenY: 10 }),
    );
    window.dispatchEvent(new MouseEvent("pointermove", { screenX: 30, screenY: 30 }));
    await vi.waitFor(() => expect(startDragging).toHaveBeenCalledTimes(1));
    button.click();

    // The click that ends a drag must not also open the launcher.
    expect(showLauncher).not.toHaveBeenCalled();
    unmount();
  });

  it("persists the position after a drag and reuses the tray menu on right-click", async () => {
    const root = document.createElement("div");
    const startDragging = vi.fn(async () => {});
    const savePosition = vi.fn(async () => {});
    const showMenu = vi.fn(async () => {});
    const unmount = mountFloatingBall(root, { startDragging, savePosition, showMenu });
    const button = root.querySelector<HTMLButtonElement>('[data-testid="floating-ball"]')!;

    button.dispatchEvent(
      new MouseEvent("pointerdown", { bubbles: true, button: 0, screenX: 10, screenY: 10 }),
    );
    window.dispatchEvent(new MouseEvent("pointermove", { screenX: 30, screenY: 30 }));
    await vi.waitFor(() => expect(savePosition).toHaveBeenCalledTimes(1));

    button.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
    expect(showMenu).toHaveBeenCalledTimes(1);
    unmount();
  });
});

describe("shortcut editing", () => {
  it("accepts a modifier plus key and refuses a bare word", () => {
    expect(isPlausibleAccelerator("CmdOrCtrl+Shift+Space")).toBe(true);
    expect(isPlausibleAccelerator("Cmd+,")).toBe(false);
    expect(isPlausibleAccelerator("not a shortcut")).toBe(false);
    expect(isPlausibleAccelerator("CmdOrCtrl+Shift+Shift+K")).toBe(false);
    expect(isPlausibleAccelerator("K")).toBe(false);
  });

  it("maps empty to disabled and keeps a valid binding unchanged", () => {
    expect(parseAccelerator("")).toEqual({ ok: true, value: null });
    expect(parseAccelerator("  ")).toEqual({ ok: true, value: null });
    expect(parseAccelerator("CmdOrCtrl+Shift+Y")).toEqual({
      ok: true,
      value: "CmdOrCtrl+Shift+Y",
    });
    expect(parseAccelerator("nope")).toEqual({ ok: false });
    expect(displayAccelerator(null)).toBe("");
    expect(displayAccelerator("Cmd+J")).toBe("Cmd+J");
  });

  it("never repeats a transport message to the user", () => {
    expect(shortcutErrorText("capture.hotkey_conflict")).toContain("保留原来的绑定");
    expect(shortcutErrorText("something.internal")).not.toContain("something.internal");
  });
});
