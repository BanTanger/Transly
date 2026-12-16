import { afterEach, describe, expect, it, vi } from "vitest";

import {
  mountQuickResult,
  remedyFor,
  type QuickSurfaceView,
} from "../../src/components/quick-result/result";

const ASSET_ID = "019ba100-0000-7000-8000-0000000000aa";
const CREATED_AT = "2026-12-04T00:00:00.000Z";

function emptyView(patch: Partial<QuickSurfaceView> = {}): QuickSurfaceView {
  return {
    phase: "running",
    engine: "云端服务 · DeepSeek",
    originalText: "今日は晴れです。",
    translationText: null,
    imageUrl: null,
    progress: {
      state: "running",
      stage: "translate",
      completed: 2,
      total: 8,
      unit: "segment",
      pipeline: "subtitle",
      createdAt: CREATED_AT,
      updatedAt: CREATED_AT,
    },
    warnings: [],
    blockedCount: 0,
    error: null,
    cancelled: false,
    canCancel: true,
    needsInput: false,
    ...patch,
  };
}

function harness() {
  const root = document.createElement("div");
  const actions = {
    cancel: vi.fn(),
    close: vi.fn(),
    consentCopy: vi.fn(),
    openPreferences: vi.fn(),
  };
  const handle = mountQuickResult({ root, actions });
  const query = <T extends Element>(selector: string): T => {
    const element = root.querySelector<T>(selector);
    if (element === null) throw new Error(`missing ${selector}`);
    return element;
  };
  return { root, actions, handle, query };
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("quick-result component", () => {
  it("renders progress, original text and the cancel action while running", () => {
    const { handle, query } = harness();
    handle.update(emptyView());

    expect(query<HTMLElement>('[data-testid="quick-result-phase"]').textContent).toBe("处理中");
    const progress = query<HTMLElement>('[data-testid="quick-result-progress"]');
    expect(progress.textContent?.startsWith("进行中 · 第 5/8 步 · 翻译中 · 2/8 段 · 25% · 已用 ")).toBe(
      true,
    );
    expect(query<HTMLElement>('[data-testid="quick-result-original"]').hidden).toBe(false);
    expect(query<HTMLElement>('[data-testid="quick-result-cancel"]').hidden).toBe(false);
    expect(query<HTMLElement>('[data-testid="quick-result-translation"]').hidden).toBe(true);
    expect(query<HTMLElement>('[data-testid="quick-result-engine"]').textContent).toBe(
      "云端服务 · DeepSeek",
    );
    const bar = query<HTMLElement>('[data-testid="quick-result-bar"]');
    expect(bar.hidden).toBe(false);
    expect(bar.getAttribute("data-indeterminate")).toBeNull();
    expect(bar.getAttribute("aria-valuenow")).toBe("2");
  });

  it("keeps the bar visible and indeterminate when the total is unknown", () => {
    const { handle, query } = harness();
    const running = emptyView().progress;
    if (running === null) throw new Error("fixture progress is missing");
    handle.update(emptyView({ progress: { ...running, completed: 3, total: null } }));
    const bar = query<HTMLElement>('[data-testid="quick-result-bar"]');
    expect(bar.hidden).toBe(false);
    expect(bar.getAttribute("data-indeterminate")).toBe("true");
    expect(bar.getAttribute("aria-valuetext")).toBe("正在执行，进度未知");

    handle.update(
      emptyView({ phase: "succeeded", translationText: "好", canCancel: false }),
    );
    expect(bar.hidden).toBe(true);
  });

  it("hides the engine line when no engine can be named", () => {
    const { handle, query } = harness();
    handle.update(emptyView({ engine: "" }));
    expect(query<HTMLElement>('[data-testid="quick-result-engine"]').hidden).toBe(true);
  });

  it("shows the rendered translation and hides cancel once succeeded", () => {
    const { handle, query } = harness();
    handle.update(
      emptyView({ phase: "succeeded", translationText: "今天天气晴朗。", canCancel: false }),
    );
    expect(query<HTMLElement>('[data-testid="quick-result-translation"]').hidden).toBe(false);
    expect(
      query<HTMLElement>('[data-testid="quick-result-translation"]').textContent,
    ).toContain("今天天气晴朗。");
    expect(query<HTMLElement>('[data-testid="quick-result-cancel"]').hidden).toBe(true);
  });

  it("renders an OCR low-confidence warning next to the result", () => {
    const { handle, query } = harness();
    handle.update(
      emptyView({
        phase: "succeeded",
        translationText: "译文",
        canCancel: false,
        warnings: [{ code: "OCR_LOW_CONFIDENCE", message: "0.42" }],
      }),
    );
    const warnings = query<HTMLElement>('[data-testid="quick-result-warnings"]');
    expect(warnings.hidden).toBe(false);
    const items = warnings.querySelectorAll('[data-testid="quick-result-warning"]');
    expect(items).toHaveLength(1);
    expect(items[0]?.textContent).toContain("OCR 低置信度");
    expect(items[0]?.textContent).toContain("0.42");
  });

  it("shows the blocked count and never claims everything was translated", () => {
    const { handle, query } = harness();
    handle.update(
      emptyView({
        phase: "succeeded",
        translationText: "仅这段译文",
        blockedCount: 2,
        canCancel: false,
        warnings: [{ code: "KEYWORD_BLOCKED", message: "" }],
      }),
    );
    const blocked = query<HTMLElement>('[data-testid="quick-result-blocked"]');
    expect(blocked.hidden).toBe(false);
    expect(blocked.textContent).toContain("2 段");
    expect(blocked.textContent).toContain("保留原文");
    expect(blocked.textContent).not.toContain("全部已翻译");
    expect(query<HTMLElement>('[data-testid="quick-result"]').textContent).not.toContain(
      "全部已翻译",
    );
  });

  it("offers the executable remedy for a missing model", () => {
    const { handle, query } = harness();
    handle.update(
      emptyView({
        phase: "failed",
        progress: null,
        canCancel: false,
        error: {
          code: "MODEL_UNAVAILABLE",
          message_key: "error.model_unavailable",
          retryable: false,
          component: null,
        },
      }),
    );
    const error = query<HTMLElement>('[data-testid="quick-result-error"]');
    expect(error.hidden).toBe(false);
    expect(error.textContent).toContain("本地模型不可用");
    const remedy = query<HTMLButtonElement>('[data-testid="quick-result-remedy"]');
    expect(remedy.hidden).toBe(false);
    expect(remedy.textContent).toBe("打开设置安装模型");
    expect(remedy.dataset["settings"]).toBe("true");
  });

  it("keeps the captured image visible for a failed OCR and offers copy/OCR after an unreadable selection", () => {
    const { handle, query } = harness();
    handle.update(
      emptyView({
        phase: "failed",
        progress: null,
        canCancel: false,
        originalText: null,
        imageUrl: `transly://asset/${ASSET_ID}/original`,
        error: {
          code: "MODEL_UNAVAILABLE",
          message_key: "error.model_unavailable",
          retryable: false,
          component: null,
        },
      }),
    );
    const image = query<HTMLImageElement>('[data-testid="quick-result-image"]');
    expect(image.hidden).toBe(false);
    expect(image.getAttribute("src")).toBe(`transly://asset/${ASSET_ID}/original`);

    handle.update(
      emptyView({
        phase: "needs_input",
        originalText: null,
        progress: null,
        canCancel: false,
        needsInput: true,
        error: {
          code: "INPUT_REQUIRED",
          message_key: "capture.selection_unavailable",
          retryable: false,
          component: null,
        },
      }),
    );
    expect(query<HTMLElement>('[data-testid="quick-result-remedies"]').hidden).toBe(false);
    expect(query<HTMLElement>('[data-testid="quick-result-copy"]').hidden).toBe(false);
    expect(query<HTMLElement>('[data-testid="quick-result-ocr-hint"]').textContent).toContain(
      "截图快捷键",
    );
  });

  it("never shows a translation after cancel, even if one was rendered before", () => {
    const { handle, query } = harness();
    handle.update(emptyView({ phase: "succeeded", translationText: "旧译文", canCancel: false }));
    expect(query<HTMLElement>('[data-testid="quick-result-translation"]').hidden).toBe(false);

    handle.update(
      emptyView({ phase: "cancelled", translationText: "旧译文", cancelled: true, canCancel: false }),
    );
    expect(query<HTMLElement>('[data-testid="quick-result-cancelled"]').hidden).toBe(false);
    expect(query<HTMLElement>('[data-testid="quick-result-translation"]').hidden).toBe(true);
    expect(query<HTMLElement>('[data-testid="quick-result"]').dataset["cancelled"]).toBe("true");
  });

  it("wires cancel and close to the provided actions", () => {
    const { handle, query, actions } = harness();
    handle.update(emptyView());
    query<HTMLButtonElement>('[data-testid="quick-result-cancel"]').click();
    query<HTMLButtonElement>('[data-testid="quick-result-close"]').click();
    expect(actions.cancel).toHaveBeenCalledTimes(1);
    expect(actions.close).toHaveBeenCalledTimes(1);
  });

  it("advances the elapsed line on a timer and freezes it at a terminal state", () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      vi.setSystemTime(new Date(CREATED_AT));
      const { handle, query } = harness();
      handle.update(emptyView());
      const elapsed = query<HTMLElement>('[data-testid="quick-result-elapsed"]');
      expect(elapsed.textContent).toBe(" · 已用 00:00");

      // No new event: the local tick, and the stall hint once a minute passes.
      vi.advanceTimersByTime(65_000);
      expect(elapsed.textContent).toBe(" · 已用 01:05 · 60 秒无新事件");

      const running = emptyView().progress;
      if (running === null) throw new Error("fixture progress is missing");
      handle.update(
        emptyView({
          phase: "failed",
          canCancel: false,
          progress: {
            ...running,
            state: "failed",
            updatedAt: new Date(Date.parse(CREATED_AT) + 5_000).toISOString(),
          },
        }),
      );
      expect(elapsed.textContent).toBe(" · 已用 00:05");
      vi.advanceTimersByTime(30_000);
      expect(elapsed.textContent).toBe(" · 已用 00:05");
      handle.destroy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the frozen elapsed total for a succeeded and a cancelled Job", () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      vi.setSystemTime(new Date(CREATED_AT));
      const { handle, query } = harness();
      const running = emptyView().progress;
      if (running === null) throw new Error("fixture progress is missing");
      const line = query<HTMLElement>('[data-testid="quick-result-progress"]');
      const summary = line.firstElementChild;
      const elapsed = query<HTMLElement>('[data-testid="quick-result-elapsed"]');

      handle.update(
        emptyView({
          phase: "succeeded",
          canCancel: false,
          progress: {
            ...running,
            state: "succeeded",
            updatedAt: new Date(Date.parse(CREATED_AT) + 90_000).toISOString(),
          },
        }),
      );
      // The state text and count leave, the total stays at updated - created.
      expect(line.hidden).toBe(false);
      expect(summary?.textContent).toBe("");
      expect(elapsed.textContent).toBe("已用 01:30");
      vi.advanceTimersByTime(30_000);
      expect(elapsed.textContent).toBe("已用 01:30");

      handle.update(
        emptyView({
          phase: "cancelled",
          cancelled: true,
          canCancel: false,
          progress: {
            ...running,
            state: "cancelled",
            updatedAt: new Date(Date.parse(CREATED_AT) + 7_000).toISOString(),
          },
        }),
      );
      expect(elapsed.textContent).toBe("已用 00:07");
      vi.advanceTimersByTime(10_000);
      expect(elapsed.textContent).toBe("已用 00:07");
      handle.destroy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("classifies a dependency failure into binary, runtime and model remedies", () => {
    const dependency = {
      code: "DEPENDENCY_MISSING",
      message_key: "stage.dependency_missing",
      retryable: false,
    };
    const binary = remedyFor({ ...dependency, component: "ffprobe" });
    expect(binary?.message).toContain("brew install ffmpeg");
    expect(binary?.label).toBe("安装后重新运行");
    expect(binary?.settings).toBe(false);

    const runtime = remedyFor({ ...dependency, component: "sherpa-onnx" });
    expect(runtime?.message).toContain("安装已损坏");
    expect(runtime?.settings).toBe(false);

    const model = remedyFor({ ...dependency, component: "silero-vad-onnx" });
    expect(model?.message).toContain("模型权重 silero-vad-onnx");
    expect(model?.label).toBe("打开设置安装模型");
    expect(model?.settings).toBe(true);
  });

  it("maps permission and engine failures to a settings remedy", () => {
    expect(
      remedyFor({
        code: "PERMISSION_DENIED",
        message_key: "capture.permission_denied",
        retryable: false,
        component: null,
      })?.settings,
    ).toBe(true);
    expect(
      remedyFor({
        code: "MODEL_UNAVAILABLE",
        message_key: "error.engine_unavailable",
        retryable: false,
        component: null,
      })?.label,
    ).toBe("打开设置");
  });
});
