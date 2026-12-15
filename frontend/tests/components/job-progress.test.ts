import { describe, expect, it } from "vitest";

import {
  elapsedLabel,
  engineLabel,
  estimatedRemainingSeconds,
  formatElapsed,
  formatProgress,
  pipelineStages,
  pipelineStep,
  progressPercent,
  progressSummary,
  stepLabel,
} from "../../src/components/job-progress";

const CREATED_AT = "2026-12-04T00:00:00.000Z";

function at(seconds: number): number {
  return Date.parse(CREATED_AT) + seconds * 1000;
}

describe("elapsed time", () => {
  it("formats m:ss under an hour and h:mm:ss at or above it", () => {
    expect(formatElapsed(0)).toBe("00:00");
    expect(formatElapsed(59_000)).toBe("00:59");
    expect(formatElapsed(60_000)).toBe("01:00");
    expect(formatElapsed(3_599_000)).toBe("59:59");
    expect(formatElapsed(3_600_000)).toBe("1:00:00");
    // Never negative, even if the host clock steps back.
    expect(formatElapsed(-5_000)).toBe("00:00");
  });

  it("advances while the Job is live and freezes once it is terminal", () => {
    const live = { createdAt: CREATED_AT, updatedAt: new Date(at(130)).toISOString(), terminal: false };
    expect(elapsedLabel(live, at(134))).toBe("已用 02:14");

    // A terminal Job stops at updated_at - created_at, whatever the clock says.
    const terminal = {
      createdAt: CREATED_AT,
      updatedAt: new Date(at(134)).toISOString(),
      terminal: true,
    };
    expect(elapsedLabel(terminal, at(900))).toBe("已用 02:14");
  });

  it("says so when a live Job has shown no event for a minute", () => {
    const quiet = {
      createdAt: CREATED_AT,
      updatedAt: new Date(at(10)).toISOString(),
      terminal: false,
    };
    // Exactly 60s without an event is still fine; the hint starts after it.
    expect(elapsedLabel(quiet, at(70))).toBe("已用 01:10");
    expect(elapsedLabel(quiet, at(71))).toBe("已用 01:11 · 60 秒无新事件");
    // A terminal Job never claims to be waiting on a worker.
    expect(elapsedLabel({ ...quiet, terminal: true }, at(71))).toBe("已用 00:10");
  });

  it("shows nothing rather than a made-up duration for an unparsable start", () => {
    expect(elapsedLabel({ createdAt: "", updatedAt: CREATED_AT, terminal: false }, at(5))).toBe("");
  });
});

describe("progress count", () => {
  it("appends the unit so 128/640 reads as segments or pages", () => {
    expect(formatProgress({ completed: 128, total: 640, unit: "segment" })).toBe("128/640 段");
    expect(formatProgress({ completed: 3, total: 12, unit: "page" })).toBe("3/12 页");
    expect(formatProgress({ completed: 512, total: 4096, unit: "byte" })).toBe("512 B / 4 KiB");
    expect(formatProgress({ completed: 900, total: 2_500, unit: "millisecond" })).toBe(
      "900/2500 毫秒",
    );
    expect(formatProgress({ completed: 2, total: 8, unit: "step" })).toBe("2/8 步");
  });

  it("keeps the count and drops the suffix for an unknown unit or a missing total", () => {
    expect(formatProgress({ completed: 5, total: 9, unit: "widget" })).toBe("5/9");
    expect(formatProgress({ completed: 5, total: null, unit: "segment" })).toBe("5 段");
  });
});

