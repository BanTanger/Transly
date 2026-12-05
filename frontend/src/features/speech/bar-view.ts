/**
 * The subtitle-bar view (T33). It renders the bar session the Rust side owns:
 * the current cue (at most two lines) from one monotonic clock, the play/pause
 * and ±0.5 s nudge gestures, the optional calibration toggle and a persistent
 * exit handle. Every style knob (width, font scale, opacity, the four text
 * colors) is read from and written back to `desktop.speech_bar`.
 */

import type { Unmount } from "../../app/mount-contract";
import type { Settings, SpeechBarTextColor } from "../../generated/types";
import type { SpeechMountContext } from "./mount";

const TEXT_COLORS: readonly SpeechBarTextColor[] = [
  "follow_theme",
  "white",
  "black",
  "warm_yellow",
];

const COLOR_LABELS: Record<SpeechBarTextColor, string> = {
  follow_theme: "跟随主题",
  white: "白",
  black: "黑",
  warm_yellow: "暖黄",
};

const POLL_MS = 100;

export function mountBarView(context: SpeechMountContext): Unmount {
  const root = context.root;
  const speech = context.speech;
  const settings = context.settings;
  root.textContent = "";

  const bar = document.createElement("div");
  bar.className = "speech-bar";
  bar.setAttribute("data-text-color", "follow_theme");
  root.appendChild(bar);

  let disposed = false;
  let poll: ReturnType<typeof setInterval> | null = null;
  let currentSettings: Settings | null = null;

  const cueEl = document.createElement("div");
  cueEl.className = "speech-bar-cue";
  bar.appendChild(cueEl);

  const statusEl = document.createElement("div");
  statusEl.className = "speech-bar-status";
  bar.appendChild(statusEl);

  const controls = document.createElement("div");
  controls.className = "speech-bar-controls";
  bar.appendChild(controls);

  const button = (label: string, className: string, onClick: () => void): HTMLButtonElement => {
    const el = document.createElement("button");
    el.type = "button";
    el.textContent = label;
    el.className = className;
    el.addEventListener("click", onClick);
    return el;
  };

  const togglePlay = button("播放 / 暂停", "speech-bar-play", () => {
    void speech.barToggle();
  });
  const nudgeLeft = button("−0.5s", "speech-bar-nudge", () => {
    void speech.barNudge(-500);
  });
  const nudgeRight = button("＋0.5s", "speech-bar-nudge", () => {
    void speech.barNudge(500);
  });
  const calibrate = button("画面校准", "speech-bar-calibrate", () => {
    void speech.setCalibration(true, 0, { x: 0, y: 0, width: 720, height: 120 });
  });
  const exit = button("退出挂载", "speech-bar-exit", () => {
    void speech.barClose();
  });

  controls.append(togglePlay, nudgeLeft, nudgeRight, calibrate, exit);

  const styleRow = document.createElement("div");
  styleRow.className = "speech-bar-style";
  bar.appendChild(styleRow);

  const applyStyle = (value: Settings): void => {
    currentSettings = value;
    const spec = value.desktop.speech_bar;
    bar.style.opacity = String(spec.opacity / 100);
    bar.style.width = `${spec.width_px}px`;
    bar.style.setProperty("--speech-font-scale", String(spec.font_scale));
    bar.dataset.textColor = spec.text_color;
  };

  const renderCue = (text: string | null): void => {
    if (text === null) {
      cueEl.textContent = "";
      return;
    }
    const lines = text.split("\n").slice(0, 2);
    cueEl.textContent = "";
    for (const line of lines) {
      const row = document.createElement("div");
      row.className = "speech-bar-line";
      row.textContent = line;
      cueEl.appendChild(row);
    }
  };

  const renderStatus = (status: string): void => {
    statusEl.textContent = "";
    if (status === "time_only") {
      statusEl.textContent = "仅按时间";
    } else if (status === "mismatch") {
      statusEl.textContent = "字幕可能不对应";
    }
  };

  const refresh = (): void => {
    void (async () => {
      try {
        const state = await speech.barState();
        if (disposed) return;
        if (!state.session_active) {
          renderImport();
          return;
        }
        renderCue(state.current);
        renderStatus(state.status);
      } catch {
        /* keep the last frame on a transient failure */
      }
    })();
  };

  const renderImport = (): void => {
    cueEl.textContent = "";
    statusEl.textContent = "";
    styleRow.textContent = "";
    const label = document.createElement("label");
    label.className = "speech-bar-import-label";
    label.textContent = "导入 SRT（仅解析进内存）";
    const textarea = document.createElement("textarea");
    textarea.className = "speech-bar-import-text";
    textarea.rows = 6;
    const importButton = button("挂载", "speech-bar-import", () => {
      const srt = textarea.value;
      if (srt.trim() === "") return;
      void speech.importSrt(srt).then(() => {
        styleRow.textContent = "";
        buildStyleRow();
      });
    });
    styleRow.append(label, textarea, importButton);
  };

  const buildStyleRow = (): void => {
    styleRow.textContent = "";
    if (currentSettings === null) return;
    const colorSelect = document.createElement("select");
    colorSelect.className = "speech-bar-color";
    colorSelect.setAttribute("aria-label", "文字颜色");
    for (const color of TEXT_COLORS) {
      const option = document.createElement("option");
      option.value = color;
      option.textContent = COLOR_LABELS[color];
      option.selected = currentSettings.desktop.speech_bar.text_color === color;
      colorSelect.appendChild(option);
    }
    colorSelect.addEventListener("change", () => {
      void updateSettings((value) => {
        value.desktop.speech_bar.text_color = colorSelect.value as SpeechBarTextColor;
      });
    });
    styleRow.appendChild(colorSelect);
  };

  const updateSettings = async (patch: (value: Settings) => void): Promise<void> => {
    if (currentSettings === null) {
      try {
        currentSettings = await settings.get();
      } catch {
        return;
      }
    }
    const next = structuredClone(currentSettings);
    patch(next);
    try {
      currentSettings = await settings.set(next);
      applyStyle(currentSettings);
    } catch {
      /* a rejected write leaves the live window as-is */
    }
  };

  // Load settings and the first bar state.
  void (async () => {
    try {
      currentSettings = await settings.get();
      applyStyle(currentSettings);
    } catch {
      /* default style */
    }
    refresh();
    poll = setInterval(refresh, POLL_MS);
  })();

  return () => {
    disposed = true;
    if (poll !== null) clearInterval(poll);
    root.textContent = "";
  };
}
