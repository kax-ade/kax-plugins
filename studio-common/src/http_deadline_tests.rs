use super::*;
const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
// The tests read the socket a byte at a time; the transport itself calls `read` fully qualified.
use std::time::Duration;
use tokio::io::AsyncReadExt as _;

async fn delayed_request(
    delay: u64,
    timeout: Option<Duration>,
) -> Result<HttpResponse, ArchiveError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let entered = started.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(stream.read_u8().await.unwrap());
        }
        let sleep = tokio::time::sleep(Duration::from_secs(delay));
        tokio::pin!(sleep);
        entered.notify_one();
        sleep.await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
            .await;
    });
    let request = HttpRequest {
        method: "GET",
        url: format!("http://{address}/source"),
        headers: vec![],
        body: None,
    };
    let client = tokio::spawn(async move {
        // The existing proxy policy remains active; loopback tests inject no proxy.
        let transport = DaemonHttpTransport::new();
        match timeout {
            Some(timeout) => transport.send_with_timeout(request, timeout).await,
            None => transport.send(request).await,
        }
    });
    started.notified().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::task::yield_now().await;
    if timeout.is_some() {
        assert!(
            !client.is_finished(),
            "source request must survive the former 30 second deadline"
        );
    }
    tokio::time::advance(Duration::from_secs(delay.saturating_sub(31) + 1)).await;
    tokio::time::resume();
    let result = client.await.unwrap();
    server.abort();
    result
}

#[tokio::test]
async fn source_response_after_35_seconds_uses_its_120_second_deadline() {
    assert_eq!(
        delayed_request(35, Some(Duration::from_secs(120)))
            .await
            .unwrap()
            .status,
        200
    );
}

#[tokio::test]
async fn source_request_still_expires_after_120_seconds() {
    assert!(matches!(
        delayed_request(125, Some(Duration::from_secs(120))).await,
        Err(ArchiveError::Timeout)
    ));
}

#[tokio::test]
async fn bounded_asset_download_supports_more_than_json_limit_and_rejects_oversize() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for limit in [9 * 1024 * 1024, 1024] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            let bytes = vec![7u8; 9 * 1024 * 1024];
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", bytes.len());
            if socket.write_all(head.as_bytes()).await.is_ok() {
                let _ = socket.write_all(&bytes).await;
            }
        });
        let result = super::DaemonHttpTransport::default()
            .send_bounded(
                cadre_archive::HttpRequest {
                    method: "GET",
                    url: format!("http://{addr}/asset"),
                    headers: vec![],
                    body: None,
                },
                limit,
            )
            .await;
        if limit > 1024 {
            assert_eq!(result.unwrap().body.len(), limit);
        } else {
            assert!(matches!(result, Err(ArchiveError::ResponseTooLarge)));
        }
        server.await.unwrap();
    }
}

/// A request that gets **no answer at all** is still bounded — by silence now rather than by a total,
/// which is the whole change.
///
/// Self-contained rather than built on `delayed_request`, which advances the clock by a fixed 31 s
/// because it was written for the old 30 s deadline: reusing it with a 900 s window means the test
/// waits ~900 s of *real* time, which is how this hung the suite. `start_paused` plus a single
/// `advance` past the window is the honest shape and costs nothing.
///
/// This replaces `ordinary_requests_keep_the_30_second_deadline`. The bound it checks is the one that
/// matters — an unanswered request does not hang — so it is kept and the number updated rather than
/// deleted.
#[tokio::test(start_paused = true)]
async fn an_unanswered_request_is_still_bounded() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = [0u8; 1024];
        // Read the request, then never answer.
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        std::future::pending::<()>().await;
    });
    let send = tokio::spawn(async move {
        DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{address}/source"),
                headers: vec![],
                body: None,
            })
            .await
    });
    // No progress is possible, so the window must expire. Past it, this must already be done.
    tokio::time::advance(IDLE_TIMEOUT + std::time::Duration::from_secs(1)).await;
    let outcome = send.await.unwrap();
    server.abort();
    assert!(
        matches!(outcome, Err(ArchiveError::Timeout)),
        "a server that never answers must not hold the request forever: {outcome:?}"
    );
}

#[tokio::test]
async fn bounded_reader_refuses_oversize_before_the_server_finishes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let _ = socket.read(&mut request).await;
        let _ = socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9999999\r\n\r\n")
            .await;
        let _ = socket.write_all(&vec![0; 100_000]).await;
        std::future::pending::<()>().await;
    });
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        DaemonHttpTransport::default().send_bounded(
            HttpRequest {
                method: "GET",
                url: format!("http://{address}/asset"),
                headers: vec![],
                body: None,
            },
            1024,
        ),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(ArchiveError::ResponseTooLarge)));
    server.abort();
}

