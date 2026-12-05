//! Strict, bounded large public downloads. Existing archive/plugin response limits stay unchanged.
use super::{parse, refuse_proxied, DaemonHttpTransport, Target};
use std::{io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const HEAD_LIMIT: usize = 32 * 1024;
const CHUNK: usize = 64 * 1024;
const IDLE: Duration = Duration::from_secs(30);
const CEILING: Duration = Duration::from_secs(1800);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

impl DaemonHttpTransport {
    /// Stream an exact-sized public object to a caller-owned private file. No credentials,
    /// redirects, content decoding or arbitrary framing. The caller verifies its pinned digest.
    pub async fn download_exact_to(
        &self,
        url: &str,
        file: &mut tokio::fs::File,
        expected: u64,
        report: &(dyn Fn(Option<u64>) -> io::Result<()> + Send + Sync),
    ) -> io::Result<()> {
        let target = parse(url).map_err(invalid)?;
        refuse_proxied(&target, self.proxies.as_ref()).map_err(invalid)?;
        report(Some(0))?;
        let work = async {
            let tcp = tokio::time::timeout(IDLE, tokio::net::TcpStream::connect(&target.authority))
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Official download connection timed out",
                    )
                })??;
            if target.secure {
                let decision = self.trust().map_err(|e| invalid(e.to_string()))?;
                let name = rustls_pki_types::ServerName::try_from(target.server_name.clone())
                    .map_err(|e| invalid(e.to_string()))?;
                let connector = tokio_rustls::TlsConnector::from(decision.config());
                let tls = tokio::time::timeout(IDLE, connector.connect(name, tcp))
                    .await
                    .map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Official download TLS negotiation timed out",
                        )
                    })??;
                exchange(tls, &target, file, expected, report).await
            } else {
                exchange(tcp, &target, file, expected, report).await
            }
        };
        tokio::pin!(work);
        let deadline = tokio::time::Instant::now() + CEILING;
        // Check cancellation during connect, TLS, a quiet peer and filesystem I/O too.
        loop {
            tokio::select! {
                answer = &mut work => return answer,
                _ = tokio::time::sleep_until(deadline) => return Err(io::Error::new(io::ErrorKind::TimedOut, "Official download exceeded its total time limit")),
                _ = tokio::time::sleep(Duration::from_millis(50)) => report(None)?,
            }
        }
    }
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    target: &Target,
    file: &mut tokio::fs::File,
    expected: u64,
    report: &(dyn Fn(Option<u64>) -> io::Result<()> + Send + Sync),
) -> io::Result<()> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n\r\n",
        target.path, target.host_header
    );
    tokio::time::timeout(IDLE, stream.write_all(request.as_bytes()))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Official download request timed out",
            )
        })??;
    let mut head = Vec::new();
    let mut chunk = vec![0u8; CHUNK];
    let end = loop {
        let n = read(&mut stream, &mut chunk).await?;
        if n == 0 {
            return Err(invalid("Official download ended before its headers"));
        }
        head.extend_from_slice(&chunk[..n]);
        if let Some(end) = head.windows(4).position(|v| v == b"\r\n\r\n") {
            if end + 4 > HEAD_LIMIT {
                return Err(invalid("Official download headers exceed 32 KiB"));
            }
            break end + 4;
        }
        if head.len() >= HEAD_LIMIT {
            return Err(invalid("Official download headers exceed 32 KiB"));
        }
    };
    validate_head(&head[..end], expected)?;
    let first = &head[end..];
    if first.len() as u64 > expected {
        return Err(invalid("Official download exceeds its exact size"));
    }
    file.write_all(first).await?;
    let mut received = first.len() as u64;
    report(Some(received))?;
    while received < expected {
        let room = (expected - received).min(CHUNK as u64) as usize;
        let n = read(&mut stream, &mut chunk[..room]).await?;
        if n == 0 {
            return Err(invalid("Official download is truncated"));
        }
        file.write_all(&chunk[..n]).await?;
        received += n as u64;
        report(Some(received))?;
    }
    // A complete explicit frame tolerates TLS's missing close_notify; extra bytes do not.
    match read(&mut stream, &mut chunk[..1]).await {
        Ok(0) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
        Ok(_) => return Err(invalid("Official download contains extra body bytes")),
        Err(e) => return Err(e),
    }
    file.sync_all().await?;
    report(Some(received))
}

