use frigate_client::{Client, DEFAULT_MAX_RESPONSE_SIZE, Error, ReviewSegment, SnapshotOptions};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn assert_too_large(e: Error, want_limit: usize, want_path: &str) {
    match e {
        Error::TooLarge { context, limit } => {
            assert_eq!(limit, want_limit);
            assert!(context.contains(want_path), "{context}");
        }
        other => panic!("want TooLarge, got {other:?}"),
    }
}

#[tokio::test]
async fn json_over_cap_fails() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/stats"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(format!("{{\"x\":\"{}\"}}", "a".repeat(200))),
        )
        .mount(&server)
        .await;
    let c = Client::builder(server.uri())
        .max_response_size(Some(100))
        .build()
        .unwrap();
    let e = c.stats().await.unwrap_err();
    let msg = e.to_string();
    assert_too_large(e, 100, "/stats");
    assert!(msg.contains("larger than 100 bytes"), "{msg}");
}

/// Sends headers with a huge Content-Length and then nothing, keeping the socket open. Only the
/// up-front Content-Length check can answer before the timeout.
#[tokio::test]
async fn content_length_over_cap_fails_before_reading() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let mut got = Vec::new();
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            match sock.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: image/jpeg\r\ncontent-length: 100000000\r\n\r\n";
        let _ = sock.write_all(head.as_bytes()).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let c = Client::builder(format!("http://{addr}"))
        .max_response_size(Some(1000))
        .build()
        .unwrap();
    let e = tokio::time::timeout(
        Duration::from_secs(5),
        c.latest_frame("cam", &SnapshotOptions::new()),
    )
    .await
    .expect("should fail on Content-Length without waiting for the body")
    .unwrap_err();
    assert_too_large(e, 1000, "/cam/latest.jpg");
}

#[tokio::test]
async fn cap_applies_to_images_and_version() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/cam/latest.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0xffu8; 4096]))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_string("0.18.4-e078001"))
        .mount(&server)
        .await;
    let small = Client::builder(server.uri())
        .max_response_size(Some(1024))
        .build()
        .unwrap();
    let e = small
        .latest_frame("cam", &SnapshotOptions::new())
        .await
        .unwrap_err();
    assert_too_large(e, 1024, "/cam/latest.jpg");
    assert_eq!(small.version().await.unwrap(), "0.18.4-e078001");

    let one_under = Client::builder(server.uri())
        .max_response_size(Some(4095))
        .build()
        .unwrap();
    let e = one_under
        .latest_frame("cam", &SnapshotOptions::new())
        .await
        .unwrap_err();
    assert_too_large(e, 4095, "/cam/latest.jpg");

    // At the cap is fine, and None turns it off.
    let exact = Client::builder(server.uri())
        .max_response_size(Some(4096))
        .build()
        .unwrap();
    assert_eq!(
        exact
            .latest_frame("cam", &SnapshotOptions::new())
            .await
            .unwrap()
            .len(),
        4096
    );
    let off = Client::builder(server.uri())
        .max_response_size(None)
        .build()
        .unwrap();
    assert_eq!(
        off.latest_frame("cam", &SnapshotOptions::new())
            .await
            .unwrap()
            .len(),
        4096
    );
}

/// A server that answers every request with a chunked body and no Content-Length.
async fn chunked_server(chunks: usize, chunk_len: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut got = Vec::new();
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let head = "HTTP/1.1 200 OK\r\ncontent-type: image/jpeg\r\ntransfer-encoding: chunked\r\n\r\n";
                if sock.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                let chunk = vec![b'x'; chunk_len];
                for _ in 0..chunks {
                    let mut out = format!("{chunk_len:x}\r\n").into_bytes();
                    out.extend_from_slice(&chunk);
                    out.extend_from_slice(b"\r\n");
                    if sock.write_all(&out).await.is_err() {
                        return;
                    }
                }
                let _ = sock.write_all(b"0\r\n\r\n").await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn chunked_body_over_cap_stops_reading() {
    let url = chunked_server(64, 1000).await;
    let c = Client::builder(&url)
        .max_response_size(Some(10_000))
        .build()
        .unwrap();
    let e = c
        .latest_frame("cam", &SnapshotOptions::new())
        .await
        .unwrap_err();
    assert_too_large(e, 10_000, "/cam/latest.jpg");

    let big = Client::builder(&url)
        .max_response_size(Some(64_000))
        .build()
        .unwrap();
    let body = big
        .latest_frame("cam", &SnapshotOptions::new())
        .await
        .unwrap();
    assert_eq!(body.len(), 64_000);
}

#[tokio::test]
async fn default_cap() {
    assert_eq!(DEFAULT_MAX_RESPONSE_SIZE, 64 << 20);
    let url = chunked_server(2, 1000).await;
    let c = Client::new(&url).unwrap();
    assert_eq!(
        c.latest_frame("cam", &SnapshotOptions::new())
            .await
            .unwrap()
            .len(),
        2000
    );
}

#[test]
fn review_segment_default() {
    let mut r = ReviewSegment::default();
    assert!(r.id.is_empty());
    assert_eq!(r.severity.as_str(), "detection");
    assert!(r.in_progress());
    assert!(!r.has_been_reviewed);
    r.id = "1.5-abc".into();
    r.camera = "front".into();
    r.data.detections.push("ev1".into());
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["id"], "1.5-abc");
    assert_eq!(json["severity"], "detection");
    let back: ReviewSegment = serde_json::from_value(json).unwrap();
    assert_eq!(back, r);
}
