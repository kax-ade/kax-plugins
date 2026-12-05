use super::*;
use std::sync::atomic::AtomicBool;

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    std::fs::write(root.path().join("index.html"), "<h1>Game</h1>").unwrap();
    std::fs::write(root.path().join("game.wasm"), [0, 97, 115, 109, 1, 0, 0, 0]).unwrap();
    std::fs::write(root.path().join("empty.txt"), "").unwrap();
    std::fs::write(root.path().join("日本語 asset.txt"), "unicode asset").unwrap();
    root
}

async fn preview(root: &std::path::Path) -> StaticPreview {
    StaticPreview::start(
        Capture::create(
            &crate::web_preview::fs_ops::open_dir_nofollow(root).unwrap(),
            ".",
            "index.html",
            &AtomicBool::new(false),
            &|_| Ok(()),
        )
        .unwrap(),
    )
    .await
    .unwrap()
}

fn location(preview: &StaticPreview) -> (SocketAddr, String, String) {
    let url = url::Url::parse(preview.url()).unwrap();
    let address = format!("127.0.0.1:{}", url.port().unwrap())
        .parse()
        .unwrap();
    let path = url.path().to_owned();
    let prefix = path.rsplit_once('/').unwrap().0.to_owned() + "/";
    (address, path, prefix)
}

async fn raw(address: SocketAddr, request: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    bytes
}

async fn get(preview: &StaticPreview, asset: &str, extra: &str) -> Vec<u8> {
    let (address, _, prefix) = location(preview);
    raw(
        address,
        &format!("GET {prefix}{asset} HTTP/1.1\r\nHost: {address}\r\n{extra}\r\n"),
    )
    .await
}

fn split(bytes: &[u8]) -> (&str, &[u8]) {
    let end = bytes.windows(4).position(|v| v == b"\r\n\r\n").unwrap() + 4;
    (std::str::from_utf8(&bytes[..end]).unwrap(), &bytes[end..])
}

#[tokio::test]
async fn real_http_serves_exact_frozen_bytes_with_mime_and_isolation_headers() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    assert!(preview.url().starts_with("http://127.0.0.1:"));
    std::fs::write(
        root.path().join("index.html"),
        "changed while game is running",
    )
    .unwrap();
    let response = get(&preview, "index.html?cache=bust", "").await;
    let (headers, body) = split(&response);
    assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
    assert_eq!(body, b"<h1>Game</h1>");
    for header in [
        "Content-Length: 13\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "Cache-Control: no-store\r\n",
        "Referrer-Policy: no-referrer\r\n",
        "X-Content-Type-Options: nosniff\r\n",
        "Cross-Origin-Opener-Policy: same-origin\r\n",
        "Cross-Origin-Embedder-Policy: require-corp\r\n",
        "connect-src 'self';",
        "frame-ancestors 'none'",
        "form-action 'none'",
        "camera=(), microphone=()",
    ] {
        assert!(headers.contains(header), "missing {header}");
    }
    assert!(!headers.contains("Access-Control-Allow-Origin"));
    let wasm = get(&preview, "game.wasm", "").await;
    assert!(split(&wasm)
        .0
        .contains("Content-Type: application/wasm\r\n"));
    assert_eq!(split(&wasm).1, [0, 97, 115, 109, 1, 0, 0, 0]);
    preview.stop().await;
}

#[tokio::test]
async fn unicode_spaces_empty_files_and_unknown_assets_have_exact_results() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let unicode = get(&preview, "%E6%97%A5%E6%9C%AC%E8%AA%9E%20asset.txt", "").await;
    assert_eq!(split(&unicode).1, b"unicode asset");
    let empty = get(&preview, "empty.txt", "").await;
    assert!(split(&empty).0.contains("Content-Length: 0\r\n"));
    assert!(split(&empty).1.is_empty());
    assert!(split(&get(&preview, "not-present", "").await)
        .0
        .starts_with("HTTP/1.1 404"));
    preview.stop().await;
}

