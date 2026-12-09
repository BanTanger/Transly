import { describe, expect, it } from "vitest";

import { dependencyHint, errorText, isModelComponent, messageText } from "../../src/app/messages";
import { IpcCallError } from "../../src/ipc/envelope";

describe("messageText", () => {
  it("renders the frozen stage key that a failed Job stores", () => {
    expect(messageText("stage.engine_transport", "INTERNAL_ERROR")).toBe("引擎通信失败");
  });

  it("renders a provider and a pipeline key", () => {
    expect(messageText("error.provider_disabled", "MODEL_UNAVAILABLE")).toBe(
      "未配置可用的模型服务",
    );
    expect(messageText("pipeline.not_implemented", "INTERNAL_ERROR")).toBe("该模式尚未实现");
  });

  it("renders a video-link rejection as its own sentence, not 引擎通信失败", () => {
    for (const key of [
      "stage.video_login_required",
      "stage.video_rate_limited",
      "stage.video_disk_full",
      "stage.video_extraction_failed",
    ]) {
      const text = messageText(key, "INTERNAL_ERROR");
      expect(text).not.toBe("引擎通信失败");
      expect(text).not.toBe(key);
    }
  });

  it("keeps an unknown key diagnosable and an empty key falls back to the code", () => {
    expect(messageText("stage.some_future_key", "INTERNAL_ERROR")).toBe("stage.some_future_key");
    expect(messageText("", "INTERNAL_ERROR")).toBe("INTERNAL_ERROR");
  });

  it("turns a missing model into an install instruction", () => {
    expect(messageText("stage.some_future_key", "MODEL_UNAVAILABLE")).toBe(
      "模型不可用，请在设置中安装模型",
    );
  });

  it("renders the speech-bar and command keys the Rust side emits", () => {
    // `scripts/check-message-keys.py` keeps this list complete; these two stand
    // in for the subtitle-bar and IPC families that used to show a wire name.
    expect(messageText("speech_bar.no_session", "INVALID_ARGUMENT")).toBe(
      "没有正在运行的字幕会话",
    );
    expect(messageText("error.srt_file_unreadable", "SOURCE_UNAVAILABLE")).toBe(
      "无法读取这个 SRT 文件",
    );
  });
});

describe("dependencyHint", () => {
  it("names both installers for the media binaries the bundle cannot ship", () => {
    for (const component of ["ffmpeg", "ffprobe"]) {
      const hint = dependencyHint(component);
      expect(hint).toContain("brew install ffmpeg");
      expect(hint).toContain("winget install Gyan.FFmpeg");
      expect(isModelComponent(component)).toBe(false);
    }
  });

  it("says a shipped inference runtime means a broken install that a reinstall repairs", () => {
    for (const component of ["onnxruntime", "sherpa-onnx", "sherpa_onnx"]) {
      expect(dependencyHint(component)).toBe(
        `缺少推理运行时 ${component}。本版本随包提供该运行时，缺失说明安装已损坏，请重新安装应用。`,
      );
      expect(isModelComponent(component)).toBe(false);
    }
  });

  it("says a runtime this build cannot ship stays unavailable after a reinstall", () => {
    for (const component of ["ctranslate2", "torch", "transformers"]) {
      expect(dependencyHint(component)).toBe(
        `缺少推理运行时 ${component}。本版本未随包提供，重新安装也不会补上；请改用可用的模型或云端服务。`,
      );
      expect(isModelComponent(component)).toBe(false);
    }
  });

  it("does not promise a reinstall fixes the faster-whisper name the engine emits", () => {
    expect(dependencyHint("faster-whisper")).toBe(
      "缺少推理运行时 faster-whisper。本版本未随包提供，重新安装也不会补上；请改用可用的模型或云端服务。",
    );
    expect(dependencyHint("faster-whisper")).not.toContain("请重新安装应用");
    expect(isModelComponent("faster-whisper")).toBe(false);
  });

  it("does not promise a reinstall fixes the whisper-cli name the engine emits", () => {
    expect(dependencyHint("whisper-cli")).toBe(
      "缺少推理运行时 whisper-cli。本版本未随包提供，重新安装也不会补上；请改用可用的模型或云端服务。",
    );
    expect(dependencyHint("whisper-cli")).not.toContain("请重新安装应用");
    expect(isModelComponent("whisper-cli")).toBe(false);
  });

  it("points a catalog model id at the model manager by name", () => {
    expect(dependencyHint("silero-vad-onnx")).toBe(
      "缺少模型权重 silero-vad-onnx。请先在「模型管理」中安装，再重新运行任务。",
    );
    expect(isModelComponent("silero-vad-onnx")).toBe(true);
  });
});

describe("errorText", () => {
  it("appends the failed-check detail Rust reports", () => {
    const reason = new IpcCallError({
      code: "INVALID_ARGUMENT",
      message_key: "update.incompatible_package",
      retryable: false,
      detail: "schema: readable 1-1 does not cover the current database 5",
    });

    expect(errorText(reason, "更新失败")).toBe(
      "新版本与当前数据不兼容，已停止更新。"
        + "（schema: readable 1-1 does not cover the current database 5）",
    );
  });

  it("keeps the plain copy when the failure has no detail", () => {
    const reason = new IpcCallError({
      code: "SOURCE_UNAVAILABLE",
      message_key: "update.network",
      retryable: true,
    });

    expect(errorText(reason, "更新失败")).toBe("网络不可用，稍后重试。");
    expect(errorText(new Error("not an IPC failure"), "更新失败")).toBe("更新失败");
  });

  it("names missing ffmpeg and models instead of a generic engine pause", () => {
    expect(messageText("stage.missing_ffprobe", "LOCAL_INFERENCE_FAILED")).toContain("ffprobe");
    expect(messageText("stage.missing_ffprobe", "LOCAL_INFERENCE_FAILED")).not.toBe("引擎尚未就绪");
    expect(messageText("stage.missing_silero_vad_onnx", "MODEL_UNAVAILABLE")).toContain("silero-vad-onnx");
    expect(messageText("stage.missing_runtime_faster_whisper", "LOCAL_INFERENCE_FAILED")).toContain(
      "faster-whisper",
    );
  });

});
