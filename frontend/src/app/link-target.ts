/**
 * One rule for what a pasted string is.
 *
 * The home composer accepts text, a web page link, a video link and a direct
 * image link. A Job fixes its pipeline at creation, so the composer must
 * classify before it calls a creator: a plain word stays text, a video-site
 * link or a URL that names one media file opens the `video_link` pipeline
 * (download/probe/subtitles/ASR), a URL that names one image file opens the
 * image/OCR pipeline via `create_image_job`, and every other http(s) URL is a
 * web page for `web_link`.
 *
 * The host list is deliberately short: only sites whose canonical URL is a
 * single video. A news site, a tweet or a forum post may embed a video, but
 * sending those to `video_link` would fail where the page extractor works.
 */

export type LinkTarget = "text" | "web" | "video" | "image";

/** Sites where a pasted link is a video, matched on the host and its subdomains. */
const VIDEO_HOSTS: readonly string[] = [
  "bilibili.com",
  "bilibili.tv",
  "b23.tv",
  "youtube.com",
  "youtu.be",
  "nicovideo.jp",
  "nico.ms",
  "vimeo.com",
  "dailymotion.com",
  "dai.ly",
  "douyin.com",
  "iesdouyin.com",
  "tiktok.com",
  "kuaishou.com",
  "iqiyi.com",
  "youku.com",
  "v.qq.com",
  "mgtv.com",
  "xigua.com",
  "ixigua.com",
  "twitch.tv",
];

/**
 * Classify one composer submission.
 *
 * Text that is not exactly one http(s) URL stays text, including multi-line
 * input and a sentence that merely contains a link: the user asked for that
 * text to be translated.
 */
export function linkTargetOf(input: string): LinkTarget {
  const trimmed = input.trim();
  if (trimmed === "" || /\s/.test(trimmed)) return "text";
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return "text";
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return "text";
  // Image before video: a CDN path ending in .png must not fall through to web,
  // and media containers (mp4/…) stay on the video pipeline below.
  if (isImageUrl(url)) return "image";
  if (isVideoHost(url.hostname.toLowerCase()) || isMediaUrl(url)) return "video";
  return "web";
}

/** Image containers a direct link can serve; a page never ends with one. */
const IMAGE_EXTENSIONS: readonly string[] = [
  "png",
  "jpg",
  "jpeg",
  "webp",
  "bmp",
  "tif",
  "tiff",
  "gif",
  "avif",
  "heic",
  "heif",
];

/** Only video mode accepts a bare hostname, optionally followed by a port. */
export function normalizeVideoLink(input: string): string {
  const trimmed = input.trim();
  if (/\s/.test(trimmed)) return trimmed;
  const authority = trimmed.split(/[/?#]/, 1)[0] ?? "";
  const host = authority.replace(/:\d+$/, "");
  if (!host.includes(".")) return trimmed;
  const label = /^[\p{L}\p{N}](?:[\p{L}\p{N}-]*[\p{L}\p{N}])?$/u;
  if (!host.split(".").every((part) => label.test(part))) return trimmed;

  const candidate = `https://${trimmed}`;
  try {
    new URL(candidate);
    return candidate;
  } catch {
    return trimmed;
  }
}

/** Media containers a direct link can serve; a page never ends with one. */
const MEDIA_EXTENSIONS: readonly string[] = [
  "mp4",
  "m4v",
  "mov",
  "webm",
  "mkv",
  "avi",
  "flv",
  "wmv",
  "mpg",
  "mpeg",
  "3gp",
  "m3u8",
  "mpd",
  "mp3",
  "m4a",
  "m4b",
  "aac",
  "flac",
  "wav",
  "ogg",
  "opus",
  "wma",
  "aiff",
  "aif",
];

function hasExtension(value: string, extensions: readonly string[]): boolean {
  const lower = value.toLowerCase();
  return extensions.some((extension) => lower.endsWith(`.${extension}`));
}

/**
 * `true` when the URL names one image file rather than a page.
 *
 * Same shapes as media URLs: path (`/shots/a.png`) or a CDN script that puts
 * the name in a parameter. The extension must be the last suffix.
 */
function isImageUrl(url: URL): boolean {
  if (hasExtension(url.pathname, IMAGE_EXTENSIONS)) return true;
  for (const value of url.searchParams.values()) {
    if (hasExtension(value, IMAGE_EXTENSIONS)) return true;
  }
  return false;
}

/**
 * `true` when the URL names one media file rather than a page.
 *
 * Direct links come in two shapes. The file is usually the path
 * (`/clips/a.mp4`), but a CDN can front it with a script and put the name in a
 * parameter (`/remote_control.php?file=a.mp4&acctoken=…`). The extension must
 * be the last suffix, so `a.mp4.html` stays a page. Only the URL is read: no
 * request is sent, and the query is never dropped, because an access token
 * lives there.
 */
function isMediaUrl(url: URL): boolean {
  if (hasExtension(url.pathname, MEDIA_EXTENSIONS)) return true;
  for (const value of url.searchParams.values()) {
    if (hasExtension(value, MEDIA_EXTENSIONS)) return true;
  }
  return false;
}

/** `true` for one of the video sites, including any subdomain of it. */
export function isVideoHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/\.$/, "");
  return VIDEO_HOSTS.some((candidate) => host === candidate || host.endsWith(`.${candidate}`));
}
