/**
 * The subtitle-bar view (T33). It renders the bar session the Rust side owns:
 * the current cue (at most two lines) from one monotonic clock, the play/pause
 * and ±0.5 s nudge gestures (buttons and arrow keys), the optional calibration
 * region picker and a persistent close handle.
 *
 * The bar loads a user-picked `.srt` file. The native picker and the read live
 * in Rust, so the path never enters the WebView and no file is copied. A file
 * dropped on the bar goes through the same read command. Every style knob
 * (width, font scale, opacity, the four text colors, the position) is read from
 * and written back to `desktop.speech_bar`; `follow_theme` paints the cue with
 * the live theme. While calibration is on, a low-frequency timer drives
 * `speech_bar_sample` so the 10-second "仅按时间" and 2-second stillness rules
 * observe real time.
 */

import { getCurrentWindow } from "@tauri-apps/api/window";
import { messageText } from "../../app/messages";
import type { Unmount } from "../../app/mount-contract";
import type { BarPosition, Settings, SpeechBarTextColor } from "../../generated/types";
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

/** The close handle's minimum hit area (the §22 contract, ≥28 px). */
const EXIT_MIN_PX = 28;

/** The bar card's height band (§22). The window follows the card inside it. */
const MIN_HEIGHT_PX = 96;
const MAX_HEIGHT_PX = 320;

/** `desktop.speech_bar.height_px` at the factory default (the Rust
 * `SpeechBar::default`, mirrored in `contracts/default-settings.json`) means
 * the user never chose a height, so the bar hugs its content. A vertical
 * resize writes a different value, which the bar then honours as a floor. */
const FACTORY_HEIGHT_PX = 148;

/** The height the user last chose, or `0` when they never resized. `0` lets
 * the window hug the content; a vertical resize raises it, and a content
 * change never lowers it but may raise the window above it. */
function userHeightFrom(heightPx: number | undefined): number {
  return heightPx === undefined || heightPx === FACTORY_HEIGHT_PX ? 0 : heightPx;
}

function clampHeight(value: number): number {
  return Math.min(Math.max(value, MIN_HEIGHT_PX), MAX_HEIGHT_PX);
}

/** An edge that changes the window height (everything but the left/right
 * sides). A horizontal-only resize must not touch the user's chosen height. */
function isVerticalEdge(edge: string): boolean {
  return edge.includes("n") || edge.includes("s");
}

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
      // One catalog: a key this view invents here would be invisible to the
      // gate that keeps `messages.ts` in step with the Rust side.
      return messageText(key, "");
    }
  }
  return error instanceof Error ? error.message : "字幕格式错误";
}

