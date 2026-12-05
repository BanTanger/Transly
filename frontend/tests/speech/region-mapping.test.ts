import { describe, expect, it } from "vitest";

import { displayUnion, mapRegionToDisplay } from "../../src/features/speech/region-mapping";
import type { DisplayInfo } from "../../src/ipc/speech-client";

// A monitor left of the primary (scale 1) and the primary itself (scale 2).
const left: DisplayInfo = {
  id: 1,
  bounds: { x: -1920, y: 0, width: 1920, height: 1080 },
  scale: 1,
  primary: false,
};
const primary: DisplayInfo = {
  id: 0,
  bounds: { x: 0, y: 0, width: 1920, height: 1080 },
  scale: 2,
  primary: true,
};

describe("region mapping", () => {
  it("maps an overlay selection to the host display's physical pixels", () => {
    // Overlay (0,0) is the left display's top-left; a 100×50 box stays in it.
    const target = mapRegionToDisplay([left, primary], { x: 0, y: 0, width: 100, height: 50 });
    expect(target).toEqual({ display_id: 1, rect: { x: 0, y: 0, width: 100, height: 50 } });
  });

  it("scales a selection into the primary display's physical pixels", () => {
    // Overlay (1920,0) is the primary's top-left (global 0,0) at scale 2.
    const target = mapRegionToDisplay([left, primary], { x: 1920, y: 0, width: 200, height: 100 });
    expect(target).toEqual({ display_id: 0, rect: { x: 0, y: 0, width: 400, height: 200 } });
  });

  it("rejects an empty or unmappable selection", () => {
    expect(mapRegionToDisplay([primary], { x: 0, y: 0, width: 0, height: 10 })).toBeNull();
    expect(mapRegionToDisplay([], { x: 0, y: 0, width: 10, height: 10 })).toBeNull();
  });

  it("trims a seam-crossing box to the primary display's bounds", () => {
    // A drag whose center lands on the primary but whose left edge crosses the
    // seam into the left monitor must not map to a negative origin: the part
    // outside the primary is trimmed, keeping the rect valid for capture.
    const target = mapRegionToDisplay([left, primary], { x: 1870, y: 0, width: 200, height: 100 });
    expect(target).toEqual({ display_id: 0, rect: { x: 0, y: 0, width: 300, height: 200 } });
  });

  it("trims a seam-crossing box to the left display's bounds", () => {
    // Center resolves to the left display; the part crossing into the primary
    // is trimmed so the right edge never passes the left display's width.
    const target = mapRegionToDisplay([left, primary], { x: 1890, y: 0, width: 40, height: 100 });
    expect(target).toEqual({ display_id: 1, rect: { x: 1890, y: 0, width: 30, height: 100 } });
  });

  it("keeps a flush-edge drag as the full display", () => {
    // A box exactly covering the primary stays flush, not trimmed, even at the
    // full physical width.
    const target = mapRegionToDisplay([left, primary], { x: 1920, y: 0, width: 1920, height: 1080 });
    expect(target).toEqual({ display_id: 0, rect: { x: 0, y: 0, width: 3840, height: 2160 } });
  });

  it("computes the union frame across every display", () => {
    expect(displayUnion([left, primary])).toEqual({ width: 3840, height: 1080, x: -1920, y: 0 });
    expect(displayUnion([])).toEqual({ width: 1440, height: 900, x: 0, y: 0 });
  });
});
