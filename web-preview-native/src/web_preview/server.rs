use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use unicode_normalization::UnicodeNormalization as _;

use super::snapshot::{invalid, relative};
use super::{Capture, CaptureInfo};

const LEASE: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEADERS: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 8;

/// One loopback-only, random-path origin serving a frozen capture. Only an
/// authenticated connection's lifecycle may refresh its lease; HTTP traffic
/// never does. Drop or `stop` cancels the listener and all request tasks.
pub struct StaticPreview {
    capture: Arc<Capture>,
    url: String,
    info: CaptureInfo,
    touched: Arc<Mutex<Instant>>,
    cancelled: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl StaticPreview {
    pub async fn start(capture: Capture) -> io::Result<Self> {
        let capture = Arc::new(capture);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let prefix = format!("/{}/", uuid::Uuid::new_v4().simple());
        let entry = percent_encoding::utf8_percent_encode(
            &capture.info.entry,
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string()
        .replace("%2F", "/");
        let url = format!("http://{address}{prefix}{entry}");
        let info = capture.info.clone();
        let touched = Arc::new(Mutex::new(Instant::now()));
        let (cancelled, receiver) = watch::channel(false);
        let task = tokio::spawn(serve(
            listener,
            capture.clone(),
            address,
            prefix,
            touched.clone(),
            receiver,
        ));
        Ok(Self {
            capture,
            url,
            info,
            touched,
            cancelled,
            task: Some(task),
        })
    }

    /// Native host only. Do not forward this bearer URL to a plugin frame,
    /// shared viewer, telemetry, console output, or an external browser.
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn info(&self) -> &CaptureInfo {
        &self.info
    }

    pub(super) fn capture(&self) -> Arc<Capture> {
        self.capture.clone()
    }

    /// Never revives an expired run, even before the next expiry sweep.
    pub fn refresh_lease(&self) -> bool {
        let mut touched = self.touched.lock().unwrap();
        if *self.cancelled.borrow()
            || self.task.as_ref().is_none_or(JoinHandle::is_finished)
            || touched.elapsed() >= LEASE
        {
            let _ = self.cancelled.send(true);
            return false;
        }
        *touched = Instant::now();
        true
    }

    pub fn finished(&self) -> bool {
        *self.cancelled.borrow()
            || self.task.as_ref().is_none_or(JoinHandle::is_finished)
            || self.touched.lock().unwrap().elapsed() >= LEASE
    }

    pub async fn stop(&mut self) {
        let _ = self.cancelled.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for StaticPreview {
    fn drop(&mut self) {
        let _ = self.cancelled.send(true);
    }
}

async fn serve(
    listener: TcpListener,
    capture: Arc<Capture>,
    address: SocketAddr,
    prefix: String,
    touched: Arc<Mutex<Instant>>,
    mut cancelled: watch::Receiver<bool>,
) {
    let prefix: Arc<str> = prefix.into();
    let mut tasks = JoinSet::new();
    let mut sweep = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            biased;
            _ = cancelled.changed() => break,
            _ = sweep.tick() => {
                if touched.lock().unwrap().elapsed() >= LEASE { break; }
            }
            _ = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { break; };
                if !peer.ip().is_loopback() || tasks.len() >= MAX_CONNECTIONS {
                    // Close instead of retaining an unbounded rejection queue.
                    drop(stream);
                    continue;
                }
                let capture = capture.clone();
                let prefix = prefix.clone();
                tasks.spawn(async move {
                    let _ = tokio::time::timeout(REQUEST_TIMEOUT,
                        respond(stream, &capture, address, &prefix)).await;
                });
            }
        }
    }
    drop(listener);
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

struct Request {
    head: bool,
    path: String,
    range: Option<String>,
    precondition: Option<u16>,
}

fn parse(bytes: &[u8], address: SocketAddr, prefix: &str) -> io::Result<Option<Request>> {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    let status = request
        .parse(bytes)
        .map_err(|_| invalid("Invalid HTTP request"))?;
    let httparse::Status::Complete(length) = status else {
        return Ok(None);
    };
    // One request, no body or pipelining; no ambiguous framing across clients.
    if length != bytes.len() || request.version != Some(1) {
        return Err(invalid("HTTP/1.1 without a body is required"));
    }
    let head = match request.method {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => return Err(invalid("Only GET and HEAD are supported")),
    };
    let mut host = None;
    let mut range = None;
    let mut if_range = false;
    let mut if_match = None;
    let mut if_none_match = None;
    let expected_host = address.to_string();
    let expected_origin = format!("http://{expected_host}");
    for header in request.headers {
        let value = std::str::from_utf8(header.value).map_err(|_| invalid("Invalid header"))?;
        if header.name.eq_ignore_ascii_case("host") {
            if host.replace(value).is_some() {
                return Err(invalid("Duplicate Host"));
            }
        } else if header.name.eq_ignore_ascii_case("range") {
            if range.replace(value.to_owned()).is_some() {
                return Err(invalid("Duplicate Range"));
            }
        } else if header.name.eq_ignore_ascii_case("if-range") {
            if std::mem::replace(&mut if_range, true) {
                return Err(invalid("Duplicate If-Range"));
            }
        } else if header.name.eq_ignore_ascii_case("if-match") {
            if if_match.replace(value.trim_matches([' ', '\t'])).is_some() {
                return Err(invalid("Duplicate If-Match"));
            }
        } else if header.name.eq_ignore_ascii_case("if-none-match") {
            if if_none_match
                .replace(value.trim_matches([' ', '\t']))
                .is_some()
            {
                return Err(invalid("Duplicate If-None-Match"));
            }
        } else if header.name.eq_ignore_ascii_case("origin") {
            if value != expected_origin {
                return Err(invalid("Cross-origin access refused"));
            }
        } else if header.name.eq_ignore_ascii_case("transfer-encoding")
            || header.name.eq_ignore_ascii_case("upgrade")
            || header.name.eq_ignore_ascii_case("expect")
            || (header.name.eq_ignore_ascii_case("content-length") && value != "0")
        {
            return Err(invalid("Request bodies and upgrades are not supported"));
        }
    }
    if host != Some(expected_host.as_str()) {
        return Err(invalid("Wrong Host"));
    }
    let path = request.path.ok_or_else(|| invalid("Missing asset path"))?;
    if path.contains('#') {
        return Err(invalid("Fragment in request target"));
    }
    // Absolute-form targets, fragments, invalid percent escapes and encoded
    // separators are refused. Decode exactly once before component checks.
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    let path = path
        .strip_prefix(prefix)
        .ok_or_else(|| invalid("Unknown preview path"))?;
    let raw = path.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' {
            let pair = raw
                .get(index + 1..index + 3)
                .ok_or_else(|| invalid("Invalid URL escape"))?;
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return Err(invalid("Invalid URL escape"));
            }
            let escaped = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
            if matches!(escaped, b'/' | b'\\') {
                return Err(invalid("Encoded separator refused"));
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| invalid("Asset names must be UTF-8"))?
        .nfc()
        .collect::<String>();
    relative(&path, false)?;
    // Captures publish no entity tag or Last-Modified validator. An If-Range
    // condition therefore cannot match and requires the complete representation.
    if if_range {
        range = None;
    }
    // Without published validators only the existence wildcard can match.
    // If-Match is evaluated before If-None-Match and both precede ranges.
    let precondition = if if_match.is_some_and(|value| value != "*") {
        Some(412)
    } else if if_none_match == Some("*") {
        Some(304)
    } else {
        None
    };
    Ok(Some(Request {
        head,
        path,
        range,
        precondition,
    }))
}

async fn respond(
    stream: TcpStream,
    capture: &Capture,
    address: SocketAddr,
    prefix: &str,
) -> io::Result<()> {
    respond_with_bytes(
        stream,
        capture,
        address,
        prefix,
        Vec::with_capacity(2048),
        false,
    )
    .await
}

pub(super) async fn respond_with_bytes(
    mut stream: TcpStream,
    capture: &Capture,
    address: SocketAddr,
    prefix: &str,
    mut bytes: Vec<u8>,
    phone: bool,
) -> io::Result<()> {
    let request = loop {
        if !bytes.is_empty() {
            match parse(&bytes, address, prefix) {
                Ok(Some(request)) => break request,
                Ok(None) => {}
                Err(_) => return empty(&mut stream, 400, "Bad Request", "").await,
            }
        }
        let mut chunk = [0; 2048];
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            return Ok(());
        }
        if bytes.len() + count > MAX_HEADERS {
            return empty(&mut stream, 431, "Request Header Fields Too Large", "").await;
        }
        bytes.extend_from_slice(&chunk[..count]);
        match parse(&bytes, address, prefix) {
            Ok(Some(request)) => break request,
            Ok(None) => {}
            // Refusal deliberately discloses neither filesystem paths nor
            // whether a rejected path exists outside the capture.
            Err(_) => return empty(&mut stream, 400, "Bad Request", "").await,
        }
    };
    let Some(asset) = capture.assets.get(&request.path) else {
        return empty(&mut stream, 404, "Not Found", "").await;
    };
    if let Some(status) = request.precondition {
        let reason = if status == 304 {
            "Not Modified"
        } else {
            "Precondition Failed"
        };
        return empty(&mut stream, status, reason, "").await;
    }
    // RFC 9110: Range applies to GET; ignore it on HEAD.
    let selected = match request
        .range
        .as_deref()
        .filter(|_| !request.head)
        // RFC 9110: unsupported range units are ignored, not unsatisfiable.
        .filter(|value| {
            value
                .split_once('=')
                .is_none_or(|(unit, _)| unit.eq_ignore_ascii_case("bytes"))
        })
        .map(|value| byte_range(value, asset.bytes))
        .transpose()
    {
        Ok(selected) => selected,
        Err(_) => {
            return empty(
                &mut stream,
                416,
                "Range Not Satisfiable",
                &format!("Content-Range: bytes */{}\r\n", asset.bytes),
            )
            .await
        }
    };
    let (start, length) = selected.unwrap_or((0, asset.bytes));
    let (status, reason) = if selected.is_some() {
        (206, "Partial Content")
    } else {
        (200, "OK")
    };
    let range = if selected.is_some() {
        format!(
            "Content-Range: bytes {}-{}/{}\r\n",
            start,
            start + length - 1,
            asset.bytes
        )
    } else {
        String::new()
    };
    let security = if phone {
        phone_security_headers()
    } else {
        security_headers().into()
    };
    let headers = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {length}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\n{range}{security}\r\n", mime(&request.path));
    stream.write_all(headers.as_bytes()).await?;
    if !request.head && length > 0 {
        let mut file = tokio::fs::File::from_std(capture.open(asset)?);
        file.seek(std::io::SeekFrom::Start(start)).await?;
        let mut bounded = file.take(length);
        tokio::io::copy(&mut bounded, &mut stream).await?;
    }
    stream.shutdown().await
}

