import { describe, expect, it } from "vitest";

import { messageText } from "../../src/app/messages";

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
