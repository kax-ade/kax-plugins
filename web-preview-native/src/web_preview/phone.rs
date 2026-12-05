//! Explicit, bounded LAN access to the very same frozen public capture.
use super::{
    server::{phone_security_headers, respond_with_bytes},
    snapshot::invalid,
    Capture,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
};

const LIFETIME: Duration = Duration::from_secs(30 * 60);
const MAX_REQUEST: usize = 16 * 1024;
const MAX_PHONES: usize = 4;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PhoneSample {
    pub id: String,
    pub sequence: u64,
    pub elapsed_ms: u64,
    pub frames: u64,
    pub slow_frames: u64,
    pub max_frame_ms: f64,
    pub visible: bool,
    pub closed: bool,
    pub width: u32,
    pub height: u32,
    pub user_agent: String,
    pub errors: Vec<String>,
}
impl PhoneSample {
    fn valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.id).is_ok()
            && self.sequence > 0
            && self.sequence <= 100_000
            && self.elapsed_ms <= LIFETIME.as_millis() as u64
            && self.frames <= 2_000_000
            && self.slow_frames <= self.frames
            && self.max_frame_ms.is_finite()
            && (0.0..=60_000.0).contains(&self.max_frame_ms)
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && self.user_agent.len() <= 512
            && self.errors.len() <= 3
            && self.errors.iter().all(|error| error.len() <= 512)
    }
}
struct Reading {
    sample: PhoneSample,
    seen: Instant,
}
pub struct PhoneLink {
    url: String,
    qr_svg: String,
    expires_at: u64,
    started: Instant,
    readings: Arc<Mutex<BTreeMap<String, Reading>>>,
    cancel: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}
impl PhoneLink {
    /// Binding a concrete private address also proves that the interface exists.
    /// No wildcard/public interface, forwarding, UPnP or tunnel is opened.
    pub async fn start(
        capture: Arc<Capture>,
        address: Ipv4Addr,
        live: impl Fn() -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if !address.is_private() && !address.is_link_local() {
            return Err(invalid("Choose this machine's private LAN IPv4 address"));
        }
        Self::bind_guarded(
            capture,
            address,
            Lifetime {
                duration: LIFETIME,
                live: Arc::new(live),
            },
        )
        .await
    }
    #[cfg(test)]
    pub(super) async fn bind(
        capture: Arc<Capture>,
        address: Ipv4Addr,
        lifetime: Duration,
    ) -> io::Result<Self> {
        Self::bind_guarded(
            capture,
            address,
            Lifetime {
                duration: lifetime,
                live: Arc::new(|| true),
            },
        )
        .await
    }
    async fn bind_guarded(
        capture: Arc<Capture>,
        address: Ipv4Addr,
        lifetime: Lifetime,
    ) -> io::Result<Self> {
        if capture
            .assets
            .keys()
            .any(|name| name.starts_with("__cadre_phone"))
        {
            return Err(invalid("Reserved phone playtest asset name"));
        }
        let listener = TcpListener::bind((address, 0)).await?;
        let address = listener.local_addr()?;
        let prefix = format!("/{}/", uuid::Uuid::new_v4().simple());
        let url = format!("http://{address}{prefix}__cadre_phone/");
        let qr_svg = qrcode::QrCode::new(url.as_bytes())
            .map_err(|_| invalid("Could not encode phone link"))?
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(240, 240)
            .build();
        let readings = Arc::new(Mutex::new(BTreeMap::new()));
        let (cancel, receiver) = watch::channel(false);
        let started = Instant::now();
        let task = tokio::spawn(serve(
            listener,
            address,
            prefix,
            capture,
            readings.clone(),
            lifetime,
            receiver,
        ));
        Ok(Self {
            url,
            qr_svg,
            expires_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                + LIFETIME.as_secs(),
            started,
            readings,
            cancel,
            task: Some(task),
        })
    }
    pub fn finished(&self) -> bool {
        self.started.elapsed() >= LIFETIME
            || *self.cancel.borrow()
            || self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn snapshot(&self) -> serde_json::Value {
        let readings = self.readings.lock().unwrap();
        serde_json::json!({"url":self.url, "qrSvg":self.qr_svg, "expiresAt": self.expires_at, "state":if self.finished() {"stopped"} else {"running"},
            "measurement":"browser-reported; unverified device identity; no heat or battery measurement",
            "phones":readings.values().map(|reading| serde_json::json!({"sample":reading.sample,
                "state":if reading.sample.closed {"closed"} else if reading.seen.elapsed() > Duration::from_secs(12) {"lost"} else {"connected"}})).collect::<Vec<_>>()})
    }
    pub async fn stop(&mut self) {
        let _ = self.cancel.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
impl Drop for PhoneLink {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}

struct Lifetime {
    duration: Duration,
    live: Arc<dyn Fn() -> bool + Send + Sync>,
}

async fn serve(
    listener: TcpListener,
    address: SocketAddr,
    prefix: String,
    capture: Arc<Capture>,
    readings: Arc<Mutex<BTreeMap<String, Reading>>>,
    lifetime: Lifetime,
    mut cancel: watch::Receiver<bool>,
) {
    let mut tasks = JoinSet::new();
    let mut peers = BTreeMap::new();
    let deadline = tokio::time::sleep(lifetime.duration);
    let mut sweep = tokio::time::interval(Duration::from_millis(100));
    tokio::pin!(deadline);
    loop {
        tokio::select! { biased;
            _ = cancel.changed() => break,
            _ = &mut deadline => break,
            _ = sweep.tick() => { if !(lifetime.live)() { break; } },
            completed = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Ok(peer)) = completed {
                    if let Some(count) = peers.get_mut(&peer) {
                        *count -= 1;
                        if *count == 0 { peers.remove(&peer); }
                    }
                }
            },
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { break };
                // Access is bearer-scoped, private-LAN only, with bounded sockets.
                let private = matches!(peer.ip(), std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() || ip.is_loopback());
                if !private || tasks.len() >= 32 || peers.get(&peer.ip()).copied().unwrap_or(0) >= 8 || !(lifetime.live)() { drop(stream); continue; }
                *peers.entry(peer.ip()).or_insert(0_usize) += 1;
                let (capture, prefix, readings) = (capture.clone(), prefix.clone(), readings.clone());
                tasks.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(5), respond(stream, address, &prefix, &capture, &readings)).await;
                    peer.ip()
                });
            }
        }
    }
    drop(listener);
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

