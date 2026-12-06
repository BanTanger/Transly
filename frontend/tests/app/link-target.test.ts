import { describe, expect, it } from "vitest";

import { isVideoHost, linkTargetOf } from "../../src/app/link-target";

describe("composer link classification", () => {
  it("keeps plain text as text", () => {
    expect(linkTargetOf("こんにちは")).toBe("text");
    expect(linkTargetOf("  hello world  ")).toBe("text");
    expect(linkTargetOf("")).toBe("text");
  });

  it("keeps a URL inside a sentence as text", () => {
    expect(linkTargetOf("看看这个 https://www.bilibili.com/video/BV1Wb1czGEh2/ 怎么样")).toBe(
      "text",
    );
    expect(linkTargetOf("https://example.com/a\nhttps://example.com/b")).toBe("text");
  });

  it("routes a bilibili link to the video pipeline", () => {
    expect(
      linkTargetOf(
        "https://www.bilibili.com/video/BV1Wb1czGEh2/?spm_id_from=333.1387.homepage.video_card.click&vd_source=2e2bfda6d934ded5322975ea3994ea7c",
      ),
    ).toBe("video");
    expect(linkTargetOf("https://b23.tv/abcd")).toBe("video");
    expect(linkTargetOf("https://youtu.be/dQw4w9WgXcQ")).toBe("video");
    expect(linkTargetOf("https://m.youtube.com/watch?v=dQw4w9WgXcQ")).toBe("video");
  });

  it("routes every other http(s) URL to the page pipeline", () => {
    expect(linkTargetOf("https://example.com/slow-mornings")).toBe("web");
    expect(linkTargetOf("http://127.0.0.1:8080/a")).toBe("web");
    // A lookalike host must not inherit a video site.
    expect(linkTargetOf("https://notbilibili.com/video/x")).toBe("web");
    expect(linkTargetOf("https://bilibili.com.evil.test/x")).toBe("web");
  });

  it("treats non-http schemes and bare hosts as text", () => {
    expect(linkTargetOf("file:///tmp/a.srt")).toBe("text");
    expect(linkTargetOf("ftp://example.com/a")).toBe("text");
    expect(linkTargetOf("www.bilibili.com/video/BV1Wb1czGEh2/")).toBe("text");
  });

  it("matches a video host and its subdomains only", () => {
    expect(isVideoHost("bilibili.com")).toBe(true);
    expect(isVideoHost("www.bilibili.com")).toBe(true);
    expect(isVideoHost("bilibili.com.evil.test")).toBe(false);
    expect(isVideoHost("example.com")).toBe(false);
  });
});
