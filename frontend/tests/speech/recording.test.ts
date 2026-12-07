import { afterEach, describe, expect, it, vi } from "vitest";

import { mountRecordingView } from "../../src/features/speech/recording-view";
import type { SpeechMountContext } from "../../src/features/speech/mount";
import { createSpeechClient } from "../../src/ipc/speech-client";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { FakeTransport, settle } from "../ipc/fake-transport";

const CAPTURE_ID = "cap-1";
const JOB_ID = "019ba100-0000-7000-8000-0000000000aa";
const ASSET_ID = "019ba100-0000-7000-8000-0000000000bb";

function context(
  root: HTMLElement,
  transport: FakeTransport,
  windowLabel = "launcher",
): SpeechMountContext {
  return {
    root,
    ipc: {} as SpeechMountContext["ipc"],
    settings: createSettingsClient(transport),
    providers: {} as SpeechMountContext["providers"],
    openPreferences: async () => {},
    windowLabel,
    title: "语音",
    speech: createSpeechClient(transport),
  };
}

function mount(transport: FakeTransport, windowLabel = "launcher"): HTMLElement {
  const root = document.createElement("div");
  document.body.appendChild(root);
  mountRecordingView(context(root, transport, windowLabel));
  return root;
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("recording view", () => {
  it("shows the two sources before recording", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
        permissions: {},
      },
    }));
    const root = mount(transport);
    await settle();

    expect(root.textContent).toContain("系统声音");
    expect(root.textContent).toContain("麦克风");
    // No capture was started.
    expect(transport.commands()).not.toContain("desktop_start_capture");
  });

  it("starts system audio and shows the indicator, timer and stop", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
        permissions: {},
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        source: "system_audio",
        device_id: null,
        state: "recording",
        started_at: "2026-12-06T00:00:00.000Z",
      },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("正在录制");
    expect(root.querySelector('[role="timer"]')).not.toBeNull();
    expect(root.textContent).toContain("停止");
    expect(transport.commands()).toContain("desktop_start_capture");
  });

  it("turns a stop into a task card with save and close", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
        permissions: {},
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        source: "system_audio",
        device_id: null,
        state: "recording",
        started_at: "2026-12-06T00:00:00.000Z",
      },
    }));
    transport.on("desktop_stop_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        job_id: JOB_ID,
        document_id: "doc-1",
        asset_id: ASSET_ID,
        duration_ms: 1200,
        outcome: "stopped",
      },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();
    (root.querySelector(".speech-recorder-stop") as HTMLButtonElement).click();
    await settle();

    // The task card replaces the recording surface; it never fakes "识别中".
    expect(root.textContent).toContain("已进入任务队列");
    expect(root.textContent).not.toContain("识别中");
    expect(root.textContent).toContain("保存录音");
    expect(root.textContent).toContain("关闭");
  });

  it("saves a recording through retain_recording", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
        permissions: {},
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        source: "system_audio",
        device_id: null,
        state: "recording",
        started_at: "2026-12-06T00:00:00.000Z",
      },
    }));
    transport.on("desktop_stop_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        job_id: JOB_ID,
        asset_id: ASSET_ID,
        outcome: "stopped",
      },
    }));
    transport.on("retain_recording", () => ({
      schema_version: 1,
      ok: true,
      data: { asset_id: ASSET_ID, retention: "persistent" },
    }));
    const root = mount(transport);
    await settle();
    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();
    (root.querySelector(".speech-recorder-stop") as HTMLButtonElement).click();
    await settle();

    (root.querySelector(".speech-recorder-save") as HTMLButtonElement).click();
    await settle();

    expect(transport.commands()).toContain("retain_recording");
    expect(root.textContent).toContain("已保存录音");
  });

  it("surfaces a permission denial without switching the microphone", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
        permissions: {},
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: false,
      error: { code: "PERMISSION_DENIED", message_key: "speech.permission_denied", retryable: false },
    }));
    const root = mount(transport);
    await settle();
    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("无法开始录制");
    expect(root.textContent).toContain("speech.permission_denied");
    // The only capture command is the denied system-audio start; no microphone
    // start was attempted.
    const captureCalls = transport.calls.filter((c) => c.command === "desktop_start_capture");
    expect(captureCalls).toHaveLength(1);
    expect(captureCalls[0]?.args.kind).toBe("system_audio");
  });

  it("opens the subtitle bar from the speech surface", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
      },
    }));
    transport.on("speech_bar_open", () => ({ schema_version: 1, ok: true, data: null }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-recorder-bar") as HTMLButtonElement).click();
    await settle();

    expect(transport.commands()).toContain("speech_bar_open");
  });

  it("shows the source name while recording", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        source: "system_audio",
        device_id: null,
        state: "recording",
        started_at: "2026-12-06T00:00:00.000Z",
      },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();

    expect(root.textContent).toContain("声源：系统声音");
  });

  it("ignores a second stop while the first is in flight", async () => {
    const transport = new FakeTransport();
    transport.on("desktop_get_state", () => ({
      schema_version: 1,
      ok: true,
      data: {
        audio_devices: { system_audio: [], microphone: [] },
        recording: null,
      },
    }));
    transport.on("desktop_start_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        source: "system_audio",
        device_id: null,
        state: "recording",
        started_at: "2026-12-06T00:00:00.000Z",
      },
    }));
    transport.on("desktop_stop_capture", () => ({
      schema_version: 1,
      ok: true,
      data: {
        capture_id: CAPTURE_ID,
        job_id: JOB_ID,
        asset_id: ASSET_ID,
        outcome: "stopped",
      },
    }));
    const root = mount(transport);
    await settle();

    (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
    await settle();

    const stopButton = root.querySelector(".speech-recorder-stop") as HTMLButtonElement;
    stopButton.click();
    stopButton.click();
    await settle();

    const stopCalls = transport.calls.filter((c) => c.command === "desktop_stop_capture");
    expect(stopCalls).toHaveLength(1);
  });

  it("surfaces a device loss during recording", async () => {
    vi.useFakeTimers();
    try {
      const transport = new FakeTransport();
      transport.on("desktop_get_state", () => ({
        schema_version: 1,
        ok: true,
        data: {
          audio_devices: { system_audio: [], microphone: [] },
          recording: { capture_id: CAPTURE_ID, state: "device_lost", started_at: "2026-12-06T00:00:00.000Z" },
          displays: [],
        },
      }));
      transport.on("desktop_start_capture", () => ({
        schema_version: 1,
        ok: true,
        data: {
          capture_id: CAPTURE_ID,
          source: "system_audio",
          device_id: null,
          state: "recording",
          started_at: "2026-12-06T00:00:00.000Z",
        },
      }));
      const root = mount(transport);
      await settle();

      (root.querySelector(".speech-recorder-source") as HTMLButtonElement).click();
      await settle();

      // The recording started; the 500 ms device poll reads device_lost.
      await vi.advanceTimersByTimeAsync(500);
      await settle();

      expect(root.textContent).toContain("录制已终止");
      expect(root.textContent).toContain("设备丢失");
      // No stop command was issued: the device loss already ended the capture.
      expect(transport.commands()).not.toContain("desktop_stop_capture");
    } finally {
      vi.useRealTimers();
    }
  });
});
