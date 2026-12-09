import { describe, expect, it } from "vitest";

import {
  AssetUrlError,
  assetUrl,
  isAssetUrl,
  mediaUrl,
  parseAssetUrl,
  usesHttpScheme,
} from "../../src/ipc/asset-url";

const ASSET_ID = "019ba100-0000-7000-8000-0000000000aa";

const MACOS_UA =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15";
const WINDOWS_UA =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const ANDROID_UA =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";

const SCHEME_ASSET_ORIGIN = "transly://asset";
const SCHEME_MEDIA_ORIGIN = "transly://media";
const HTTP_ORIGIN = "http://transly.localhost";

describe("usesHttpScheme", () => {
  it("routes WebView2 and Android WebView through the HTTP origin", () => {
    expect(usesHttpScheme(WINDOWS_UA)).toBe(true);
    expect(usesHttpScheme(ANDROID_UA)).toBe(true);
  });

  it("keeps the custom scheme on WebKit", () => {
    expect(usesHttpScheme(MACOS_UA)).toBe(false);
    expect(usesHttpScheme("Mozilla/5.0 (iPhone; CPU iPhone OS 18_2)")).toBe(false);
    expect(usesHttpScheme("")).toBe(false);
  });
});

describe("transly asset URL", () => {
  it("builds the custom-scheme shape the WebKit handler accepts", () => {
    expect(assetUrl(ASSET_ID, "original", MACOS_UA)).toBe(
      `${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/original`,
    );
    expect(assetUrl(ASSET_ID, "thumb", MACOS_UA)).toBe(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/thumb`);
    expect(assetUrl(ASSET_ID, "page-12", MACOS_UA)).toBe(
      `${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/page-12`,
    );
    expect(mediaUrl(ASSET_ID, MACOS_UA)).toBe(`${SCHEME_MEDIA_ORIGIN}/${ASSET_ID}/original`);

    expect(parseAssetUrl(assetUrl(ASSET_ID, "preview", MACOS_UA))).toEqual({
      assetId: ASSET_ID,
      variant: "preview",
    });
  });

  it("builds the HTTP origin WebView2 and Android WebView intercept", () => {
    for (const userAgent of [WINDOWS_UA, ANDROID_UA]) {
      expect(assetUrl(ASSET_ID, "original", userAgent)).toBe(
        `${HTTP_ORIGIN}/asset/${ASSET_ID}/original`,
      );
      expect(mediaUrl(ASSET_ID, userAgent)).toBe(`${HTTP_ORIGIN}/media/${ASSET_ID}/original`);
    }
  });

  it("parses both platform origins back to the same identity", () => {
    expect(parseAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/original`)).toEqual({
      assetId: ASSET_ID,
      variant: "original",
    });
    expect(parseAssetUrl(`${HTTP_ORIGIN}/asset/${ASSET_ID}/original`)).toEqual({
      assetId: ASSET_ID,
      variant: "original",
    });
    expect(parseAssetUrl(assetUrl(ASSET_ID, "page-3", WINDOWS_UA))).toEqual({
      assetId: ASSET_ID,
      variant: "page-3",
    });
    expect(isAssetUrl(`${HTTP_ORIGIN}/asset/${ASSET_ID}/thumb`)).toBe(true);
    expect(isAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/thumb`)).toBe(true);
  });

  it("rejects traversal and non-canonical IDs before they reach the scheme handler", () => {
    expect(() => assetUrl("../../etc/passwd")).toThrow(AssetUrlError);
    expect(() => assetUrl("019BA100-0000-7000-8000-0000000000AA")).toThrow(AssetUrlError);
    expect(() => assetUrl(ASSET_ID, "../secret" as never)).toThrow(AssetUrlError);
    expect(() => assetUrl("../../etc/passwd", "original", WINDOWS_UA)).toThrow(AssetUrlError);
    expect(() => mediaUrl("../../etc/passwd", WINDOWS_UA)).toThrow(AssetUrlError);
    expect(() => mediaUrl("019BA100-0000-7000-8000-0000000000AA")).toThrow(AssetUrlError);

    expect(parseAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/../../etc/passwd`)).toBeNull();
    expect(parseAssetUrl(`${HTTP_ORIGIN}/asset/${ASSET_ID}/../../etc/passwd`)).toBeNull();
    expect(parseAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/page-0`)).toBeNull();
    expect(parseAssetUrl(`${HTTP_ORIGIN}/asset/${ASSET_ID}/page-0`)).toBeNull();
    expect(parseAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}`)).toBeNull();
    expect(parseAssetUrl("file:///tmp/secret.png")).toBeNull();
    expect(parseAssetUrl(`https://asset/${ASSET_ID}/original`)).toBeNull();
    expect(parseAssetUrl(`${HTTP_ORIGIN}/media/${ASSET_ID}/original`)).toBeNull();
    expect(isAssetUrl(`${SCHEME_ASSET_ORIGIN}/${ASSET_ID}/original`)).toBe(true);
    expect(isAssetUrl("transly://asset//original")).toBe(false);
  });
});