#[tokio::test]
async fn get_ranges_and_head_follow_http_semantics() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let response = get(&preview, "game.wasm", "Range: bytes=2-4\r\n").await;
    let (headers, body) = split(&response);
    assert!(headers.starts_with("HTTP/1.1 206 Partial Content\r\n"));
    assert!(headers.contains("Content-Range: bytes 2-4/8\r\n"));
    assert!(headers.contains("Content-Length: 3\r\n"));
    assert_eq!(body, [115, 109, 1]);
    for (range, expected) in [
        ("bytes=-3", vec![0, 0, 0]),
        ("bytes=6-", vec![0, 0]),
        ("bytes=7-999", vec![0]),
        (
            "bytes=0-18446744073709551616",
            vec![0, 97, 115, 109, 1, 0, 0, 0],
        ),
        (
            "bytes=-18446744073709551616",
            vec![0, 97, 115, 109, 1, 0, 0, 0],
        ),
    ] {
        let response = get(&preview, "game.wasm", &format!("Range: {range}\r\n")).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 206"));
        assert_eq!(split(&response).1, expected);
    }
    let (address, path, _) = location(&preview);
    let response = raw(
        address,
        &format!("HEAD {path} HTTP/1.1\r\nHost: {address}\r\nRange: bytes=2-4\r\n\r\n"),
    )
    .await;
    assert!(split(&response).0.starts_with("HTTP/1.1 200"));
    assert!(split(&response).0.contains("Content-Length: 13\r\n"));
    assert!(!split(&response).0.contains("Content-Range:"));
    assert!(split(&response).1.is_empty());
    preview.stop().await;
}

#[tokio::test]
async fn canonically_equivalent_unicode_asset_names_share_one_public_path() {
    let root = fixture();
    std::fs::write(root.path().join("cafe\u{301}.txt"), "canonical asset").unwrap();
    let mut preview = preview(root.path()).await;
    for name in ["caf%C3%A9.txt", "cafe%CC%81.txt"] {
        let response = get(&preview, name, "").await;
        assert!(split(&response).0.starts_with("HTTP/1.1 200"), "{name}");
        assert_eq!(split(&response).1, b"canonical asset");
    }
    preview.stop().await;
}

#[tokio::test]
async fn if_range_without_a_matching_validator_sends_the_complete_asset() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    for validator in [
        "\"old-revision\"",
        "W/\"old-revision\"",
        "Wed, 21 Oct 2015 07:28:00 GMT",
    ] {
        let response = get(
            &preview,
            "game.wasm",
            &format!("Range: bytes=0-1\r\nIf-Range: {validator}\r\n"),
        )
        .await;
        assert!(split(&response).0.starts_with("HTTP/1.1 200"));
        assert!(!split(&response).0.contains("Content-Range:"));
        assert_eq!(split(&response).1, &[0, 97, 115, 109, 1, 0, 0, 0]);
    }
    preview.stop().await;
}

#[tokio::test]
async fn preconditions_precede_ranges_for_existing_assets() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let (address, _, prefix) = location(&preview);
    for method in ["GET", "HEAD"] {
        for (condition, status) in [
            ("If-None-Match: *\r\n", "304"),
            ("If-Match: \"absent\"\r\nIf-None-Match: *\r\n", "412"),
        ] {
            let response = raw(
                address,
                &format!("{method} {prefix}game.wasm HTTP/1.1\r\nHost: {address}\r\n{condition}Range: bytes=0-1\r\n\r\n"),
            )
            .await;
            assert!(split(&response)
                .0
                .starts_with(&format!("HTTP/1.1 {status}")));
            assert!(!split(&response).0.contains("Content-Range:"));
            if status == "304" {
                assert!(!split(&response).0.contains("Content-Length:"));
            }
            assert!(split(&response).1.is_empty());
        }
    }
    let response = get(&preview, "game.wasm", "If-Match: *\r\nRange: bytes=0-1\r\n").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 206"));
    assert_eq!(split(&response).1, &[0, 97]);
    preview.stop().await;
}

#[tokio::test]
async fn invalid_multiple_overflow_and_empty_ranges_return_416_without_bytes() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    for range in [
        "bytes=9-",
        "bytes=4-2",
        "bytes=-0",
        "bytes=0-1,3-4",
        "bytes=+1-2",
        "bytes=18446744073709551616-",
        "bytes=",
        "bytes=1--2",
    ] {
        let response = get(&preview, "game.wasm", &format!("Range: {range}\r\n")).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 416"), "{range}");
        assert!(split(&response).0.contains("Content-Range: bytes */8\r\n"));
        assert!(split(&response).1.is_empty());
    }
    let response = get(&preview, "empty.txt", "Range: bytes=0-\r\n").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 416"));
    preview.stop().await;
}