describe("pipeline step", () => {
  it("counts the current stage as in progress on a single-path pipeline", () => {
    // audio: ingest, vad, transcribe, segment, ...
    expect(pipelineStep("audio", "ingest")).toEqual({ index: 1, total: 9 });
    expect(pipelineStep("audio", "segment")).toEqual({ index: 4, total: 9 });
    expect(pipelineStep("audio", "cleanup")).toEqual({ index: 9, total: 9 });
    expect(stepLabel("subtitle", "translate")).toBe("第 5/8 步");
  });

  it("picks the shortest legal path that contains the stage", () => {
    // capture has seven paths containing `ocr`; the shortest is
    // capture_input → detect_text → ocr → segment, so it is 3 of 8.
    expect(pipelineStep("capture", "ocr")).toEqual({ index: 3, total: 8 });
    // `translate` sits at 4 of 6 on the shortest capture path.
    expect(pipelineStep("capture", "translate")).toEqual({ index: 4, total: 6 });
    // video_link: the shortest path with `segment` is the bitmap-subtitle one
    // (9 stages), even though earlier paths also contain it.
    expect(pipelineStep("video_link", "segment")).toEqual({ index: 4, total: 9 });
  });

  it("breaks a shortest-path tie by stagePaths order", () => {
    // video_link keeps two 10-stage paths for `vad` (download_audio and
    // extract_audio). The earlier one in stagePaths wins, and here both agree
    // on the position; the rule matters when they would not.
    const paths = [
      "probe_media download_audio vad transcribe segment screen_keywords translate reflow_subtitles export cleanup".split(
        " ",
      ),
      "probe_media extract_audio vad transcribe segment screen_keywords translate reflow_subtitles export cleanup".split(
        " ",
      ),
    ];
    const positions = paths.map((path) => ({ index: path.indexOf("vad") + 1, total: path.length }));
    expect(positions[0]).toEqual(positions[1]);
    expect(pipelineStep("video_link", "vad")).toEqual(positions[0]);
  });

  it("degrades a stage on no legal path to no step at all", () => {
    // subtitle never runs a hard-subtitle OCR stage.
    expect(pipelineStep("subtitle", "ocr_hardsub")).toBeNull();
    expect(stepLabel("subtitle", "ocr_hardsub")).toBe("");
    // A pipeline this build does not know is not a 0/0 claim either.
    expect(pipelineStep("plugin_pipeline", "translate")).toBeNull();
  });
});

describe("engine label", () => {
  const local = {
    kind: "local",
    models: { translate: "qwen3-4b-q4_k_m" },
    name: "本地翻译 · qwen3-4b-q4_k_m",
  };
  const cloud = {
    kind: "cloud",
    models: { translate: "deepseek-chat" },
    name: "DeepSeek",
  };

  it("names the local model and the cloud service", () => {
    expect(
      engineLabel({ profileId: "p1", profile: local, profilesLoaded: true }),
    ).toBe("本地模型 · qwen3-4b-q4_k_m");
    expect(
      engineLabel({ profileId: "p2", profile: cloud, profilesLoaded: true }),
    ).toBe("云端服务 · DeepSeek（deepseek-chat）");
  });

  it("never invents an engine before the profile list or for an unknown id", () => {
    expect(engineLabel({ profileId: "p1", profile: null, profilesLoaded: false })).toBe("");
    expect(engineLabel({ profileId: "p1", profile: null, profilesLoaded: true })).toBe(
      "翻译引擎不可用",
    );
    expect(engineLabel({ profileId: null, profile: null, profilesLoaded: true })).toBe(
      "翻译引擎未指定",
    );
  });
});