async fn empty(stream: &mut TcpStream, status: u16, reason: &str, extra: &str) -> io::Result<()> {
    // A 304 has no body; Content-Length would describe the selected representation,
    // so omit it rather than incorrectly claiming a nonempty asset has zero bytes.
    let length = if status == 304 {
        ""
    } else {
        "Content-Length: 0\r\n"
    };
    stream
        .write_all(
            format!(
                "HTTP/1.1 {status} {reason}\r\n{length}{extra}{}\r\n",
                security_headers()
            )
            .as_bytes(),
        )
        .await?;
    stream.shutdown().await
}

pub(super) fn security_headers() -> &'static str {
    "Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nPermissions-Policy: camera=(), microphone=(), geolocation=(), display-capture=(), usb=(), serial=()\r\nContent-Security-Policy: default-src 'none'; script-src 'self' 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n"
}

pub(super) fn phone_security_headers() -> String {
    security_headers()
        .replace("X-Frame-Options: DENY", "X-Frame-Options: SAMEORIGIN")
        .replace(
            "frame-ancestors 'none'",
            "frame-src 'self'; frame-ancestors 'self'",
        )
}

fn byte_range(value: &str, size: u64) -> io::Result<(u64, u64)> {
    let (unit, value) = value
        .split_once('=')
        .ok_or_else(|| invalid("Invalid byte range"))?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Err(invalid("Invalid byte range"));
    }
    let (start, end) = value
        .split_once('-')
        .ok_or_else(|| invalid("Invalid byte range"))?;
    let number = |value: &str| -> io::Result<u64> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid("Invalid byte range"));
        }
        // Ends and suffixes larger than the asset still select valid bytes. Saturation also
        // keeps arbitrarily large starting offsets unsatisfiable without conversion errors.
        Ok(value.bytes().fold(0_u64, |number, digit| {
            number
                .saturating_mul(10)
                .saturating_add(u64::from(digit - b'0'))
        }))
    };
    if size == 0 {
        return Err(invalid("Empty asset"));
    }
    if start.is_empty() {
        let length = number(end)?.min(size);
        if length == 0 {
            return Err(invalid("Empty suffix"));
        }
        Ok((size - length, length))
    } else {
        let start = number(start)?;
        let end = if end.is_empty() {
            size - 1
        } else {
            number(end)?.min(size - 1)
        };
        if start >= size || end < start {
            return Err(invalid("Range outside asset"));
        }
        Ok((start, end - start + 1))
    }
}

fn mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests;