#[tokio::test]
async fn wrong_host_origin_method_and_path_cannot_read_captured_or_workspace_data() {
    let root = fixture();
    std::fs::write(root.path().join(".env"), "owner secret").unwrap();
    let mut preview = preview(root.path()).await;
    let (address, path, prefix) = location(&preview);
    let cases = [
        format!("GET {path} HTTP/1.1\r\nHost: attacker.invalid\r\n\r\n"),
        format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nHost: {address}\r\n\r\n"),
        format!("GET {path} HTTP/1.1\r\n\r\n"),
        format!(
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nOrigin: https://attacker.invalid\r\n\r\n"
        ),
        format!("POST {path} HTTP/1.1\r\nHost: {address}\r\nContent-Length: 4\r\n\r\ndata"),
        format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nTransfer-Encoding: chunked\r\n\r\n"),
        format!("GET /wrong/index.html HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        format!("GET http://{address}{path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        format!("GET {path} HTTP/1.0\r\nHost: {address}\r\n\r\n"),
    ];
    for case in cases {
        let response = raw(address, &case).await;
        assert!(split(&response).0.starts_with("HTTP/1.1 400"), "{case}");
        assert!(split(&response).1.is_empty());
    }
    for path in [
        "../.env",
        "%2e%2e/.env",
        ".env",
        "a/../../index.html",
        "a%2findex.html",
        "a%5cindex.html",
        "%00index.html",
        "%GG",
        "%FF",
        "index.html#fragment",
        "/index.html",
    ] {
        let response = raw(
            address,
            &format!("GET {prefix}{path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        )
        .await;
        assert!(split(&response).0.starts_with("HTTP/1.1 400"), "{path}");
        assert!(split(&response).1.is_empty());
    }
    preview.stop().await;
}

#[tokio::test]
async fn oversized_headers_are_bounded() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let (address, path, _) = location(&preview);
    let response = raw(
        address,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nX-Large: {}",
            "x".repeat(MAX_HEADERS)
        ),
    )
    .await;
    assert!(split(&response).0.starts_with("HTTP/1.1 431"));
    preview.stop().await;
}

#[tokio::test]
async fn concurrent_ranges_have_independent_seek_cursors() {
    let root = fixture();
    let bytes: Vec<_> = (0..256)
        .cycle()
        .take(1024 * 1024)
        .map(|n| n as u8)
        .collect();
    std::fs::write(root.path().join("large.bin"), &bytes).unwrap();
    let mut preview = preview(root.path()).await;
    let requests = (0..MAX_CONNECTIONS).map(|i| {
        let preview = &preview;
        async move {
            let start = i * 10_003;
            let response = get(
                preview,
                "large.bin",
                &format!("Range: bytes={}-{}\r\n", start, start + 123_456),
            )
            .await;
            (start, response)
        }
    });
    for (start, response) in futures::future::join_all(requests).await {
        assert!(split(&response).0.starts_with("HTTP/1.1 206"));
        assert_eq!(split(&response).1, &bytes[start..=start + 123_456]);
    }
    preview.stop().await;
}

async fn expect_connection_closed(connection: &mut TcpStream) {
    let mut byte = [0];
    match connection.read(&mut byte).await {
        Ok(0) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) => {}
        result => panic!("expected the preview to close the connection, got {result:?}"),
    }
}

async fn fill_request_slots(address: SocketAddr) -> Vec<TcpStream> {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut slow = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let mut connection = TcpStream::connect(address).await.unwrap();
            connection.write_all(b"GET ").await.unwrap();
            slow.push(connection);
        }
        // Rejection of the excess connection confirms the listener filled its request slots.
        let mut excess = TcpStream::connect(address).await.unwrap();
        expect_connection_closed(&mut excess).await;
        slow
    })
    .await
    .expect("listener did not promptly refuse the excess connection")
}

#[tokio::test]
async fn request_deadline_reclaims_all_eight_slow_header_slots() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let (address, _, _) = location(&preview);
    let slow = fill_request_slots(address).await;
    // Keep Tokio's clock running while the real sockets report EOF or reset.
    tokio::time::timeout(REQUEST_TIMEOUT + Duration::from_secs(2), async {
        for mut connection in slow {
            expect_connection_closed(&mut connection).await;
        }
    })
    .await
    .expect("stalled requests did not release their slots before the lease expired");
    assert!(
        preview.refresh_lease(),
        "the preview lease expired while waiting for the request slots"
    );
    let response = get(&preview, "index.html", "").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 200"));
    preview.stop().await;
}

