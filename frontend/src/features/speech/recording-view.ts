/**
 * The recording view (T33): pick a source, record with a live indicator and a
 * stop entry, then land on a task card with an explicit save and a close that
 * discards an unsaved recording.
 *
 * The backend (T20) owns capture, the stop-to-enqueue path and the
 * `retain_recording` promotion; this view only renders the frozen state and
 * forwards the user's gestures. It never fabricates a "recognizing" stage: a
 * stop lands on a queued task card, not a live transcription.
 */

import type { Unmount } from "../../app/mount-contract";
import type { AudioDevice, AudioSourceKind } from "../../ipc/speech-client";
import type { SpeechMountContext } from "./mount";

export function mountRecordingView(context: SpeechMountContext): Unmount {
  const root = context.root;
  const speech = context.speech;
  root.textContent = "";

  const panel = document.createElement("section");
  panel.className = "speech-recorder";
  root.appendChild(panel);

  let disposed = false;
  let captureId: string | null = null;
  let jobId: string | null = null;
  let assetId: string | null = null;
  let startedAt: number | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;
  let devicePoll: ReturnType<typeof setInterval> | null = null;
  let devices: readonly AudioDevice[] = [];
  let sourceLabel: string | null = null;
  let stopping = false;

  const render = (): void => {
    if (disposed) return;
    panel.textContent = "";
    if (captureId !== null) {
      renderRecording();
      return;
    }
    if (jobId !== null) {
      renderTaskCard();
      return;
    }
    renderSourcePicker();
  };

  const title = (text: string): HTMLHeadingElement => {
    const heading = document.createElement("h2");
    heading.className = "speech-recorder-title";
    heading.textContent = text;
    return heading;
  };

  const button = (label: string, onClick: () => void, extra = ""): HTMLButtonElement => {
    const el = document.createElement("button");
    el.type = "button";
    el.textContent = label;
    el.className = extra;
    el.addEventListener("click", onClick);
    return el;
  };

  const errorBox = (message: string): HTMLElement => {
    const box = document.createElement("p");
    box.className = "speech-recorder-error";
    box.setAttribute("role", "alert");
    box.textContent = message;
    return box;
  };

  const renderSourcePicker = (): void => {
    panel.appendChild(title("语音录制"));
    const sources = document.createElement("div");
    sources.className = "speech-recorder-sources";
    sources.appendChild(
      button("系统声音", () => begin("system_audio", null), "speech-recorder-source"),
    );
    sources.appendChild(
      button("麦克风", () => begin("microphone", null), "speech-recorder-source"),
    );
    panel.appendChild(sources);

    if (devices.length > 0) {
      const select = document.createElement("select");
      select.className = "speech-recorder-devices";
      select.setAttribute("aria-label", "麦克风设备");
      for (const device of devices) {
        const option = document.createElement("option");
        option.value = device.id;
        option.textContent = device.label;
        select.appendChild(option);
      }
      const start = button("开始录制", () => begin("microphone", select.value), "speech-recorder-start");
      panel.appendChild(select);
      panel.appendChild(start);
    }

    // The subtitle bar is reached from the speech surface; T33 wires the
    // launcher entry (T21 re-homes it as one of the six entries).
    panel.appendChild(
      button("打开字幕条", () => void speech.barOpen(), "speech-recorder-bar"),
    );
  };

  const renderRecording = (): void => {
    panel.appendChild(title("录制中"));
    if (sourceLabel !== null) {
      const source = document.createElement("p");
      source.className = "speech-recorder-source-name";
      source.textContent = `声源：${sourceLabel}`;
      panel.appendChild(source);
    }
    const indicator = document.createElement("p");
    indicator.className = "speech-recorder-indicator";
    indicator.textContent = "● 正在录制";
    panel.appendChild(indicator);
    const elapsed = document.createElement("p");
    elapsed.className = "speech-recorder-timer";
    elapsed.setAttribute("role", "timer");
    elapsed.textContent = formatElapsed();
    panel.appendChild(elapsed);
    panel.appendChild(button("停止", stop, "speech-recorder-stop"));

    const tick = (): void => {
      elapsed.textContent = formatElapsed();
    };
    timer = setInterval(tick, 1000);
  };

  const renderTaskCard = (): void => {
    panel.appendChild(title("录制已停止"));
    const card = document.createElement("div");
    card.className = "speech-recorder-task";
    const status = document.createElement("p");
    status.className = "speech-recorder-status";
    status.textContent = "已进入任务队列";
    card.appendChild(status);
    panel.appendChild(card);
    panel.appendChild(
      button("保存录音", save, "speech-recorder-save"),
    );
    panel.appendChild(button("关闭", close, "speech-recorder-close"));
  };

  const formatElapsed = (): string => {
    const ms = startedAt === null ? 0 : Math.max(0, Date.now() - startedAt);
    const total = Math.floor(ms / 1000);
    const hours = Math.floor(total / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const seconds = total % 60;
    const pad = (value: number): string => String(value).padStart(2, "0");
    return `${pad(hours)}:${pad(minutes)}:${pad(seconds)}`;
  };

  const begin = (source: AudioSourceKind, deviceId: string | null): void => {
    void (async () => {
      try {
        const result = await speech.startCapture(source, deviceId ?? undefined);
        captureId = result.capture_id;
        sourceLabel = sourceLabelOf(source, deviceId);
        startedAt = Date.now();
        render();
        startDevicePoll();
      } catch (error) {
        const message = messageOf(error);
        panel.textContent = "";
        panel.appendChild(title("无法开始录制"));
        panel.appendChild(errorBox(message));
        panel.appendChild(button("返回", () => render(), "speech-recorder-back"));
      }
    })();
  };

  const sourceLabelOf = (source: AudioSourceKind, deviceId: string | null): string => {
    if (source === "system_audio") return "系统声音";
    const device = devices.find((candidate) => candidate.id === deviceId);
    return device === undefined ? "麦克风" : `麦克风 · ${device.label}`;
  };

  const stop = (): void => {
    // A second click during an in-flight stop must not wipe the task card the
    // first stop is about to render.
    if (captureId === null || stopping) return;
    stopping = true;
    const id = captureId;
    void (async () => {
      try {
        const result = await speech.stopCapture(id);
        stopTimer();
        stopDevicePoll();
        captureId = null;
        jobId = result.job_id ?? null;
        assetId = result.asset_id ?? null;
        render();
      } catch (error) {
        const message = messageOf(error);
        panel.textContent = "";
        panel.appendChild(title("停止失败"));
        panel.appendChild(errorBox(message));
        panel.appendChild(button("重试", () => void stop(), "speech-recorder-back"));
      } finally {
        stopping = false;
      }
    })();
  };

  const save = (): void => {
    if (assetId === null) return;
    void (async () => {
      try {
        await speech.retainRecording(assetId);
        panel.querySelector<HTMLElement>(".speech-recorder-save")?.remove();
        const saved = document.createElement("p");
        saved.className = "speech-recorder-saved";
        saved.textContent = "已保存录音";
        panel.appendChild(saved);
      } catch (error) {
        panel.appendChild(errorBox(messageOf(error)));
      }
    })();
  };

  const close = (): void => {
    // No explicit save: the queued Job's generation sweep already owns the
    // `job_temp` asset; nothing to write here. Clear the local view state.
    stopTimer();
    stopDevicePoll();
    captureId = null;
    jobId = null;
    assetId = null;
    render();
  };

  const stopTimer = (): void => {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  };

  const stopDevicePoll = (): void => {
    if (devicePoll !== null) {
      clearInterval(devicePoll);
      devicePoll = null;
    }
  };

  // A mid-recording device loss or permission revocation must stop the timer
  // and surface the reason, never switch to the other microphone on its own.
  const surfaceTermination = (reason: string): void => {
    stopTimer();
    stopDevicePoll();
    captureId = null;
    jobId = null;
    assetId = null;
    panel.textContent = "";
    panel.appendChild(title("录制已终止"));
    panel.appendChild(errorBox(reason));
    panel.appendChild(button("返回", () => render(), "speech-recorder-back"));
  };

  const startDevicePoll = (): void => {
    if (devicePoll !== null) return;
    devicePoll = setInterval(() => {
      if (disposed || captureId === null) return;
      void speech
        .state()
        .then((state) => {
          if (disposed || captureId === null) return;
          const recording = state.recording;
          if (recording === null || recording.capture_id !== captureId) return;
          if (recording.state === "device_lost") {
            surfaceTermination("设备丢失，录制已终止");
          } else if (recording.state === "permission_denied") {
            surfaceTermination("权限被撤销，录制已终止");
          }
        })
        .catch(() => {
          /* a transient state read keeps the live timer */
        });
    }, 500);
  };

  // Populate the microphone device list before the first paint.
  void (async () => {
    try {
      const state = await speech.state();
      devices = state.audio_devices.microphone ?? [];
      render();
    } catch {
      render();
    }
  })();

  return () => {
    disposed = true;
    stopTimer();
    stopDevicePoll();
    root.textContent = "";
  };
}

function messageOf(error: unknown): string {
  if (error instanceof Error && "messageKey" in (error as { messageKey?: unknown })) {
    const key = (error as { messageKey?: unknown }).messageKey;
    if (typeof key === "string" && key !== "") return key;
  }
  return error instanceof Error ? error.message : "未知错误";
}