/* ------------------------------------------------------------------ *
 * The deadline, from progress rather than duration
 * ------------------------------------------------------------------ */

/// The other half: **no progress at all is a failure**, within the idle window.
///
/// A peer that accepts the connection and never reads is the case a total deadline was supposed to
/// catch, and it still must be caught — the change is what counts as evidence of life.
#[tokio::test(start_paused = true)]
async fn a_stalled_transfer_fails_within_the_idle_window() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.unwrap();
        // Accept, then nothing at all: a hung peer, not a slow one.
        std::future::pending::<()>().await;
    });
    let send = tokio::spawn(async move {
        DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "PUT",
                url: format!("http://{address}/upload"),
                headers: vec![],
                body: Some(vec![0u8; 4 * 1024 * 1024]),
            })
            .await
    });
    // Past the idle window and the ceiling: this must have given up well before now.
    tokio::time::advance(IDLE_TIMEOUT + std::time::Duration::from_secs(1)).await;
    let outcome = send.await.unwrap();
    server.abort();
    assert!(
        matches!(outcome, Err(ArchiveError::Timeout)),
        "a stalled transfer must time out, not hang: {outcome:?}"
    );
}

/// A fast transfer is unaffected, and completes immediately.
#[tokio::test]
async fn a_fast_transfer_is_unaffected() {
    let (outcome, _) = time_a_real_upload(1024 * 1024, None).await;
    assert!(
        outcome.is_ok(),
        "an ordinary upload must not be slowed or refused: {outcome:?}"
    );
}

/// The ceiling is still a ceiling: constant, and large enough that it cannot truncate anything the
/// transport is allowed to carry.
///
/// **This is the assertion that keeps the backstop honest.** At the slowest rate measured
/// (`OBSERVED_SLOWEST_UPLINK_BYTES_PER_SEC`) a body at `MAX_ARCHIVE_BYTES` would take this long, and
/// it has to fit — otherwise the ceiling would be a second silent truncation for exactly the case the
/// idle window was introduced to fix.
#[test]
fn the_ceiling_covers_a_cap_sized_body_at_the_slowest_rate() {
    let worst_case_seconds = MAX_ARCHIVE_BYTES / OBSERVED_SLOWEST_UPLINK_BYTES_PER_SEC;
    assert!(
        worst_case_seconds < REQUEST_CEILING.as_secs(),
        "a {MAX_ARCHIVE_BYTES}-byte archive at the slowest observed rate takes {worst_case_seconds}s, \
         which the {}s ceiling would cut short",
        REQUEST_CEILING.as_secs()
    );
    // And the idle window is far shorter than the ceiling, so the backstop is not the binding
    // constraint for any real transfer.
    assert!(IDLE_TIMEOUT < REQUEST_CEILING);
}

/// The window is a *silence* bound, so what it has to cover is one **chunk of progress**, not a
/// whole transfer.
///
/// An earlier version of this test asserted the window could move a complete `MAX_ARCHIVE_BYTES`
/// archive, which is the wrong property: at 50 KB/s that would need 87 minutes of window, and a
/// window that long stops being a stall detector. The transfer is carried by the *ceiling*; the
/// window only has to be longer than the gap between two chunks on a healthy slow link, which at the
/// observed rate is well under a second.
#[test]
fn the_idle_window_covers_a_progress_report_at_the_slowest_observed_uplink() {
    let seconds_per_chunk = BODY_CHUNK_BYTES as u64 / OBSERVED_SLOWEST_UPLINK_BYTES_PER_SEC;
    assert!(
        seconds_per_chunk * 100 < IDLE_TIMEOUT.as_secs(),
        "a {BODY_CHUNK_BYTES}-byte progress report takes {seconds_per_chunk}s at the slowest observed \
         rate, which must be a small fraction of the {}s window",
        IDLE_TIMEOUT.as_secs()
    );
}

