use super::*;
use std::sync::atomic::AtomicBool;

fn capture() -> (tempfile::TempDir, Arc<Capture>) {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    std::fs::write(root.path().join("index.html"), r##"<style>html,body{margin:0;background:#143e48;color:white;font:20px system-ui}canvas{width:100%;height:auto}</style><canvas id=game width=390 height=700></canvas><script>const canvas=document.querySelector('canvas'),ctx=canvas.getContext('2d');let x=0;requestAnimationFrame(function step(){ctx.fillStyle='#143e48';ctx.fillRect(0,0,390,700);ctx.fillStyle='#4ca17b';ctx.fillRect(0,500,390,200);ctx.fillStyle='#ffc15a';ctx.fillRect(30+(x++%260),420,60,80);ctx.fillStyle='white';ctx.font='20px system-ui';ctx.fillText('Frozen public build fixture',24,50);requestAnimationFrame(step)})</script>"##).unwrap();
    std::fs::write(root.path().join(".env"), "private").unwrap();
    let capture = Capture::create(
        &crate::web_preview::fs_ops::open_dir_nofollow(root.path()).unwrap(),
        ".",
        "index.html",
        &AtomicBool::new(false),
        &|_| Ok(()),
    )
    .unwrap();
    (root, Arc::new(capture))
}
fn location(link: &PhoneLink) -> (SocketAddr, String, String) {
    let url = url::Url::parse(&link.url).unwrap();
    let address = format!("127.0.0.1:{}", url.port().unwrap())
        .parse()
        .unwrap();
    (
        address,
        url.path().into(),
        url.path().strip_suffix("__cadre_phone/").unwrap().into(),
    )
}
async fn request(address: SocketAddr, request: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = vec![];
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    bytes
}
fn body(response: &[u8]) -> &[u8] {
    &response[response.windows(4).position(|p| p == b"\r\n\r\n").unwrap() + 4..]
}
async fn post(link: &PhoneLink, value: &serde_json::Value) -> Vec<u8> {
    let (address, path, _) = location(link);
    let json = value.to_string();
    request(
        address,
        &format!(
            "POST {path}metrics HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\n\r\n{json}",
            json.len()
        ),
    )
    .await
}
fn sample(id: &str, sequence: u64) -> serde_json::Value {
    serde_json::json!({"id":id,"sequence":sequence,"elapsedMs":2000,"frames":118,"slowFrames":1,"maxFrameMs":55.0,"visible":true,"closed":false,"width":390,"height":844,"userAgent":"Phone fixture, unverified","errors":["untrusted game error"]})
}

#[tokio::test]
async fn phone_serves_same_frozen_bytes_and_wrapper_with_same_origin_frame_policy() {
    let (root, capture) = capture();
    let original = std::fs::read(root.path().join("index.html")).unwrap();
    let mut link = PhoneLink::bind(capture, Ipv4Addr::LOCALHOST, LIFETIME)
        .await
        .unwrap();
    std::fs::write(root.path().join("index.html"), "changed").unwrap();
    let (address, path, prefix) = location(&link);
    let page = request(
        address,
        &format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
    )
    .await;
    assert!(String::from_utf8_lossy(body(&page))
        .contains("browser reports, device identity unverified"));
    assert!(String::from_utf8_lossy(body(&page)).contains(&format!("{prefix}index%2Ehtml")));
    let game = request(
        address,
        &format!("GET {prefix}index.html HTTP/1.1\r\nHost: {address}\r\n\r\n"),
    )
    .await;
    assert_eq!(body(&game), original);
    assert!(String::from_utf8_lossy(&game).contains("X-Frame-Options: SAMEORIGIN"));
    assert!(String::from_utf8_lossy(&game).contains("frame-src 'self'; frame-ancestors 'self'"));
    link.stop().await;
    assert!(TcpStream::connect(address).await.is_err());
}
#[tokio::test]
async fn phone_reports_are_bounded_monotonic_and_labeled_unverified() {
    let (_, capture) = capture();
    let mut link = PhoneLink::bind(capture, Ipv4Addr::LOCALHOST, LIFETIME)
        .await
        .unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let first = sample(&id, 1);
    assert!(post(&link, &first).await.starts_with(b"HTTP/1.1 204"));
    assert!(post(&link, &first).await.starts_with(b"HTTP/1.1 400"));
    let mut backwards = sample(&id, 2);
    backwards["frames"] = 0.into();
    assert!(post(&link, &backwards).await.starts_with(b"HTTP/1.1 400"));
    let mut invalid = sample(&id, 2);
    invalid["errors"] = serde_json::json!(["x".repeat(513)]);
    assert!(post(&link, &invalid).await.starts_with(b"HTTP/1.1 400"));
    for _ in 0..3 {
        assert!(post(&link, &sample(&uuid::Uuid::new_v4().to_string(), 1))
            .await
            .starts_with(b"HTTP/1.1 204"));
    }
    assert!(post(&link, &sample(&uuid::Uuid::new_v4().to_string(), 1))
        .await
        .starts_with(b"HTTP/1.1 400"));
    let report = link.snapshot();
    assert_eq!(report["phones"].as_array().unwrap().len(), 4);
    assert!(report["measurement"]
        .as_str()
        .unwrap()
        .contains("unverified"));
    let mut end = sample(&id, 3);
    end["closed"] = true.into();
    assert!(post(&link, &end).await.starts_with(b"HTTP/1.1 204"));
    assert!(post(&link, &sample(&id, 4))
        .await
        .starts_with(b"HTTP/1.1 400"));
    link.stop().await;
}
#[tokio::test]
async fn wrong_host_origin_token_and_traversal_never_serve_phone_assets() {
    let (_, capture) = capture();
    let mut link = PhoneLink::bind(capture, Ipv4Addr::LOCALHOST, LIFETIME)
        .await
        .unwrap();
    let (address, path, prefix) = location(&link);
    for request_text in [
        format!("GET {path} HTTP/1.1\r\nHost: attacker.invalid\r\n\r\n"),
        format!(
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://attacker.invalid\r\n\r\n"
        ),
        format!("GET /wrong/index.html HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        format!("GET {prefix}../.env HTTP/1.1\r\nHost: {address}\r\n\r\n"),
    ] {
        let response = request(address, &request_text).await;
        assert!(response.starts_with(b"HTTP/1.1 400"));
        assert!(body(&response).is_empty());
    }
    link.stop().await;
}
#[tokio::test]
async fn expiry_and_drop_close_listener_and_active_requests() {
    let (_, capture) = capture();
    let link = PhoneLink::bind(
        capture.clone(),
        Ipv4Addr::LOCALHOST,
        Duration::from_millis(40),
    )
    .await
    .unwrap();
    let (address, _, _) = location(&link);
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(b"GET /unfinished").await.unwrap();
    let mut bytes = vec![];
    tokio::time::timeout(Duration::from_secs(1), stream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert!(TcpStream::connect(address).await.is_err());
    let link = PhoneLink::bind(capture, Ipv4Addr::LOCALHOST, LIFETIME)
        .await
        .unwrap();
    let (address, _, _) = location(&link);
    drop(link);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if TcpStream::connect(address).await.is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn public_wildcard_loopback_multicast_addresses_never_bind() {
    let (_, capture) = capture();
    for address in [
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(8, 8, 8, 8),
        Ipv4Addr::new(224, 0, 0, 1),
    ] {
        assert!(PhoneLink::start(capture.clone(), address, || true)
            .await
            .is_err());
    }
}

#[tokio::test]
async fn owner_preview_expiry_closes_phone_listener_without_phone_traffic_renewal() {
    let (_, capture) = capture();
    let live = Arc::new(AtomicBool::new(true));
    let check = live.clone();
    let link = PhoneLink::bind_guarded(
        capture,
        Ipv4Addr::LOCALHOST,
        Lifetime {
            duration: LIFETIME,
            live: Arc::new(move || check.load(std::sync::atomic::Ordering::SeqCst)),
        },
    )
    .await
    .unwrap();
    let (address, _, _) = location(&link);
    live.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if TcpStream::connect(address).await.is_err() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(link.finished());
}

/// Explicit browser integration: provide Node and the checked-in proof script.
#[tokio::test]
#[ignore = "requires installed Chrome; run with CADRE_PHONE_BROWSER_SCRIPT and CADRE_PHONE_BROWSER_NODE"]
async fn real_browser_phone_wrapper_reports_and_stops_on_loopback() {
    let (_, capture) = capture();
    let mut link = PhoneLink::bind(capture, Ipv4Addr::LOCALHOST, LIFETIME)
        .await
        .unwrap();
    let url = link.url.clone();
    let script = std::env::var("CADRE_PHONE_BROWSER_SCRIPT").expect("proof script required");
    let node = std::env::var("CADRE_PHONE_BROWSER_NODE").expect("Node executable required");
    let artifacts = std::env::var("CADRE_PHONE_BROWSER_ARTIFACTS")
        .unwrap_or_else(|_| "/tmp/cadre-phone-browser-proof".into());
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::task::spawn_blocking(move || {
            cadre_process::command(node)
                .args([script, url, artifacts])
                .output()
                .unwrap()
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    println!("{}", String::from_utf8_lossy(&output.stdout));
    let report = link.snapshot();
    let sample = &report["phones"][0]["sample"];
    assert!(sample["frames"].as_u64().unwrap() > 0);
    assert_eq!(sample["closed"], true);
    link.stop().await;
}
