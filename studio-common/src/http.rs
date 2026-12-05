//! The `fetch` `cadre-archive` refuses to link, supplied where that crate says it belongs.
//!
//! `cadre-archive/src/http.rs` makes an explicit trade: the archive crate takes an
//! [`HttpTransport`] rather than bringing its own client, because "the daemon already needs an HTTP
//! client for the relay uplink; making the archive path bring its own would mean two connection
//! pools, two TLS backends and two sets of proxy/CA settings that can disagree". This file is that
//! one client — and it is the *only* implementation of the trait in the workspace outside test
//! modules, which is why nothing could construct a `RelayForwarder` before this crate existed.
//!
//! # Why not `reqwest`
//!
//! The rejected alternative is named in the same header: ~80 crates in a workspace whose stated
//! purpose is footprint. The volume this transport carries is a relay authentication, a machine
//! record and the archive's chunk registrations — single-digit requests per minute, none of them
//! latency-critical. So `Connection: close`, one TCP connection per request, no pool. That choice
//! avoids connection reuse. Responses still need `Content-Length` or chunked framing decoded;
//! a TLS peer that omits `close_notify` is accepted only when that frame is complete.
//!
//! # `https://`, and what is still refused
//!
//! This file used to refuse `https://` outright, because nothing in the workspace linked a TLS
//! stack. `cadre-transport`'s `tls` module is now that stack, and this transport follows it: the
//! `TcpStream` below is wrapped in a `tokio_rustls::TlsConnector` built from
//! `TlsPolicy::resolve()`. Four things about how, each of them a line that module's header asks for:
//!
//! 1. **The policy is resolved once**, into a [`std::sync::OnceLock`], and never per request —
//!    resolving reads the platform trust store, which is a syscall-heavy walk and (worse) a thing
//!    that could answer differently between two requests of one archive upload. It is resolved
//!    *lazily* rather than at construction, which is a deliberate second decision: a daemon
//!    configured against an `http://` relay must not fail to start, nor pay for ~150 anchors it will
//!    never consult, because the type it holds is capable of TLS. The first `https://` request pays
//!    for it; every later one reuses the same `Arc<ClientConfig>`, which
//!    `the_trust_decision_is_resolved_once_and_reused` asserts by pointer.
//! 2. **No second policy type, no second root loader, no second `ClientConfig` builder.** That is
//!    the whole reason `tls.rs` lives in `cadre-transport` rather than in either client, and this
//!    crate's manifest records it beside the dependency.
//! 3. **The refusals are the property being kept, not removed.** A scheme that is not `http(s)` is
//!    still refused by name; a configured proxy is refused by name (new here — see below); a trust
//!    configuration with no anchors is refused rather than downgraded; a certificate this process
//!    will not accept ends the request instead of retrying in the clear. **There is no path from any
//!    of these to a plaintext connection.** `an_https_url_never_falls_back_to_plaintext` is the
//!    fence, and it watches the socket rather than the error string.
//! 4. **Truncated messages are refused.** A clean TLS EOF can delimit an unsized response.
//!    Without `close_notify`, [`decode_body`] requires a complete explicit HTTP frame.
//!
//! ## The proxy refusal, which is new and is not a TLS feature
//!
//! By default requests use direct TCP and refuse configured proxies. GitHub OIDC publication
//! opts into HTTPS CONNECT for its token request and package upload. Ignoring an operator's proxy is
//! the same class of defect as downgrading `https://` to `http://` — it works on the networks where
//! the direct route happens to be open and produces an unexplained hang everywhere else — and the
//! relay uplink and the archive both run on machines behind corporate proxies. So the check
//! `cadre-transport` already applies to `wss://` applies here too.
//!
//! The proxy check takes a WebSocket URL, so this transport maps `http` to `ws` and `https`
//! to `wss`. It uses the same parsed authority that the TCP connection will dial.

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use cadre_archive::{ArchiveError, HttpRequest, HttpResponse, HttpTransport};
use cadre_transport::tls::{
    refuse_unreachable_url_with, EnvProxyConfig, ProxyConfig, TlsError, TlsPolicy, TrustDecision,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};

#[path = "http_stream.rs"]
mod stream;

/// How long a request may make **no progress at all** before it is abandoned.
///
/// # Why an idle window and not a total deadline
///
/// A total deadline cannot tell "slow" from "dead", and this transport carries a body whose transfer
/// time the network decides: a plugin archive uploaded from a CI runner to a registry in another
/// country. Measured on the deployed host on 2026-10-01, that ran at **50-145 KB/s** and took
/// **87-250 s** for a 12.6 MB archive. The registry's own log shows what the client did next:
///
/// ```text
/// registry: publishing: reading the uploaded archive: unexpected EOF
/// ```
///
/// — a **truncated body**, not a slow one. The client stopped sending because the total deadline
/// elapsed mid-transfer. Anything slower than the assumed rate failed the same way, which is every
/// native package uploaded over a slow link.
///
/// So the bound is on *silence*, not on duration. A transfer that keeps moving is doing what it
/// should, however slow; one that moves nothing for this long is not coming back. Fifteen minutes is
/// set from the measurement with a wide margin: at the slowest observed rate (50 KB/s) a 64 KiB
/// progress report takes ~1.3 s, so a healthy transfer never sees this window expire.
///
/// # What counts as progress, exactly
///
/// **Every successful `write` to the socket, and every successful `read` from it.** The request body
/// is written a piece at a time and each accepted piece is reported, and the response is read back
/// the same way, so a peer that is genuinely moving bytes on either side keeps the window open.
///
/// Three phases are **not** instrumented, and they are stated rather than implied:
///
/// - **the TCP connect and the TLS handshake**, which produce no application bytes at all — a peer
///   that completes the handshake and then says nothing is bounded by this window from the start;
/// - **header bytes**, which are written once before the first report;
/// - **a `write` that the kernel accepts but the peer never acknowledges**, which this cannot
///   distinguish from one that arrived.
///
/// None of those can hold a request open *longer* than one window apiece, so the ceiling still binds;
/// none is the case the 12.6 MB upload hit.
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(900);

/// The slowest rate a legitimate upload has been observed at, so a reader can check the arithmetic
/// rather than take a margin on trust: 12,649,994 bytes in 250.2 s, measured 2026-10-01.
///
/// Read by `http_deadline_tests`' ceiling and window assertions, which is the point — the two
/// numbers above are checked against it rather than asserted in prose.
#[cfg(test)]
const OBSERVED_SLOWEST_UPLINK_BYTES_PER_SEC: u64 = 50 * 1024;

/// The longest a single request may take however much progress it makes.
///
/// **A backstop, not the binding constraint.** [`IDLE_TIMEOUT`] is what bounds a transfer; this
/// exists so a peer that trickles one byte per window cannot hold a connection open forever.
///
/// **Derived from `MAX_ARCHIVE_BYTES` and the slowest observed rate, not picked.** A 256 MiB archive
/// at 50 KB/s takes 5243 s — 87 minutes — so a ceiling of an hour would cut short a legal upload over
/// the slowest link anybody has measured. That is the previous defect in a new instrument, and
/// `the_ceiling_covers_a_cap_sized_body_at_the_slowest_rate` is what catches it. Two hours leaves
/// ~1.4x over that worst case, and the test fails if either the cap rises or the observed rate falls
/// without this following.
const REQUEST_CEILING: std::time::Duration = std::time::Duration::from_secs(7200);

/// The total a **control** request may take: a `GET` — a credential, a token, a small JSON read.
///
/// A separate policy from the transfer window, and the distinction is the point. An earlier version
/// of this change applied the idle window to *every* request, which turned a 30 s bound into 900 s for
/// a relay authentication — and the forwarder holds its token-minting mutex across that call
/// (`cadre-forwarder/src/rest.rs`), so one unreachable relay would have blocked every other caller
/// needing a credential for **fifteen minutes**. Latency-critical control traffic needs a bound sized
/// for its own failure mode, not for a 12 MB upload.
///
/// This is a total, because for a request this small the two are the same thing: nothing here moves
/// enough bytes for "slow but progressing" to be a real state.
const CONTROL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How much of a request body is written between progress reports.
///
/// Small enough that the watchdog sees movement during a slow transfer — at 50 KB/s a 64 KiB chunk is
/// a report every ~1.3 s — and large enough not to syscall per kilobyte on a fast one. It bounds only
/// the *reporting* granularity: the body is still one `content-length`-delimited write as far as the
/// server is concerned.
const BODY_CHUNK_BYTES: usize = 64 * 1024;

/// How much has moved, and **when it last did** — the two facts an idle window needs.
///
/// The counter alone is not enough, and the first version of this used one: sampling "has the count
/// changed since I last looked" renews the window when the watchdog *observes* progress rather than
/// when the byte moved. That is wrong in both directions, and an independent review named both. A
/// single byte at t=1s followed by total silence expired at ~2 x idle instead of idle; and a peer
/// that resumed after more than one idle period was never caught at all, because the next sample
/// found the count different.
///
/// So the I/O records a **timestamp** on every successful operation, and the watchdog compares
/// against it. Nothing depends on being polled at the right moment.
#[derive(Debug)]
struct Progress(Mutex<ProgressState>);

#[derive(Debug)]
struct ProgressState {
    bytes: u64,
    /// When the last byte moved. `None` until the first one, so a connection that never moves a byte
    /// is measured from the *start* rather than from a moment that never happens.
    last: Option<tokio::time::Instant>,
}

impl Default for Progress {
    fn default() -> Self {
        Self(Mutex::new(ProgressState {
            bytes: 0,
            last: None,
        }))
    }
}

impl Progress {
    /// Record that `n` bytes moved **now**.
    ///
    /// A std `Mutex` and no `.await` while held: every caller is on the I/O path, where the lock is
    /// uncontended in practice and a synchronous critical section of two assignments is cheaper than
    /// an async one.
    fn add(&self, n: u64) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.bytes = state.bytes.saturating_add(n);
        state.last = Some(tokio::time::Instant::now());
    }

    /// Total bytes moved, and when the last of them landed.
    fn snapshot(&self) -> (u64, Option<tokio::time::Instant>) {
        let state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.bytes, state.last)
    }
}