function clockLabel(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

const ICONS = {
  captions:
    '<rect x="1.8" y="3.2" width="12.4" height="9.6" rx="2"/><path d="M4.6 6.6h2.2M4.6 9.4h4.8"/>',
  close: '<path d="M4 4l8 8M12 4l-8 8"/>',
  play: '<path d="M5.2 3.4l7.2 4.6-7.2 4.6z" fill="currentColor" stroke="none"/>',
  pause:
    '<rect x="4" y="3" width="3" height="10" rx="1" fill="currentColor" stroke="none"/><rect x="9" y="3" width="3" height="10" rx="1" fill="currentColor" stroke="none"/>',
  back: '<path d="M3.5 6.5H8a3.5 3.5 0 110 7H5.5"/><path d="M5.5 4L3 6.5 5.5 9"/>',
  forward: '<path d="M12.5 6.5H8a3.5 3.5 0 100 7h2.5"/><path d="M10.5 4L13 6.5 10.5 9"/>',
  calibrate:
    '<path d="M2.5 5.5v-2a1 1 0 011-1h2M10.5 2.5h2a1 1 0 011 1v2M13.5 10.5v2a1 1 0 01-1 1h-2M5.5 13.5h-2a1 1 0 01-1-1v-2"/><circle cx="8" cy="8" r="1.8"/>',
  style: '<path d="M2.5 4.5h11M2.5 8h7M2.5 11.5h9"/><circle cx="12" cy="8" r="1.6"/>',
  file: '<path d="M10 13V4m0 0L6.5 7.5M10 4l3.5 3.5"/><path d="M3.5 12.5v3a1.5 1.5 0 001.5 1.5h10a1.5 1.5 0 001.5-1.5v-3"/>',
} as const;

function svg(paths: string): string {
  return `<svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${paths}</svg>`;
}

export function mountBarView(context: SpeechMountContext): Unmount {
  const root = context.root;
  const speech = context.speech;
  const settings = context.settings;
  // Mirror the floating ball: the OS window is transparent, so the shell must
  // not paint --bg or Windows WebView2 shows a solid rectangle behind the bar.
  document.documentElement.dataset["window"] = "speech-bar";
  root.textContent = "";
  // The bar is its own transparent OS window; `speech.css` scopes the painter
  // to `html[data-window="speech-bar"]` so only the card paints, the same way
  // the floating ball scopes its window.
  document.documentElement.dataset["window"] = "speech-bar";

  const bar = document.createElement("div");
  bar.className = "speech-bar";
  bar.dataset.state = "idle";
  bar.dataset.textColor = "follow_theme";
  root.appendChild(bar);

  // The padded content column, measured for the content-driven height. The
  // outer card fills the window; this wrapper hugs its content so a taller
  // window leaves the extra height as card surface, not desktop.
  const inner = document.createElement("div");
  inner.className = "speech-bar-inner";
  bar.appendChild(inner);

  let disposed = false;
  let poll: ReturnType<typeof setInterval> | null = null;
  let sampleTimer: ReturnType<typeof setInterval> | null = null;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  let currentSettings: Settings | null = null;
  /** The last height applied to the window, so the poll never re-sends it. */
  let lastHeight = 0;
  /** The height the user last chose with a vertical resize (`0` = never). */
  let userHeight = 0;

  /** One programmatic geometry write (width/position from settings, height
   * from the measured card). Only an explicit drag end or the native `moved`
   * debounce persists geometry, so a content-height resize is never saved as a
   * user resize. */
  const applyGeometry = (args: {
    readonly width?: number;
    readonly height?: number;
    readonly position?: BarPosition;
  }): void => {
    void speech.barApplyGeometry(args).catch(() => {
      /* the window applies them on the next open if this fails */
    });
  };

  // The drag handle sits above the header so an undecorated bar can still move;
  // Tauri treats `data-tauri-drag-region` as a native drag start.
  const dragEl = document.createElement("div");
  dragEl.className = "speech-bar-drag";
  dragEl.setAttribute("data-tauri-drag-region", "");
  inner.appendChild(dragEl);

  const head = document.createElement("div");
  head.className = "speech-bar-head";
  // The whole header drags (brand, mark, title, copy); the exit button and any
  // clickable child still block the drag (Tauri drag.js walks the composed
  // path and stops at a button/input without a drag attribute).
  head.setAttribute("data-tauri-drag-region", "deep");
  const brand = document.createElement("div");
  brand.className = "speech-bar-brand";
  const mark = document.createElement("span");
  mark.className = "speech-bar-mark";
  mark.setAttribute("aria-hidden", "true");
  mark.innerHTML = svg(ICONS.captions);
  const copy = document.createElement("div");
  copy.className = "speech-bar-copy";
  const title = document.createElement("p");
  title.className = "speech-bar-title";
  title.textContent = "字幕条";
  const sub = document.createElement("p");
  sub.className = "speech-bar-sub";
  sub.textContent = "加载 SRT 文件，或从结果文档挂载";
  copy.append(title, sub);
  brand.append(mark, copy);

  const button = (
    label: string,
    className: string,
    onClick: () => void,
    paths: string,
  ): HTMLButtonElement => {
    const el = document.createElement("button");
    el.type = "button";
    el.className = className;
    el.innerHTML = svg(paths);
    el.setAttribute("aria-label", label);
    el.title = label;
    el.addEventListener("click", onClick);
    return el;
  };

  const exit = button("关闭字幕条", "speech-bar-exit", () => {
    void speech.barClose();
  }, ICONS.close);
  // The close handle keeps its ≥28 px hit area even before the stylesheet loads.
  exit.style.minWidth = `${EXIT_MIN_PX}px`;
  exit.style.minHeight = `${EXIT_MIN_PX}px`;
  head.append(brand, exit);
  inner.appendChild(head);

  const body = document.createElement("div");
  body.className = "speech-bar-body";
  // The cue text, status, clock and the empty card area all drag; the loader
  // and the transport controls are buttons and block the drag.
  body.setAttribute("data-tauri-drag-region", "deep");
  inner.appendChild(body);

  // --- Idle: pick or drop one SRT file. The node stays across polls. ---
  const dropzone = document.createElement("button");
  dropzone.type = "button";
  dropzone.className = "speech-bar-drop";
  dropzone.setAttribute("aria-label", "加载 SRT 文件");
  dropzone.innerHTML = `<span class="speech-bar-drop-icon" aria-hidden="true">${svg(ICONS.file)}</span>
    <span class="speech-bar-drop-copy"><strong>加载 SRT 文件</strong><span>拖入 .srt，或点击选择 · UTF-8，单文件</span></span>`;
  body.appendChild(dropzone);

  const importError = document.createElement("p");
  importError.className = "speech-bar-import-error";
  importError.setAttribute("role", "alert");
  importError.hidden = true;
  body.appendChild(importError);

  // --- Active: cue, status, time and transport. ---
  const cueEl = document.createElement("div");
  cueEl.className = "speech-bar-cue";
  cueEl.hidden = true;
  body.appendChild(cueEl);

  const transport = document.createElement("div");
  transport.className = "speech-bar-transport";
  transport.hidden = true;
  const statusEl = document.createElement("span");
  statusEl.className = "speech-bar-status";
  statusEl.setAttribute("role", "status");
  const timeEl = document.createElement("span");
  timeEl.className = "speech-bar-time";
  const controls = document.createElement("div");
  controls.className = "speech-bar-controls";
  transport.append(statusEl, timeEl, controls);
  body.appendChild(transport);

  const togglePlay = button("播放 / 暂停", "speech-bar-play", () => {
    void speech.barToggle();
  }, ICONS.play);
  const nudgeLeft = button("后退 0.5 秒", "speech-bar-nudge", () => {
    void speech.barNudge(-500);
  }, ICONS.back);
  const nudgeRight = button("前进 0.5 秒", "speech-bar-nudge", () => {
    void speech.barNudge(500);
  }, ICONS.forward);
  const calibrate = button("画面校准", "speech-bar-calibrate", () => {
    void speech.barOpenRegion().catch(() => {
      /* a failure leaves calibration off; the next poll renders the remedy */
    });
  }, ICONS.calibrate);
  const styleToggle = button("字幕样式", "speech-bar-style-toggle", () => {
    stylePopover.hidden = !stylePopover.hidden;
  }, ICONS.style);
  controls.append(togglePlay, nudgeLeft, nudgeRight, calibrate, styleToggle);

  // --- The style sheet floats over the cue inside the same window, so the
  // native bar never grows a second window or clips the panel. ---
  const stylePopover = document.createElement("div");
  stylePopover.className = "speech-bar-popover";
  stylePopover.hidden = true;
  const styleRow = document.createElement("div");
  styleRow.className = "speech-bar-style";
  stylePopover.appendChild(styleRow);
  bar.appendChild(stylePopover);

  // Eight edge/corner resize handles. macOS tao returns `NotSupported` for
  // `startResizeDragging`, so the bar drives the resize itself: it captures
  // the pointer, sends incremental logical deltas to `speech_bar_resize_drag`
  // and persists the resting geometry on release. The handles sit outside the
  // drag regions, so they resize the bar instead of moving it.
  const RESIZE_EDGES = ["n", "ne", "e", "se", "s", "sw", "w", "nw"] as const;
  const startResize = (handle: HTMLDivElement, edge: string): void => {
    handle.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();
      let lastX = event.screenX;
      let lastY = event.screenY;
      let moved = false;
      let captured = false;
      try {
        handle.setPointerCapture(event.pointerId);
        captured = true;
      } catch {
        /* jsdom has no pointer capture; the window listeners still fire */
      }
      const onMove = (move: PointerEvent): void => {
        const dx = move.screenX - lastX;
        const dy = move.screenY - lastY;
        lastX = move.screenX;
        lastY = move.screenY;
        if (dx === 0 && dy === 0) return;
        moved = true;
        void speech.barResizeDrag(edge, dx, dy).catch(() => {
          /* a rejected resize leaves the frame as-is */
        });
      };
      const finish = (): void => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        if (captured) {
          try {
            handle.releasePointerCapture(event.pointerId);
          } catch {
            /* already released */
          }
        }
        // A tap on an edge is not a resize; only a real drag persists geometry.
        if (moved) {
          // Only a vertical grip (any edge with a north/south component)
          // carries the edge marker, so only a vertical resize persists the
          // live height as the user's chosen height. A drag or a width-only
          // resize saves with no marker and keeps hugging the content.
          const vertical = isVerticalEdge(edge);
          void speech
            .barSavePosition(vertical ? edge : undefined)
            .then(async () => {
              // A vertical grip changed the height, so adopt the height the
              // Rust side just persisted as the user's chosen height.
              if (!vertical) return;
              try {
                const fresh = await settings.get();
                userHeight = userHeightFrom(fresh.desktop.speech_bar.height_px);
                syncHeight();
              } catch {
                /* keep the in-session user height on a re-read failure */
              }
            })
            .catch(() => {
              /* a rejected write keeps the live window as-is */
            });
        }
      };
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    });
  };
  for (const edge of RESIZE_EDGES) {
    const handle = document.createElement("div");
    handle.className = `speech-bar-resize speech-bar-resize--${edge}`;
    handle.setAttribute("aria-hidden", "true");
    startResize(handle, edge);
    bar.appendChild(handle);
  }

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
      numberField("位置 X", spec.position?.x ?? 0, 0, 1, 0.01, (next, value) => {
        const position: BarPosition = {
          ...(value.desktop.speech_bar.position ?? { x: 0, y: 0 }),
          x: next,
        };
        value.desktop.speech_bar.position = position;
      }),
    );
    styleRow.appendChild(
      numberField("位置 Y", spec.position?.y ?? 0, 0, 1, 0.01, (next, value) => {
        const position: BarPosition = {
          ...(value.desktop.speech_bar.position ?? { x: 0, y: 0 }),
          y: next,
        };
        value.desktop.speech_bar.position = position;
      }),
    );
  };

  /**
   * The padded content column's laid-out height. `scrollHeight` reflects the
   * rendered cue and whether the loader is showing; jsdom never lays out, so it
   * reports 0 and the tests model the content with `offsetHeight`. Measured on
   * the inner wrapper, not the outer card: the card fills the window, so its
   * own height would lock the window and never shrink.
   */
  const contentHeight = (): number => {
    const scrolled = inner.scrollHeight;
    return scrolled > 0 ? scrolled : inner.offsetHeight;
  };

  /** Mirror the window onto the taller of the content and the user's chosen
   * height, inside the §22 band, only when the value changed: the 100 ms poll
   * must not re-send the same height. */
  const syncHeight = (): void => {
    const desired = clampHeight(Math.max(contentHeight(), userHeight));
    if (desired === lastHeight) return;
    lastHeight = desired;
    applyGeometry({ height: desired });
  };

  const applyStyle = (value: Settings): void => {
    currentSettings = value;
    const spec = value.desktop.speech_bar;
    bar.dataset.theme = value.theme;
    bar.style.opacity = String(spec.opacity / 100);
    bar.style.setProperty("--speech-font-scale", String(spec.font_scale));
    bar.dataset.textColor = spec.text_color;
    // Follow a settings re-read (first load and every style change): a vertical
    // resize the Rust side persisted shows up here as a new `height_px`.
    userHeight = userHeightFrom(spec.height_px);
    // Width and position are settings; the card fills the window via CSS
    // (`width: 100%`), so the window width is the only width to apply. Height
    // is the taller of the measured content and the user's chosen height.
    applyGeometry({ width: spec.width_px, position: spec.position ?? undefined });
    syncHeight();
  };

  const renderCue = (text: string | null): void => {
    cueEl.textContent = "";
    if (text !== null) {
      const lines = text.split("\n").slice(0, 2);
      lines.forEach((line, index) => {
        const row = document.createElement("div");
        const source = lines.length === 2 && index === 0;
        row.className = `speech-bar-line${source ? " speech-bar-line--source" : " speech-bar-line--current"}`;
        row.textContent = line;
        cueEl.appendChild(row);
      });
    }
    syncHeight();
  };

  const renderStatus = (status: string): void => {
    statusEl.dataset.status = status;
    statusEl.textContent =
      status === "time_only"
        ? "仅按时间"
        : status === "mismatch"
          ? "字幕可能不对应"
          : "跟读中";
  };

  const setActive = (active: boolean): void => {
    bar.dataset.state = active ? "active" : "idle";
    dropzone.hidden = active;
    importError.hidden = active || importError.textContent === "";
    cueEl.hidden = !active;
    transport.hidden = !active;
    if (!active) {
      stylePopover.hidden = true;
      sub.textContent = "加载 SRT 文件，或从结果文档挂载";
    }
    syncHeight();
  };

  const refresh = async (): Promise<void> => {
    try {
      const state = await speech.barState();
      if (disposed) return;
      if (!state.session_active) {
        setActive(false);
        renderCue(null);
        renderStatus("aligned");
        timeEl.textContent = "00:00";
        stopSampling();
        return;
      }
      setActive(true);
      sub.textContent =
        state.cue_count > 0 ? `${state.cue_count} 条字幕 · 自动对齐` : "已挂载字幕";
      renderCue(state.current);
      renderStatus(state.status);
      timeEl.textContent = clockLabel(state.clock_ms);
      togglePlay.innerHTML = svg(state.playing ? ICONS.pause : ICONS.play);
      togglePlay.setAttribute("aria-label", state.playing ? "暂停" : "播放");
      togglePlay.title = state.playing ? "暂停" : "播放";
      if (state.calibration?.enabled === true) {
        startSampling();
      } else {
        stopSampling();
      }
    } catch {
      /* keep the last frame on a transient failure */
    }
  };

  const report = (error: unknown): void => {
    importError.textContent = messageOf(error);
    importError.hidden = false;
  };

  const pickFile = async (): Promise<void> => {
    importError.textContent = "";
    importError.hidden = true;
    try {
      const state = await speech.pickSrt();
      if (state !== null) await refresh();
    } catch (error) {
      report(error);
    }
  };

  const loadDropped = async (path: string): Promise<void> => {
    importError.textContent = "";
    importError.hidden = true;
    try {
      await speech.importSrtFile(path);
      await refresh();
    } catch (error) {
      report(error);
    }
  };

  dropzone.addEventListener("click", () => {
    void pickFile();
  });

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
    // Re-read every time: the Rust side writes the window geometry (position,
    // width, height) after a drag or resize, so a cached copy would overwrite
    // that geometry on the next style change and snap the window back.
    let fresh: Settings;
    try {
      fresh = await settings.get();
    } catch {
      return;
    }
    const next = structuredClone(fresh);
    patch(next);
    try {
      currentSettings = await settings.set(next);
      applyStyle(currentSettings);
    } catch {
      /* a rejected write leaves the live window as-is */
    }
  };

  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key === "Escape" && !stylePopover.hidden) {
      stylePopover.hidden = true;
      return;
    }
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      void speech.barNudge(-500);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      void speech.barNudge(500);
    }
  };

  /**
   * Mount the result document the launcher handed to this window. The id is
   * taken once, so a failed mount keeps the loader instead of retrying on the
   * next paint; no id (or no read) also keeps the loader.
   */
  const mountPendingDocument = async (): Promise<void> => {
    let documentId: string | null = null;
    try {
      documentId = await speech.barTakeMount();
    } catch {
      return;
    }
    if (disposed || documentId === null) return;
    try {
      await speech.importDocument(documentId);
      await refresh();
    } catch (error) {
      report(error);
    }
  };

  // Load settings, build the persistent style controls, mount the document the
  // launcher handed over (if any) and start the poll.
  void (async () => {
    try {
      currentSettings = await settings.get();
      applyStyle(currentSettings);
      buildStyleControls();
    } catch {
      /* default style */
    }
    await mountPendingDocument();
    void refresh();
    poll = setInterval(() => {
      void refresh();
    }, POLL_MS);
  })();

  // Persist the bar's position after a drag ends. The window emits `moved`
  // events throughout the drag; a debounce writes only the resting spot.
  let unlistenMoved: (() => void) | null = null;
  try {
    const current = getCurrentWindow();
    void current
      .onMoved(() => {
        if (saveTimer !== null) clearTimeout(saveTimer);
        saveTimer = setTimeout(() => {
          void speech.barSavePosition().catch(() => {
            /* a rejected write keeps the live window as-is */
          });
        }, 300);
      })
      .then((unlisten) => {
        if (disposed) {
          unlisten();
        } else {
          unlistenMoved = unlisten;
        }
      });
  } catch {
    /* jsdom/test: no Tauri window, so no move listener */
  }

  // A file dropped anywhere on the bar goes through the same Rust read
  // command as the native picker. The WebView only forwards the path Tauri
  // hands it; the read, size cap and UTF-8 check stay in Rust.
  let unlistenDrop: (() => void) | null = null;
  void (async () => {
    try {
      const { getCurrentWebview } = await import("@tauri-apps/api/webview");
      const stop = await getCurrentWebview().onDragDropEvent((event) => {
        const payload = event.payload as { type: string; paths?: string[] };
        if (payload.type === "enter" || payload.type === "over") {
          bar.dataset.drag = "over";
        } else if (payload.type === "leave") {
          delete bar.dataset.drag;
        } else if (payload.type === "drop") {
          delete bar.dataset.drag;
          const path = payload.paths?.[0];
          if (path !== undefined) void loadDropped(path);
        }
      });
      if (disposed) {
        stop();
      } else {
        unlistenDrop = stop;
      }
    } catch {
      /* jsdom/test or a build without the webview drag API */
    }
  })();

  bar.addEventListener("keydown", onKeyDown);
  // The bar never steals focus, so the window body is the arrow-key target.
  document.addEventListener("keydown", onKeyDown);

  return () => {
    disposed = true;
    if (poll !== null) clearInterval(poll);
    if (saveTimer !== null) clearTimeout(saveTimer);
    stopSampling();
    if (unlistenMoved !== null) unlistenMoved();
    if (unlistenDrop !== null) unlistenDrop();
    document.removeEventListener("keydown", onKeyDown);
    bar.removeEventListener("keydown", onKeyDown);
    root.textContent = "";
    if (document.documentElement.dataset["window"] === "speech-bar") {
      delete document.documentElement.dataset["window"];
    }  };
}
