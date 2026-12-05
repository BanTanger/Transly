import { describe, expect, it, vi } from "vitest";

import { defaultSettings } from "../contracts/default-settings.generated";

// `startHost` is the app layer that composes the preferences window: it must
// mark the root scrollable and mount the backup view as a sibling *below* the
// five-category surface, never inside it. A regression here collapses the
// 720x520 preferences surface into a thin strip (the T25 merge-gate defect).
const invokeMock = vi.hoisted(() =>
  vi.fn(async (command: string, args?: { command?: string }) => {
    if (command === "ui_status") return "ready";
    if (command === "ui_invoke") {
      if (args?.command === "settings_get") {
        return { schema_version: 1, ok: true, data: defaultSettings };
      }
      return {
        schema_version: 1,
        ok: false,
        error: { code: "INVALID_ARGUMENT", message_key: "errors.test", retryable: false },
      };
    }
    return { schema_version: 1, ok: true, data: {} };
  }),
);

vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: unknown = null;
  },
  invoke: invokeMock,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ label: "preferences" }),
}));

import { startHost } from "../../src/app/host";

describe("preferences window composition", () => {
  it("marks the shell scrollable and mounts backup below preferences as a sibling", async () => {
    const root = document.createElement("div");
    const handle = await startHost(root);

    // The shell scrolls so the backup view is reachable without shrinking the
    // five-category surface.
    expect(root.classList.contains("preferences-window")).toBe(true);

    const preferences = root.querySelector<HTMLElement>(":scope > .preferences");
    const backupSurface = root.querySelector<HTMLElement>(":scope > .backup-surface");
    expect(preferences).not.toBeNull();
    expect(backupSurface).not.toBeNull();

    // The backup view lives in its own container below the surface, never
    // nested inside `.preferences` where it would collapse the flex column.
    expect(preferences!.querySelector(".backup-surface")).toBeNull();
    expect(backupSurface!.querySelector(".backup")).not.toBeNull();

    handle.unmount();
    expect(root.childElementCount).toBe(0);
  });
});
