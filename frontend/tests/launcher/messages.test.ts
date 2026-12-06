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
    expect(messageText("stage.engine_not_ready", "MODEL_UNAVAILABLE")).toBe(
      "模型不可用，请在设置中安装模型",
    );
  });
});