/// Run `work`, failing if it goes `idle` without moving a byte, or runs past `ceiling` in total.
///
/// The work's own error is returned untouched, so a caller still sees the real failure rather than
/// `Timeout`; only genuine silence produces [`ArchiveError::Timeout`].
///
/// # Two deadlines, and both are absolute
///
/// The loop wakes at `last_progress + idle`, **computed from the recorded instant** rather than from
/// "now" — so a transfer that moved a byte at t=1s and then went quiet expires at t=1s+idle, not at
/// some later moment that depends on when the watchdog happened to be polled.
///
/// The ceiling is clamped into the same deadline, so it is an **absolute** bound on the request
/// rather than a value consulted after the fact: an earlier version only checked it when an idle
/// window closed, which a transfer making regular progress could step over repeatedly.
async fn with_idle_timeout<F, T>(
    progress: Arc<Progress>,
    idle: std::time::Duration,
    ceiling: std::time::Duration,
    work: F,
) -> Result<T, ArchiveError>
where
    F: std::future::Future<Output = Result<T, ArchiveError>>,
{
    tokio::pin!(work);
    let started = tokio::time::Instant::now();
    let hard_deadline = started + ceiling;
    loop {
        // When this request must be abandoned if nothing more happens: the ceiling, or the last
        // byte plus the window, whichever is sooner.
        let (bytes, last) = progress.snapshot();
        let silent_until = last.unwrap_or(started) + idle;
        let deadline = silent_until.min(hard_deadline);
        match tokio::time::timeout_at(deadline, &mut work).await {
            Ok(outcome) => return outcome,
            // **The deadline was reached — check whether it was silence, and re-arm if it was not.**
            // The first version returned `Timeout` right here, which made the window an absolute one
            // after all: a transfer that moved a byte at t=1s had its deadline recomputed correctly on
            // the next pass, but never reached one, because the expiry had already ended the loop. Two
            // tests caught it, both written to exercise this function directly once driving the
            // property through a socket proved impossible (a slow reader does not keep a writer alive).
            Err(_) => {
                if bytes == progress.snapshot().0 {
                    // Nothing moved across the whole window, and the deadline just proved it: silence.
                    return Err(ArchiveError::Timeout);
                }
                if tokio::time::Instant::now() >= hard_deadline {
                    return Err(ArchiveError::Timeout);
                }
            }
        }
    }
}

/// A response larger than this is not something the relay's JSON APIs produce.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// How many hops [`DaemonHttpTransport::download_following_redirects`] will follow.
///
/// Two would do for the one chain that exists (the registry's `302` to a presigned object-store
/// URL, which S3-compatible stores answer directly), and five is what browsers and `curl` settle
/// on -- enough for a CDN or a bucket-style rewrite in front of the store, and small enough that a
/// redirect *loop* is a bounded refusal rather than a hang. It is the only thing that bounds a
/// loop: nothing remembers where the chain has been, because a server can vary the target on every
/// hop and a visited-set would not stop it either.
const MAX_REDIRECTS: usize = 5;

/// The daemon's one HTTP client: plain over `tokio::net`, TLS over `tokio-rustls`.
///
/// Named for the process rather than for the scheme — it was `PlainHttpTransport` while `https://`
/// was refused, and leaving that name on a type that now negotiates TLS would be the single most
/// misleading thing in this file.
pub struct DaemonHttpTransport {
    tls: TlsPolicy,
    /// See the module header: resolved once, lazily, and reused. `Result` rather than `Option` so a
    /// machine whose trust store cannot be read reports the *same* reason on every request instead
    /// of re-walking a store that will fail again.
    resolved: OnceLock<Result<TrustDecision, TlsError>>,
    /// Injected so the proxy refusal is testable without mutating the process environment —
    /// `std::env::set_var` is racy across the threads a `#[tokio::test]` runs on and is `unsafe`
    /// from the 2024 edition. Same seam, and the same reason, as `cadre_transport::tls`'s.
    proxies: Arc<dyn ProxyConfig + Send + Sync>,
    https_connect_proxy: bool,
}

impl std::fmt::Debug for DaemonHttpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonHttpTransport")
            .field("anchors", &self.tls.anchors())
            .field("pinned_roots", &self.tls.additional_root_count())
            .field("tls_resolved", &self.resolved.get().is_some())
            .finish_non_exhaustive()
    }
}

impl Default for DaemonHttpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl DaemonHttpTransport {
    /// The platform trust store, the real environment's proxy settings.
    #[must_use]
    pub fn new() -> Self {
        Self::with_policy(TlsPolicy::platform())
    }

    /// A caller-chosen trust policy — a self-signed development relay, or bundled roots only.
    #[must_use]
    pub fn with_policy(tls: TlsPolicy) -> Self {
        Self {
            tls,
            resolved: OnceLock::new(),
            proxies: Arc::new(EnvProxyConfig),
            https_connect_proxy: false,
        }
    }

    /// Enable HTTPS tunnels through a configured, unauthenticated HTTP proxy for `send`.
    #[must_use]
    pub fn with_https_connect_proxy(mut self) -> Self {
        self.https_connect_proxy = true;
        self
    }

    /// Read proxy settings from somewhere other than the environment. Tests only.
    #[cfg(test)]
    fn with_proxies(mut self, proxies: Arc<dyn ProxyConfig + Send + Sync>) -> Self {
        self.proxies = proxies;
        self
    }

    /// The trust decision, resolved at most once for the life of this transport.
    fn trust(&self) -> Result<&TrustDecision, &TlsError> {
        self.resolved.get_or_init(|| self.tls.resolve()).as_ref()
    }
}

#[derive(Debug)]
struct Target {
    authority: String,
    path: String,
    host_header: String,
    /// The name a certificate is verified against: no port, no brackets. Separate from
    /// `host_header` because `[::1]` is the correct `Host:` and `::1` is the correct `ServerName`,
    /// and using either for both produces a refusal about a host nobody wrote.
    server_name: String,
    secure: bool,
    connect_proxy: Option<String>,
}

/// Headers this transport generates itself. A caller supplying one of them would produce a
/// duplicate, and duplicate `content-length` / `transfer-encoding` is request smuggling rather than
/// a cosmetic problem. Nothing in `cadre-archive` sets any of these, so a hit here is a bug in the
/// caller and is reported as one instead of being silently deduplicated.
const GENERATED_HEADERS: [&str; 4] = ["host", "connection", "content-length", "transfer-encoding"];

fn parse(input: &str) -> Result<Target, String> {
    let wire_url = input.split_once('#').map_or(input, |(before, _)| before);
    let (scheme, rest) = wire_url
        .split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
        .ok_or("expected an http:// or https:// URL")?;
    if wire_url
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return Err("HTTP URL contains whitespace, a control character, or a backslash".into());
    }

    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, raw_path) = rest.split_at(end);
    if authority.is_empty() {
        return Err("HTTP URL has no host".into());
    }
    if authority.ends_with(':')
        || !authority.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':' | b'[' | b']')
        })
    {
        return Err("HTTP URL has an invalid authority".into());
    }
    let parsed = url::Url::parse(wire_url).map_err(|err| format!("invalid HTTP URL: {err}"))?;
    let host = parsed.host_str().ok_or("HTTP URL has no host")?;
    let port = parsed
        .port_or_known_default()
        .ok_or("HTTP URL has no port")?;

    // Presigned requests depend on the original host header and escaped path and query bytes.
    let path = if raw_path.starts_with('/') {
        raw_path.to_owned()
    } else {
        format!("/{raw_path}")
    };
    Ok(Target {
        authority: format!("{host}:{port}"),
        path,
        host_header: authority.to_owned(),
        server_name: host.trim_matches(['[', ']']).to_owned(),
        secure: scheme == "https",
        connect_proxy: None,
    })
}

/// Refuse a URL a proxy was configured for. See the module header for why the scheme is mapped.
fn proxy_requirement(target: &Target, proxies: &dyn ProxyConfig) -> Result<(), TlsError> {
    let as_websocket = format!(
        "{}://{}",
        if target.secure { "wss" } else { "ws" },
        target.authority
    );
    refuse_unreachable_url_with(&as_websocket, proxies)
}

fn refuse_proxied(target: &Target, proxies: &dyn ProxyConfig) -> Result<(), String> {
    proxy_requirement(target, proxies).map_err(proxy_refusal)
}

fn proxy_refusal(error: TlsError) -> String {
    match error {
        TlsError::ProxyUnsupported { host, variable, .. } => format!(
            "{host} must be reached through the proxy in {variable}, and cadred's HTTP \
             transport has no proxy support: it dials the origin directly. Unset {variable}, or \
             add {host} to NO_PROXY if the direct route is intended."
        ),
        other => other.to_string(),
    }
}

fn http_proxy_authority(proxy: &str) -> Option<String> {
    let proxy = url::Url::parse(proxy).ok()?;
    if proxy.scheme() != "http"
        || !proxy.username().is_empty()
        || proxy.password().is_some()
        || proxy.path() != "/"
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return None;
    }
    Some(format!(
        "{}:{}",
        proxy.host_str()?,
        proxy.port_or_known_default()?
    ))
}

