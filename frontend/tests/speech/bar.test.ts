import { afterEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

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

const unmounts: Array<() => void> = [];

function mount(transport: FakeTransport): HTMLElement {
  const root = document.createElement("div");
  document.body.appendChild(root);
  unmounts.push(mountBarView(context(root, transport)));
  return root;
}

function activeBarState(current: string | null, status = "aligned", calibrationEnabled = false) {
  return data({
    session_active: true,
    cue_count: 2,
    clock_ms: 1000,
    playing: true,
    current,
    calibration: calibrationEnabled
      ? { enabled: true, display_id: 0, rect: { x: 0, y: 0, width: 100, height: 100 } }
      : null,
    status,
  });
}

afterEach(() => {
  for (const unmount of unmounts) unmount();
  unmounts.length = 0;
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
    unmounts.push(mountBarView(context(root2, transport2)));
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

  it("keeps the import textarea stable across polls", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    const root = mount(transport);
    await settle();

    const textarea = root.querySelector<HTMLTextAreaElement>(".speech-bar-import-text");
    expect(textarea).not.toBeNull();
    textarea!.value = "1\n00:00:00,000 --> 00:00:02,000\n正在输入\n";
    await settle();

    // The 100 ms poll must not replace the node or clear the user's text.
    const after = root.querySelector<HTMLTextAreaElement>(".speech-bar-import-text");
    expect(after).toBe(textarea);
    expect(after!.value).toContain("正在输入");
  });

  it("surfaces the malformed entry index on import failure", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    transport.on("speech_bar_import_srt", () => ({
      schema_version: 1,
      ok: false,
      error: { code: "INVALID_ARGUMENT", message_key: "speech_bar.srt_parse_failed.2", retryable: false },
    }));
    const root = mount(transport);
    await settle();

    root.querySelector<HTMLTextAreaElement>(".speech-bar-import-text")!.value = "bad";
    (root.querySelector(".speech-bar-import") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("第 2 条字幕格式错误");
  });

  it("nudges ±0.5s with the arrow keys", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_nudge", () => activeBarState("内容"));
    mount(transport);
    await settle();

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft" }));
    await settle();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight" }));
    await settle();

    const nudges = transport.calls.filter((call) => call.command === "speech_bar_nudge");
    expect(nudges).toHaveLength(2);
    expect(nudges[0]?.args.delta_ms).toBe(-500);
    expect(nudges[1]?.args.delta_ms).toBe(500);
  });

  it("opens the full-screen region picker from the calibrate button", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_open_region", () => data(null));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-bar-calibrate") as HTMLButtonElement).click();
    await settle();

    expect(transport.commands()).toContain("speech_bar_open_region");
    // The in-bar overlay is gone; the region picker is its own window.
    expect(root.querySelector(".speech-bar-region")).toBeNull();
  });

  it("drives calibration sampling on a timer", async () => {
    vi.useFakeTimers();
    try {
      const transport = new FakeTransport();
      transport.on("settings_get", () => data(defaultSettings));
      let sampleCalls = 0;
      transport.on("speech_bar_get_state", () => activeBarState("内容", "aligned", true));
      transport.on("speech_bar_sample", () => {
        sampleCalls += 1;
        return activeBarState("内容", "aligned", true);
      });
      mount(transport);
      await settle();
      vi.advanceTimersByTime(1_500);
      expect(sampleCalls).toBeGreaterThan(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the exit hit area at least 28px", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    const root = mount(transport);
    await settle();

    const exit = root.querySelector<HTMLButtonElement>(".speech-bar-exit");
    expect(exit).not.toBeNull();
    expect(exit!.style.minWidth).toBe("28px");
    expect(exit!.style.minHeight).toBe("28px");
  });

  it("applies the persisted theme and writes width/font/opacity", async () => {
    const transport = new FakeTransport();
    const writtenRef: { value: Settings | null } = { value: null };
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("settings_set", (args) => {
      writtenRef.value = args.value as Settings;
      return data(args.value);
    });
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    const root = mount(transport);
    await settle();

    const bar = root.querySelector<HTMLElement>(".speech-bar");
    expect(bar?.dataset.theme).toBe("quiet");

    const widthInput = root.querySelector<HTMLInputElement>('.speech-bar-field input[aria-label="宽度"]');
    expect(widthInput).not.toBeNull();
    widthInput!.value = "900";
    widthInput!.dispatchEvent(new Event("change"));
    await settle();

    expect(writtenRef.value?.desktop.speech_bar.width_px).toBe(900);
  });

  it("mounts an app-generated document's cues through importDocument", async () => {
    const transport = new FakeTransport();
    transport.on("speech_bar_mount_document", () => activeBarState("来自文档"));
    const speech = createSpeechClient(transport);

    const state = await speech.importDocument("doc-123");

    expect(state.session_active).toBe(true);
    expect(state.current).toBe("来自文档");
    expect(transport.commands()).toContain("speech_bar_mount_document");
    expect(transport.calls[0]?.args.document_id).toBe("doc-123");
  });

  it("keeps the exit handle visible while idle", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    const root = mount(transport);
    await settle();

    const exit = root.querySelector<HTMLButtonElement>(".speech-bar-exit");
    expect(exit).not.toBeNull();
    expect(exit!.hidden).toBe(false);
    // The play/nudge/calibrate controls stay hidden, only the exit persists.
    expect(root.querySelector<HTMLElement>(".speech-bar-controls")!.hidden).toBe(true);
  });

  it("scopes [hidden] over the flex surfaces so idle controls really disappear", () => {
    // jsdom never applies the stylesheet, so guard the CSS rule directly: the
    // cue and controls set `display:flex`, which would otherwise override the
    // UA `[hidden]` rule and leave the idle controls visible.
    const css = readFileSync(
      resolve(process.cwd(), "src", "features", "speech", "speech.css"),
      "utf8",
    );
    expect(css).toContain(".speech-bar [hidden]");
    expect(css).toMatch(/\.speech-bar \[hidden\]\s*\{[^}]*display:\s*none\s*!important/);
  });

  it("resizes the window to fit a two-line cue", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("第一行\n第二行"));
    const resizeCalls: Array<Record<string, unknown>> = [];
    transport.on("speech_bar_resize", (args) => {
      resizeCalls.push(args);
      return data(null);
    });
    const root = mount(transport);
    const bar = root.querySelector<HTMLElement>(".speech-bar");
    expect(bar).not.toBeNull();
    // jsdom does not lay out, so model a two-line content height.
    Object.defineProperty(bar, "offsetHeight", { configurable: true, get: () => 140 });
    await settle();

    const heightCalls = resizeCalls.filter((call) => call.height !== undefined);
    expect(heightCalls.length).toBeGreaterThan(0);
    expect(heightCalls[0]?.height).toBe(140);
  });

  it("measures the content box, not the flex-stretched window, for height", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("第一行\n第二行"));
    const resizeCalls: Array<Record<string, unknown>> = [];
    transport.on("speech_bar_resize", (args) => {
      resizeCalls.push(args);
      return data(null);
    });
    const root = mount(transport);
    const bar = root.querySelector<HTMLElement>(".speech-bar");
    expect(bar).not.toBeNull();
    // Model the flex-shrink bug: the `#app` shell stretches the bar to the
    // 96px window height while the content still needs 200px. The bar must
    // measure the content (scrollHeight), not the window-echoed offsetHeight.
    Object.defineProperty(bar, "offsetHeight", { configurable: true, get: () => 96 });
    Object.defineProperty(bar, "scrollHeight", { configurable: true, get: () => 200 });
    await settle();

    const heightCalls = resizeCalls.filter((call) => call.height !== undefined);
    expect(heightCalls.length).toBeGreaterThan(0);
    expect(heightCalls[0]?.height).toBe(200);
  });

  it("applies a width change immediately", async () => {
    const transport = new FakeTransport();
    const writtenRef: { value: Settings | null } = { value: null };
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("settings_set", (args) => {
      writtenRef.value = args.value as Settings;
      return data(args.value);
    });
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_resize", () => data(null));
    const root = mount(transport);
    await settle();

    const widthInput = root.querySelector<HTMLInputElement>('.speech-bar-field input[aria-label="宽度"]');
    widthInput!.value = "900";
    widthInput!.dispatchEvent(new Event("change"));
    await settle();

    expect(writtenRef.value?.desktop.speech_bar.width_px).toBe(900);
    const resizeCalls = transport.calls.filter((call) => call.command === "speech_bar_resize");
    expect(resizeCalls.some((call) => call.args.width === 900)).toBe(true);
  });
});
