import { describe, expect, it } from "vitest";

import { AssetUrlError, assetUrl, isAssetUrl, parseAssetUrl } from "../../src/ipc/asset-url";

const ASSET_ID = "019ba100-0000-7000-8000-0000000000aa";

describe("transly asset URL", () => {
  it("builds the only shape the scheme handler accepts", () => {
    expect(assetUrl(ASSET_ID)).toBe(`transly://asset/${ASSET_ID}/original`);
    expect(assetUrl(ASSET_ID, "thumb")).toBe(`transly://asset/${ASSET_ID}/thumb`);
    expect(assetUrl(ASSET_ID, "page-12")).toBe(`transly://asset/${ASSET_ID}/page-12`);

    expect(parseAssetUrl(assetUrl(ASSET_ID, "preview"))).toEqual({
      assetId: ASSET_ID,
      variant: "preview",
    });
  });

  it("rejects traversal and non-canonical IDs before they reach the scheme handler", () => {
    expect(() => assetUrl("../../etc/passwd")).toThrow(AssetUrlError);
    expect(() => assetUrl("019BA100-0000-7000-8000-0000000000AA")).toThrow(AssetUrlError);
    expect(() => assetUrl(ASSET_ID, "../secret" as never)).toThrow(AssetUrlError);

    expect(parseAssetUrl(`transly://asset/${ASSET_ID}/../../etc/passwd`)).toBeNull();
    expect(parseAssetUrl(`transly://asset/${ASSET_ID}/page-0`)).toBeNull();
    expect(parseAssetUrl(`transly://asset/${ASSET_ID}`)).toBeNull();
    expect(parseAssetUrl("file:///tmp/secret.png")).toBeNull();
    expect(parseAssetUrl(`https://asset/${ASSET_ID}/original`)).toBeNull();
    expect(isAssetUrl(`transly://asset/${ASSET_ID}/original`)).toBe(true);
    expect(isAssetUrl("transly://asset//original")).toBe(false);
  });
});