async fn reply(stream: &mut TcpStream, status: &str, mime: &str, bytes: &[u8]) -> io::Result<()> {
    stream
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n{}\r\n",
                bytes.len(),
                phone_security_headers()
            )
            .as_bytes(),
        )
        .await?;
    stream.write_all(bytes).await?;
    stream.shutdown().await
}

async fn respond(
    mut stream: TcpStream,
    address: SocketAddr,
    prefix: &str,
    capture: &Capture,
    readings: &Mutex<BTreeMap<String, Reading>>,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    let (method, path, length, header_size) = loop {
        if bytes.len() > MAX_REQUEST {
            return reply(
                &mut stream,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"",
            )
            .await;
        }
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&bytes) {
            Ok(httparse::Status::Complete(size)) => {
                let expected = address.to_string();
                let hosts: Vec<_> = request
                    .headers
                    .iter()
                    .filter(|h| h.name.eq_ignore_ascii_case("host"))
                    .collect();
                if request.version != Some(1)
                    || hosts.len() != 1
                    || hosts[0].value != expected.as_bytes()
                    || request.headers.iter().any(|h| {
                        h.name.eq_ignore_ascii_case("transfer-encoding")
                            || h.name.eq_ignore_ascii_case("upgrade")
                            || h.name.eq_ignore_ascii_case("expect")
                            || (h.name.eq_ignore_ascii_case("origin")
                                && h.value != format!("http://{address}").as_bytes())
                    })
                {
                    return reply(&mut stream, "400 Bad Request", "text/plain", b"").await;
                }
                let lengths: Vec<_> = request
                    .headers
                    .iter()
                    .filter(|h| h.name.eq_ignore_ascii_case("content-length"))
                    .collect();
                if lengths.len() > 1 {
                    return reply(&mut stream, "400 Bad Request", "text/plain", b"").await;
                }
                let length = if let Some(header) = lengths.first() {
                    std::str::from_utf8(header.value)
                        .ok()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|n| *n <= 8192)
                        .ok_or_else(|| invalid("Invalid body size"))?
                } else {
                    0
                };
                break (
                    request.method.unwrap_or("").to_owned(),
                    request.path.unwrap_or("").to_owned(),
                    length,
                    size,
                );
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => return reply(&mut stream, "400 Bad Request", "text/plain", b"").await,
        }
        if bytes.len() >= MAX_REQUEST {
            return reply(
                &mut stream,
                "431 Request Header Fields Too Large",
                "text/plain",
                b"",
            )
            .await;
        }
        let mut chunk = [0; 2048];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&chunk[..n]);
    };
    if path == format!("{prefix}__cadre_phone/metrics") && method == "POST" && length > 0 {
        if header_size + length > MAX_REQUEST {
            return reply(&mut stream, "413 Content Too Large", "text/plain", b"").await;
        }
        while bytes.len() < header_size + length {
            let remaining = header_size + length - bytes.len();
            let mut chunk = [0; 2048];
            let n = stream.read(&mut chunk[..remaining.min(2048)]).await?;
            if n == 0 {
                return Ok(());
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        if bytes.len() != header_size + length {
            return reply(&mut stream, "400 Bad Request", "text/plain", b"").await;
        }
        let sample = serde_json::from_slice::<PhoneSample>(&bytes[header_size..]);
        let accepted = sample
            .ok()
            .filter(PhoneSample::valid)
            .is_some_and(|sample| {
                let mut readings = readings.lock().unwrap();
                if let Some(prior) = readings.get(&sample.id) {
                    if sample.sequence <= prior.sample.sequence
                        || sample.elapsed_ms < prior.sample.elapsed_ms
                        || sample.frames < prior.sample.frames
                        || sample.slow_frames < prior.sample.slow_frames
                        || prior.sample.closed
                    {
                        return false;
                    }
                } else if readings.len() >= MAX_PHONES {
                    return false;
                }
                readings.insert(
                    sample.id.clone(),
                    Reading {
                        sample,
                        seen: Instant::now(),
                    },
                );
                true
            });
        return reply(
            &mut stream,
            if accepted {
                "204 No Content"
            } else {
                "400 Bad Request"
            },
            "text/plain",
            b"",
        )
        .await;
    }
    if path == format!("{prefix}__cadre_phone/")
        && method == "GET"
        && length == 0
        && bytes.len() == header_size
    {
        let entry = percent_encoding::utf8_percent_encode(
            &capture.info.entry,
            percent_encoding::NON_ALPHANUMERIC,
        )
        .to_string()
        .replace("%2F", "/");
        let page = include_str!("phone.html").replace("__GAME_URL__", &format!("{prefix}{entry}"));
        return reply(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            page.as_bytes(),
        )
        .await;
    }
    respond_with_bytes(stream, capture, address, prefix, bytes, true).await
}

#[cfg(test)]
mod tests;
