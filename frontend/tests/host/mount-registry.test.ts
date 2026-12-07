import { describe, expect, it, vi } from "vitest";

import { MountRegistry } from "../../src/app/mount-registry";
import { failure } from "../../src/ipc/envelope";
import type { DocumentIpc } from "../../src/ipc/subscription";
import type { SettingsClient } from "../../src/ipc/settings-client";

const ipc: DocumentIpc = {
  call: async () => failure("INVALID_ARGUMENT", "errors.test"),
  subscribe: () => {
    throw new Error("unused");
  },
};

const settings: SettingsClient = {
  get: async () => {
    throw new Error("unused");
  },
  set: async () => {
    throw new Error("unused");
  },
  reset: async () => {
    throw new Error("unused");
  },
};

const providers = {
  list: async () => ({ items: [], default_profile_id: null }),
  get: async () => {
    throw new Error("unused");
  },
  upsert: async () => {
    throw new Error("unused");
  },
  setSecret: async () => {
    throw new Error("unused");
  },
  clearSecret: async () => {
    throw new Error("unused");
  },
  test: async () => {
    throw new Error("unused");
  },
};

describe("mount registry v1", () => {
  it("rejects duplicate ids and unknown versions", () => {
    const registry = new MountRegistry();
    expect(() => registry.register({ id: "demo_a", version: 1, mount: () => {} })).not.toThrow();
    expect(() => registry.register({ id: "demo_a", version: 1, mount: () => {} })).toThrow(/duplicate/);
    expect(() => registry.register({ id: "demo_b", version: 2 as 1, mount: () => {} })).toThrow(/version 1/);
  });

  it("unmount clears timers and subscriptions created by the feature", () => {
    const registry = new MountRegistry();
    const timer = vi.fn();
    const unsubscribe = vi.fn();
    registry.register({
      id: "demo",
      version: 1,
      mount: () => {
        const handle = setTimeout(timer, 1000);
        return () => {
          clearTimeout(handle);
          unsubscribe();
        };
      },
    });
    registry.mountAll({ root: document.createElement("div"), ipc, settings, providers, openPreferences: async () => {}, windowLabel: "launcher", title: "demo" });
    registry.unmountAll();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
    expect(registry.ids()).toEqual(["demo"]);
  });
});
