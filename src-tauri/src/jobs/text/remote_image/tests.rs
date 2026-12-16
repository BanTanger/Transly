use std::net::Ipv4Addr;

use super::*;

const START: &str = "https://images.test/photo.png?width=640#preview";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
const PUBLIC: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 443);
const RESERVED: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 443);

fn fixture(peer: SocketAddr, location: Option<&str>) -> Reply<&'static [u8]> {
    Reply {
        peer: Some(peer),
        status: if location.is_some() { 302 } else { 200 },
        location: location.map(str::to_owned),
        content_type: None,
        length: None,
        body: PNG,
    }
}

#[test]
fn rejects_non_public_inputs_before_sending() {
    for raw in ["not a URL", "file:///photo.png", "https://user@images.test/photo.png"] {
        let result = fetch::<&[u8]>(raw, |_| panic!("unexpected lookup"), |_, _, _| {
            panic!("unexpected request")
        });
        assert_eq!(result, Err(JobFailure::invalid("image_path")));
    }
    for ip in [
        "0.0.0.0", "10.0.0.1", "100.64.0.1", "127.0.0.1", "169.254.1.1", "172.18.0.1",
        "192.168.0.1", "192.0.2.1", "224.0.0.1", "240.0.0.1", "::", "::1", "::ffff:192.0.2.1",
        "64:ff9b::1", "2001:db8::1", "fc00::1", "fe80::1", "ff02::1",
    ] {
        let peer = SocketAddr::new(ip.parse().unwrap(), 443);
        let literal = format!("https://{peer}/photo.png");
        for raw in [START, &literal] {
            let result = fetch::<&[u8]>(raw, |_| Ok(vec![peer]), |_, _, _| {
                panic!("unexpected request")
            });
            assert_eq!(result, Err(JobFailure::invalid("image_path")), "{ip}");
        }
    }
}

#[test]
fn html_response_is_not_reported_as_a_corrupt_image() {
    let error = fetch("https://images.test/photo.png", |_| Ok(vec![PUBLIC]), |_, _, _| {
        Ok(Reply {
            content_type: Some("text/html; charset=utf-8".to_owned()),
            body: &b"<html>login</html>"[..],
            ..fixture(PUBLIC, None)
        })
    })
    .and_then(Resolved::into_image).expect_err("HTML is not an image");
    assert_eq!(error.message_key, "image.not_image");
}

#[test]
fn accepts_a_direct_public_http_image_and_applies_the_declared_cap() {
    let url = "http://images.test/photo.png";
    let mut peer = PUBLIC;
    peer.set_port(80);
    for length in [None, Some(64 * 1024 * 1024 + 1)] {
        let result = fetch(url, |_| Ok(vec![peer]), |_, _, _| {
            Ok(Reply { length, ..fixture(peer, None) })
        });
        if length.is_some() {
            assert_eq!(result, Err(JobFailure::invalid("image.size")));
        } else {
            assert_eq!(result.unwrap().into_image().unwrap(), PNG);
        }
    }
}

#[test]
fn each_redirect_gets_only_its_own_approved_addresses() {
    let next: SocketAddr = "[2606:4700:4700::1111]:8443".parse().unwrap();
    let mut requests = Vec::new();
    let bytes = fetch(
        START,
        |url| Ok(vec![RESERVED, if url.domain() == Some("cdn.test") { next } else { PUBLIC }]),
        |url, peers, _| {
            requests.push((url.to_string(), peers.to_vec()));
            let location = match requests.len() {
                1 => Some("../scaled.png"),
                2 => Some("https://cdn.test:8443/p.png?size=2#anchor"),
                _ => None,
            };
            Ok(fixture(peers[0], location))
        },
    ).unwrap();
    assert_eq!(bytes.into_image().unwrap(), PNG);
    assert_eq!(requests, [
        ("https://images.test/photo.png?width=640".to_owned(), vec![PUBLIC]),
        ("https://images.test/scaled.png".to_owned(), vec![PUBLIC]),
        ("https://cdn.test:8443/p.png?size=2".to_owned(), vec![next]),
    ]);
}

#[test]
fn rejects_unapproved_redirects_before_the_next_request() {
    for location in ["file:///photo.png", "https://user@cdn.test/", "https://other.test/", "/next"] {
        let mut lookups = 0;
        let mut sent = 0;
        let result = fetch(START, |_| {
            lookups += 1;
            Ok(vec![if lookups == 1 { PUBLIC } else { RESERVED }])
        }, |_, _, _| {
            sent += 1;
            Ok(fixture(PUBLIC, Some(location)))
        });
        assert_eq!(result, Err(JobFailure::invalid("image_path")));
        assert_eq!(sent, 1);
    }
}

#[test]
fn rejects_a_final_peer_outside_the_approved_set() {
    let result = fetch(START, |_| Ok(vec![PUBLIC]), |url, _, _| {
        Ok(if url.path() == "/photo.png" {
            fixture(PUBLIC, Some("/final"))
        } else {
            fixture(RESERVED, None)
        })
    });
    assert_eq!(result, Err(JobFailure::invalid("image_path")));
}

