//! Plain `http://` requests.

use super::*;

/// Answers every connection once and hands the received request over.
async fn origin(answer: &'static str) -> (u16, UnboundedReceiver<String>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let port = server("127.0.0.1", move |mut s| {
        let tx = tx.clone();
        async move {
            let request = read_message(&mut s).await;
            s.write_all(answer.as_bytes()).await.unwrap();
            tx.send(request).unwrap();
        }
    })
    .await;
    (port, rx)
}

const HELLO: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-Kept: 1\r\n\r\nhello";

#[tokio::test]
async fn get_is_rewritten_to_origin_form() {
    let (port, mut seen) = origin(HELLO).await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let request = format!("GET http://A.test:{port}/x/y?q=1 HTTP/1.1\r\nHost: other.test\r\nAccept: */*\r\n\r\n");
    let (_, answer) = h.ask(&request).await;
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n") && answer.contains("x-kept: 1\r\n"), "{answer}");
    assert!(answer.ends_with("\r\n\r\nhello"), "{answer}");
    let seen = seen.recv().await.unwrap();
    assert!(seen.starts_with("GET /x/y?q=1 HTTP/1.1\r\n"), "{seen}");
    assert!(seen.contains(&format!("host: a.test:{port}\r\n")) && !seen.contains("other.test"), "{seen}");
    let end = h.story().await;
    assert_eq!((end.kind, end.up, end.down), (Kind::Close, seen.len() as u64, HELLO.len() as u64));
}

#[tokio::test]
async fn plain_request_goes_through_the_proxy() {
    let (port, _seen) = origin(HELLO).await;
    let (proxy, mut asked) = socks(Some(port), 0).await;
    let h = proxied(proxy).start().await;
    let (_, answer) = h.ask("GET http://example.com HTTP/1.1\r\nHost: example.com\r\n\r\n").await;
    assert!(answer.ends_with("hello"), "{answer}");
    assert_eq!(asked.recv().await.unwrap(), b"\x03\x0bexample.com\x00\x50");
}