/// **A transfer that keeps moving is not killed for taking longer than the window in total.**
///
/// This is the regression test for the defect, and it tests `with_idle_timeout` directly rather than
/// through a socket. Three earlier versions drove it through a real loopback transfer and all three
/// failed for reasons that had nothing to do with the code — the last one for a reason worth recording,
/// because it is a fact about HTTP rather than about virtual time:
///
/// **A slow *reader* does not keep a *writer* alive.** The client writes its whole body into socket
/// buffers in a few milliseconds, records progress while doing it, and then waits for the response.
/// If the server then paces its reads over hours of virtual time, the client is genuinely silent for
/// all of it and the watchdog fires — correctly. Driving the property through a socket therefore needs
/// a body larger than any buffer, which is a flaky thing to pin a semantic on.
///
/// So the property is stated where it lives. The work moves bytes through the same `Progress` the
/// transport uses, pauses far short of the window each time, and takes many windows in total.
#[tokio::test(start_paused = true)]
async fn a_moving_transfer_outlives_its_window_many_times_over() {
    let progress = Arc::new(Progress::default());
    let mover = Arc::clone(&progress);
    // Sixty reports, each a fraction of the window apart: the sum is far past the window, and the
    // longest any single silence lasts is that fraction.
    let reports = 60u32;
    let gap = IDLE_TIMEOUT / 10;
    let reader = Arc::clone(&progress);
    let work = async move {
        for _ in 0..reports {
            tokio::time::sleep(gap).await;
            mover.add(4096);
        }
        Ok::<u64, ArchiveError>(reader.snapshot().0)
    };
    let outcome =
        with_idle_timeout(Arc::clone(&progress), IDLE_TIMEOUT, REQUEST_CEILING, work).await;
    let moved = outcome.expect("a transfer that never goes quiet must not time out");
    assert_eq!(moved, u64::from(reports) * 4096);
    // The claim, stated as a number: the total was many windows, and no silence ever was one.
    assert!(gap * reports > IDLE_TIMEOUT * 5);
    assert!(gap < IDLE_TIMEOUT);
}

/// And the other direction: **silence for the window fails**, measured against the last byte.
///
/// The gap here is expressed against `IDLE_TIMEOUT`, and the assertion is that it expired after that
/// gap rather than after some multiple of it — an earlier counter-sampling version of the watchdog
/// took ~2x the window, because it renewed on *observation* rather than on the byte.
#[tokio::test(start_paused = true)]
async fn silence_after_a_byte_expires_one_window_later() {
    let progress = Arc::new(Progress::default());
    let mover = Arc::clone(&progress);
    let work = async move {
        mover.add(1);
        // Then nothing at all, forever.
        std::future::pending::<()>().await;
        #[allow(unreachable_code)]
        Ok::<(), ArchiveError>(())
    };
    let started = tokio::time::Instant::now();
    let outcome =
        with_idle_timeout(Arc::clone(&progress), IDLE_TIMEOUT, REQUEST_CEILING, work).await;
    let elapsed = started.elapsed();
    assert!(matches!(outcome, Err(ArchiveError::Timeout)));
    // One window, not two: the byte landed at t=0, so the deadline is t=idle.
    assert_eq!(
        elapsed, IDLE_TIMEOUT,
        "the window is measured from the last byte"
    );
}

/// A peer that never moves a byte is measured from the **start**, not from a moment that never comes.
#[tokio::test(start_paused = true)]
async fn a_transfer_that_never_starts_expires_one_window_in() {
    let progress = Arc::new(Progress::default());
    let work = async {
        std::future::pending::<()>().await;
        #[allow(unreachable_code)]
        Ok::<(), ArchiveError>(())
    };
    let started = tokio::time::Instant::now();
    let outcome =
        with_idle_timeout(Arc::clone(&progress), IDLE_TIMEOUT, REQUEST_CEILING, work).await;
    assert!(matches!(outcome, Err(ArchiveError::Timeout)));
    assert_eq!(started.elapsed(), IDLE_TIMEOUT);
}

/// The ceiling is an **absolute** bound, not one consulted when a window happens to close.
///
/// An earlier version checked it only after an idle window expired, so a transfer that made steady
/// progress stepped over it repeatedly and could run arbitrarily long. Here the work reports progress
/// forever with gaps well inside the window, and must still be stopped by the ceiling.
#[tokio::test(start_paused = true)]
async fn steady_progress_is_still_stopped_by_the_ceiling() {
    let progress = Arc::new(Progress::default());
    let mover = Arc::clone(&progress);
    let work = async move {
        loop {
            tokio::time::sleep(IDLE_TIMEOUT / 10).await;
            mover.add(4096);
        }
        #[allow(unreachable_code)]
        Ok::<(), ArchiveError>(())
    };
    let started = tokio::time::Instant::now();
    let outcome =
        with_idle_timeout(Arc::clone(&progress), IDLE_TIMEOUT, REQUEST_CEILING, work).await;
    assert!(
        matches!(outcome, Err(ArchiveError::Timeout)),
        "a transfer that never stops must still be bounded by the ceiling"
    );
    assert_eq!(
        started.elapsed(),
        REQUEST_CEILING,
        "and it must be stopped AT the ceiling, not after the next window"
    );
}