#[test]
fn stops_after_five_redirects() {
    let mut sent = 0;
    let result = fetch(START, |_| Ok(vec![PUBLIC]), |_, _, _| {
        sent += 1;
        Ok(fixture(PUBLIC, Some("/next")))
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::SourceUnavailable);
    assert_eq!(sent, 6);
}

#[test]
fn only_a_name_with_exclusively_proxy_sentinels_uses_the_web_exception() {
    let proxy: SocketAddr = "198.18.0.1:443".parse().unwrap();
    for (url, answers, accepted) in [
        (START, vec![proxy], true),
        ("https://198.18.0.1/p.png", vec![proxy], false),
        (START, vec![proxy, RESERVED], false),
    ] {
        let result = fetch(url, |_| Ok(answers.clone()), |_, _, _| Ok(fixture(proxy, None)));
        assert_eq!(result.is_ok(), accepted);
    }
}

#[test]
fn enforces_the_cap_before_and_during_body_reads() {
    let mut body = &b"abcdef"[..];
    let too_large = Err(JobFailure::invalid("image.size"));
    let mut bytes = Vec::new();
    assert_eq!(read_body(&mut bytes, &mut body, Some(6), 4), too_large);
    assert_eq!(body, b"abcdef");
    assert_eq!(read_body(&mut bytes, &mut body, None, 4), too_large);
    assert_eq!(body, b"f");
    bytes.clear();
    read_body(&mut bytes, &b"abcd"[..], None, 4).unwrap();
    assert_eq!(bytes, b"abcd");
}

#[test]
fn previews_the_terminal_response_before_selecting_a_pipeline() {
    for (path, mime, body, target, format) in [
        ("render?token=fixture", "image/png", PNG, Target::Image, Some("png")),
        ("photo.html", "text/html", b"\xff\xd8\xfffixture".as_slice(), Target::Image, Some("jpg")),
        ("photo.png", "image/png", b"<html>login".as_slice(), Target::Web, Some("html")),
        ("login", "text/html; charset=UTF-8", b"login page".as_slice(), Target::Web, None),
        ("media", "video/mp4", b"media".as_slice(), Target::Video, None),
        ("page.png", "text/html", b"\0\0\0\x10ftypisom0000".as_slice(), Target::Video, Some("mp4")),
    ] {
        let end = format!("https://cdn.test/{path}");
        let mut calls = 0;
        let result = fetch(START, |_| Ok(vec![PUBLIC]), |_, _, _| {
            calls += 1;
            Ok(if calls == 1 {
                fixture(PUBLIC, Some(&end))
            } else {
                Reply { content_type: Some(mime.into()), body, ..fixture(PUBLIC, None) }
            })
        }).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(result.preview.final_url, end);
        assert_eq!(result.preview.target, target);
        assert_eq!(result.preview.sniffed_format, format);
        if target == Target::Image {
            assert_eq!(result.into_image().unwrap(), body);
        } else {
            assert!(result.image.is_none());
        }
    }
}

#[test]
fn media_and_html_do_not_download_the_whole_body_or_hit_the_image_cap() {
    for mime in ["video/mp4", "text/html"] {
        let mut body = io::Cursor::new([0; 2048]);
        let result = classify(Url::parse(START).unwrap(), Reply {
            peer: Some(PUBLIC), status: 200, location: None,
            content_type: Some(mime.into()), length: Some(MAX_IMAGE_BYTES + 1), body: &mut body,
        }).unwrap();
        assert_eq!(body.position(), 512);
        assert_eq!(result.into_image().unwrap_err().message_key,
            if mime == "video/mp4" { "image.media_link" } else { "image.not_image" });
    }
}

#[test]
fn confirmation_consumes_the_checked_image_without_a_second_download() {
    let workspace = tempfile::tempdir().unwrap();
    let host = super::super::tests::hermetic_job_host(workspace.path());
    let request_id = Id::try_from(uuid::Uuid::now_v7().to_string()).unwrap();
    let args = PreviewArgs { url: START.to_owned(), client_request_id: request_id.clone() };
    let resolved = fetch(START, |_| Ok(vec![PUBLIC]), |_, _, _| Ok(fixture(PUBLIC, None))).unwrap();
    let preview = stage_preview(host.host(), args, resolved);
    assert_eq!(preview.target, Target::Image);
    let summary = host.invoke("create_image_job", serde_json::json!({
        "client_request_id": request_id, "image_path": START, "source_lang": "ja",
        "target_lang": "zh-Hans", "options": {},
    })).unwrap();
    assert_eq!(summary["pipeline"], "capture");
    assert_eq!(summary["stage"], "detect_text");
    assert!(host.host().image_preview.lock().unwrap().is_none());
    host.shutdown();
}
