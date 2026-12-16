import { describe, expect, it } from "vitest";

import { isVideoHost, linkTargetOf, normalizeVideoLink } from "../../src/app/link-target";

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


  it("routes a direct image file to the image pipeline", () => {
    expect(linkTargetOf("https://cdn.example.com/shots/page.png")).toBe("image");
    expect(linkTargetOf("https://cdn.example.com/art/cover.JPEG?token=1")).toBe("image");
    expect(linkTargetOf("https://cdn.example.com/x.webp")).toBe("image");
    expect(linkTargetOf("https://cdn.example.com/remote.php?file=scan.gif&sig=ab")).toBe("image");
  });

  it("keeps a page about an image file on the page pipeline", () => {
    expect(linkTargetOf("https://example.com/page.png.html")).toBe("web");
  });

  it("routes a direct media file to the video pipeline", () => {
    expect(linkTargetOf("https://cdn.example.com/clips/movie.mp4")).toBe("video");
    expect(linkTargetOf("https://cdn.example.com/hls/index.M3U8?token=abc")).toBe("video");
    expect(linkTargetOf("https://cdn.example.com/audio/interview.mp3")).toBe("video");
  });

  it("routes a media file named by a query parameter to the video pipeline", () => {
    // A CDN script path: the extension lives in `file`, and `acctoken` is the
    // only thing that makes the link resolve, so the query must survive.
    expect(
      linkTargetOf(
        "https://us-cdn05-prem.boomio-cdn.com/remote_control.php?file=movie.mp4&acctoken=secret",
      ),
    ).toBe("video");
  });

  it("keeps a page link with query parameters on the page pipeline", () => {
    expect(linkTargetOf("https://example.com/post?utm_source=feed&utm_medium=rss")).toBe("web");
    expect(linkTargetOf("https://example.com/download?file=notes.pdf")).toBe("web");
    // The extension must be the last suffix: a page about the file is a page.
    expect(linkTargetOf("https://example.com/page.mp4.html")).toBe("web");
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

describe("video link normalization", () => {
  it("prepends https:// to a bare host and path", () => {
    expect(normalizeVideoLink("bilibili.com/video/BV1piCwzBEgh/")).toBe(
      "https://bilibili.com/video/BV1piCwzBEgh/",
    );
    expect(normalizeVideoLink("www.bilibili.com/video/BV1Wb1czGEh2/?spm_id_from=333")).toBe(
      "https://www.bilibili.com/video/BV1Wb1czGEh2/?spm_id_from=333",
    );
  });

  it("keeps an existing http or https scheme unchanged", () => {
    expect(normalizeVideoLink("https://www.bilibili.com/video/BV1Wb1czGEh2/")).toBe(
      "https://www.bilibili.com/video/BV1Wb1czGEh2/",
    );
    expect(normalizeVideoLink("http://example.com/watch?v=9")).toBe(
      "http://example.com/watch?v=9",
    );
  });

  it("leaves any other absolute URL alone for the strict backend to reject", () => {
    expect(normalizeVideoLink("ftp://example.com/a")).toBe("ftp://example.com/a");
    expect(normalizeVideoLink("file:///tmp/a.mp4")).toBe("file:///tmp/a.mp4");
  });

  it.each([
    "/tmp/movie.mp4",
    "./video.example.com/clip",
    "word/clip.mp4",
    "user@example.com/watch",
    "example..com/watch",
    "example.com:99999/watch",
    "https://",
  ])("does not turn %s into an HTTPS link", (input) => {
    expect(normalizeVideoLink(input)).toBe(input);
  });

  it("does not prepend a scheme to blank or multi-token input", () => {
    expect(normalizeVideoLink("")).toBe("");
    expect(normalizeVideoLink("   ")).toBe("");
    expect(normalizeVideoLink("看看这个 bilibili.com/video/BV1 怎么样")).toBe(
      "看看这个 bilibili.com/video/BV1 怎么样",
    );
  });
});
