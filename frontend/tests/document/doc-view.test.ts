import { afterEach, describe, expect, it, vi } from "vitest";

import { mountDocumentView } from "../../src/components/document/doc-view";
import { DocumentStore } from "../../src/app/store/document-store";
import { createIpc } from "../../src/ipc/adapter";
import { ok } from "../../src/ipc/envelope";
import type { SegmentSummary, TextBlock } from "../../src/generated/types";
import { FakeTransport } from "../ipc/fake-transport";
import {
  DOCUMENT_ID,
  makeDocumentSummary,
  makeJobSummary,
  makeSegmentSummary,
  uuid,
} from "../ipc/fixtures";

const ASSET_ID = "019ba100-0000-7000-8000-0000000000aa";

function translation(text: string): NonNullable<SegmentSummary["selected_translation"]> {
  return {
    execution_fingerprint: `sha256:${"a".repeat(64)}`,
    id: uuid(9),
    input_fingerprint: `sha256:${"b".repeat(64)}`,
    origin: "model",
    quality: "standard",
    target_lang: "zh-Hans",
    text,
    text_ref: null,
    version: 1,
  };
}

function makeBlock(segmentId: string, ordinal: number, bbox: [number, number, number, number]): TextBlock {
  return {
    asset_id: ASSET_ID,
    bbox: { x0: bbox[0], y0: bbox[1], x1: bbox[2], y1: bbox[3] },
    confidence: 0.9,
    container_path: [0, 0, ordinal],
    id: uuid(20 + ordinal),
    order_source: "extractor",
    ordinal,
    page_index: 0,
    polygon: [
      [bbox[0], bbox[1]],
      [bbox[2], bbox[1]],
      [bbox[2], bbox[3]],
      [bbox[0], bbox[3]],
    ],
    segment_id: segmentId,
    source_end: 5,
    source_start: 0,
    structure: {
      alt: null,
      block_type: "text",
      column: null,
      heading_level: null,
      language: "ja",
      links: [],
      list_index: null,
      list_ordered: null,
      row: null,
      title: null,
    },
    style: {
      align: "start",
      background: null,
      bubble_polygon: null,
      font_family: null,
      font_size_norm: null,
      foreground: null,
      mask_asset_id: null,
      rotation_deg: 0,
      stroke_color: null,
      stroke_width_norm: null,
    },
    writing_mode: "vertical_rl",
  };
}

interface Harness {
  readonly transport: FakeTransport;
  readonly store: DocumentStore;
  readonly root: HTMLElement;
  readonly saveExport: ReturnType<typeof vi.fn>;
  readonly confirmHardsubRegion: ReturnType<typeof vi.fn>;
}

async function harness(options: {
  readonly summary?: Parameters<typeof makeDocumentSummary>[0];
  readonly segments?: SegmentSummary[];
  readonly blocks?: Record<string, TextBlock[]>;
  readonly exportState?: "succeeded" | "failed";
}): Promise<Harness> {
  const transport = new FakeTransport();
  const summary = makeDocumentSummary({ kind: "image", segment_count: 2, translated_count: 2, ...options.summary });
  transport.on("get_document", () => ok(summary));
  const segments = options.segments ?? [
    makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      source_text: "こんにちは",
      selected_translation: translation("你好"),
    }),
    makeSegmentSummary(1, {
      block_count: 1,
      kind: "bubble",
      source_text: "さようなら",
      selected_translation: translation("再见"),
    }),
  ];
  transport.on("list_segments", () =>
    ok({ document_id: DOCUMENT_ID, document_revision: summary.revision, items: segments, next_cursor: null }),
  );
  transport.on("list_text_blocks", (args) =>
    ok({
      segment_id: String(args["segment_id"]),
      document_revision: summary.revision,
      items: options.blocks?.[String(args["segment_id"])] ?? [],
      next_cursor: null,
    }),
  );
  transport.on("export_document", () => ok(makeJobSummary({ state: options.exportState ?? "succeeded" })));
  const store = new DocumentStore({ ipc: createIpc(transport), documentId: DOCUMENT_ID, jobId: null });
  await store.open();
  const root = document.createElement("div");
  const saveExport = vi.fn(async () => ({ status: "saved" as const, file_name: "样本.srt" }));
  const confirmHardsubRegion = vi.fn(async () => {});
  mountDocumentView({ root, ipc: createIpc(transport), store, saveExport, confirmHardsubRegion });
  return { transport, store, root, saveExport, confirmHardsubRegion };
}