#[async_trait]
impl HttpTransport for DaemonHttpTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, ArchiveError> {
        // **From the body this request will actually write.** A `PUT` of a 21 MiB archive needs
        // longer than a `GET` of nothing, and this is the one place that knows which it is.
        // **An idle window, not a duration.** See `IDLE_TIMEOUT`: a total deadline aborted a
        // 12.6 MB upload that was making steady progress at 50 KB/s, and the registry saw a
        // truncated body. No duration is right for a body whose transfer time the network decides.
        let mut target = parse(&request.url).map_err(ArchiveError::Transport)?;
        match proxy_requirement(&target, self.proxies.as_ref()) {
            Ok(()) => {}
            Err(TlsError::ProxyUnsupported {
                variable, proxy, ..
            }) if self.https_connect_proxy && target.secure => {
                target.connect_proxy = Some(http_proxy_authority(&proxy).ok_or_else(|| {
                    ArchiveError::Transport(format!(
                        "{variable} must name an unauthenticated http:// proxy for HTTPS CONNECT"
                    ))
                })?);
            }
            Err(error) => return Err(ArchiveError::Transport(proxy_refusal(error))),
        }
        // **The policy follows the method, not the size.** Every upload this transport makes is a
        // `PUT` and every control request is a `GET` (`plugin_publish`, the archive client, the Gear
        // Zero sync upload; the relay's and GitHub's token endpoints). That is a fact about what the
        // request *is*, where size is only a guess about it.
        //
        // A size threshold was the first attempt and it was wrong in the field: 1 MiB classified
        // `cadre.ui-studio`'s 1,011,995-byte package as control traffic — under the line by 36 KB —
        // so it kept the 30 s bound and timed out at ~50 KB/s, on the one run where everything else
        // published. Any threshold has that shape: some legitimate package sits just under it.
        let transfer = request.method.eq_ignore_ascii_case("PUT");
        let progress = Arc::new(Progress::default());
        let work = self.connect_and_exchange_progress(
            &target,
            &request,
            MAX_RESPONSE_BYTES,
            Arc::clone(&progress),
        );
        let error_target = if self.https_connect_proxy {
            &target.authority
        } else {
            &request.url
        };
        let run = async {
            work.await
                .map(|exchanged| exchanged.response)
                .map_err(|e| ArchiveError::Transport(format!("{error_target}: {e}")))
        };
        if transfer {
            with_idle_timeout(progress, IDLE_TIMEOUT, REQUEST_CEILING, run).await
        } else {
            match tokio::time::timeout(CONTROL_TIMEOUT, run).await {
                Err(_) => Err(ArchiveError::Timeout),
                Ok(outcome) => outcome,
            }
        }
    }

    async fn send_bounded(
        &self,
        request: HttpRequest,
        max_bytes: usize,
    ) -> Result<HttpResponse, ArchiveError> {
        let target = parse(&request.url).map_err(ArchiveError::Transport)?;
        refuse_proxied(&target, self.proxies.as_ref()).map_err(ArchiveError::Transport)?;
        // Bound raw framing too, while permitting small chunks without subtracting from the file limit.
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(180),
            self.connect_and_exchange(
                &target,
                &request,
                max_bytes.saturating_mul(2).saturating_add(64 * 1024),
            ),
        )
        .await
        .map_err(|_| ArchiveError::Timeout)?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::FileTooLarge {
                ArchiveError::ResponseTooLarge
            } else {
                ArchiveError::Transport(e.to_string())
            }
        })?
        .response;
        if response.body.len() > max_bytes {
            return Err(ArchiveError::ResponseTooLarge);
        }
        Ok(response)
    }

    async fn send_with_timeout(
        &self,
        request: HttpRequest,
        timeout: std::time::Duration,
    ) -> Result<HttpResponse, ArchiveError> {
        let target = parse(&request.url).map_err(ArchiveError::Transport)?;
        refuse_proxied(&target, self.proxies.as_ref()).map_err(ArchiveError::Transport)?;
        tokio::time::timeout(
            timeout,
            self.connect_and_exchange(&target, &request, MAX_RESPONSE_BYTES),
        )
        .await
        .map_err(|_| ArchiveError::Timeout)?
        .map(|exchanged| exchanged.response)
        .map_err(|e| ArchiveError::Transport(format!("{}: {e}", request.url)))
    }
}

/// May a redirect chain that has (or has not) been over TLS follow this `Location`?
///
/// Absolute `http(s)` only, and **never a downgrade**: once `was_secure`, an `http://` target is
/// refused. See [`DaemonHttpTransport::download_following_redirects`] for both halves -- the
/// presigned URL a downgrade would put in the clear, and why a relative `Location` is not resolved.
///
/// A function rather than a condition inside the loop so that the rule can be asserted without an
/// HTTPS server in the way: the downgrade case needs a real TLS hop to reach otherwise, and the
/// property is about the string.
fn may_follow(location: &str, was_secure: bool) -> bool {
    location.starts_with("https://") || (location.starts_with("http://") && !was_secure)
}

/// One exchange's answer, plus the one response header a caller above this file needs.
///
/// `HttpResponse` is `cadre-archive`'s and carries a status and a body only, which is everything
/// the archive API needs. Following a redirect needs `Location`, so rather than widening a type
/// three crates share -- and inviting every caller to read arbitrary headers off it -- the header
/// is pulled out here, where the head is already parsed, and offered to the one method that
/// follows redirects.
struct Exchanged {
    response: HttpResponse,
    /// The `Location` header, verbatim and only when the response carried one. Never trusted as a
    /// URL: `parse` is what decides whether it is one.
    location: Option<String>,
}
#[cfg(test)]
#[path = "http_deadline_tests.rs"]
mod deadline_tests;

/// What a `GET` may bring back through [`DaemonHttpTransport::download`], and how long it may take.
///
/// Separate from the relay defaults on purpose: those are sized for JSON, and a caller fetching an
/// artefact -- the managed Node runtime, tens of megabytes on a slow link -- states its own ceiling
/// and its own patience rather than widening the defaults every relay call would then inherit.
#[derive(Clone, Copy, Debug)]
pub struct DownloadLimits {
    pub max_bytes: usize,
    pub timeout: std::time::Duration,
}

impl DaemonHttpTransport {
    /// `GET` `url` into memory, within `limits`. The same connection, TLS and proxy policy as
    /// [`HttpTransport::send`]; only the ceiling and the deadline differ. A non-2xx status is an
    /// error naming it, because a caller downloading an artefact has no use for a 404's body.
    ///
    /// # Errors
    ///
    /// The transport failure, the timeout, an oversized body, or the HTTP status.
    pub async fn download(&self, url: &str, limits: DownloadLimits) -> std::io::Result<Vec<u8>> {
        let invalid = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, what);
        let target = parse(url).map_err(invalid)?;
        refuse_proxied(&target, self.proxies.as_ref()).map_err(invalid)?;
        let request = HttpRequest {
            method: "GET",
            url: url.to_string(),
            headers: Vec::new(),
            body: None,
        };
        let exchanged = tokio::time::timeout(
            limits.timeout,
            self.connect_and_exchange(&target, &request, limits.max_bytes),
        )
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{url} timed out"))
        })??;
        if !exchanged.response.ok() {
            return Err(std::io::Error::other(format!(
                "{url} answered HTTP {}",
                exchanged.response.status
            )));
        }
        Ok(exchanged.response.body)
    }

    /// `GET` `url` into memory, **following up to [`MAX_REDIRECTS`] redirects**, within `limits`.
    ///
    /// [`Self::download`] deliberately treats a `3xx` as an error, because every caller it was
    /// written for addresses the bytes directly. The plugin registry does not: its
    /// `…/versions/{v}/download` route answers `302` to a presigned object-store URL, and it has to
    /// -- a presigned URL carries its own deadline, so putting one in a cacheable JSON document
    /// would hand out expired links. So the redirect is the registry's contract and following it is
    /// this method, kept apart from `download` so that no existing caller silently starts following
    /// one.
    ///
    /// # What is and is not allowed to move
    ///
    /// The **host may change**, and must: the object store is not the registry. That is safe here
    /// only because this request carries **no credentials** -- no `Authorization`, no cookie, no
    /// header at all (see [`HttpRequest`] below) -- so a redirect to a hostile host learns nothing
    /// it did not already know from being pointed at. What it could still do is *serve different
    /// bytes*, which is why the only caller
    /// ([`crate::plugins::install::PluginsShared::install`]) verifies the sha256 the registry
    /// reported before those bytes are unpacked.
    ///
    /// **The scheme may not weaken.** Once a hop has been `https://`, an `http://` `Location` is
    /// refused rather than followed. That is not tidiness: a presigned object-store URL carries
    /// `X-Amz-Credential` and `X-Amz-Signature` **in its query string**, so following a downgrade
    /// would put a working signed URL on the wire in the clear. It is also the property this file's
    /// header states about every other path through it -- "there is no path from any of these to a
    /// plaintext connection" -- and a redirect is not an exception to it. Found by an independent
    /// review pass.
    ///
    /// Everything else is refused rather than followed: a `Location` that is not `http(s)` (or that
    /// `parse` will not take at all), a relative `Location`, a `3xx` with no `Location`, and more
    /// than [`MAX_REDIRECTS`] hops -- which is also what stops a redirect *loop*, without having to
    /// remember where it has been.
    ///
    /// # The one thing this deliberately does not do
    ///
    /// It does not restrict the **address** a hop resolves to. A `Location` naming `127.0.0.1`, a
    /// private range or a cloud metadata endpoint is followed, so a hostile registry can make this
    /// daemon issue an unauthenticated `GET` anywhere it can reach. That is a real primitive and it
    /// is accepted here rather than overlooked, for three reasons an independent review pass and
    /// this file's own callers between them settle:
    ///
    /// - The registry origin is **chosen by the person**, in Settings › Connection, and a person who
    ///   configures a hostile registry has already granted it the ability to serve code to this
    ///   machine -- gated only by the digest that same registry publishes. `InstallSource::Url` lets
    ///   them point the daemon at a loopback address directly, with no redirect involved.
    /// - Nothing comes back. The request carries no credential and the response is discarded unless
    ///   it hashes to the digest the registry published, so there is no exfiltration channel here --
    ///   only the fact that a `GET` happened.
    /// - A blocklist would refuse the deployments this is *for*: the development stack's object
    ///   store is `127.0.0.1:9000`, and a self-hosted registry on a LAN is a supported shape. And it
    ///   would not be sound without pinning the resolved address across the lookup, since a name can
    ///   answer differently on the second query.
    ///
    /// The **deadline covers the whole chain**, not each hop: `limits.timeout` is how long the
    /// caller is willing to wait for the bytes, and a per-hop deadline would multiply it by the hop
    /// count.
    ///
    /// # Errors
    ///
    /// As [`Self::download`], plus a chain that is too long or a `Location` this cannot follow.
    pub async fn download_following_redirects(
        &self,
        url: &str,
        limits: DownloadLimits,
    ) -> std::io::Result<Vec<u8>> {
        self.download_allowlisted(url, limits, |_| true, MAX_REDIRECTS)
            .await
    }

    /// A credentialless download whose initial URL and every redirect must satisfy the caller's
    /// fixed provider allowlist. The complete chain shares one deadline and byte ceiling.
    pub async fn download_allowlisted(
        &self,
        url: &str,
        limits: DownloadLimits,
        allowed: impl Fn(&str) -> bool,
        max_redirects: usize,
    ) -> std::io::Result<Vec<u8>> {
        let started = std::time::Instant::now();
        let mut current = url.to_string();
        // Set by the first `https://` hop and never cleared: see the doc comment on why a chain may
        // not weaken.
        let mut was_secure = false;
        for _ in 0..=max_redirects {
            if !allowed(&current) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "download URL is outside the provider allowlist",
                ));
            }
            let invalid =
                |what: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, what);
            let target = parse(&current).map_err(invalid)?;
            was_secure |= target.secure;
            refuse_proxied(&target, self.proxies.as_ref()).map_err(invalid)?;
            let request = HttpRequest {
                method: "GET",
                url: current.clone(),
                headers: Vec::new(),
                body: None,
            };
            // What is left of the caller's patience, so the whole chain shares one deadline.
            let left = limits
                .timeout
                .checked_sub(started.elapsed())
                .ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{url} timed out"))
                })?;
            let exchanged = tokio::time::timeout(
                left,
                self.connect_and_exchange(&target, &request, limits.max_bytes),
            )
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{url} timed out"))
            })??;
            if exchanged.response.ok() {
                return Ok(exchanged.response.body);
            }
            if !(300..400).contains(&exchanged.response.status) {
                return Err(std::io::Error::other(format!(
                    "{url} answered HTTP {}",
                    exchanged.response.status
                )));
            }
            let Some(location) = exchanged.location else {
                return Err(std::io::Error::other(format!(
                    "{url} answered HTTP {} without a Location to follow",
                    exchanged.response.status
                )));
            };
            // Absolute only, and the scheme is `parse`'s to accept on the next turn of the loop.
            // A relative `Location` is legal HTTP and is refused rather than resolved: resolving one
            // means implementing RFC 3986 §5 reference resolution here, and the two services this
            // follows (the registry, then the object store it redirects to) both send an absolute URL.
            if !may_follow(&location, was_secure) {
                return Err(std::io::Error::other(format!(
                    "{url} redirected somewhere this transport will not follow"
                )));
            }
            current = location;
        }
        Err(std::io::Error::other(format!(
            "{url} redirected more than {max_redirects} times"
        )))
    }
    /// Open the connection this request needs, then run the exchange over it.
    ///
    /// The split from [`exchange`] is what keeps "the body is everything up to EOF" a single
    /// implementation: the HTTP half never learns whether it is speaking over a `TcpStream` or a
    /// `TlsStream`, so there is no second framing path for TLS to get subtly wrong.
    async fn connect_and_exchange(
        &self,
        target: &Target,
        request: &HttpRequest,
        max_bytes: usize,
    ) -> std::io::Result<Exchanged> {
        self.connect_and_exchange_progress(
            target,
            request,
            max_bytes,
            Arc::new(Progress::default()),
        )
        .await
    }

    /// [`Self::connect_and_exchange`] with a progress counter, for callers that bound a transfer by
    /// idleness rather than by duration.
    async fn connect_and_exchange_progress(
        &self,
        target: &Target,
        request: &HttpRequest,
        max_bytes: usize,
        progress: Arc<Progress>,
    ) -> std::io::Result<Exchanged> {
        let tcp = match &target.connect_proxy {
            Some(proxy) => tokio::time::timeout(
                CONTROL_TIMEOUT,
                connect_http_tunnel(proxy, &target.authority),
            )
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "proxy CONNECT timed out")
            })??,
            None => BufReader::new(tokio::net::TcpStream::connect(&target.authority).await?),
        };
        if !target.secure {
            return exchange_reporting(tcp, target, request, max_bytes, &progress).await;
        }
        // Resolved once for the transport, not once per request — see the module header.
        let decision = self.trust().map_err(|err| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, err.to_string())
        })?;
        // A host name TLS cannot verify a certificate against is a **refusal**, not a fallback:
        // connecting anyway would mean connecting to a name nothing can vouch for.
        //
        // `ServerName::try_from(String)` handles an IP literal correctly and it is worth saying so,
        // because a review read this line as a bug: it tries `DnsName` first, and `DnsName`'s
        // validator rejects a name whose **final label is all-numeric** "to avoid confusion with an
        // IPv4 address" (`rustls-pki-types 1.15.1`, `server_name.rs`). So `127.0.0.1` falls through
        // to `IpAddr` and is verified against an IP SAN, and `::1` — which is not a DNS name at all —
        // does the same. Passing `server_name` with its brackets stripped is what makes the second
        // of those work; `[::1]` would reach neither branch.
        let server_name = rustls_pki_types::ServerName::try_from(target.server_name.clone())
            .map_err(|err| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "{} is not a host name TLS can verify a certificate against: {err}",
                        target.server_name
                    ),
                )
            })?;
        let connector = tokio_rustls::TlsConnector::from(decision.config());
        let stream = connector.connect(server_name, tcp).await.map_err(|err| {
            // The provenance note is the answer to the question an unknown-issuer refusal raises —
            // "did it even read my trust store?" — and it is only available here.
            match decision.refusal_note() {
                Some(note) => std::io::Error::new(err.kind(), format!("{err} ({note})")),
                None => err,
            }
        })?;
        exchange_reporting(stream, target, request, max_bytes, &progress).await
    }
}