async fn read<S: AsyncRead + Unpin>(stream: &mut S, bytes: &mut [u8]) -> io::Result<usize> {
    tokio::time::timeout(IDLE, stream.read(bytes))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Official download stopped making progress",
            )
        })?
}

fn validate_head(bytes: &[u8], expected: u64) -> io::Result<()> {
    let head = std::str::from_utf8(bytes).map_err(|_| invalid("Invalid download headers"))?;
    let mut lines = head.split("\r\n");
    let mut status = lines.next().unwrap_or_default().split(' ');
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) || status.next() != Some("200") {
        return Err(invalid(
            "Official download requires HTTP 200 without redirects",
        ));
    }
    let mut length = None;
    let mut encoding = false;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("Malformed download header"))?;
        if name.is_empty()
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || value.chars().any(|c| c.is_control() && c != '\t')
        {
            return Err(invalid("Malformed download header"));
        }
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                if length.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|c| c.is_ascii_digit())
                {
                    return Err(invalid("Ambiguous download length"));
                }
                length = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| invalid("Invalid download length"))?,
                );
            }
            "transfer-encoding" => {
                return Err(invalid("Download transfer encoding is unsupported"))
            }
            "content-encoding" => {
                if encoding || !value.eq_ignore_ascii_case("identity") {
                    return Err(invalid("Download content encoding is unsupported"));
                }
                encoding = true;
            }
            _ => {}
        }
    }
    if length != Some(expected) {
        return Err(invalid(
            "Official download length differs from its pinned release",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    #[tokio::test]
    async fn streams_exact_bytes_and_refuses_redirect_short_extra_or_ambiguous_bodies() {
        for (reply, good) in [
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc".as_slice(), true),
            (b"HTTP/1.1 302 Found\r\nContent-Length: 3\r\nLocation: https://evil.invalid\r\n\r\nabc", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nab", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcd", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nabc", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\nabc", false),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Encoding: gzip\r\n\r\nabc", false),
        ] {
            let (client, mut server) = tokio::io::duplex(1024);
            let peer = tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = server.read(&mut buf).await;
                server.write_all(reply).await.unwrap();
            });
            let path = tempfile::NamedTempFile::new().unwrap();
            let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
            let answer = exchange(client, &parse("http://127.0.0.1/file").unwrap(), &mut file, 3, &|_| Ok(())).await;
            assert_eq!(answer.is_ok(), good, "{answer:?}");
            peer.await.unwrap();
            if good { assert_eq!(std::fs::read(path.path()).unwrap(), b"abc"); }
        }
    }
    #[tokio::test]
    async fn cancelled_public_download_closes_quiet_peer_without_writing_or_redirecting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let calls = AtomicU64::new(0);
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 512];
            let n = stream.read(&mut bytes).await.unwrap();
            assert!(n > 0);
            assert_eq!(stream.read(&mut bytes).await.unwrap(), 0);
        });
        let transport = DaemonHttpTransport::new().with_proxies(std::sync::Arc::new(NoProxy));
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
        let result = transport
            .download_exact_to(&url, &mut file, 3, &|_| {
                if calls.fetch_add(1, Ordering::SeqCst) > 0 {
                    Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
                } else {
                    Ok(())
                }
            })
            .await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        tokio::time::timeout(Duration::from_secs(2), peer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(path.as_file().metadata().unwrap().len(), 0);
    }
    #[tokio::test]
    async fn a_quiet_tls_peer_hits_the_negotiation_deadline_instead_of_the_total_ceiling() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "https://localhost:{}/file",
            listener.local_addr().unwrap().port()
        );
        let (accepted, ready) = tokio::sync::oneshot::channel();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hello = [0u8; 4096];
            assert!(stream.read(&mut hello).await.unwrap() > 0);
            accepted.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
        let transport = DaemonHttpTransport::new().with_proxies(std::sync::Arc::new(NoProxy));
        let work = tokio::spawn(async move {
            transport
                .download_exact_to(&url, &mut file, 3, &|_| Ok(()))
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), ready)
            .await
            .unwrap()
            .unwrap();
        tokio::time::pause();
        let before = tokio::time::Instant::now();
        let e = work.await.unwrap().unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(e.to_string().contains("TLS negotiation"), "{e}");
        let elapsed = tokio::time::Instant::now() - before;
        assert!(elapsed <= IDLE + Duration::from_secs(1), "{elapsed:?}");
        assert!(elapsed < CEILING, "{elapsed:?}");
        assert_eq!(path.as_file().metadata().unwrap().len(), 0);
        peer.abort();
    }
    #[tokio::test]
    async fn oversized_headers_are_refused_before_any_body_is_written() {
        let (client, mut server) = tokio::io::duplex(HEAD_LIMIT * 2);
        let peer = tokio::spawn(async move {
            let mut request = [0u8; 512];
            let _ = server.read(&mut request).await;
            let mut reply = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nX-Large: ".to_vec();
            reply.extend(std::iter::repeat_n(b'x', HEAD_LIMIT));
            reply.extend_from_slice(b"\r\n\r\nabc");
            let _ = server.write_all(&reply).await;
        });
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
        let e = exchange(
            client,
            &parse("http://127.0.0.1/file").unwrap(),
            &mut file,
            3,
            &|_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("32 KiB"));
        assert_eq!(path.as_file().metadata().unwrap().len(), 0);
        peer.await.unwrap();
    }
    struct NoProxy;
    impl cadre_transport::tls::ProxyConfig for NoProxy {
        fn get(&self, _: &str) -> Option<String> {
            None
        }
    }
    #[tokio::test]
    async fn fragmented_header_and_body_are_framed_before_writing_the_exact_object() {
        let (client, mut server) = tokio::io::duplex(64);
        let peer = tokio::spawn(async move {
            let mut request = vec![];
            let mut one = [0; 1];
            while !request.ends_with(b"\r\n\r\n") {
                server.read_exact(&mut one).await.unwrap();
                request.push(one[0]);
            }
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc" {
                server.write_all(&[*byte]).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
        exchange(
            client,
            &parse("http://127.0.0.1/file").unwrap(),
            &mut file,
            3,
            &|_| Ok(()),
        )
        .await
        .unwrap();
        peer.await.unwrap();
        assert_eq!(std::fs::read(path.path()).unwrap(), b"abc");
    }
    #[tokio::test(start_paused = true)]
    async fn stalled_headers_hit_idle_deadline_without_writing_a_body() {
        let (client, mut server) = tokio::io::duplex(1024);
        let peer = tokio::spawn(async move {
            let mut request = [0; 512];
            let _ = server.read(&mut request).await;
            std::future::pending::<()>().await;
        });
        let path = tempfile::NamedTempFile::new().unwrap();
        let mut file = tokio::fs::File::from_std(path.reopen().unwrap());
        let result = exchange(
            client,
            &parse("http://127.0.0.1/file").unwrap(),
            &mut file,
            3,
            &|_| Ok(()),
        )
        .await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(path.as_file().metadata().unwrap().len(), 0);
        peer.abort();
    }
    #[test]
    fn strict_headers_refuse_informational_overflow_folding_or_missing_length() {
        for head in [
            "HTTP/1.1 100 Continue\r\nContent-Length: 3\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551616\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n malformed\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\n\r\n",
        ] {
            assert!(validate_head(head.as_bytes(), 3).is_err());
        }
    }
}