async function settle(): Promise<void> {
  for (let index = 0; index < 6; index += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function query<T extends Element>(root: HTMLElement, selector: string): T {
  const element = root.querySelector<T>(selector);
  if (element === null) throw new Error(`missing ${selector}`);
  return element;
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("document view: image page", () => {
  it("places translations to the right of the loaded original and links bubbles to them", async () => {
    const segmentA = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      source_text: "こんにちは",
      selected_translation: translation("你好"),
    });
    const segmentB = makeSegmentSummary(1, {
      block_count: 1,
      kind: "bubble",
      source_text: "さようなら",
      selected_translation: translation("再见"),
    });
    const { root } = await harness({
      segments: [segmentA, segmentB],
      blocks: {
        [segmentA.id]: [makeBlock(segmentA.id, 0, [0.1, 0.1, 0.3, 0.25])],
        [segmentB.id]: [makeBlock(segmentB.id, 1, [0.6, 0.55, 0.8, 0.7])],
      },
    });
    await settle();

    const image = query<HTMLImageElement>(root, '[data-testid="document-image"]');
    expect(image.hidden).toBe(false);
    expect(image.src).toContain(`${ASSET_ID}/original`);

    const layout = query<HTMLElement>(root, ".doc-image-layout");
    expect(layout.classList.contains("doc-image-layout--split")).toBe(true);
    const children = Array.from(layout.children).map((child) => child.className);
    expect(children[0]).toContain("doc-image-pane");
    expect(children.some((name) => name.includes("doc-translations"))).toBe(true);

    const bubbles = root.querySelectorAll<HTMLButtonElement>('[data-testid="document-image-bubble"]');
    expect(bubbles.length).toBe(2);
    expect(query<HTMLElement>(root, '[data-testid="document-image-hint"]').textContent).toContain("2 处文字");

    bubbles[0]?.click();
    const detail = query<HTMLElement>(root, '[data-testid="document-image-detail"]');
    expect(detail.hidden).toBe(false);
    expect(detail.textContent).toContain("你好");
    expect(query<HTMLElement>(root, `[data-segment-id="${segmentA.id}"]`).classList.contains("is-selected")).toBe(true);
  });

  it("numbers each translation row the same as its bubble, even without a box", async () => {
    const segmentA = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      source_text: "こんにちは",
      selected_translation: translation("你好"),
    });
    const segmentB = makeSegmentSummary(1, {
      block_count: 1,
      kind: "bubble",
      source_text: "さようなら",
      selected_translation: translation("再见"),
    });
    const segmentC = makeSegmentSummary(2, {
      block_count: 0,
      kind: "bubble",
      source_text: "おやすみ",
      selected_translation: translation("晚安"),
    });
    const { root } = await harness({
      segments: [segmentA, segmentB, segmentC],
      blocks: {
        [segmentA.id]: [makeBlock(segmentA.id, 0, [0.1, 0.1, 0.3, 0.25])],
        [segmentB.id]: [makeBlock(segmentB.id, 1, [0.6, 0.55, 0.8, 0.7])],
      },
    });
    await settle();

    const rows = root.querySelectorAll<HTMLElement>('[data-testid="segment-row"]');
    expect(
      Array.from(rows).map((row) => row.querySelector('[data-testid="segment-index"]')?.textContent),
    ).toEqual(["1", "2", "3"]);

    const bubbles = Array.from(
      root.querySelectorAll<HTMLButtonElement>('[data-testid="document-image-bubble"]'),
    );
    expect(bubbles.map((bubble) => bubble.dataset["index"])).toEqual(["1", "2"]);

    bubbles[1]?.click();
    expect(rows[1]?.classList.contains("is-selected")).toBe(true);
    expect(bubbles[1]?.classList.contains("is-selected")).toBe(true);
    expect(rows[0]?.classList.contains("is-selected")).toBe(false);

    rows[0]?.click();
    expect(rows[0]?.classList.contains("is-selected")).toBe(true);
    expect(bubbles[0]?.classList.contains("is-selected")).toBe(true);
  });

  it("scrolls the translation pane to the row of a clicked bubble", async () => {
    const segmentA = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      source_text: "こんにちは",
      selected_translation: translation("你好"),
    });
    const segmentB = makeSegmentSummary(1, {
      block_count: 1,
      kind: "bubble",
      source_text: "さようなら",
      selected_translation: translation("再见"),
    });
    const { root } = await harness({
      segments: [segmentA, segmentB],
      blocks: {
        [segmentA.id]: [makeBlock(segmentA.id, 0, [0.1, 0.1, 0.3, 0.25])],
        [segmentB.id]: [makeBlock(segmentB.id, 1, [0.6, 0.55, 0.8, 0.7])],
      },
    });
    await settle();

    const rows = root.querySelectorAll<HTMLElement>('[data-testid="segment-row"]');
    const scrollIntoView = vi.fn();
    rows[1]!.scrollIntoView = scrollIntoView;

    const bubbles = root.querySelectorAll<HTMLButtonElement>('[data-testid="document-image-bubble"]');
    bubbles[1]?.click();

    expect(scrollIntoView).toHaveBeenCalledWith({ block: "center", behavior: "smooth" });
  });

  it("keeps the original visible but draws no bubble when OCR returned only full-page boxes", async () => {
    const segment = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      selected_translation: translation("你好"),
    });
    const { root } = await harness({
      segments: [segment],
      blocks: { [segment.id]: [makeBlock(segment.id, 0, [0, 0, 1, 1])] },
    });
    await settle();

    expect(query<HTMLImageElement>(root, '[data-testid="document-image"]').hidden).toBe(false);
    expect(root.querySelectorAll('[data-testid="document-image-bubble"]').length).toBe(0);
    expect(query<HTMLElement>(root, '[data-testid="document-image-hint"]').textContent).toContain("未返回文字坐标");
  });
});