describe("byte progress", () => {
  it("shows a readable current size, the total and the live percent", () => {
    expect(
      formatProgress({
        completed: 12.4 * 1024 * 1024,
        total: 87.6 * 1024 * 1024,
        unit: "byte",
      }),
    ).toBe("12.4 MiB / 87.6 MiB");
    expect(progressPercent({ completed: 14, total: 100 })).toBe(14);
    expect(progressPercent({ completed: 14, total: null })).toBeNull();
    expect(progressPercent({ completed: 14, total: 0 })).toBeNull();
  });

  it("shows only the written bytes while the total is unknown", () => {
    expect(formatProgress({ completed: 3_400_000, total: null, unit: "byte" })).toBe("3.2 MiB");
  });

  it("adds the percent and the eta only when both are known", () => {
    expect(
      progressSummary({ completed: 12, total: 48, unit: "byte" }, 41),
    ).toBe("12 B / 48 B · 25% · 预计剩余 00:41");
    expect(progressSummary({ completed: 12, total: 48, unit: "byte" }, null)).toBe(
      "12 B / 48 B · 25%",
    );
    expect(progressSummary({ completed: 12, total: null, unit: "byte" }, 41)).toBe("12 B");
    // A finished stage never promises a remaining time.
    expect(progressSummary({ completed: 48, total: 48, unit: "byte" }, 41)).toBe(
      "48 B / 48 B · 100%",
    );
  });

  it("computes the eta from at least five seconds of real movement", () => {
    const base = 1_000_000;
    expect(
      estimatedRemainingSeconds(
        [
          { at: base, completed: 0 },
          { at: base + 4_000, completed: 4_000_000 },
        ],
        20_000_000,
        base + 4_000,
      ),
    ).toBeNull();

    const samples = [
      { at: base, completed: 0 },
      { at: base + 5_000, completed: 5_000_000 },
    ];
    // 1 MB/s over the window, 15 MB left → 15 s.
    expect(estimatedRemainingSeconds(samples, 20_000_000, base + 5_000)).toBe(15);
    expect(estimatedRemainingSeconds(samples, 20_000_000, base + 6_000)).toBe(18);
    expect(estimatedRemainingSeconds(samples, 20_000_000, base + 15_000)).toBeNull();
    expect(estimatedRemainingSeconds(samples, null, base + 5_000)).toBeNull();
    // No byte movement is not a rate.
    expect(
      estimatedRemainingSeconds(
        [
          { at: base, completed: 5_000_000 },
          { at: base + 8_000, completed: 5_000_000 },
        ],
        20_000_000,
        base + 8_000,
      ),
    ).toBeNull();
  });
});

describe("step list", () => {
  it("marks completed, active and pending steps on the chosen path", () => {
    const entries = pipelineStages("audio", "transcribe", ["ingest", "vad", "transcribe"]);
    expect(entries).not.toBeNull();
    const list = entries ?? [];
    expect(list.map((entry) => entry.status)).toEqual([
      "done",
      "done",
      "active",
      "pending",
      "pending",
      "pending",
      "pending",
      "pending",
      "pending",
    ]);
    expect(list[0]?.stage).toBe("ingest");
    expect(list[2]?.index).toBe(3);
  });

  it("keeps page stages when the first snapshot starts after ingest", () => {
    const entries = pipelineStages("capture", "translate", ["render_pages", "segment", "screen_keywords", "translate"]);
    expect(entries?.find((entry) => entry.stage === "render_pages")?.status).toBe("done");
    expect(entries?.find((entry) => entry.stage === "translate")?.status).toBe("active");
  });

  it("uses the observed prefix to keep a branch the Job already ran", () => {
    // The bitmap branch precedes the audio fallback; the shortest path for
    // `download_audio` alone would not contain it.
    const seen = [
      "probe_media",
      "extract_bitmap_subtitle",
      "ocr_bitmap_subtitle",
      "download_audio",
    ];
    const entries = pipelineStages("video_link", "download_audio", seen) ?? [];
    expect(entries.filter((entry) => entry.status === "done").map((entry) => entry.stage)).toEqual(seen.slice(0, 3));
    expect(entries.find((entry) => entry.stage === "download_audio")?.status).toBe("active");
    expect(entries.find((entry) => entry.stage === "parse_subtitle")?.status).toBe("skipped");
    expect(entries.find((entry) => entry.stage === "ocr_hardsub")?.status).toBe("skipped");
    expect(entries.find((entry) => entry.stage === "transcribe")?.status).toBe("pending");
  });

  it("returns nothing for a stage outside every legal path", () => {
    expect(pipelineStages("subtitle", "ocr_hardsub", [])).toBeNull();
  });
});