/// **A control request keeps its short bound, and an upload does not.** The policy selection is
/// invisible to every other test here — forcing `transfer = true` unconditionally passed them all,
/// which is how this one came to exist.
///
/// An earlier version of this change applied the transfer window to *every* request, turning a 30 s
/// bound into 900 s for a relay authentication. `cadre-forwarder` holds its token-minting mutex across
/// that call, so one unreachable relay would have blocked every other caller needing a credential for
/// fifteen minutes. Latency-critical control traffic needs its own failure bound.
///
/// **The split is on the method, and this test uses a `PUT` for the transfer case deliberately.**
/// The first version selected on body size with a 1 MiB threshold, which the field then falsified:
/// `cadre.ui-studio`'s package is 1,011,995 bytes — 36 KB under the line — so it was classified as
/// control traffic, kept the 30 s bound, and timed out while every other plugin published. There is
/// no size that does not have some real package just under it; the method has no such edge.
#[tokio::test(start_paused = true)]
async fn a_control_request_keeps_the_short_bound_a_transfer_does_not() {
    async fn deadline_for(method: &'static str, body: Option<Vec<u8>>) -> std::time::Duration {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            // Read the request, then never answer: the only way out is the deadline.
            loop {
                match stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            std::future::pending::<()>().await;
        });
        let send = tokio::spawn(async move {
            DaemonHttpTransport::new()
                .send(HttpRequest {
                    method,
                    url: format!("http://{address}/thing"),
                    headers: vec![],
                    body,
                })
                .await
        });
        let started = tokio::time::Instant::now();
        // **Advance in steps and stop as soon as the request is over**, so the elapsed time reports
        // *which* bound applied rather than the size of one jump past both. A single large advance
        // measured the advance itself, which is how the first version of this test failed.
        let step = CONTROL_TIMEOUT / 4;
        while !send.is_finished() && started.elapsed() < REQUEST_CEILING * 2 {
            tokio::time::advance(step).await;
            tokio::task::yield_now().await;
        }
        let elapsed = started.elapsed();
        let outcome = send.await.unwrap();
        server.abort();
        assert!(matches!(outcome, Err(ArchiveError::Timeout)));
        elapsed
    }

    // The loop advances in steps, so the elapsed time overshoots the real deadline by up to one step.
    // The assertion is a bound with that slack rather than an equality: what matters is *which* policy
    // applied, and 30-odd seconds is unambiguously the control one.
    let slack = CONTROL_TIMEOUT / 4 + std::time::Duration::from_secs(1);
    let control = deadline_for("GET", None).await;
    assert!(
        control <= CONTROL_TIMEOUT + slack,
        "a bodyless request is control traffic and must keep the short bound, not the window: {control:?}"
    );
    assert!(control >= CONTROL_TIMEOUT, "{control:?}");

    // **A `PUT` gets the window whatever its size**, which is the property the size threshold got
    // wrong. A deliberately *small* PUT is used here, so this fails if the policy ever goes back to
    // guessing from bytes: ui-studio's package is under a megabyte and is a real upload.
    let transfer = deadline_for("PUT", Some(vec![0u8; 4096])).await;
    assert!(
        transfer > CONTROL_TIMEOUT * 2,
        "an upload must not be held to the control bound, however small it is: {transfer:?}"
    );
    // Generous on the upper side: a large body writes in chunks, each of which counts as progress and
    // resets the window, so the transfer stops at *its* last write plus the window rather than at the
    // window from the start. What this asserts is the class boundary — a transfer is nowhere near the
    // 30 s control bound — not the exact instant.
    assert!(transfer <= IDLE_TIMEOUT * 2, "{transfer:?}");
}

/// A helper for the tests that need a real (not virtual) transfer, returning the outcome and how
/// long it took.
async fn time_a_real_upload(
    bytes: usize,
    deadline: Option<std::time::Duration>,
) -> (Result<HttpResponse, ArchiveError>, std::time::Duration) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        // Read the headers, then exactly `Content-Length` bytes, then answer — an earlier version
        // read to EOF, which deadlocks against a client that keeps its write half open waiting for a
        // response, and made this helper report the *deadline* as the transfer time.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                return;
            }
            head.push(byte[0]);
        }
        let declared: usize = String::from_utf8_lossy(&head)
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())?
            })
            .unwrap_or(0);
        let mut seen = 0usize;
        let mut buffer = vec![0u8; BODY_CHUNK_BYTES];
        while seen < declared {
            match stream.read(&mut buffer).await {
                Ok(0) => break,
                Ok(n) => seen += n,
                Err(_) => break,
            }
        }
        let _ = stream
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}")
            .await;
    });
    let request = HttpRequest {
        method: "PUT",
        url: format!("http://{address}/upload"),
        headers: vec![],
        body: Some(vec![0u8; bytes]),
    };
    let started = std::time::Instant::now();
    let result = match deadline {
        Some(deadline) => {
            DaemonHttpTransport::new()
                .send_with_timeout(request, deadline)
                .await
        }
        None => DaemonHttpTransport::new().send(request).await,
    };
    let elapsed = started.elapsed();
    server.abort();
    (result, elapsed)
}