describe("document view: export", () => {
  it("saves the produced subtitle through the native save bridge", async () => {
    const { root, saveExport } = await harness({
      summary: { kind: "subtitle", segment_count: 2, translated_count: 2 },
    });

    query<HTMLButtonElement>(root, '[data-testid="document-export"]').click();
    expect(query<HTMLElement>(root, '[data-testid="document-inspector"]').hidden).toBe(false);
    query<HTMLButtonElement>(root, '[data-testid="document-export-format-srt"]').click();
    await settle();

    expect(saveExport).toHaveBeenCalledWith(DOCUMENT_ID, "srt");
    expect(query<HTMLElement>(root, '[data-testid="export-status"]').textContent).toContain("已保存");
    expect(query<HTMLElement>(root, '[data-testid="document-inspector"]').hidden).toBe(false);
  });

  it("offers the format list per document kind and exports the clicked one", async () => {
    const { root, saveExport } = await harness({
      summary: { kind: "audio", segment_count: 2, translated_count: 2 },
    });

    const rows = root.querySelectorAll<HTMLButtonElement>(".export-format-row");
    expect(Array.from(rows).map((row) => row.dataset["testid"])).toEqual([
      "document-export-format-srt",
      "document-export-format-ass",
      "document-export-format-vtt",
      "document-export-format-json",
    ]);

    query<HTMLButtonElement>(root, '[data-testid="document-export-format-vtt"]').click();
    await settle();
    expect(saveExport).toHaveBeenCalledWith(DOCUMENT_ID, "vtt");
  });
});

describe("document view: page zoom", () => {
  it("fits the whole page at 100% and grows from that fitted width when zoomed", async () => {
    const segment = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      selected_translation: translation("你好"),
    });
    const { root } = await harness({
      segments: [segment],
      blocks: { [segment.id]: [makeBlock(segment.id, 0, [0.1, 0.1, 0.3, 0.2])] },
    });
    await settle();

    const stage = query<HTMLElement>(root, ".doc-image-stage");
    Object.defineProperty(stage, "clientWidth", { value: 600, configurable: true });
    Object.defineProperty(stage, "clientHeight", { value: 900, configurable: true });

    query<HTMLButtonElement>(root, '[data-testid="document-export"]').click();
    expect(query<HTMLElement>(root, ".doc-image-layout").classList.contains("doc-image-layout--split")).toBe(true);
    expect(query<HTMLElement>(root, ".doc-translations").hidden).toBe(false);

    query<HTMLButtonElement>(root, '[aria-label="放大图片"]').click();
    expect(query<HTMLElement>(root, '[data-testid="document-image-zoom"]').textContent).toBe("120%");
    expect(query<HTMLElement>(root, ".doc-image-zoom").style.width).toBe("720px");
    query<HTMLButtonElement>(root, '[aria-label="适应窗口"]').click();
    expect(query<HTMLElement>(root, '[data-testid="document-image-zoom"]').textContent).toBe("100%");
    expect(query<HTMLElement>(root, ".doc-image-zoom").style.width).toBe("600px");
  });
});

