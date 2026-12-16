/**
 * The full-screen calibration region picker (T33).
 *
 * It mounts into the `speech-bar-region` overlay window the Rust side opens
 * across the union of every display. The user drags a box; on confirm the
 * selection is mapped to the target display and physical-pixel rectangle.
 * Calibration uses the existing bar command; screenshot mode returns the same
 * region to the launcher capture flow.
 */

import type { Unmount } from "../../app/mount-contract";
import type { DisplayInfo } from "../../ipc/speech-client";
import type { SpeechMountContext } from "./mount";
import { mapRegionToDisplay } from "./region-mapping";

export function mountRegionPickerView(context: SpeechMountContext): Unmount {
  const root = context.root;
  const speech = context.speech;
  // Same transparent-shell contract as the speech bar / floating ball.
  document.documentElement.dataset["window"] = "speech-bar-region";
  root.textContent = "";
  root.classList.add("speech-region-picker");

  const screenshot = new URLSearchParams(window.location.search).get("capture") === "screenshot";
  const hint = document.createElement("p");
  hint.className = "speech-region-hint";
  hint.textContent = screenshot ? "拖拽框选截图区域，然后确认" : "拖拽框选字幕区域，然后确认";
  const canvas = document.createElement("div");
  canvas.className = "speech-region-canvas";
  const box = document.createElement("div");
  box.className = "speech-region-box";
  canvas.appendChild(box);

  const confirm = document.createElement("button");
  confirm.type = "button";
  confirm.className = "speech-region-confirm";
  confirm.textContent = "确认";
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.className = "speech-region-cancel";
  cancel.textContent = "取消";

  let displays: readonly DisplayInfo[] = [];
  let disposed = false;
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
    box.style.left = `${Math.min(x0, x1)}px`;
    box.style.top = `${Math.min(y0, y1)}px`;
    box.style.width = `${Math.abs(x1 - x0)}px`;
    box.style.height = `${Math.abs(y1 - y0)}px`;
  };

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

  confirm.addEventListener("click", () => {
    const width = Math.round(parseFloat(box.style.width) || 0);
    const height = Math.round(parseFloat(box.style.height) || 0);
    const x = Math.round(parseFloat(box.style.left) || 0);
    const y = Math.round(parseFloat(box.style.top) || 0);
    if (width < 1 || height < 1) {
      hint.textContent = "请先拖拽框选区域";
      return;
    }
    const target = mapRegionToDisplay(displays, { x, y, width, height });
    if (target === null) {
      hint.textContent = "无法映射所选区域";
      return;
    }
    if (screenshot) {
      const selected = context.onScreenRegionSelected;
      if (selected === undefined) {
        hint.textContent = "截图功能暂不可用，请返回启动器重试或导入图片";
        return;
      }
      void (async () => {
        try {
          await selected(target);
          await speech.barCloseRegion();
        } catch {
          hint.textContent = "截图未能开始，请重试或导入图片";
        }
      })();
      return;
    }
    void speech.setCalibration(true, target.display_id, target.rect).then(
      () => void speech.barCloseRegion(),
      () => {
        hint.textContent = "开启校准失败，请在系统设置中允许屏幕录制";
      },
    );
  });
  cancel.addEventListener("click", () => {
    void speech.barCloseRegion();
  });

  root.append(hint, canvas, confirm, cancel);

  // Load the display layout before the first paint so confirm maps correctly.
  void (async () => {
    try {
      const state = await speech.state();
      if (disposed) return;
      displays = state.displays ?? [];
    } catch {
      /* empty layout; confirm reports the mapping failure */
    }
  })();

  return () => {
    disposed = true;
    root.classList.remove("speech-region-picker");
    root.textContent = "";
    delete document.documentElement.dataset["window"];
  };
}
