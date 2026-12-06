/**
 * One rule for what a pasted string is.
 *
 * The home composer accepts text, a web page link and a video link. A Job
 * fixes its pipeline at creation, so the composer must classify before it
 * calls a creator: a plain word stays text, a video-site link opens the
 * `video_link` pipeline (download/probe/subtitles/ASR), and every other
 * http(s) URL is a web page for `web_link`.
 *
 * The host list is deliberately short: only sites whose canonical URL is a
 * single video. A news site, a tweet or a forum post may embed a video, but
 * sending those to `video_link` would fail where the page extractor works.
 */

export type LinkTarget = "text" | "web" | "video";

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
  return isVideoHost(url.hostname.toLowerCase()) ? "video" : "web";
}

/** `true` for one of the video sites, including any subdomain of it. */
export function isVideoHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/\.$/, "");
  return VIDEO_HOSTS.some((candidate) => host === candidate || host.endsWith(`.${candidate}`));
}
