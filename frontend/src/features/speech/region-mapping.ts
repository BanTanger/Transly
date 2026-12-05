/**
 * The calibration region picker's coordinate mapping (T33).
 *
 * The picker is a full-screen transparent overlay whose viewport spans the
 * union of every display in *global logical* coordinates. A drag selection is
 * therefore expressed in overlay CSS pixels, relative to the union origin.
 * This module maps that selection back to the shape the capture layer expects:
 * the id of the display that hosts the selection plus a rectangle in that
 * display's own *physical pixel* space (top-left at `(0, 0)`, scaled by the
 * display's DPI factor).
 *
 * The mapping is a pure function so it is exercised directly; the real screen
 * capture itself remains NOT VERIFIED (no installed app, no real display).
 */

import type { BarRegion } from "../../ipc/speech-client";
import type { DisplayInfo } from "../../ipc/speech-client";

export interface RegionTarget {
  readonly display_id: number;
  readonly rect: BarRegion;
}

/**
 * Map an overlay selection (union-relative logical pixels) to a display id plus
 * a physical-pixel rectangle. Returns `null` for an empty or unmappable
 * selection (no displays, or a zero-area box).
 */
export function mapRegionToDisplay(
  displays: readonly DisplayInfo[],
  selection: BarRegion,
): RegionTarget | null {
  if (displays.length === 0) return null;
  if (selection.width < 1 || selection.height < 1) return null;

  const unionX = Math.min(...displays.map((display) => display.bounds.x));
  const unionY = Math.min(...displays.map((display) => display.bounds.y));
  const global = {
    x: unionX + selection.x,
    y: unionY + selection.y,
    width: selection.width,
    height: selection.height,
  };

  // The selection belongs to the display that contains its center. A box
  // straddling two displays resolves to its center's display, which matches
  // how the capture layer plans a region against a single display.
  const centerX = global.x + global.width / 2;
  const centerY = global.y + global.height / 2;
  const contains = (display: DisplayInfo): boolean =>
    centerX >= display.bounds.x &&
    centerX < display.bounds.x + display.bounds.width &&
    centerY >= display.bounds.y &&
    centerY < display.bounds.y + display.bounds.height;
  const target = displays.find(contains) ?? displays.find((d) => d.primary) ?? displays[0]!;

  // Global logical → the display's local physical pixel space, then trim the
  // rect to the target display's physical bounds. A drag that straddles a
  // display seam resolves to its center's display, but the part of the box
  // that crosses the seam must not produce a negative origin or an edge past
  // the display, or the capture layer's `Region::is_valid` rejects every
  // sample and calibration silently never starts.
  const displayWidth = target.bounds.width * target.scale;
  const displayHeight = target.bounds.height * target.scale;
  const rawX = Math.round((global.x - target.bounds.x) * target.scale);
  const rawY = Math.round((global.y - target.bounds.y) * target.scale);
  const rawRight = rawX + Math.round(global.width * target.scale);
  const rawBottom = rawY + Math.round(global.height * target.scale);
  const x = Math.max(0, rawX);
  const y = Math.max(0, rawY);
  const width = Math.max(0, Math.min(rawRight, displayWidth) - x);
  const height = Math.max(0, Math.min(rawBottom, displayHeight) - y);
  if (width < 1 || height < 1) return null;
  return {
    display_id: target.id,
    rect: { x, y, width, height },
  };
}

/**
 * The union of every display's global logical bounds, as the overlay's
 * viewport `(width, height)` and origin `(x, y)`. This is what the Rust side
 * sizes the region window to, so the frontend can also use it to bound a
 * selection that must stay inside the union.
 */
export function displayUnion(
  displays: readonly DisplayInfo[],
): { width: number; height: number; x: number; y: number } {
  if (displays.length === 0) return { width: 1440, height: 900, x: 0, y: 0 };
  const minX = Math.min(...displays.map((display) => display.bounds.x));
  const minY = Math.min(...displays.map((display) => display.bounds.y));
  const maxX = Math.max(...displays.map((display) => display.bounds.x + display.bounds.width));
  const maxY = Math.max(...displays.map((display) => display.bounds.y + display.bounds.height));
  return { width: maxX - minX, height: maxY - minY, x: minX, y: minY };
}
