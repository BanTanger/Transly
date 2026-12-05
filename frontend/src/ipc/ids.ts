/**
 * Canonical client-side identity.
 *
 * `transly_core::Id` is a lowercase UUIDv7 (`docs/design/15-data-model.md` §2.2),
 * while `crypto.randomUUID()` yields a v4 and the Rust entry rejects it with
 * `INVALID_ARGUMENT`. Every id the WebView sends is minted here.
 */

function hex(value: number, digits: number): string {
  return value.toString(16).padStart(digits, "0");
}

/** A UUIDv7: 48-bit millisecond timestamp, then 74 random bits. */
export function newId(now: number = Date.now()): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  const timestamp = BigInt(Math.floor(now));
  for (let index = 0; index < 6; index += 1) {
    bytes[index] = Number((timestamp >> BigInt(8 * (5 - index))) & 0xffn);
  }
  bytes[6] = 0x70 | (bytes[6]! & 0x0f);
  bytes[8] = 0x80 | (bytes[8]! & 0x3f);
  const parts: string[] = [];
  for (let index = 0; index < 16; index += 1) {
    parts.push(hex(bytes[index]!, 2));
  }
  const joined = parts.join("");
  return [
    joined.slice(0, 8),
    joined.slice(8, 12),
    joined.slice(12, 16),
    joined.slice(16, 20),
    joined.slice(20, 32),
  ].join("-");
}