async fn connect_http_tunnel(
    proxy: &str,
    authority: &str,
) -> std::io::Result<BufReader<tokio::net::TcpStream>> {
    use std::io::{Error, ErrorKind};
    use tokio::io::AsyncReadExt as _;

    let mut stream = BufReader::new(tokio::net::TcpStream::connect(proxy).await?);
    stream
        .write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await?;
    let mut head = Vec::new();
    while head.len() < 8192 {
        head.push(stream.read_u8().await?);
        if head.ends_with(b"\r\n\r\n") {
            let line = head.split(|byte| *byte == b'\r').next().unwrap_or_default();
            let mut parts = line.split(|byte| *byte == b' ');
            let version = parts.next().unwrap_or_default();
            let status = parts.next().unwrap_or_default();
            if !matches!(version, b"HTTP/1.0" | b"HTTP/1.1")
                || status.len() != 3
                || !status.iter().all(u8::is_ascii_digit)
            {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "invalid proxy CONNECT response",
                ));
            }
            if status[0] != b'2' {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    format!(
                        "proxy CONNECT returned HTTP {}",
                        String::from_utf8_lossy(status)
                    ),
                ));
            }
            return Ok(stream);
        }
    }
    Err(Error::new(
        ErrorKind::InvalidData,
        "proxy CONNECT response headers exceeded 8192 bytes",
    ))
}

/// One HTTP/1.1 exchange over an already-connected stream, plaintext or TLS. `max_bytes` caps the
/// raw response (head and body together); see the note on the read below.
/// [`exchange`] with a progress counter, so a slow-but-moving transfer is distinguishable from a dead
/// one. The counter advances **as bytes move**, in chunks: one report after the whole body would only
/// say "it finished", which a total deadline already knew.
///
/// The only path `send` uses. [`Self::connect_and_exchange`] — the unstamped form — is kept for the
/// download and follow-redirect calls that bound themselves, and delegates here with a counter
/// nobody reads.
async fn exchange_reporting<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    target: &Target,
    request: &HttpRequest,
    max_bytes: usize,
    progress: &Progress,
) -> std::io::Result<Exchanged> {
    let body = request.body.as_deref().unwrap_or(&[]);
    let mut head = format!(
        "{} {} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\ncontent-length: {}\r\n",
        request.method,
        target.path,
        target.host_header,
        body.len()
    );
    for (name, value) in &request.headers {
        // Header injection is a real hazard here: `value` carries a bearer token and, for the
        // archive routes, an object key derived from ids. A CR or LF in either would let a caller
        // append headers or a second request. Refusing is the only safe answer — dropping the
        // header would send an *unauthenticated* request that the relay might answer.
        if name.contains(['\r', '\n', ':', ' ']) || value.contains(['\r', '\n']) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("header {name} contains a character that cannot appear in a request"),
            ));
        }
        if GENERATED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "header {name} is generated by this transport; a second one would make the \
                     request's framing ambiguous"
                ),
            ));
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    // **The response is read while the body is still being written** (#1019). A server may answer
    // before it has read the body and then hang up: the registry checks its write rate limit first,
    // so that a refused 256 MiB upload is never buffered, and its `429` arrives mid-upload. The
    // write then fails with a broken pipe, and once the peer's reset lands the kernel may already
    // have thrown the buffered answer away (measured on macOS: reading it *after* the failed write
    // gets `ECONNRESET`, even against a server that half-closes and lingers the way Go's
    // `net/http` does). Reading concurrently takes the answer off the socket as it arrives.
    let (mut reader, mut writer) = tokio::io::split(stream);
    let read = read_response(&mut reader, max_bytes, progress);
    let write = write_request(&mut writer, &head, body, progress);
    tokio::pin!(read, write);
    tokio::select! {
        answered = &mut read => match answered {
            // A complete response, possibly before all of the body went: that is the server's call.
            Ok(exchanged) => Ok(exchanged),
            // No readable answer. Not "then wait for the write's error": a peer that stopped reading
            // but kept the socket open would hold that wait for the whole idle window.
            Err(read_error) => Err(read_error),
        },
        written = &mut write => match written {
            Ok(()) => {
                progress.add(0);
                read.await
            }
            // The peer hung up mid-body; whatever it said before it did is the answer.
            Err(write_error) if peer_closed(&write_error) => read.await.map_err(|_| write_error),
            Err(write_error) => Err(write_error),
        },
    }
}

/// Write the request head and body to `stream`.
async fn write_request<S: AsyncWrite + Unpin>(
    stream: &mut S,
    head: &str,
    body: &[u8],
    progress: &Progress,
) -> std::io::Result<()> {
    stream.write_all(head.as_bytes()).await?;
    progress.add(head.len() as u64);
    // **Written a piece at a time, reporting each piece**, rather than one `write_all` over the whole
    // body: a single await says nothing until it completes, which is the shape a watchdog cannot see.
    //
    // The piece is written with `write` in a loop rather than `write_all`, because `write_all` over
    // 64 KiB has the same blindness one level down — a socket accepting 4 KiB at a time makes
    // progress the watchdog would not hear about until the chunk finished. Every successful `write`
    // is reported, so "a byte moved" is a fact rather than an inference from a chunk boundary.
    for chunk in body.chunks(BODY_CHUNK_BYTES) {
        let mut sent = 0usize;
        while sent < chunk.len() {
            match stream.write(&chunk[sent..]).await? {
                0 => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "the peer stopped accepting the request body",
                    ))
                }
                n => {
                    sent += n;
                    progress.add(n as u64);
                }
            }
        }
    }
    stream.flush().await
}

