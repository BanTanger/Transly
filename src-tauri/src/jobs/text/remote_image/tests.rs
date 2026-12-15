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
            assert_eq!(result.unwrap(), PNG);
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
    assert_eq!(bytes, PNG);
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
    assert_eq!(read_body(&mut body, Some(6), 4), too_large);
    assert_eq!(body, b"abcdef");
    assert_eq!(read_body(&mut body, None, 4), too_large);
    assert_eq!(body, b"f");
    assert_eq!(read_body(&b"abcd"[..], None, 4).unwrap(), b"abcd");
}
