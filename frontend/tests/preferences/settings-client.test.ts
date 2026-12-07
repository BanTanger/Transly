import { describe, expect, it } from "vitest";

import { ok } from "../../src/ipc/envelope";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { defaultSettings } from "../contracts/default-settings.generated";
import { FakeTransport } from "../ipc/fake-transport";

describe("settings client", () => {
  it("gets the canonical settings", async () => {
    const transport = new FakeTransport().on("settings_get", () => ok(defaultSettings));
    const client = createSettingsClient(transport);

    await expect(client.get()).resolves.toEqual(defaultSettings);
    expect(transport.calls[0]).toMatchObject({ command: "settings_get" });
  });

  it("forwards the full value to settings_set", async () => {
    const changed = { ...defaultSettings, theme: "liquid" as const };
    const transport = new FakeTransport().on("settings_set", () => ok(changed));
    const client = createSettingsClient(transport);

    await expect(client.set(changed)).resolves.toEqual(changed);
    expect(transport.calls[0]).toMatchObject({
      command: "settings_set",
      args: { value: changed },
    });
  });

  it("resets through settings_reset", async () => {
    const transport = new FakeTransport().on("settings_reset", () => ok(defaultSettings));
    const client = createSettingsClient(transport);

    await expect(client.reset()).resolves.toEqual(defaultSettings);
    expect(transport.calls[0]).toMatchObject({ command: "settings_reset" });
  });
});
