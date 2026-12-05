/**
 * The subtitle-bar view (T33). It renders the bar session the Rust side owns:
 * the current cue (at most two lines) from one monotonic clock, the play/pause
 * and ±0.5 s nudge gestures (buttons and arrow keys), the optional calibration
 * region picker and a persistent exit handle.
 *
 * Every style knob (width, font scale, opacity, the four text colors, the
 * position) is read from and written back to `desktop.speech_bar`; the
 * `follow_theme` preset renders with the live `Settings.theme`. While
 * calibration is on, a low-frequency timer drives `speech_bar_sample` so the
 * 10-second "仅按时间" and 2-second stillness rules observe real time.
 */

import type { Unmount } from "../../app/mount-contract";
import type { BarPosition, Settings, SpeechBarTextColor } from "../../generated/types";
import type { BarRegion } from "../../ipc/speech-client";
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
/** Calibration sampling cadence. Stillness and the 10-second rule live in Rust;
 * this only drives one sample per interval while calibration is on. */
const SAMPLE_MS = 500;

/** The exit handle's minimum hit area (the §22 contract, ≥28 px). */
const EXIT_MIN_PX = 28;

function parseEntry(messageKey: string): number | null {
  const match = /^speech_bar\.srt_parse_failed\.(\d+)$/.exec(messageKey);
  return match === null ? null : Number(match[1]);
}

