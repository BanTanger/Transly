import { describe, expect, it } from "vitest";

import { applySeedTheme, SEED_THEME } from "../../src/seed/theme";
import { mountSeedShell } from "../../src/seed/shell";

describe("quiet seed window", () => {
  it("applies the quiet theme to the requested root", () => {
    const root = document.createElement("div");

    applySeedTheme(root);

    expect(SEED_THEME).toBe("quiet");
    expect(root.dataset.theme).toBe("quiet");
  });

  it("defaults to the document root", () => {
    applySeedTheme();

    expect(document.documentElement.dataset.theme).toBe("quiet");
  });

  it("mounts a 38px window bar above an empty content area", () => {
    const root = document.createElement("div");

    mountSeedShell(root);

    const bar = root.querySelector("header.window-bar");
    expect(bar?.textContent).toBe("Transly");
    expect(root.querySelector("main.window-content")?.childElementCount).toBe(0);
  });

  it("replaces its own previous render instead of stacking shells", () => {
    const root = document.createElement("div");

    mountSeedShell(root);
    mountSeedShell(root);

    expect(root.querySelectorAll("header.window-bar")).toHaveLength(1);
    expect(root.children).toHaveLength(2);
  });
});
