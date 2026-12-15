
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use reqwest::{blocking, header::LOCATION, redirect::Policy, Url};

use super::{ErrorCode, JobFailure, MAX_IMAGE_BYTES};

#[cfg(test)]
mod tests;

const MAX_REDIRECTS: usize = 5;

struct Reply<R> {
    peer: Option<SocketAddr>,
    status: u16,
    location: Option<String>,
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

pub(super) fn download(raw: &str) -> Result<Vec<u8>, JobFailure> {
    fetch(raw, |url| url.socket_addrs(|| None), get)
}

fn fetch<R: Read>(
    raw: &str,
    mut resolve: impl FnMut(&Url) -> io::Result<Vec<SocketAddr>>,
    mut send: impl FnMut(&Url, &[SocketAddr], Duration) -> Result<Reply<R>, JobFailure>,
) -> Result<Vec<u8>, JobFailure> {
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
            200..=299 => return read_body(reply.body, reply.length, MAX_IMAGE_BYTES),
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
        length: response.content_length(),
        body: response,
    })
}

fn read_body(body: impl Read, length: Option<u64>, limit: u64) -> Result<Vec<u8>, JobFailure> {
    if length.is_some_and(|size| size > limit) {
        return Err(JobFailure::invalid("image.size"));
    }
    let mut bytes = Vec::new();
    body.take(limit + 1).read_to_end(&mut bytes).map_err(|_| unavailable())?;
    if bytes.len() as u64 > limit {
        return Err(JobFailure::invalid("image.size"));
    }
    Ok(bytes)
}
