import { afterEach, describe, expect, it } from "vitest";

import { mountRegionPickerView } from "../../src/features/speech/region-picker-view";
import type { SpeechMountContext } from "../../src/features/speech/mount";
import { createSpeechClient } from "../../src/ipc/speech-client";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { FakeTransport, settle } from "../ipc/fake-transport";

function data(value: unknown): { schema_version: 1; ok: true; data: unknown } {
  return { schema_version: 1, ok: true, data: value };
}

function context(
  root: HTMLElement,
  transport: FakeTransport,
  onScreenRegionSelected?: SpeechMountContext["onScreenRegionSelected"],
): SpeechMountContext {
  return {
    root,
    ipc: {} as SpeechMountContext["ipc"],
    settings: createSettingsClient(transport),
    providers: {} as SpeechMountContext["providers"],
    openPreferences: async () => {},
    windowLabel: "speech-bar-region",
    title: "画面校准",
    speech: createSpeechClient(transport),
    onScreenRegionSelected,
  };
}

const desktopState = {
  audio_devices: { system_audio: [], microphone: [] },
  recording: null,
  displays: [
    { id: 1, bounds: { x: -1920, y: 0, width: 1920, height: 1080 }, scale: 1, primary: false },
    { id: 0, bounds: { x: 0, y: 0, width: 1920, height: 1080 }, scale: 2, primary: true },
  ],
};

const unmounts: Array<() => void> = [];

function mount(transport: FakeTransport): HTMLElement {
  const root = document.createElement("div");
  document.body.appendChild(root);
  unmounts.push(mountRegionPickerView(context(root, transport)));
  return root;
}

afterEach(() => {
  for (const unmount of unmounts) unmount();
  unmounts.length = 0;
  document.body.innerHTML = "";
  delete document.documentElement.dataset["window"];
});

describe("region picker view", () => {
  it("marks the transparent region window and clears it on unmount", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => data(desktopState));
    const root = mount(transport);
    await settle();
    expect(document.documentElement.dataset["window"]).toBe("speech-bar-region");
    unmounts.pop()?.();
    expect(document.documentElement.dataset["window"]).toBeUndefined();
    expect(root.classList.contains("speech-region-picker")).toBe(false);
  });

  it("maps a drag selection to a display id and physical rect", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => data(desktopState));
    const calibrationCalls: Array<Record<string, unknown>> = [];
    transport.on("speech_bar_set_calibration", (args) => {
      calibrationCalls.push(args);
      return data({ session_active: true });
    });
    transport.on("speech_bar_close_region", () => data(null));
    const root = mount(transport);
    await settle();

    const canvas = root.querySelector<HTMLElement>(".speech-region-canvas");
    expect(canvas).not.toBeNull();
    canvas!.getBoundingClientRect = () =>
      ({ left: 0, top: 0, width: 3840, height: 1080, right: 3840, bottom: 1080, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;

    // A box at overlay (0,0) size 200×100 lives on the left display.
    canvas!.dispatchEvent(new MouseEvent("mousedown", { clientX: 0, clientY: 0, bubbles: true }));
    canvas!.dispatchEvent(new MouseEvent("mousemove", { clientX: 200, clientY: 100, bubbles: true }));
    canvas!.dispatchEvent(new MouseEvent("mouseup", { clientX: 200, clientY: 100, bubbles: true }));
    (root.querySelector(".speech-region-confirm") as HTMLButtonElement).click();
    await settle();

    expect(calibrationCalls).toHaveLength(1);
    expect(calibrationCalls[0]?.enabled).toBe(true);
    expect(calibrationCalls[0]?.display_id).toBe(1);
    expect(calibrationCalls[0]?.rect).toEqual({ x: 0, y: 0, width: 200, height: 100 });
    expect(transport.commands()).toContain("speech_bar_close_region");
  });
  it("returns the mapped region for screenshot mode without enabling calibration", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => data(desktopState));
    transport.on("speech_bar_close_region", () => data(null));
    const selected: Array<{ display_id: number; rect: { x: number; y: number; width: number; height: number } }> = [];
    const root = document.createElement("div");
    document.body.appendChild(root);
    const previous = window.location.search;
    window.history.replaceState(null, "", "?capture=screenshot");
    unmounts.push(
      mountRegionPickerView(
        context(root, transport, async (region) => {
          selected.push(region);
        }),
      ),
    );
    await settle();

    const canvas = root.querySelector<HTMLElement>(".speech-region-canvas");
    expect(canvas).not.toBeNull();
    canvas!.getBoundingClientRect = () =>
      ({ left: 0, top: 0, width: 3840, height: 1080, right: 3840, bottom: 1080, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    canvas!.dispatchEvent(new MouseEvent("mousedown", { clientX: 0, clientY: 0, bubbles: true }));
    canvas!.dispatchEvent(new MouseEvent("mousemove", { clientX: 200, clientY: 100, bubbles: true }));
    canvas!.dispatchEvent(new MouseEvent("mouseup", { clientX: 200, clientY: 100, bubbles: true }));
    root.querySelector<HTMLButtonElement>(".speech-region-confirm")?.click();
    await settle();

    expect(selected).toEqual([{ display_id: 1, rect: { x: 0, y: 0, width: 200, height: 100 } }]);
    expect(transport.commands()).not.toContain("speech_bar_set_calibration");
    expect(transport.commands()).toContain("speech_bar_close_region");
    window.history.replaceState(null, "", previous || "/");
  });

  it("closes the overlay on cancel", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => data(desktopState));
    transport.on("speech_bar_close_region", () => data(null));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-region-cancel") as HTMLButtonElement).click();
    await settle();

    expect(transport.commands()).toContain("speech_bar_close_region");
  });
});
