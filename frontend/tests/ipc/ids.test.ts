import { describe, expect, it } from "vitest";

import { newId } from "../../src/ipc/ids";

const PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

describe("canonical ids", () => {
  it("mints a lowercase UUIDv7 that transly_core::Id accepts", () => {
    const value = newId(1_700_000_000_000);
    expect(value).toMatch(PATTERN);
    // Timestamp prefix is the millisecond value, big endian.
    expect(value.slice(0, 8)).toBe("018bcfe5");
  });

  it("keeps two ids distinct", () => {
    expect(newId()).not.toBe(newId());
  });
});
