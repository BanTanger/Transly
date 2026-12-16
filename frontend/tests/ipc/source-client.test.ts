import { describe, expect, it } from "vitest";

import { ok } from "../../src/ipc/envelope";
import { createSourceClient } from "../../src/ipc/source-client";
import { FakeTransport } from "./fake-transport";

describe("source client", () => {
  it("sends the selected physical screen region with screenshot capture", async () => {
    const transport = new FakeTransport().on("quick_result_trigger", () => ok({ phase: "running" }));
    const region = {
      display_id: 2,
      rect: { x: 40, y: 60, width: 320, height: 180 },
    };

    await createSourceClient(transport).startScreenCapture("screenshot", region);

    expect(transport.calls).toEqual([
      {
        command: "quick_result_trigger",
        args: { kind: "screenshot", options: region },
      },
    ]);
  });

  it("keeps selection capture on the native selection command", async () => {
    const transport = new FakeTransport().on("desktop_quick_result_start", () => ok({ phase: "running" }));

    await createSourceClient(transport).startScreenCapture("selection");

    expect(transport.calls).toEqual([
      { command: "desktop_quick_result_start", args: { kind: "selection" } },
    ]);
  });

  it("creates an audio job with the granted path and translation options", async () => {
    const transport = new FakeTransport().on("create_audio_job", () => ok({ id: "audio-job" }));
    const input = {
      client_request_id: "audio-request",
      audio_path: "/granted/recording.wav",
      source_lang: "en" as const,
      options: { target_lang: "zh-Hans" },
    };

    const job = await createSourceClient(transport).createAudioJob(input);

    expect(job.id).toBe("audio-job");
    expect(transport.calls).toEqual([{ command: "create_audio_job", args: input }]);
  });

  it("sends normalized hardsub bounds for the selected document", async () => {
    const transport = new FakeTransport().on("video_set_hardsub_region", () => ok({ id: "video-job" }));
    const region = { x0: 0, y0: 0.72, x1: 1, y1: 0.98 };

    const job = await createSourceClient(transport).confirmHardsubRegion?.("video-doc", region);

    expect(job?.id).toBe("video-job");
    expect(transport.calls).toEqual([
      { command: "video_set_hardsub_region", args: { document_id: "video-doc", region } },
    ]);
  });

  it("routes PDF and web jobs through their own creation commands", async () => {
    const transport = new FakeTransport()
      .on("create_pdf_job", () => ok({ id: "pdf-job" }))
      .on("create_web_job", () => ok({ id: "web-job" }));
    const source = createSourceClient(transport);
    const common = { client_request_id: "request-1", source_lang: "en" as const, options: {} };

    await source.createPdfJob({ ...common, pdf_path: "/granted/document.pdf" });
    await source.createWebJob({ ...common, url: "https://example.com" });

    expect(transport.calls.map(({ command, args }) => ({ command, args }))).toEqual([
      {
        command: "create_pdf_job",
        args: { ...common, pdf_path: "/granted/document.pdf" },
      },
      { command: "create_web_job", args: { ...common, url: "https://example.com" } },
    ]);
  });
});