/// True for the write failures that mean "the peer closed the connection", after which a response it
/// sent first is still the answer.
fn peer_closed(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::WriteZero
    )
}

/// Read one response off `stream`: the status line, the headers and a body of at most `max_bytes`.
async fn read_response<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    progress: &Progress,
) -> std::io::Result<Exchanged> {
    let mut raw = Vec::new();
    // `max_bytes + 1`, and the `+ 1` is the whole point: `take(n).read_to_end` reports a
    // clean EOF at exactly `n`, so a cap of `n` would turn an over-limit response into a *truncated
    // success* — a JSON body cut in half, parsed as a protocol error rather than as the transport
    // failure it is. Reading one byte past the cap is how "exactly at the limit" is told from
    // "over it".
    // **Read in chunks rather than one `read_to_end`.** The same reason the body write is chunked: a
    // watchdog cannot see progress through a single await, so a response that trickles in would look
    // identical to one that has stopped.
    let clean_eof = {
        let mut limited = tokio::io::AsyncReadExt::take(&mut *stream, max_bytes as u64 + 1);
        let mut chunk = vec![0u8; BODY_CHUNK_BYTES];
        let mut eof = true;
        loop {
            match tokio::io::AsyncReadExt::read(&mut limited, &mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    progress.add(n as u64);
                }
                // Google Front End closes TLS without close_notify. The authenticated HTTP frame
                // can still prove completeness; an unsized or truncated response must fail below.
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    eof = false;
                    break;
                }
                // A server that answers before reading the body and closes with it unread resets the
                // connection, possibly with no FIN first (#1019). The answer may already be here
                // whole; treated like the missing close_notify above, so `decode_body` keeps it only
                // if its framing proves it complete. With no head yet there is nothing to keep.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ) && raw.windows(4).any(|w| w == b"\r\n\r\n") =>
                {
                    eof = false;
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        eof
    };
    if raw.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            format!("the response exceeded {max_bytes} bytes"),
        ));
    }
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "no header terminator")
        })?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no status line"))?;
    Ok(Exchanged {
        // Read before the body, so a `3xx` with no framing headers still yields its target.
        location: first_header(&head, "location"),
        response: HttpResponse {
            status,
            body: decode_body(&head, &raw[split + 4..], clean_eof)?,
        },
    })
}

/// The **first** value of one response header, trimmed and with its case preserved.
///
/// First rather than last, and one rather than joined: a `Location` is a URL, so two of them is a
/// server this transport does not understand and taking the later one would let a proxy in the
/// middle append a target of its own. `decode_body`'s own header reader lower-cases its values,
/// which is right for `chunked` and wrong for a URL, so this is a second reader on purpose.
fn first_header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_string())
}

/// The response body, framed the way the *response* says rather than the way the request asked for.
///
/// This function is a correction. An earlier version of this file asserted that `Connection: close`
/// "makes EOF the frame, so neither `Content-Length` nor chunked transfer-encoding has to be
/// parsed". That is false, and the falsity is not theoretical: `Connection: close` constrains reuse
/// of the connection, not the framing an HTTP/1.1 server chooses, and a server streaming a JSON
/// response it has not sized will send `Transfer-Encoding: chunked` and then close. The body would
/// have come back with hex chunk sizes interleaved through it, and `serde_json` would have reported
/// a malformed relay reply for a reply that was perfectly well formed.
///
/// Three cases, in the order RFC 9112 §6 puts them:
///
/// 1. `Transfer-Encoding: chunked` — decode the chunks; the trailer section is discarded, because
///    nothing in the relay or archive API reads one.
/// 2. `Content-Length: n` — take `n` bytes, and refuse a short read: a truncated body that looks
///    complete is exactly the failure mode this whole function exists to remove.
/// 3. Neither — EOF is the frame, which is what the original code assumed universally.
fn decode_body(head: &str, body: &[u8], clean_eof: bool) -> std::io::Result<Vec<u8>> {
    let header = |name: &str| -> std::io::Result<Option<String>> {
        let mut values = head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_ascii_lowercase());
        let first = values.next();
        if values.any(|value| name == "transfer-encoding" || Some(&value) != first.as_ref()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "conflicting HTTP framing headers",
            ));
        }
        Ok(first)
    };
    let encoding = header("transfer-encoding")?;
    let length = header("content-length")?;
    if encoding.is_some() && length.is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "conflicting HTTP framing headers",
        ));
    }
    if let Some(encoding) = encoding {
        if encoding != "chunked" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported transfer encoding",
            ));
        }
        return decode_chunked(body);
    }
    if let Some(value) = length {
        let length = value.parse::<usize>().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid content length")
        })?;
        if body.len() < length {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "the response promised {length} bytes and delivered {}",
                    body.len()
                ),
            ));
        }
        return Ok(body[..length].to_vec());
    }
    if !clean_eof {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "TLS closed without close_notify and the HTTP response has no explicit length",
        ));
    }
    Ok(body.to_vec())
}