#[tokio::test]
async fn stop_drop_and_lease_expiry_close_listener_and_pending_connections() {
    let root = fixture();
    for mode in ["stop", "drop", "expire"] {
        let mut preview = preview(root.path()).await;
        let (address, _, _) = location(&preview);
        let slow = fill_request_slots(address).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            // Joining the task that owns the listener observes its closure even if the OS
            // has already assigned the released port to another listener.
            match mode {
                "stop" => preview.stop().await,
                "drop" => {
                    let task = preview.task.take().expect("preview listener task");
                    drop(preview);
                    task.await.unwrap();
                }
                _ => {
                    *preview.touched.lock().unwrap() = Instant::now() - LEASE;
                    assert!(preview.finished());
                    let task = preview.task.take().expect("preview listener task");
                    task.await.unwrap();
                }
            }
            for mut connection in slow {
                expect_connection_closed(&mut connection).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("preview did not close after {mode}"));
    }
}

#[tokio::test]
async fn lease_refresh_is_explicit_and_http_requests_do_not_extend_it() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let old = Instant::now() - Duration::from_secs(4);
    *preview.touched.lock().unwrap() = old;
    assert!(split(&get(&preview, "index.html", "").await)
        .0
        .starts_with("HTTP/1.1 200"));
    assert_eq!(*preview.touched.lock().unwrap(), old);
    assert!(preview.refresh_lease());
    assert!(*preview.touched.lock().unwrap() > old);
    *preview.touched.lock().unwrap() = Instant::now() - LEASE;
    assert!(
        !preview.refresh_lease(),
        "an expired lease cannot be revived"
    );
    preview.stop().await;
    assert!(preview.finished());
    assert!(!preview.refresh_lease());
}

#[tokio::test]
async fn encoded_hash_entry_names_and_assets_at_depth_limit_are_served() {
    let root = fixture();
    let mut nested = root.path().to_owned();
    for _ in 0..32 {
        nested = nested.join("a");
        std::fs::create_dir(&nested).unwrap();
    }
    std::fs::write(nested.join("deep.js"), "deep game").unwrap();
    std::fs::write(root.path().join("index#1.html"), "hash entry").unwrap();
    let capture = Capture::create(
        &crate::web_preview::fs_ops::open_dir_nofollow(root.path()).unwrap(),
        ".",
        "index#1.html",
        &AtomicBool::new(false),
        &|_| Ok(()),
    )
    .unwrap();
    let mut preview = StaticPreview::start(capture).await.unwrap();
    let (address, path, _) = location(&preview);
    assert!(path.ends_with("index%231%2Ehtml"));
    let response = raw(
        address,
        &format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
    )
    .await;
    assert_eq!(split(&response).1, b"hash entry");
    let response = get(&preview, &format!("{}deep.js", "a/".repeat(32)), "").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 200"));
    assert_eq!(split(&response).1, b"deep game");
    preview.stop().await;
}

#[tokio::test]
async fn unknown_range_units_are_ignored_and_byte_unit_is_case_insensitive() {
    let root = fixture();
    let mut preview = preview(root.path()).await;
    let response = get(&preview, "index.html", "Range: items=0-1\r\n").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 200"));
    assert_eq!(split(&response).1, b"<h1>Game</h1>");
    let response = get(&preview, "index.html", "Range: BYTES=0-1\r\n").await;
    assert!(split(&response).0.starts_with("HTTP/1.1 206"));
    assert_eq!(split(&response).1, b"<h");
    preview.stop().await;
}

#[tokio::test]
async fn real_http_serves_the_touch_runtime_and_transformed_html_from_one_frozen_revision() {
    let root = fixture();
    std::fs::create_dir(root.path().join("data")).unwrap();
    std::fs::write(
        root.path().join("index.html"),
        "<!doctype html><body><canvas></canvas></body>",
    )
    .unwrap();
    std::fs::write(root.path().join("data/touch.json"), r#"{"stick":"wasd"}"#).unwrap();
    let mut preview = preview(root.path()).await;
    let html = get(&preview, "index.html", "").await;
    assert!(std::str::from_utf8(split(&html).1)
        .unwrap()
        .contains("data-cadre-touch-controls"));
    let runtime = get(&preview, "cadre-touch-controls.js", "").await;
    let (headers, body) = split(&runtime);
    assert!(headers.contains("Content-Type: text/javascript"));
    assert!(std::str::from_utf8(body)
        .unwrap()
        .contains("const layout ="));
    std::fs::write(
        root.path().join("data/touch.json"),
        "invalid changed project",
    )
    .unwrap();
    assert_eq!(get(&preview, "cadre-touch-controls.js", "").await, runtime);
    preview.stop().await;
}
