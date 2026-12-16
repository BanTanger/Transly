
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use reqwest::{blocking, header::{CONTENT_TYPE, LOCATION}, redirect::Policy, Url};
use serde::{Deserialize, Serialize};
use transly_core::Id;

use super::{ErrorCode, JobFailure, MAX_IMAGE_BYTES};

#[cfg(test)]
mod tests;

const MAX_REDIRECTS: usize = 5;

struct Reply<R> {
    peer: Option<SocketAddr>,
    status: u16,
    location: Option<String>,
    content_type: Option<String>,
    length: Option<u64>,
    body: R,
}

fn unavailable() -> JobFailure {
    JobFailure::new(ErrorCode::SourceUnavailable, "error.source_unavailable", true)
}

fn invalid_target() -> JobFailure {
    JobFailure::invalid("image_path")
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && !matches!(
                    v4.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v6) => {
            let [first, second, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

fn proxy_sentinel(addr: &SocketAddr) -> bool {
    matches!(addr.ip(), IpAddr::V4(v4) if matches!(v4.octets(), [198, 18..=19, ..]))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewArgs {
    client_request_id: Id,
    url: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Target {
    Image,
    Video,
    Web,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Preview {
    target: Target,
    final_url: String,
    content_type: Option<String>,
    sniffed_format: Option<&'static str>,
}

#[derive(Debug, PartialEq)]
struct Resolved {
    preview: Preview,
    image: Option<Vec<u8>>,
}

pub(crate) struct ImagePreview {
    request: PreviewArgs,
    created: Instant,
    bytes: Vec<u8>,
}

pub(crate) fn resolve_link_preview(
    host: &super::Host,
    args: PreviewArgs,
) -> Result<Preview, JobFailure> {
    let resolved = fetch(&args.url, |url| url.socket_addrs(|| None), get)?;
    Ok(stage_preview(host, args, resolved))
}

fn stage_preview(host: &super::Host, args: PreviewArgs, resolved: Resolved) -> Preview {
    let mut pending = host.image_preview.lock().unwrap_or_else(|p| p.into_inner());
    *pending = resolved.image.map(|bytes| ImagePreview {
        request: args,
        created: Instant::now(),
        bytes,
    });
    resolved.preview
}

pub(super) fn download(host: &super::Host, request_id: &Id, raw: &str) -> Result<Vec<u8>, JobFailure> {
    {
        let mut pending = host.image_preview.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(image) = pending.take_if(|entry| {
            &entry.request.client_request_id == request_id && entry.request.url == raw
        }) {
            if image.created.elapsed() < Duration::from_secs(300) {
                return Ok(image.bytes);
            }
        }
    }
    fetch(raw, |url| url.socket_addrs(|| None), get)?.into_image()
}

impl Resolved {
    fn into_image(self) -> Result<Vec<u8>, JobFailure> {
        self.image.ok_or_else(|| JobFailure::invalid(match self.preview.target {
            Target::Video => "image.media_link",
            _ => "image.not_image",
        }))
    }
}

fn fetch<R: Read>(
    raw: &str,
    mut resolve: impl FnMut(&Url) -> io::Result<Vec<SocketAddr>>,
    mut send: impl FnMut(&Url, &[SocketAddr], Duration) -> Result<Reply<R>, JobFailure>,
) -> Result<Resolved, JobFailure> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut url = Url::parse(raw).map_err(|_| invalid_target())?;
    for hop in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port() == Some(0)
        {
            return Err(invalid_target());
        }
        url.set_fragment(None);
        let mut peers = resolve(&url).map_err(|_| unavailable())?;
        if peers.is_empty() {
            return Err(unavailable());
        }
        if url.domain().is_none() || !peers.iter().all(proxy_sentinel) {
            peers.retain(|peer| public_ip(peer.ip()));
            if peers.is_empty() {
                return Err(invalid_target());
            }
        }
        let timeout = deadline.checked_duration_since(Instant::now()).ok_or_else(unavailable)?;
        let reply = send(&url, &peers, timeout)?;
        if !reply.peer.is_some_and(|peer| peers.contains(&peer)) {
            return Err(invalid_target());
        }
        match reply.status {
            200..=299 => return classify(url, reply),
            301 | 302 | 303 | 307 | 308 if hop < MAX_REDIRECTS => {
                let location = reply.location.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(unavailable)?;
                url = url.join(location).map_err(|_| invalid_target())?;
            }
            _ => return Err(unavailable()),
        }
    }
    Err(unavailable())
}

fn classify(url: Url, mut reply: Reply<impl Read>) -> Result<Resolved, JobFailure> {
    let content_type = reply.content_type.as_deref()
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase());
    let mime = content_type.as_deref().unwrap_or_default();
    // Only images need the full body. The web and video workers own their downloads.
    let mut bytes = Vec::new();
    reply.body.by_ref().take(512).read_to_end(&mut bytes).map_err(|_| unavailable())?;
    if bytes.get(4..8) == Some(b"ftyp") {
        let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let remaining = u64::from(size.min(65536)).saturating_sub(bytes.len() as u64);
        reply.body.by_ref().take(remaining).read_to_end(&mut bytes).map_err(|_| unavailable())?;
    }
    let (target, sniffed_format, image) = if let Some(format) = super::sniff_image_extension(&bytes) {
        read_body(&mut bytes, reply.body, reply.length, MAX_IMAGE_BYTES)?;
        (Target::Image, Some(format), Some(bytes))
    } else if bytes.get(4..8) == Some(b"ftyp") && bytes.len() >= 12 {
        (Target::Video, Some("mp4"), None)
    } else if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        (Target::Video, Some("webm"), None)
    } else if bytes.starts_with(b"ID3") || bytes.starts_with(b"OggS")
        || bytes.starts_with(b"fLaC") || bytes.starts_with(b"#EXTM3U")
        || (bytes.starts_with(b"RIFF")
            && (bytes.get(8..12) == Some(b"WAVE") || bytes.get(8..12) == Some(b"AVI ")))
    {
        (Target::Video, Some("media"), None)
    } else if is_html(&bytes) {
        (Target::Web, Some("html"), None)
    } else if mime.starts_with("video/") || mime.starts_with("audio/")
        || matches!(mime, "application/vnd.apple.mpegurl" | "application/x-mpegurl" | "application/dash+xml")
    {
        (Target::Video, None, None)
    } else if mime.starts_with("image/") {
        return Err(JobFailure::invalid("image.format"));
    } else {
        (Target::Web, None, None)
    };
    Ok(Resolved {
        preview: Preview { target, final_url: url.into(), content_type, sniffed_format },
        image,
    })
}

fn is_html(bytes: &[u8]) -> bool {
    let start = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start();
    [b"<!doctype html".as_slice(), b"<html", b"<head", b"<body"].iter().any(|tag| {
        start.get(..tag.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(tag))
    })
}

fn get(url: &Url, peers: &[SocketAddr], timeout: Duration) -> Result<Reply<blocking::Response>, JobFailure> {
    let client = blocking::Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .resolve_to_addrs(url.host_str().ok_or_else(invalid_target)?, peers)
        .timeout(timeout)
        .build()
        .map_err(|_| unavailable())?;
    let response = client.get(url.clone()).send().map_err(|_| unavailable())?;
    if response.url() != url {
        return Err(invalid_target());
    }
    Ok(Reply {
        peer: response.remote_addr(),
        status: response.status().as_u16(),
        location: response.headers().get(LOCATION).and_then(|h| h.to_str().ok()).map(str::to_owned),
        content_type: response.headers().get(CONTENT_TYPE).and_then(|h| h.to_str().ok()).map(str::to_owned),
        length: response.content_length(),
        body: response,
    })
}

fn read_body(bytes: &mut Vec<u8>, body: impl Read, length: Option<u64>, limit: u64) -> Result<(), JobFailure> {
    if length.is_some_and(|size| size > limit) {
        return Err(JobFailure::invalid("image.size"));
    }
    body.take((limit + 1).saturating_sub(bytes.len() as u64))
        .read_to_end(bytes).map_err(|_| unavailable())?;
    if bytes.len() as u64 > limit {
        return Err(JobFailure::invalid("image.size"));
    }
    Ok(())
}
