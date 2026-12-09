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

const windowMoved = vi.hoisted(() => ({
  handler: null as ((event: unknown) => void) | null,
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onMoved: async (handler: (event: unknown) => void) => {
      windowMoved.handler = handler;
      return () => {
        windowMoved.handler = null;
      };
    },
  }),
}));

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

function idleBarState() {
  return data({
    session_active: false,
    cue_count: 0,
    clock_ms: 0,
    playing: false,
    current: null,
    calibration: null,
    status: "aligned",
  });
}

/** Heights the modelled card reports: the loader, one cue line, two cue lines. */
const IDLE_CARD_PX = 120;
const ONE_LINE_CARD_PX = 150;
const TWO_LINE_CARD_PX = 210;

/**
 * jsdom never lays out, so model the padded content column's height the way a
 * real layout would: `scrollHeight` follows the visible loader or the rendered
 * cue lines. It reports for the inner wrapper (`.speech-bar-inner`), not the
 * outer card, because the outer card fills the window and its own height would
 * lock the window. `fixed` overrides the model so a test can prove the 96..320
 * clamp. Returns the restore function.
 */
function installCardLayout(fixed?: number): () => void {
  const descriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");
  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    configurable: true,
    get(this: HTMLElement) {
      if (!this.classList.contains("speech-bar-inner")) return 0;
      if (fixed !== undefined) return fixed;
      const drop = this.querySelector<HTMLElement>(".speech-bar-drop");
      if (drop !== null && !drop.hidden) return IDLE_CARD_PX;
      return this.querySelectorAll(".speech-bar-line").length === 2
        ? TWO_LINE_CARD_PX
        : ONE_LINE_CARD_PX;
    },
  });
  return () => {
    if (descriptor === undefined) {
      delete (HTMLElement.prototype as { scrollHeight?: unknown }).scrollHeight;
    } else {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", descriptor);
    }
  };
}

/** Every height the view asked the window to take, in call order. */
function appliedHeights(transport: FakeTransport): number[] {
  return transport.calls
    .filter((call) => call.command === "speech_bar_resize" && call.args.height !== undefined)
    .map((call) => Number(call.args.height));
}

function speechCss(): string {
  return readFileSync(resolve(process.cwd(), "src", "features", "speech", "speech.css"), "utf8");
}

afterEach(() => {
  for (const unmount of unmounts) unmount();
  unmounts.length = 0;
  windowMoved.handler = null;
  document.body.innerHTML = "";
  delete document.documentElement.dataset["window"];
});

