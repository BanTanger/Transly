import { afterEach, describe, expect, it } from "vitest";

import { mountBarView } from "../../src/features/speech/bar-view";
import type { SpeechMountContext } from "../../src/features/speech/mount";
import { createSpeechClient } from "../../src/ipc/speech-client";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { FakeTransport, settle } from "../ipc/fake-transport";
import { defaultSettings } from "../contracts/default-settings.generated";
import type { Settings } from "../../src/generated/types";

function data(value: unknown): { schema_version: 1; ok: true; data: unknown } {
  return { schema_version: 1, ok: true, data: value };
}

function context(root: HTMLElement, transport: FakeTransport): SpeechMountContext {
  return {
    root,
    ipc: {} as SpeechMountContext["ipc"],
    settings: createSettingsClient(transport),
    providers: {} as SpeechMountContext["providers"],
    openPreferences: async () => {},
    windowLabel: "speech-bar",
    title: "字幕条",
    speech: createSpeechClient(transport),
  };
}

function mount(transport: FakeTransport): HTMLElement {
  const root = document.createElement("div");
  document.body.appendChild(root);
  mountBarView(context(root, transport));
  return root;
}

function activeBarState(current: string | null, status = "aligned") {
  return data({
    session_active: true,
    cue_count: 2,
    clock_ms: 1000,
    playing: true,
    current,
    calibration: null,
    status,
  });
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("subtitle bar view", () => {
  it("applies the persisted speech_bar style", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }));
    const root = mount(transport);
    await settle();

    const bar = root.querySelector<HTMLElement>(".speech-bar");
    expect(bar).not.toBeNull();
    // opacity 92 → 0.92; width 720px; font scale 1.0; follow_theme.
    expect(bar?.style.opacity).toBe("0.92");
    expect(bar?.style.width).toBe("720px");
    expect(bar?.dataset.textColor).toBe("follow_theme");
  });

  it("renders at most two lines of the current cue", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("第一行\n第二行\n第三行"));
    const root = mount(transport);
    await settle();

    const lines = root.querySelectorAll(".speech-bar-line");
    expect(lines).toHaveLength(2);
    expect(lines[0]?.textContent).toBe("第一行");
    expect(lines[1]?.textContent).toBe("第二行");
  });

  it("shows the time-only and mismatch status labels", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容", "time_only"));
    const root = mount(transport);
    await settle();
    expect(root.textContent).toContain("仅按时间");

    const transport2 = new FakeTransport();
    transport2.on("settings_get", () => data(defaultSettings));
    transport2.on("speech_bar_get_state", () => activeBarState("内容", "mismatch"));
    const root2 = document.createElement("div");
    document.body.appendChild(root2);
    mountBarView(context(root2, transport2));
    await settle();
    expect(root2.textContent).toContain("字幕可能不对应");
  });

  it("closes the bar through the direct command", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_close", () => data(null));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-bar-exit") as HTMLButtonElement).click();
    await settle();

    expect(transport.commands()).toContain("speech_bar_close");
  });

  it("persists a text color change to desktop.speech_bar", async () => {
    const transport = new FakeTransport();
    const writtenRef: { value: Settings | null } = { value: null };
    let imported = false;
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("settings_set", (args) => {
      writtenRef.value = args.value as Settings;
      return data(args.value);
    });
    transport.on("speech_bar_get_state", () =>
      imported
        ? activeBarState("内容")
        : data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    transport.on("speech_bar_import_srt", () => {
      imported = true;
      return activeBarState("内容");
    });
    const root = mount(transport);
    await settle();

    root.querySelector<HTMLTextAreaElement>(".speech-bar-import-text")!.value =
      "1\n00:00:00,000 --> 00:00:02,000\n内容\n";
    (root.querySelector(".speech-bar-import") as HTMLButtonElement).click();
    await settle();

    const select = root.querySelector<HTMLSelectElement>(".speech-bar-color");
    expect(select).not.toBeNull();
    select!.value = "warm_yellow";
    select!.dispatchEvent(new Event("change"));
    await settle();

    expect(writtenRef.value).not.toBeNull();
    expect(writtenRef.value?.desktop.speech_bar.text_color).toBe("warm_yellow");
  });
});