function messageOf(error: unknown): string {
  if (error instanceof Error && "messageKey" in (error as { messageKey?: unknown })) {
    const key = (error as { messageKey?: unknown }).messageKey;
    if (typeof key === "string") {
      const entry = parseEntry(key);
      if (entry !== null) return `第 ${entry} 条字幕格式错误`;
      return key;
    }
  }
  return error instanceof Error ? error.message : "字幕格式错误";
}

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
  let sampleTimer: ReturnType<typeof setInterval> | null = null;
  let currentSettings: Settings | null = null;
  /** The last confirmed calibration region, reused when calibration re-enables. */
  let lastRegion: BarRegion | null = null;

  const cueEl = document.createElement("div");
  cueEl.className = "speech-bar-cue";
  bar.appendChild(cueEl);

  const statusEl = document.createElement("div");
  statusEl.className = "speech-bar-status";
  bar.appendChild(statusEl);

  const controls = document.createElement("div");
  controls.className = "speech-bar-controls";
  bar.appendChild(controls);

  const button = (
    label: string,
    className: string,
    onClick: () => void,
  ): HTMLButtonElement => {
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
    openRegionPicker();
  });
  const exit = button("退出挂载", "speech-bar-exit", () => {
    void speech.barClose();
  });
  // The exit handle keeps its ≥28 px hit area even before the stylesheet loads.
  exit.style.minWidth = `${EXIT_MIN_PX}px`;
  exit.style.minHeight = `${EXIT_MIN_PX}px`;

  controls.append(togglePlay, nudgeLeft, nudgeRight, calibrate, exit);

  const styleRow = document.createElement("div");
  styleRow.className = "speech-bar-style";
  bar.appendChild(styleRow);

  // --- The import surface (persistent, so the poll never clears it) ---
  const importLabel = document.createElement("label");
  importLabel.className = "speech-bar-import-label";
  importLabel.textContent = "导入 SRT（仅解析进内存）";
  const importTextarea = document.createElement("textarea");
  importTextarea.className = "speech-bar-import-text";
  importTextarea.rows = 6;
  const importError = document.createElement("p");
  importError.className = "speech-bar-import-error";
  importError.setAttribute("role", "alert");
  const importButton = button("挂载", "speech-bar-import", () => {
    const srt = importTextarea.value;
    if (srt.trim() === "") return;
    importError.textContent = "";
    void speech.importSrt(srt).then(
      () => {
        // A successful import flips the session active; the next refresh
        // hides the import surface and shows the cue + style controls.
        void refresh();
      },
      (error: unknown) => {
        importError.textContent = messageOf(error);
      },
    );
  });
  styleRow.append(importLabel, importTextarea, importButton, importError);

  // --- The style controls (built once settings load; never rebuilt) ---
  const buildStyleControls = (): void => {
    if (currentSettings === null) return;
    const spec = currentSettings.desktop.speech_bar;

    const numberField = (
      label: string,
      value: number,
      min: number,
      max: number,
      step: number,
      patch: (next: number, settings: Settings) => void,
    ): HTMLLabelElement => {
      const wrap = document.createElement("label");
      wrap.className = "speech-bar-field";
      const text = document.createElement("span");
      text.textContent = label;
      const input = document.createElement("input");
      input.type = "number";
      input.min = String(min);
      input.max = String(max);
      input.step = String(step);
      input.value = String(value);
      input.setAttribute("aria-label", label);
      input.addEventListener("change", () => {
        const parsed = Number(input.value);
        if (!Number.isFinite(parsed)) return;
        void updateSettings((next) => {
          const clamped = Math.min(max, Math.max(min, parsed));
          input.value = String(clamped);
          patch(clamped, next);
        });
      });
      wrap.append(text, input);
      return wrap;
    };

    const colorSelect = document.createElement("select");
    colorSelect.className = "speech-bar-color";
    colorSelect.setAttribute("aria-label", "文字颜色");
    for (const color of TEXT_COLORS) {
      const option = document.createElement("option");
      option.value = color;
      option.textContent = COLOR_LABELS[color];
      option.selected = spec.text_color === color;
      colorSelect.appendChild(option);
    }
    colorSelect.addEventListener("change", () => {
      void updateSettings((value) => {
        value.desktop.speech_bar.text_color = colorSelect.value as SpeechBarTextColor;
      });
    });
    styleRow.appendChild(colorSelect);

    styleRow.appendChild(
      numberField("宽度", spec.width_px, 360, 1200, 1, (next, value) => {
        value.desktop.speech_bar.width_px = next;
      }),
    );
    styleRow.appendChild(
      numberField("字号", spec.font_scale, 0.85, 1.6, 0.05, (next, value) => {
        value.desktop.speech_bar.font_scale = next;
      }),
    );
    styleRow.appendChild(
      numberField("不透明度", spec.opacity, 40, 100, 1, (next, value) => {
        value.desktop.speech_bar.opacity = next;
      }),
    );
    styleRow.appendChild(
      numberField("位置 X", spec.position?.x ?? 0, -1_000_000, 1_000_000, 1, (next, value) => {
        const position: BarPosition = { ...(value.desktop.speech_bar.position ?? { x: 0, y: 0 }), x: next };
        value.desktop.speech_bar.position = position;
      }),
    );
    styleRow.appendChild(
      numberField("位置 Y", spec.position?.y ?? 0, -1_000_000, 1_000_000, 1, (next, value) => {
        const position: BarPosition = { ...(value.desktop.speech_bar.position ?? { x: 0, y: 0 }), y: next };
        value.desktop.speech_bar.position = position;
      }),
    );
  };

  const applyStyle = (value: Settings): void => {
    currentSettings = value;
    const spec = value.desktop.speech_bar;
    // The `follow_theme` preset draws from the live theme; the theme id is set
    // on the bar so the tokens.css `[data-theme]` variables resolve.
    bar.dataset.theme = value.theme;
    bar.style.opacity = String(spec.opacity / 100);
    bar.style.width = `${spec.width_px}px`;
    bar.style.setProperty("--speech-font-scale", String(spec.font_scale));
    bar.dataset.textColor = spec.text_color;
  };

  const renderCue = (text: string | null): void => {
    cueEl.textContent = "";
    if (text === null) return;
    const lines = text.split("\n").slice(0, 2);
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

  const setActive = (active: boolean): void => {
    // The import surface (a single persistent node) is the only idle content;
    // the cue/status/controls/style show once a session is active.
    importLabel.hidden = active;
    importTextarea.hidden = active;
    importButton.hidden = active;
    importError.hidden = active;
    cueEl.hidden = !active;
    statusEl.hidden = !active;
    controls.hidden = !active;
    styleRow.classList.toggle("speech-bar-style--active", active);
  };

  const refresh = (): void => {
    void (async () => {
      try {
        const state = await speech.barState();
        if (disposed) return;
        if (!state.session_active) {
          setActive(false);
          renderCue(null);
          renderStatus("");
          return;
        }
        setActive(true);
        renderCue(state.current);
        renderStatus(state.status);
        // Drive calibration sampling only while the session has it enabled.
        if (state.calibration?.enabled === true) {
          startSampling();
        } else {
          stopSampling();
        }
      } catch {
        /* keep the last frame on a transient failure */
      }
    })();
  };

  const startSampling = (): void => {
    if (sampleTimer !== null) return;
    sampleTimer = setInterval(() => {
      void speech.barSample().catch(() => {
        /* a sample failure keeps the last clock/status frame */
      });
    }, SAMPLE_MS);
  };

  const stopSampling = (): void => {
    if (sampleTimer !== null) {
      clearInterval(sampleTimer);
      sampleTimer = null;
    }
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

  // --- The calibration region picker (a drag-to-select overlay) ---
  const openRegionPicker = (): void => {
    const overlay = document.createElement("div");
    overlay.className = "speech-bar-region";
    const hint = document.createElement("p");
    hint.className = "speech-bar-region-hint";
    hint.textContent = "拖拽框选字幕区域";
    const canvas = document.createElement("div");
    canvas.className = "speech-bar-region-canvas";
    const box = document.createElement("div");
    box.className = "speech-bar-region-box";
    canvas.appendChild(box);

    let startX = 0;
    let startY = 0;
    let dragging = false;

    const originOf = (event: MouseEvent): { x: number; y: number } => {
      const rect = canvas.getBoundingClientRect();
      return {
        x: Math.max(0, Math.min(event.clientX - rect.left, rect.width)),
        y: Math.max(0, Math.min(event.clientY - rect.top, rect.height)),
      };
    };
    const place = (x0: number, y0: number, x1: number, y1: number): void => {
      const left = Math.min(x0, x1);
      const top = Math.min(y0, y1);
      const width = Math.abs(x1 - x0);
      const height = Math.abs(y1 - y0);
      box.style.left = `${left}px`;
      box.style.top = `${top}px`;
      box.style.width = `${width}px`;
      box.style.height = `${height}px`;
    };

    if (lastRegion !== null) {
      place(lastRegion.x, lastRegion.y, lastRegion.x + lastRegion.width, lastRegion.y + lastRegion.height);
    }

    canvas.addEventListener("mousedown", (event) => {
      dragging = true;
      const origin = originOf(event);
      startX = origin.x;
      startY = origin.y;
      place(startX, startY, startX, startY);
    });
    canvas.addEventListener("mousemove", (event) => {
      if (!dragging) return;
      const origin = originOf(event);
      place(startX, startY, origin.x, origin.y);
    });
    const finish = (): void => {
      dragging = false;
    };
    canvas.addEventListener("mouseup", finish);
    canvas.addEventListener("mouseleave", finish);

    const confirm = button("确认", "speech-bar-region-confirm", () => {
      const width = Math.round(parseFloat(box.style.width) || 0);
      const height = Math.round(parseFloat(box.style.height) || 0);
      const x = Math.round(parseFloat(box.style.left) || 0);
      const y = Math.round(parseFloat(box.style.top) || 0);
      if (width < 1 || height < 1) {
        hint.textContent = "请先拖拽框选区域";
        return;
      }
      lastRegion = { x, y, width, height };
      overlay.remove();
      void enableCalibration(lastRegion);
    });
    const cancel = button("取消", "speech-bar-region-cancel", () => {
      overlay.remove();
    });
    overlay.append(hint, canvas, confirm, cancel);
    root.appendChild(overlay);
  };

  const enableCalibration = async (region: BarRegion): Promise<void> => {
    try {
      await speech.setCalibration(true, 0, region);
      void refresh();
    } catch {
      /* a denial leaves calibration off; the next refresh renders the remedy */
    }
  };

  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      void speech.barNudge(-500);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      void speech.barNudge(500);
    }
  };

  // Load settings, build the persistent style controls and start the poll.
  void (async () => {
    try {
      currentSettings = await settings.get();
      applyStyle(currentSettings);
      buildStyleControls();
    } catch {
      /* default style */
    }
    refresh();
    poll = setInterval(refresh, POLL_MS);
  })();

  bar.addEventListener("keydown", onKeyDown);
  // The bar never steals focus, so the window body is the arrow-key target.
  document.addEventListener("keydown", onKeyDown);

  return () => {
    disposed = true;
    if (poll !== null) clearInterval(poll);
    stopSampling();
    document.removeEventListener("keydown", onKeyDown);
    bar.removeEventListener("keydown", onKeyDown);
    root.textContent = "";
  };
}