describe("subtitle bar view", () => {
  it("marks the transparent speech-bar window and clears it on unmount", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({
        session_active: false,
        cue_count: 0,
        clock_ms: 0,
        playing: false,
        current: null,
        calibration: null,
        status: "aligned",
      }),
    );
    const root = mount(transport);
    await settle();
    expect(document.documentElement.dataset["window"]).toBe("speech-bar");
    const css = readFileSync(resolve(process.cwd(), "src/features/speech/speech.css"), "utf8");
    expect(css).toContain('html[data-window="speech-bar"]');
    expect(css).toContain("background: transparent");
    unmounts.pop()?.();
    expect(document.documentElement.dataset["window"]).toBeUndefined();
    expect(root.childElementCount).toBe(0);
  });

  it("applies the persisted speech_bar style", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }));
    const root = mount(transport);
    await settle();

    const bar = root.querySelector<HTMLElement>(".speech-bar");
    expect(bar).not.toBeNull();
    // opacity 92 → 0.92; font scale 1.0; follow_theme. Width is no longer an
    // inline style: the card fills the window via CSS, so the window width
    // (applied through speech_bar_resize) is the only width that matters.
    expect(bar?.style.opacity).toBe("0.92");
    expect(bar?.style.width).toBe("");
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
    transport.on("speech_bar_pick_srt", () => {
      imported = true;
      return activeBarState("内容");
    });
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-bar-drop") as HTMLButtonElement).click();
    await settle();

    const select = root.querySelector<HTMLSelectElement>(".speech-bar-color");
    expect(select).not.toBeNull();
    select!.value = "warm_yellow";
    select!.dispatchEvent(new Event("change"));
    await settle();

    expect(writtenRef.value).not.toBeNull();
    expect(writtenRef.value?.desktop.speech_bar.text_color).toBe("warm_yellow");
  });

  it("keeps the file loader stable across polls", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    const root = mount(transport);
    await settle();

    const dropzone = root.querySelector<HTMLButtonElement>(".speech-bar-drop");
    expect(dropzone).not.toBeNull();
    expect(dropzone!.getAttribute("aria-label")).toBe("加载 SRT 文件");
    await settle();

    // The 100 ms poll must not replace the loader or reset its label.
    expect(root.querySelector(".speech-bar-drop")).toBe(dropzone);
  });

  it("surfaces the malformed entry index on import failure", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    transport.on("speech_bar_pick_srt", () => ({
      schema_version: 1,
      ok: false,
      error: { code: "INVALID_ARGUMENT", message_key: "speech_bar.srt_parse_failed.2", retryable: false },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-bar-drop") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("第 2 条字幕格式错误");
  });

  it("explains a picked file that is not an SRT", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () =>
      data({ session_active: false, cue_count: 0, clock_ms: 0, playing: false, current: null, calibration: null, status: "aligned" }),
    );
    transport.on("speech_bar_pick_srt", () => ({
      schema_version: 1,
      ok: false,
      error: { code: "INVALID_ARGUMENT", message_key: "error.srt_file_type", retryable: false },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-bar-drop") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("只支持 .srt 文件");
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
    expect(root.querySelector<HTMLElement>(".speech-bar-transport")!.hidden).toBe(true);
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

  it("sizes the window to the measured card, not the persisted height", async () => {
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      transport.on("settings_get", () => data(defaultSettings));
      transport.on("speech_bar_get_state", () => idleBarState());
      const root = mount(transport);
      await settle();

      // The loader is taller than the persisted 148 px fallback and the card
      // is what the window follows.
      expect(appliedHeights(transport)).toEqual([IDLE_CARD_PX]);
      // Width and position still come from settings.
      const widthCall = transport.calls.find(
        (call) => call.command === "speech_bar_resize" && call.args.width !== undefined,
      );
      expect(widthCall?.args.width).toBe(defaultSettings.desktop.speech_bar.width_px);
      expect(root.querySelectorAll(".speech-bar-resize")).toHaveLength(8);
    } finally {
      restore();
    }
  });

  it("follows a one-line and a two-line cue", async () => {
    const restore = installCardLayout();
    try {
      for (const [cue, expected] of [
        ["第一行", ONE_LINE_CARD_PX],
        ["第一行\n第二行", TWO_LINE_CARD_PX],
      ] as const) {
        const transport = new FakeTransport();
        transport.on("settings_get", () => data(defaultSettings));
        transport.on("speech_bar_get_state", () => activeBarState(cue));
        mount(transport);
        await settle();

        const heights = appliedHeights(transport);
        expect(heights.at(-1)).toBe(expected);
        expect(heights.filter((height) => height === expected)).toHaveLength(1);
      }
    } finally {
      restore();
    }
  });

  it("clamps the measured card to the 96..320 band", async () => {
    for (const [measured, expected] of [
      [60, 96],
      [600, 320],
    ] as const) {
      const restore = installCardLayout(measured);
      try {
        const transport = new FakeTransport();
        transport.on("settings_get", () => data(defaultSettings));
        transport.on("speech_bar_get_state", () => activeBarState("内容"));
        mount(transport);
        await settle();

        expect(appliedHeights(transport).at(-1)).toBe(expected);
      } finally {
        restore();
      }
    }
  });

  it("does not re-apply an unchanged height on the poll", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      transport.on("settings_get", () => data(defaultSettings));
      transport.on("speech_bar_get_state", () => activeBarState("内容"));
      mount(transport);
      await settle();

      const before = appliedHeights(transport).length;
      vi.advanceTimersByTime(400);
      await settle();

      expect(appliedHeights(transport)).toHaveLength(before);
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("grows and shrinks with the cue when the user never resized", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      let current = "第一行";
      transport.on("settings_get", () => data(defaultSettings));
      transport.on("speech_bar_get_state", () => activeBarState(current));
      mount(transport);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(ONE_LINE_CARD_PX);

      // One line → two lines raises the window.
      current = "第一行\n第二行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(TWO_LINE_CARD_PX);

      // Two lines → one line shrinks back: no user height was captured.
      current = "第一行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(ONE_LINE_CARD_PX);
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("keeps the taller window after a vertical resize", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      let current = "第一行";
      const stored = structuredClone(defaultSettings) as Settings;
      transport.on("settings_get", () => data(stored));
      transport.on("speech_bar_get_state", () => activeBarState(current));
      transport.on("speech_bar_resize_drag", () => data(null));
      transport.on("speech_bar_save_position", (args) => {
        // A vertical grip carries its edge, so Rust persists the live height
        // alongside the resting position and width.
        expect(args).toEqual({ edge: "s" });
        stored.desktop.speech_bar.height_px = 300;
        stored.desktop.speech_bar.position = { x: 0.5, y: 0.5 };
        return data(null);
      });
      const root = mount(transport);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(ONE_LINE_CARD_PX);

      current = "第一行\n第二行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(TWO_LINE_CARD_PX);

      // A vertical (south) resize adopts the persisted 300 px as the floor.
      const handle = root.querySelector<HTMLElement>(".speech-bar-resize--s");
      handle!.dispatchEvent(new PointerEvent("pointerdown", { button: 0, pointerId: 1, screenX: 100, screenY: 100, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, screenX: 100, screenY: 130, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, bubbles: true }));
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(300);

      // Two lines → one line keeps the taller window (no snap back).
      current = "第一行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(300);
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("honours a stored height across content changes and a remount, and hugs with defaults", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const stored = structuredClone(defaultSettings) as Settings;
      stored.desktop.speech_bar.height_px = 320;
      let current = "第一行";
      const t1 = new FakeTransport();
      t1.on("settings_get", () => data(stored));
      t1.on("speech_bar_get_state", () => activeBarState(current));
      mount(t1);
      await settle();
      expect(appliedHeights(t1).at(-1)).toBe(320);

      // A cue change never lowers the window below the stored height.
      current = "第一行\n第二行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(t1).at(-1)).toBe(320);

      // A remount with the same stored height still honours it.
      const t2 = new FakeTransport();
      t2.on("settings_get", () => data(stored));
      t2.on("speech_bar_get_state", () => idleBarState());
      mount(t2);
      await settle();
      expect(appliedHeights(t2).at(-1)).toBe(320);

      // Default settings still hug the idle content, not the 148 px fallback.
      const t3 = new FakeTransport();
      t3.on("settings_get", () => data(defaultSettings));
      t3.on("speech_bar_get_state", () => idleBarState());
      mount(t3);
      await settle();
      expect(appliedHeights(t3).at(-1)).toBe(IDLE_CARD_PX);
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("a horizontal resize does not freeze the height", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      let current = "第一行";
      const stored = structuredClone(defaultSettings) as Settings;
      transport.on("settings_get", () => data(stored));
      transport.on("speech_bar_get_state", () => activeBarState(current));
      transport.on("speech_bar_resize_drag", () => data(null));
      transport.on("speech_bar_save_position", (args) => {
        // A width-only grip carries no edge marker, so Rust leaves the height
        // untouched; only the resting position and width persist.
        expect(args).toEqual({});
        stored.desktop.speech_bar.position = { x: 0.5, y: 0.5 };
        return data(null);
      });
      const root = mount(transport);
      await settle();

      current = "第一行\n第二行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(TWO_LINE_CARD_PX);

      // A horizontal (east) resize changes width only; it must not capture a
      // user height, so the next cue change still shrinks.
      const handle = root.querySelector<HTMLElement>(".speech-bar-resize--e");
      handle!.dispatchEvent(new PointerEvent("pointerdown", { button: 0, pointerId: 1, screenX: 100, screenY: 100, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, screenX: 140, screenY: 100, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, bubbles: true }));
      await settle();

      current = "第一行";
      vi.advanceTimersByTime(100);
      await settle();
      expect(appliedHeights(transport).at(-1)).toBe(ONE_LINE_CARD_PX);
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("passes the edge marker only for a vertical resize release", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_resize_drag", () => data(null));
    transport.on("speech_bar_save_position", () => data(null));
    const root = mount(transport);
    await settle();

    const resize = (edge: string): void => {
      const handle = root.querySelector<HTMLElement>(`.speech-bar-resize--${edge}`);
      handle!.dispatchEvent(new PointerEvent("pointerdown", { button: 0, pointerId: 1, screenX: 100, screenY: 100, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, screenX: 130, screenY: 130, bubbles: true }));
      window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, bubbles: true }));
    };

    const saves = (): unknown[] =>
      transport.calls
        .filter((call) => call.command === "speech_bar_save_position")
        .map((call) => call.args);

    // Every vertical edge carries its own marker so Rust persists the height.
    for (const edge of ["n", "s", "ne", "nw", "se", "sw"]) {
      resize(edge);
      await settle();
    }
    // The horizontal grips are indistinguishable from a window drag: no marker.
    resize("e");
    await settle();
    resize("w");
    await settle();

    const calls = saves();
    expect(calls).toHaveLength(8);
    for (const edge of ["n", "s", "ne", "nw", "se", "sw"]) {
      expect(calls).toContainEqual({ edge });
    }
    expect(calls.filter((args) => !("edge" in (args as object)))).toHaveLength(2);
  });

  it("a native window drag saves with no edge marker", async () => {
    vi.useFakeTimers();
    try {
      const transport = new FakeTransport();
      transport.on("settings_get", () => data(defaultSettings));
      transport.on("speech_bar_get_state", () => idleBarState());
      transport.on("speech_bar_save_position", () => data(null));
      mount(transport);
      await settle();

      expect(windowMoved.handler).not.toBeNull();
      windowMoved.handler!(null);
      vi.advanceTimersByTime(300);
      await settle();

      const saves = transport.calls.filter((call) => call.command === "speech_bar_save_position");
      expect(saves).toHaveLength(1);
      expect(saves[0]?.args).toEqual({});
    } finally {
      vi.useRealTimers();
    }
  });


  it("renders the loader's icon and copy as separate panes", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => idleBarState());
    const root = mount(transport);
    await settle();

    const drop = root.querySelector(".speech-bar-drop");
    const icon = root.querySelector(".speech-bar-drop-icon");
    const copy = root.querySelector(".speech-bar-drop-copy");
    expect(icon).not.toBeNull();
    expect(copy).not.toBeNull();
    expect(icon).not.toBe(copy);
    expect(icon?.parentElement).toBe(drop);
    expect(copy?.parentElement).toBe(drop);

    // jsdom never applies the stylesheet, so guard the two rules directly.
    const css = speechCss();
    expect(css).toMatch(/\.speech-bar-drop-icon\s*\{[^}]*width:\s*30px/);
    expect(css).toMatch(/\.speech-bar-drop-copy\s*\{[^}]*flex-direction:\s*column/);
  });

  it("mounts the result document the launcher handed to the window", async () => {
    const transport = new FakeTransport();
    const mounted: { value: string | null } = { value: null };
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_take_mount", () =>
      data({ document_id: "0190a5c4-1f0e-7a1b-9c4d-2e3f4a5b6c7d" }),
    );
    transport.on("speech_bar_mount_document", (args) => {
      mounted.value = String(args["document_id"]);
      return activeBarState("来自文档");
    });
    transport.on("speech_bar_get_state", () =>
      mounted.value === null ? idleBarState() : activeBarState("来自文档"),
    );
    const root = mount(transport);
    await settle();
    await settle();

    expect(mounted.value).toBe("0190a5c4-1f0e-7a1b-9c4d-2e3f4a5b6c7d");
    expect(transport.calls.filter((call) => call.command === "speech_bar_mount_document")).toHaveLength(1);
    expect(transport.commands()).not.toContain("speech_bar_pick_srt");
    expect(root.querySelector<HTMLElement>(".speech-bar-drop")!.hidden).toBe(true);
  });

  it("keeps the loader when no document was handed over", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_take_mount", () => data({ document_id: null }));
    transport.on("speech_bar_get_state", () => idleBarState());
    const root = mount(transport);
    await settle();

    expect(transport.commands()).not.toContain("speech_bar_mount_document");
    expect(root.querySelector<HTMLElement>(".speech-bar-drop")!.hidden).toBe(false);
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

  it("marks the header and body as deep drag regions and keeps handles and buttons out", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    const root = mount(transport);
    await settle();

    // The whole header (title, brand, copy) and the whole body (cue, status,
    // clock, empty area) start a native drag; a bare self-only region would
    // drag only on a direct hit and leave the card center inert.
    expect(root.querySelector<HTMLElement>(".speech-bar-head")?.getAttribute("data-tauri-drag-region")).toBe("deep");
    expect(root.querySelector<HTMLElement>(".speech-bar-body")?.getAttribute("data-tauri-drag-region")).toBe("deep");

    // The cue lives inside the body's deep region, so its text drags without
    // carrying its own attribute.
    const cue = root.querySelector<HTMLElement>(".speech-bar-cue");
    expect(cue).not.toBeNull();
    expect(cue?.getAttribute("data-tauri-drag-region")).toBeNull();

    // Resize handles sit outside the drag regions (no attribute), so a grip
    // resizes the bar instead of moving it; buttons carry no attribute so
    // Tauri's drag.js blocks them.
    for (const handle of root.querySelectorAll<HTMLElement>(".speech-bar-resize")) {
      expect(handle.getAttribute("data-tauri-drag-region")).toBeNull();
    }
    expect(root.querySelector<HTMLButtonElement>(".speech-bar-exit")?.getAttribute("data-tauri-drag-region")).toBeNull();
    expect(root.querySelector<HTMLButtonElement>(".speech-bar-drop")?.getAttribute("data-tauri-drag-region")).toBeNull();
  });

  it("lets the card fill the window width instead of a fixed inline width", () => {
    // The card must stretch to the window so a resize never leaves a
    // transparent gutter or clips the card at a fixed width.
    expect(speechCss()).toMatch(/\.speech-bar\s*\{[^}]*width:\s*100%/);
  });

  it("paints the whole window with the card and keeps the padded content in an inner wrapper", () => {
    const css = speechCss();
    const barRule = css.match(/\.speech-bar\s*\{[^}]*\}/)?.[0] ?? "";
    // The outer card fills both axes and carries the paint (border, radius,
    // background) with no padding, so a taller window shows card, not desktop.
    expect(barRule).toContain("height: 100%");
    expect(barRule).toContain("width: 100%");
    expect(barRule).toContain("min-height: 96px");
    expect(barRule).toContain("max-height: 320px");
    expect(barRule).not.toContain("padding:");
    // The inner wrapper carries the padding and hugs its content (auto height).
    expect(css).toMatch(/\.speech-bar-inner\s*\{[^}]*padding:\s*9px 12px 12px/);
    expect(css).toMatch(/\.speech-bar-inner\s*\{[^}]*flex:\s*none/);
  });

  it("re-reads settings before a style change so a Rust-saved geometry survives", async () => {
    const transport = new FakeTransport();
    // Rust saved a new geometry after a drag; the frontend's cached copy is
    // stale until it re-reads, so a style change must not restore the old one.
    const dragged = structuredClone(defaultSettings) as Settings;
    dragged.desktop.speech_bar.position = { x: 0.7, y: 0.8 };
    dragged.desktop.speech_bar.width_px = 900;
    let reads = 0;
    const writtenRef: { value: Settings | null } = { value: null };
    transport.on("settings_get", () => {
      reads += 1;
      return data(reads === 1 ? defaultSettings : dragged);
    });
    transport.on("settings_set", (args) => {
      writtenRef.value = args.value as Settings;
      return data(args.value);
    });
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_resize", () => data(null));
    const root = mount(transport);
    await settle();

    const scaleInput = root.querySelector<HTMLInputElement>('.speech-bar-field input[aria-label="字号"]');
    scaleInput!.value = "1.2";
    scaleInput!.dispatchEvent(new Event("change"));
    await settle();

    expect(writtenRef.value?.desktop.speech_bar.font_scale).toBe(1.2);
    expect(writtenRef.value?.desktop.speech_bar.position).toEqual({ x: 0.7, y: 0.8 });
    expect(writtenRef.value?.desktop.speech_bar.width_px).toBe(900);
  });

  it("resizes from a handle with incremental deltas and persists on release", async () => {
    const transport = new FakeTransport();
    transport.on("settings_get", () => data(defaultSettings));
    transport.on("speech_bar_get_state", () => activeBarState("内容"));
    transport.on("speech_bar_resize_drag", () => data(null));
    transport.on("speech_bar_save_position", () => data(null));
    const root = mount(transport);
    await settle();

    const handle = root.querySelector<HTMLElement>(".speech-bar-resize--e");
    handle!.dispatchEvent(new PointerEvent("pointerdown", { button: 0, pointerId: 1, screenX: 100, screenY: 100, bubbles: true }));
    window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, screenX: 130, screenY: 100, bubbles: true }));
    window.dispatchEvent(new PointerEvent("pointermove", { pointerId: 1, screenX: 150, screenY: 100, bubbles: true }));
    window.dispatchEvent(new PointerEvent("pointerup", { pointerId: 1, bubbles: true }));

    const dragCalls = transport.calls.filter((call) => call.command === "speech_bar_resize_drag");
    expect(dragCalls).toHaveLength(2);
    expect(dragCalls[0]?.args).toEqual({ edge: "e", dx: 30, dy: 0 });
    expect(dragCalls[1]?.args).toEqual({ edge: "e", dx: 20, dy: 0 });
    // Releasing the handle persists the resting geometry.
    expect(transport.commands()).toContain("speech_bar_save_position");
  });

  it("never persists a content-height resize as a user resize", async () => {
    vi.useFakeTimers();
    const restore = installCardLayout();
    try {
      const transport = new FakeTransport();
      transport.on("settings_get", () => data(defaultSettings));
      transport.on("speech_bar_get_state", () => activeBarState("内容"));
      transport.on("speech_bar_resize", () => data(null));
      mount(transport);
      await settle();
      vi.advanceTimersByTime(500);
      await settle();

      // The 100 ms poll applies content height through speech_bar_resize, but
      // it must never persist that as a user geometry change.
      expect(transport.commands()).toContain("speech_bar_resize");
      expect(transport.commands()).not.toContain("speech_bar_save_position");
      expect(transport.commands()).not.toContain("speech_bar_resize_drag");
    } finally {
      restore();
      vi.useRealTimers();
    }
  });
});