#[tokio::test]
async fn one_connection_serves_several_hosts() {
    let (first, _a) = origin("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none").await;
    let (second, _b) = origin("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\ntwo").await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let mut s = h.client().await;
    for (host, port, body) in [("a.test", first, "one"), ("b.test", second, "two"), ("a.test", first, "one")] {
        let answer = ask(&mut s, &format!("GET http://{host}:{port}/ HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
        assert!(answer.ends_with(body), "{answer}");
        assert_eq!(h.story().await.target, format!("{host}:{port}"));
    }
    // A failed request does not end the connection either.
    let answer = ask(&mut s, "GET http://a.test:0/ HTTP/1.1\r\nHost: a\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    let answer = ask(&mut s, &format!("GET http://a.test:{first}/ HTTP/1.1\r\nHost: a\r\n\r\n")).await;
    assert!(answer.ends_with("one"), "{answer}");
}

#[tokio::test]
async fn hop_by_hop_headers_stay_on_their_hop() {
    let (port, mut seen) = origin(
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: X-Down\r\nX-Down: 1\r\nKeep-Alive: timeout=5\r\n\
         Proxy-Authenticate: Basic\r\nUpgrade: h2c\r\nX-End: 1\r\n\r\nok",
    )
    .await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let (_, answer) = h
        .ask(&format!(
            "GET http://a.test:{port}/ HTTP/1.1\r\nHost: a\r\nConnection: keep-alive, X-Secret\r\nConnection: Upgrade\r\n\
             X-Secret: 1\r\nKeep-Alive: 5\r\nProxy-Authorization: Basic Ym9iOmh1bnRlcjI=\r\nProxy-Connection: keep-alive\r\n\
             TE: trailers\r\nTrailer: X-T\r\nUpgrade: websocket\r\nX-End: 1\r\n\r\n"
        ))
        .await;
    let (seen, answer) = (seen.recv().await.unwrap().to_lowercase(), answer.to_lowercase());
    for name in ["connection", "x-secret", "x-down", "keep-alive", "proxy-", "te:", "trailer", "upgrade"] {
        for message in [&seen, &answer] {
            assert!(!message.contains(&format!("\r\n{name}")), "{name} in {message}");
        }
    }
    assert!(seen.contains("x-end: 1") && answer.contains("x-end: 1"));
    let log = serde_json::to_string(&h.story().await).unwrap();
    assert!(!log.contains("Ym9i") && !log.contains("hunter2"), "{log}");
}

#[tokio::test]
async fn bodies_are_streamed_both_ways() {
    // The origin answers each chunk before the next one is sent, so the test
    // hangs if either direction is buffered.
    let port = server("127.0.0.1", |mut s| async move {
        let head = read_message(&mut s).await.to_lowercase();
        assert!(head.contains("transfer-encoding: chunked"), "{head}");
        s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
        let mut chunk = [0; 8];
        for _ in 0..3 {
            s.read_exact(&mut chunk).await.unwrap();
            s.write_all(&chunk).await.unwrap();
        }
        s.read_exact(&mut chunk[..5]).await.unwrap();
        assert_eq!(&chunk[..5], b"0\r\n\r\n");
        s.write_all(b"0\r\n\r\n").await.unwrap();
    })
    .await;
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    let post = format!("POST http://a.test:{port}/ HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n");
    let (mut s, answer) = h.ask(&post).await;
    assert!(answer.to_lowercase().contains("transfer-encoding: chunked"), "{answer}");
    for chunk in [b"3\r\nabc\r\n", b"3\r\ndef\r\n", b"3\r\nghi\r\n"] {
        s.write_all(chunk).await.unwrap();
        let mut back = [0; 8];
        timeout(LIMIT, s.read_exact(&mut back)).await.unwrap().unwrap();
        assert_eq!(&back, chunk);
    }
    s.write_all(b"0\r\n\r\n").await.unwrap();
    let mut end = [0; 5];
    timeout(LIMIT, s.read_exact(&mut end)).await.unwrap().unwrap();
    assert_eq!((&end, h.story().await.kind), (b"0\r\n\r\n", Kind::Close));
}

#[tokio::test]
async fn unsupported_requests_get_400() {
    let mut h = direct_to(&["127.0.0.1"]).start().await;
    for line in [
        "GET / HTTP/1.1",
        "GET https://a.test/ HTTP/1.1",
        "GET ftp://a.test/ HTTP/1.1",
        "GET http://bob:hunter2@a.test/ HTTP/1.1",
        "CONNECT a.test HTTP/1.1",
        "CONNECT bob:hunter2@a.test:443 HTTP/1.1",
    ] {
        let (_, answer) = h.ask(&format!("{line}\r\nHost: a.test\r\n\r\n")).await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{line}: {answer}");
        assert!(!answer.contains("hunter2"), "{answer}");
    }
    h.bridge.shutdown().await;
    assert_eq!(h.events.recv().await, None);
}

#[tokio::test]
async fn broken_answers_are_failures() {
    for (answer, begins, reason) in [
        ("", "HTTP/1.1 502", "server closed the connection without answering"),
        ("nonsense\r\n\r\n", "HTTP/1.1 502", "server sent an invalid response"),
        ("HTTP/1.1 101 Switching Protocols\r\n\r\n", "HTTP/1.1 502", "server sent an invalid response"),
        // The client sees the break as well: a closed connection, no full answer.
        ("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhalf", "", "server cut the response short"),
    ] {
        let (port, _seen) = origin(answer).await;
        let mut h = direct_to(&["127.0.0.1"]).start().await;
        let mut s = h.client().await;
        s.write_all(format!("GET http://a.test:{port}/ HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut got = Vec::new();
        let _ = timeout(LIMIT, s.read_to_end(&mut got)).await.unwrap();
        assert!(String::from_utf8_lossy(&got).starts_with(begins), "{answer:?}");
        let end = h.story().await;
        assert_eq!((end.kind, end.reason.as_deref()), (Kind::Fail, Some(reason)), "{answer:?}");
    }
}