fn decode_chunked(mut body: &[u8]) -> std::io::Result<Vec<u8>> {
    let malformed =
        || std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed chunked body");
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(malformed)?;
        let line = std::str::from_utf8(&body[..line_end]).map_err(|_| malformed())?;
        // A chunk size may carry `;ext=value` extensions, which are ignored.
        let size = usize::from_str_radix(line.split(';').next().unwrap_or(line).trim(), 16)
            .map_err(|_| malformed())?;
        body = &body[line_end + 2..];
        if size == 0 {
            // The last chunk is followed by an empty trailer section or complete trailers.
            if body.starts_with(b"\r\n") || body.windows(4).any(|window| window == b"\r\n\r\n") {
                return Ok(out);
            }
            return Err(malformed());
        }
        out.extend_from_slice(body.get(..size).ok_or_else(malformed)?);
        body = body
            .get(size..)
            .and_then(|tail| tail.strip_prefix(b"\r\n"))
            .ok_or_else(malformed)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The transport calls `read` fully qualified; these fixtures use the extension method.
    use tokio::io::AsyncReadExt as _;

    struct HttpsProxy(String);

    impl ProxyConfig for HttpsProxy {
        fn get(&self, name: &str) -> Option<String> {
            (name == "HTTPS_PROXY").then(|| self.0.clone())
        }
    }

    async fn read_request<S: AsyncRead + Unpin>(stream: &mut S) -> Vec<u8> {
        let mut seen = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            let read = stream.read(&mut buffer).await.expect("read");
            if read == 0 {
                return seen;
            }
            seen.extend_from_slice(&buffer[..read]);
            if let Some(end) = seen.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let length = String::from_utf8_lossy(&seen[..end])
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value.trim().parse::<usize>().expect("content length"))
                    .unwrap_or(0);
                if seen.len() >= end + 4 + length {
                    return seen;
                }
            }
        }
    }

    async fn serve(
        response: &'static [u8],
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            // Consume the whole request before closing; unread POST bytes can cause TCP RST.
            let seen = read_request(&mut socket).await;
            socket.write_all(response).await.expect("write");
            socket.shutdown().await.expect("shutdown");
            seen
        });
        (addr, handle)
    }

    /// A server that answers a **sequence** of responses, one per connection.
    ///
    /// Every request here carries `connection: close`, so each hop of a redirect chain is its own
    /// connection and the sequence is the chain. `build` is handed the bound address, because a
    /// `Location` has to name the port the OS just chose. The handle reports how many connections
    /// were served, which is how a case asserts the chain stopped where it should have.
    async fn serve_sequence<F>(build: F) -> (std::net::SocketAddr, tokio::task::JoinHandle<usize>)
    where
        F: FnOnce(std::net::SocketAddr) -> Vec<Vec<u8>>,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let responses = build(addr);
        let handle = tokio::spawn(async move {
            let mut served = 0usize;
            for response in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let _ = read_request(&mut socket).await;
                if socket.write_all(&response).await.is_err() {
                    break;
                }
                let _ = socket.shutdown().await;
                served += 1;
            }
            served
        });
        (addr, handle)
    }

    fn redirect_to(target: &str) -> Vec<u8> {
        format!("HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\n\r\n")
            .into_bytes()
    }

    fn body(text: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{text}",
            text.len()
        )
        .into_bytes()
    }

    const ARTEFACT: DownloadLimits = DownloadLimits {
        max_bytes: 1024,
        timeout: std::time::Duration::from_secs(5),
    };

    #[tokio::test]
    async fn provider_allowlist_refuses_a_redirect_before_contacting_the_foreign_target() {
        let foreign = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = format!("http://{}/stolen", foreign.local_addr().unwrap());
        let (addr, server) = serve_sequence(|_| vec![redirect_to(&target)]).await;
        let origin = format!("http://{addr}/");
        let error = DaemonHttpTransport::new()
            .download_allowlisted(
                &format!("{origin}model.glb"),
                ARTEFACT,
                |url| url.starts_with(&origin),
                3,
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(server.await.unwrap(), 1);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), foreign.accept())
                .await
                .is_err()
        );
    }

    /// The registry's shape, end to end: `302` from the download route to the object store, and the
    /// object store's bytes come back. The hop **changes host** in production (a bucket, not the
    /// registry) and the request carries no credential, which is what makes that acceptable.
    #[tokio::test]
    async fn a_registry_style_302_is_followed_to_the_bytes_it_points_at() {
        let (addr, server) = serve_sequence(|addr| {
            vec![
                redirect_to(&format!("http://{addr}/objects/p.tgz")),
                body("the archive"),
            ]
        })
        .await;

        let bytes = DaemonHttpTransport::new()
            .download_following_redirects(
                &format!("http://{addr}/registry/v1/x/download"),
                ARTEFACT,
            )
            .await
            .expect("followed");

        assert_eq!(bytes, b"the archive");
        assert_eq!(
            server.await.expect("server"),
            2,
            "two hops, two connections"
        );
    }

    /// And [`DaemonHttpTransport::download`] still reports the `302` as a failure, which is the
    /// whole reason the two are separate methods: nothing that was written against `download`
    /// silently starts following a redirect because the registry needed one.
    #[tokio::test]
    async fn the_plain_download_still_refuses_a_redirect_rather_than_following_it() {
        let (addr, _server) =
            serve_sequence(|addr| vec![redirect_to(&format!("http://{addr}/elsewhere"))]).await;

        let err = DaemonHttpTransport::new()
            .download(&format!("http://{addr}/x"), ARTEFACT)
            .await
            .expect_err("a 302 is not a download");

        assert!(err.to_string().contains("HTTP 302"), "{err}");
    }

    /// A chain that never ends is a **bounded refusal**, not a hang. Nothing remembers where the
    /// chain has been -- a server can vary the target every hop -- so the hop count is the only
    /// thing that can stop it, and this is the case that proves it does.
    #[tokio::test]
    async fn a_chain_longer_than_the_bound_is_refused_rather_than_followed_forever() {
        let hops = MAX_REDIRECTS + 1;
        let (addr, server) = serve_sequence(move |addr| {
            // One more response than the transport will ask for, so a bound that was off by one
            // would be answered rather than hang the accept loop.
            (0..hops + 1)
                .map(|_| redirect_to(&format!("http://{addr}/again")))
                .collect()
        })
        .await;

        let err = DaemonHttpTransport::new()
            .download_following_redirects(&format!("http://{addr}/loop"), ARTEFACT)
            .await
            .expect_err("a loop must not be followed");

        assert!(
            err.to_string()
                .contains(&format!("more than {MAX_REDIRECTS} times")),
            "{err}"
        );
        // The task is still parked on its extra `accept`; abort rather than await it.
        server.abort();
    }

    /// **A chain that has been over TLS may not weaken to plaintext.**
    ///
    /// The case that matters is the object store's: a presigned URL carries `X-Amz-Credential` and
    /// `X-Amz-Signature` in its *query string*, so following an `https:// -> http://` redirect
    /// would put a working signed URL on the wire in the clear. It is also the property this file's
    /// header claims about every other path through it. Found by an independent review pass.
    ///
    /// Asserted on the predicate rather than through a TLS server, because the rule is about the
    /// string and reaching it otherwise needs a real handshake in the middle of the chain.
    #[test]
    fn a_redirect_chain_that_has_been_over_tls_may_not_weaken_to_plaintext() {
        // Plaintext all the way is fine -- the dev stack is exactly that.
        assert!(may_follow("http://h/x", false));
        assert!(
            may_follow("https://h/x", false),
            "and upgrading is always fine"
        );
        // Once secure, https only.
        assert!(may_follow("https://h/x", true));
        assert!(
            !may_follow("http://h/x", true),
            "a downgrade must be refused"
        );
        // And the shapes neither posture follows.
        for target in [
            "/next",
            "//h/x",
            "file:///etc/passwd",
            "ftp://h/x",
            "",
            "HTTP://h/x",
        ] {
            assert!(!may_follow(target, false), "{target:?}");
            assert!(!may_follow(target, true), "{target:?}");
        }
    }

    /// Three `Location`s this transport will not follow, and one `3xx` that carried none.
    ///
    /// A relative `Location` is legal HTTP and is still refused: resolving one means implementing
    /// RFC 3986 reference resolution here, and the two services in this chain both send an absolute
    /// URL. A `file://` target is the one that matters -- following it would turn a JSON field on a
    /// remote server into a local file read.
    #[tokio::test]
    async fn a_redirect_target_this_transport_will_not_follow_is_refused() {
        for target in ["/next", "file:///etc/passwd", "ftp://h/x", ""] {
            let response = if target.is_empty() {
                b"HTTP/1.1 302 Found\r\ncontent-length: 0\r\n\r\n".to_vec()
            } else {
                redirect_to(target)
            };
            let (addr, server) = serve_sequence(|_| vec![response]).await;

            let err = DaemonHttpTransport::new()
                .download_following_redirects(&format!("http://{addr}/x"), ARTEFACT)
                .await
                .expect_err(target);

            assert!(
                err.to_string().contains("will not follow")
                    || err.to_string().contains("without a Location"),
                "{target:?}: {err}"
            );
            // Nothing past the first hop was ever asked for.
            assert_eq!(server.await.expect("server"), 1, "{target:?}");
        }
    }

    #[tokio::test]
    async fn a_post_carries_its_headers_and_body_and_reads_the_status_back() {
        let (addr, server) =
            serve(b"HTTP/1.1 201 Created\r\ncontent-type: application/json\r\n\r\n{\"ok\":true}")
                .await;
        let response = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "POST",
                url: format!("http://{addr}/relay/v1/auth"),
                headers: vec![("authorization".into(), "Bearer abc".into())],
                body: Some(b"{\"k\":1}".to_vec()),
            })
            .await
            .expect("exchange");
        assert_eq!(response.status, 201);
        assert!(response.ok());
        assert_eq!(response.text(), "{\"ok\":true}");
        let request = String::from_utf8(server.await.expect("server")).expect("utf8");
        assert!(
            request.starts_with("POST /relay/v1/auth HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nauthorization: Bearer abc\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\ncontent-length: 7\r\n"), "{request}");
        assert!(request.contains("\r\nconnection: close\r\n"), "{request}");
    }

    /// **An answer sent before the body was read is the answer, not a broken pipe** (#1019).
    ///
    /// The registry's publish route checks its rate limit before reading the body, answers `429`
    /// and closes, so the upload's write fails mid-body. The server here does the same: it reads the
    /// request head and nothing more, answers, and drops the socket with most of a large body unread.
    #[tokio::test]
    async fn a_response_sent_before_the_body_was_read_is_returned_rather_than_the_write_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (answered, heard) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut seen = Vec::new();
            let mut buffer = [0u8; 1024];
            while !seen.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.expect("read");
                assert_ne!(read, 0, "the client closed before sending a head");
                seen.extend_from_slice(&buffer[..read]);
            }
            socket
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\ncontent-length: 12\r\n\r\nslow it down",
                )
                .await
                .expect("write");
            // What Go's `net/http` does with a handler that left the body unread, and so what the
            // registry does: half-close, wait for the client to see the answer, then close with the
            // body still unread -- which resets the connection under the client's next write.
            socket.shutdown().await.expect("shutdown");
            // Held open until the client has its answer -- a signal, not a sleep, so a slow
            // scheduler cannot turn this into the reset race -- and then dropped unread.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), heard).await;
        });
        let response = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "PUT",
                url: format!("http://{addr}/registry/v1/plugins/a.b/versions/1.0.0"),
                headers: vec![],
                // Far more than a loopback socket buffers, so the write is still going when the
                // server hangs up.
                body: Some(vec![0u8; 64 * 1024 * 1024]),
            })
            .await
            .expect("the server's answer, not the write failure");
        let _ = answered.send(());
        server.await.expect("server");
        assert_eq!(response.status, 429);
        assert_eq!(response.text(), "slow it down");
    }

    /// A stream that yields `bytes`, then fails every read with `kind`.
    struct ThenFail {
        bytes: std::io::Cursor<Vec<u8>>,
        kind: std::io::ErrorKind,
    }

    impl AsyncRead for ThenFail {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let before = buf.filled().len();
            let polled = std::pin::Pin::new(&mut self.bytes).poll_read(cx, buf);
            if buf.filled().len() == before {
                return std::task::Poll::Ready(Err(self.kind.into()));
            }
            polled
        }
    }

    /// **A complete answer followed by a reset is the answer; anything less is still a failure.**
    ///
    /// The reset can land with no FIN before it, so the reader never sees a clean EOF. What decides
    /// is the framing, exactly as for a TLS peer that omits close_notify.
    #[tokio::test]
    async fn a_reset_after_a_complete_response_keeps_it_and_a_reset_mid_response_does_not() {
        async fn read(bytes: &[u8]) -> std::io::Result<Exchanged> {
            let mut stream = ThenFail {
                bytes: std::io::Cursor::new(bytes.to_vec()),
                kind: std::io::ErrorKind::ConnectionReset,
            };
            read_response(&mut stream, 1024, &Progress::default()).await
        }

        let whole = read(b"HTTP/1.1 429 Too Many Requests\r\ncontent-length: 4\r\n\r\nslow")
            .await
            .expect("a complete frame survives the reset");
        assert_eq!(whole.response.status, 429);
        assert_eq!(whole.response.body, b"slow");

        let cut = read(b"HTTP/1.1 429 Too Many Requests\r\ncontent-length: 40\r\n\r\nslow").await;
        assert!(
            cut.is_err(),
            "a body shorter than its content-length is not an answer"
        );

        let unframed = read(b"HTTP/1.1 429 Too Many Requests\r\n\r\nslow").await;
        assert!(
            unframed.is_err(),
            "with no framing, a reset cannot prove the body ended"
        );

        let nothing = read(b"").await.err().expect("no response at all");
        assert_eq!(
            nothing.kind(),
            std::io::ErrorKind::ConnectionReset,
            "with no head yet, the reset itself is the report"
        );
    }

    #[tokio::test]
    async fn a_500_is_a_response_and_not_a_transport_failure() {
        // The distinction `SessionArchiver` branches on: a server that answered must not look like
        // a server that could not be reached, or a permanent refusal gets retried forever.
        let (addr, _server) = serve(b"HTTP/1.1 500 Internal Server Error\r\n\r\nboom").await;
        let response = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect("a 500 is Ok(response)");
        assert_eq!(response.status, 500);
        assert!(!response.ok());
        assert_eq!(response.text(), "boom");
    }

    #[tokio::test]
    async fn a_chunked_response_is_decoded_rather_than_handed_back_with_its_chunk_sizes() {
        // The bug the original `Connection: close makes EOF the frame` comment would have shipped.
        // A server streaming JSON it has not sized answers exactly like this, and the undecoded
        // body would have reached `serde_json` as `b\r\n{"ok":true}\r\n0\r\n\r\n`.
        let (addr, _server) = serve(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"ok\":true}\r\n0\r\n\r\n",
        )
        .await;
        let response = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect("exchange");
        assert_eq!(response.text(), "{\"ok\":true}");
    }

    #[tokio::test]
    async fn a_body_shorter_than_its_content_length_is_a_failure_and_not_a_short_reply() {
        // A connection cut mid-body. Returning the prefix would report a malformed relay reply for
        // a reply that was never fully sent — a permanent-looking error from a transient fault.
        let (addr, _server) =
            serve(b"HTTP/1.1 200 OK\r\ncontent-length: 40\r\n\r\n{\"ok\":true}").await;
        let err = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect_err("a truncated body must not look complete");
        assert!(err.to_string().contains("promised 40 bytes"), "{err}");
    }

    #[tokio::test]
    async fn surplus_bytes_past_content_length_do_not_reach_the_body() {
        let (addr, _server) =
            serve(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\ntrue-and-then-some").await;
        let response = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect("exchange");
        assert_eq!(response.text(), "true");
    }

    #[tokio::test]
    async fn a_caller_supplied_framing_header_is_refused() {
        // Two `content-length`s is request smuggling through any intermediary, not a duplicate.
        let (addr, _server) = serve(b"HTTP/1.1 200 OK\r\n\r\n").await;
        let err = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "POST",
                url: format!("http://{addr}/x"),
                headers: vec![("Content-Length".into(), "0".into())],
                body: Some(b"{}".to_vec()),
            })
            .await
            .expect_err("a generated header must be refused");
        assert!(err.to_string().contains("Content-Length"), "{err}");
    }

    #[test]
    fn the_target_preserves_escaped_path_and_query_bytes() {
        let target =
            parse("https://Example.com:443/file%2Fname?tag=a%2Bb&tag=c#section").expect("parse");
        assert_eq!(target.authority, "example.com:443");
        assert_eq!(target.host_header, "Example.com:443");
        assert_eq!(target.path, "/file%2Fname?tag=a%2Bb&tag=c");
    }

    #[tokio::test]
    async fn a_query_only_url_uses_the_root_path_and_leaves_out_the_fragment() {
        let (addr, server) = serve(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}?view=summary#overview"),
                headers: vec![],
                body: None,
            })
            .await
            .expect("exchange");
        let request = server.await.expect("server consumed request");
        assert!(request.starts_with(b"GET /?view=summary HTTP/1.1\r\n"));
    }

    #[test]
    fn an_ipv6_literal_without_a_port_still_gets_one() {
        // `[::1]` is full of colons and has no port; "contains a colon" would have concluded
        // otherwise and handed `TcpStream::connect` an address with no port at all.
        let target = parse("http://[::1]/x").expect("parse");
        assert_eq!(target.authority, "[::1]:80");
        assert_eq!(
            parse("http://[::1]:9000/x").expect("parse").authority,
            "[::1]:9000"
        );
    }

    #[test]
    fn a_request_target_containing_whitespace_is_refused() {
        // The request line is `METHOD <target> HTTP/1.1`; whitespace in the target ends it early
        // and whatever follows becomes HTTP syntax of the URL's choosing.
        assert!(parse("http://h/a b").is_err());
        assert!(parse("http://h/a\r\nx: 1").is_err());
    }

    #[test]
    fn an_https_url_defaults_to_443_and_carries_the_name_a_certificate_is_checked_against() {
        // Defaulting an https URL to port 80 would dial the plaintext port and then try to
        // negotiate TLS on it, which fails with a record-parse error about an HTTP response.
        let target = parse("https://relay.example.com/relay/v1").expect("parse");
        assert!(target.secure);
        assert_eq!(target.authority, "relay.example.com:443");
        assert_eq!(target.host_header, "relay.example.com");
        assert_eq!(target.server_name, "relay.example.com");
        assert_eq!(
            parse("https://relay.example.com:8443/x")
                .expect("parse")
                .authority,
            "relay.example.com:8443"
        );
        // `[::1]` is the correct `Host:` and `::1` is the correct `ServerName`; one value for both
        // produces a refusal naming a host nobody wrote.
        let six = parse("https://[::1]:9443/x").expect("parse");
        assert_eq!(six.host_header, "[::1]:9443");
        assert_eq!(six.server_name, "::1");
    }

    #[test]
    fn a_scheme_that_is_neither_http_nor_https_is_still_refused_by_name() {
        // The loud refusal is the property being kept. `wss://` is the one a reader will try,
        // because a binding's `relayUrl` is also what the WebSocket uplink dials.
        for url in [
            "wss://relay.example.com/x",
            "ws://relay.example.com",
            "file:///etc/passwd",
            "relay.example.com",
        ] {
            let err = parse(url).expect_err("{url} must be refused");
            assert!(err.contains("http:// or https://"), "{err}");
        }
    }

    /// A configured proxy is refused **by name**, not dialled past.
    ///
    /// The archive and the relay uplink both run on machines behind corporate proxies, and this
    /// transport cannot use one. Connecting direct anyway works on the networks where the direct
    /// route happens to be open and hangs everywhere else, with nothing said about why.
    #[tokio::test]
    async fn a_configured_proxy_is_refused_and_names_itself() {
        struct Fake(&'static [(&'static str, &'static str)]);
        impl ProxyConfig for Fake {
            fn get(&self, name: &str) -> Option<String> {
                self.0
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        }
        let https = Arc::new(Fake(&[("HTTPS_PROXY", "http://corp-proxy:3128")]));
        let err = DaemonHttpTransport::new()
            .with_proxies(https.clone())
            .send(HttpRequest {
                method: "GET",
                url: "https://relay.example.com/x".into(),
                headers: vec![],
                body: None,
            })
            .await
            .expect_err("a proxied host must be refused");
        let message = err.to_string();
        assert!(message.contains("relay.example.com"), "{message}");
        assert!(message.contains("HTTPS_PROXY"), "{message}");
        assert!(message.contains("NO_PROXY"), "{message}");

        // `HTTPS_PROXY` governs https and not http — the scheme mapping has to survive the
        // round trip through the WebSocket-shaped refusal, or every plain request on a machine
        // with an https proxy would stop.
        let plain = DaemonHttpTransport::new()
            .with_proxies(https)
            .send(HttpRequest {
                method: "GET",
                url: "http://relay.example.com/x".into(),
                headers: vec![],
                body: None,
            })
            .await;
        assert!(
            !plain.is_err_and(|e| e.to_string().contains("HTTPS_PROXY")),
            "an http:// URL must not be refused for an https proxy"
        );
    }

    #[tokio::test]
    async fn opt_in_https_proxy_tunnels_credentials_to_the_verified_origin() {
        let (ca_pem, chain, key) = certificate_for("publisher.example");
        let acceptor = tls_acceptor(chain, key);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = HttpsProxy(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            assert_eq!(
                read_request(&mut tcp).await,
                b"CONNECT publisher.example:443 HTTP/1.1\r\nHost: publisher.example:443\r\n\r\n"
            );
            tcp.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let request = read_request(&mut tls).await;
            let request = std::str::from_utf8(&request).unwrap();
            assert!(request.starts_with("PUT /package HTTP/1.1\r\n"));
            assert!(request.contains("\r\nauthorization: Bearer fixture-token\r\n"));
            assert!(request.ends_with("\r\n\r\npackage bytes"));
            tls.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
            tls.shutdown().await.unwrap();
        });
        let transport = DaemonHttpTransport::with_policy(
            TlsPolicy::bundled_roots_only()
                .trusting_additional_root_pem(&ca_pem)
                .unwrap(),
        )
        .with_https_connect_proxy()
        .with_proxies(Arc::new(proxy));
        let response = transport
            .send(HttpRequest {
                method: "PUT",
                url: "https://publisher.example/package".into(),
                headers: vec![("authorization".into(), "Bearer fixture-token".into())],
                body: Some(b"package bytes".to_vec()),
            })
            .await
            .unwrap();
        assert_eq!(response.status, 201);
        assert_eq!(response.text(), "ok");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_connect_sends_no_bearer_and_keeps_the_proxy_status() {
        let (addr, server) =
            serve(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n").await;
        let transport = DaemonHttpTransport::new()
            .with_https_connect_proxy()
            .with_proxies(Arc::new(HttpsProxy(format!("http://{addr}"))));
        let error = transport
            .send(HttpRequest {
                method: "GET",
                url: "https://publisher.example/token?fixture-query".into(),
                headers: vec![("authorization".into(), "Bearer fixture-token".into())],
                body: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("proxy CONNECT returned HTTP 407"), "{error}");
        assert!(!error.contains("fixture-query"));
        assert!(!error.contains("fixture-token"));
        assert_eq!(
            server.await.unwrap(),
            b"CONNECT publisher.example:443 HTTP/1.1\r\nHost: publisher.example:443\r\n\r\n"
        );
    }

    /// **The loopback exemption**, which is what keeps every other test in this file working on a
    /// machine whose environment proxies the internet.
    #[tokio::test]
    async fn loopback_is_never_proxied() {
        struct All;
        impl ProxyConfig for All {
            fn get(&self, name: &str) -> Option<String> {
                (name == "ALL_PROXY").then(|| "socks5://corp:1080".to_owned())
            }
        }
        let (addr, _server) = serve(b"HTTP/1.1 200 OK\r\n\r\nok").await;
        let response = DaemonHttpTransport::new()
            .with_proxies(Arc::new(All))
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect("loopback is exempt from every proxy");
        assert_eq!(response.text(), "ok");
    }

    #[tokio::test]
    async fn a_header_value_carrying_a_newline_is_refused_rather_than_sent() {
        // Header injection with a bearer token in hand is the one failure here that is a security
        // bug rather than an outage.
        let (addr, _server) = serve(b"HTTP/1.1 200 OK\r\n\r\n").await;
        let err = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("http://{addr}/x"),
                headers: vec![("authorization".into(), "Bearer a\r\nx-admin: 1".into())],
                body: None,
            })
            .await
            .expect_err("injection must be refused");
        assert!(err.to_string().contains("authorization"), "{err}");
    }

    /* ------------------------------------------------------------------ *
     * TLS
     *
     * These run a **real** TLS server in-process. A test that asserted on the shape of an error
     * string, or that mocked a handshake, would go green against a transport that never negotiated
     * anything — which is exactly the class of false green this repository has already been bitten
     * by. Everything below either completes a handshake or fails one for a stated reason.
     * ------------------------------------------------------------------ */

    /// A CA, and an end-entity for `localhost` signed by it. Generated per test rather than
    /// committed, so nothing here can expire in the repository.
    fn certificate_authority() -> (
        String,
        Vec<rustls_pki_types::CertificateDer<'static>>,
        rustls_pki_types::PrivateKeyDer<'static>,
    ) {
        certificate_for("localhost")
    }

    /// The same, for an arbitrary name. `rcgen` turns a SAN string that parses as an IP address into
    /// an `IpAddress` SAN rather than a `DnsName` one, which is what makes the IP-literal test below
    /// exercise the branch it claims to.
    fn certificate_for(
        name: &str,
    ) -> (
        String,
        Vec<rustls_pki_types::CertificateDer<'static>>,
        rustls_pki_types::PrivateKeyDer<'static>,
    ) {
        let ca_key = rcgen::KeyPair::generate().expect("ca keypair");
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).expect("self-sign");

        let key = rcgen::KeyPair::generate().expect("leaf keypair");
        let params = rcgen::CertificateParams::new(vec![name.to_owned()]).expect("leaf params");
        let leaf = params.signed_by(&key, &ca, &ca_key).expect("sign");
        (
            ca.pem(),
            vec![leaf.der().clone(), ca.der().clone()],
            rustls_pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
    }

    /// One-shot TLS server: accept, read the request head, answer, close.
    ///
    /// Returns the port and the bytes it received, so a test can assert that the *request* crossed
    /// the tunnel intact rather than only that a response came back.
    async fn serve_tls(
        chain: Vec<rustls_pki_types::CertificateDer<'static>>,
        key: rustls_pki_types::PrivateKeyDer<'static>,
        response: &'static [u8],
    ) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        serve_tls_shutdown(chain, key, response, true).await
    }

    async fn serve_tls_shutdown(
        chain: Vec<rustls_pki_types::CertificateDer<'static>>,
        key: rustls_pki_types::PrivateKeyDer<'static>,
        response: &'static [u8],
        close_notify: bool,
    ) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let acceptor = tls_acceptor(chain, key);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let Ok(mut stream) = acceptor.accept(socket).await else {
                // A refused handshake is a legitimate outcome for two of these tests; the server
                // reports it as "no request bytes" rather than by panicking a background task.
                return Vec::new();
            };
            let seen = read_request(&mut stream).await;
            stream.write_all(response).await.expect("write");
            stream.flush().await.expect("flush");
            if close_notify {
                stream.shutdown().await.expect("shutdown");
            }
            seen
        });
        (port, handle)
    }

    #[allow(deprecated)]
    fn tls_acceptor(
        chain: Vec<rustls_pki_types::CertificateDer<'static>>,
        key: rustls_pki_types::PrivateKeyDer<'static>,
    ) -> tokio_rustls::TlsAcceptor {
        // Match the client's explicit ring provider when two providers are linked.
        let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("server config");
        tokio_rustls::TlsAcceptor::from(Arc::new(config))
    }

    #[tokio::test]
    async fn https_without_close_notify_requires_complete_http_framing() {
        for (wire, complete) in [
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntrue"[..], true),
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Length: 4\r\n\r\ntrue"[..], true),
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Length: 100\r\n\r\ntrue"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n\r\n4\r\ntrue\r\n0\r\n\r\n"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n4\r\ntrue\r\n0\r\n\r\n"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntrue\r\n0\r\n\r\n"[..], true),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntrue\r\n0\r\nX-End: yes\r\n\r\n"[..], true),
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ntrue"[..], false),
            (&b"HTTP/1.1 200 OK\r\nContent-Length: invalid\r\n\r\ntrue"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntrue\r\n0\r\n"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntruexx0\r\n\r\n"[..], false),
            (&b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nx"[..], false),
            (&b"HTTP/1.1 200 OK\r\n\r\ntrue"[..], false),
        ] {
            let (ca_pem, chain, key) = certificate_authority();
            let (port, server) = serve_tls_shutdown(chain, key, wire, false).await;
            let response = DaemonHttpTransport::with_policy(
                TlsPolicy::bundled_roots_only().trusting_additional_root_pem(&ca_pem).expect("test CA"),
            ).send(HttpRequest {
                method: "GET", url: format!("https://localhost:{port}/x"), headers: vec![], body: None,
            }).await;
            if complete {
                assert_eq!(response.expect("complete HTTP frame survives TLS EOF").text(), "true");
            } else {
                assert!(response.is_err(), "incomplete HTTP frame accepted: {wire:?}");
            }
            server.await.expect("server");
        }
    }

    /// **The whole point of this change**: an `https://` URL now completes a request.
    #[tokio::test]
    async fn https_reaches_a_real_tls_server_and_the_body_comes_back_intact() {
        let (ca_pem, chain, key) = certificate_authority();
        let (port, server) = serve_tls(
            chain,
            key,
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"ok\":true}",
        )
        .await;
        let transport = DaemonHttpTransport::with_policy(
            // The escape hatch `cadre_transport::tls` provides, and the only one there is:
            // verification stays fully on, this test's CA is simply also trusted.
            TlsPolicy::platform()
                .trusting_additional_root_pem(&ca_pem)
                .expect("pin the test CA"),
        );
        let response = transport
            .send(HttpRequest {
                method: "POST",
                url: format!("https://localhost:{port}/relay/v1/auth"),
                headers: vec![("authorization".into(), "Bearer abc".into())],
                body: Some(b"{\"k\":1}".to_vec()),
            })
            .await
            .expect("https must now succeed");
        assert_eq!(response.status, 200);
        assert_eq!(response.text(), "{\"ok\":true}");
        // The request crossed the tunnel whole, headers and body — not merely "a handshake happened".
        let request = String::from_utf8(server.await.expect("server")).expect("utf8");
        assert!(
            request.starts_with("POST /relay/v1/auth HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nhost: localhost:"), "{request}");
        assert!(
            request.contains("\r\nauthorization: Bearer abc\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nconnection: close\r\n"), "{request}");
    }

    /// Framing over TLS is the framing over TCP: `close_notify` ends the stream, so a chunked body
    /// with no `Content-Length` still decodes.
    #[tokio::test]
    async fn a_chunked_https_body_is_framed_by_close_notify() {
        let (ca_pem, chain, key) = certificate_authority();
        let (port, _server) = serve_tls(
            chain,
            key,
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"ok\":true}\r\n0\r\n\r\n",
        )
        .await;
        let response = DaemonHttpTransport::with_policy(
            TlsPolicy::platform()
                .trusting_additional_root_pem(&ca_pem)
                .expect("pin"),
        )
        .send(HttpRequest {
            method: "GET",
            url: format!("https://localhost:{port}/x"),
            headers: vec![],
            body: None,
        })
        .await
        .expect("exchange");
        assert_eq!(response.text(), "{\"ok\":true}");
    }

    /// **A certificate this process will not accept ends the request — it does not become an
    /// `http://` one.**
    ///
    /// This is the refusal the change had to preserve, and it is asserted against the *socket*
    /// rather than against the error text: the server records the bytes it received, and a
    /// downgrade would show up there as a plaintext request line. An error message can be made to
    /// say anything; a server that saw `GET /x HTTP/1.1` in the clear cannot.
    #[tokio::test]
    async fn an_https_url_never_falls_back_to_plaintext() {
        let (_ca_pem, chain, key) = certificate_authority();
        let (port, server) = serve_tls(chain, key, b"HTTP/1.1 200 OK\r\n\r\nleaked").await;
        // The platform store, with this test's CA deliberately **not** pinned.
        let err = DaemonHttpTransport::new()
            .send(HttpRequest {
                method: "GET",
                url: format!("https://localhost:{port}/x"),
                headers: vec![],
                body: None,
            })
            .await
            .expect_err("an unknown issuer must be refused");
        let message = err.to_string();
        assert!(
            message.contains(&format!("https://localhost:{port}/x")),
            "{message}"
        );
        assert!(
            message.to_lowercase().contains("certificate"),
            "the refusal must name the certificate: {message}"
        );
        assert!(
            server.await.expect("server").is_empty(),
            "bytes reached the server after a refused handshake"
        );
    }

    /// An `https://` URL addressed by **IP literal** verifies against the certificate's IP SAN.
    ///
    /// A review claimed this could not work — that `ServerName::try_from` builds a DNS name, so an
    /// IPv4 literal would be checked as a hostname and `::1` refused outright. `rustls-pki-types`'
    /// `DnsName` validator rejects a final label that is all-numeric *precisely* to avoid that
    /// confusion, so both fall through to the `IpAddress` branch. Asserted rather than argued,
    /// because "I read the dependency's source" is a weaker claim than a completed handshake.
    #[tokio::test]
    async fn an_ip_literal_https_url_verifies_against_the_certificates_ip_san() {
        let (ca_pem, chain, key) = certificate_for("127.0.0.1");
        let (port, _server) = serve_tls(chain, key, b"HTTP/1.1 200 OK\r\n\r\nip").await;
        let response = DaemonHttpTransport::with_policy(
            TlsPolicy::platform()
                .trusting_additional_root_pem(&ca_pem)
                .expect("pin"),
        )
        .send(HttpRequest {
            method: "GET",
            url: format!("https://127.0.0.1:{port}/x"),
            headers: vec![],
            body: None,
        })
        .await
        .expect("an IP-literal https URL must connect");
        assert_eq!(response.text(), "ip");
    }

    /// The trust store is read **once per transport**, not once per request.
    ///
    /// Asserted by pointer on the resulting `ClientConfig`: `TrustDecision::config` hands back a
    /// clone of one `Arc`, so two requests that produced two configurations would compare unequal.
    /// A per-request `resolve()` would re-walk the platform store on every archive chunk
    /// registration — and could answer differently halfway through an upload.
    #[test]
    fn the_trust_decision_is_resolved_once_and_reused() {
        let transport = DaemonHttpTransport::new();
        let first = transport
            .trust()
            .expect("this machine has a trust store")
            .config();
        let second = transport.trust().expect("resolved").config();
        assert!(
            Arc::ptr_eq(&first, &second),
            "the trust decision was resolved twice"
        );
        assert!(!first.crypto_provider().cipher_suites.is_empty());
    }
}