describe("document view: pinch zoom", () => {
  it("zooms on a ctrl-modified wheel, which is how a trackpad pinch arrives", async () => {
    const segment = makeSegmentSummary(0, {
      block_count: 1,
      kind: "bubble",
      selected_translation: translation("你好"),
    });
    const { root } = await harness({
      segments: [segment],
      blocks: { [segment.id]: [makeBlock(segment.id, 0, [0.1, 0.1, 0.3, 0.2])] },
    });
    await settle();

    const stage = query<HTMLElement>(root, ".doc-image-stage");
    stage.dispatchEvent(
      new WheelEvent("wheel", { deltaY: -100, ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(query<HTMLElement>(root, '[data-testid="document-image-zoom"]').textContent).toBe("110%");
  });
});

describe("document view: video result", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("confirms only valid video regions and reuses the displayed document", async () => {
    vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
    const { root, confirmHardsubRegion } = await harness({ summary: { kind: "video" } });
    await settle();
    const video = query<HTMLVideoElement>(root, '[data-testid="document-video"]');
    video.dispatchEvent(new Event("loadedmetadata"));
    const confirm = query<HTMLButtonElement>(root, '[data-testid="confirm-hardsub-region"]');
    const top = query<HTMLInputElement>(root, '[aria-label="上边界"]');
    top.value = "99";
    confirm.click();
    expect(confirmHardsubRegion).not.toHaveBeenCalled();
    top.value = "65";
    confirm.click();
    expect(confirmHardsubRegion).toHaveBeenCalledWith(DOCUMENT_ID, {
      x0: 0, y0: 0.65, x1: 1, y1: 0.98,
    });
  });

  it("serves the picture by document id, overlays the active cue and seeks from the timeline", async () => {
    vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
    vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(async () => {});
    const { root } = await harness({
      summary: { kind: "video", segment_count: 2, translated_count: 2 },
      segments: [
        makeSegmentSummary(0, {
          start_ms: 0,
          end_ms: 2000,
          source_text: "最初の文",
          selected_translation: translation("第一句"),
        }),
        makeSegmentSummary(1, {
          start_ms: 2000,
          end_ms: 4000,
          source_text: "次の文",
          selected_translation: translation("第二句"),
        }),
      ],
    });
    await settle();

    const video = query<HTMLVideoElement>(root, '[data-testid="document-video"]');
    expect(video.getAttribute("src")).toBe(`transly://media/${DOCUMENT_ID}/original`);
    // The sidebar is the export surface and opens for a video result.
    expect(query<HTMLElement>(root, '[data-testid="document-inspector"]').hidden).toBe(false);
    expect(query<HTMLElement>(root, ".inspector-head h3").textContent).toBe("字幕文件");
    expect(query<HTMLElement>(root, '[data-testid="document-media-timeline"]').hidden).toBe(false);

    Object.defineProperty(video, "duration", { configurable: true, value: 4 });
    video.dispatchEvent(new Event("loadedmetadata"));
    expect(query<HTMLElement>(root, '[data-testid="document-media-hint"]').textContent).toContain(
      "画面已就绪",
    );

    Object.defineProperty(video, "currentTime", {
      configurable: true,
      writable: true,
      value: 2.5,
    });
    video.dispatchEvent(new Event("timeupdate"));
    const overlay = query<HTMLElement>(root, '[data-testid="document-media-overlay"]');
    expect(overlay.hidden).toBe(false);
    expect(overlay.textContent).toContain("次の文");
    expect(overlay.textContent).toContain("第二句");
    expect(query<HTMLElement>(root, ".doc-media-target").textContent).toBe("第二句");

    const timeButtons = root.querySelectorAll<HTMLButtonElement>('[data-testid="segment-time"]');
    expect(timeButtons.length).toBe(2);
    timeButtons[0]?.click();
    expect(video.currentTime).toBe(0);

    query<HTMLButtonElement>(root, '[data-testid="document-media-font-inc"]').click();
    expect(query<HTMLElement>(root, '[data-testid="document-media-font-label"]').textContent).toBe(
      "110%",
    );
  });
});
