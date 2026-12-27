//! A small HTTP/1.1 client for the model providers (docs/BRAINS.md, "Providers"): one request on one connection, the
//! answer streamed back. TLS is the stack `reach` already uses (rustls with the Mozilla roots, ring).
//!
//! What it never does: follow a redirect, send a key over plain `http`, reach an address its policy did not allow,
//! accept a compressed body, or print a key. Its errors carry a kind and nothing the provider said.

use crate::reach::transport::{client_builder, first_ok, keepalive};
use crate::settings::Where;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// An API key. It has no `Display`, prints as `Secret`, and its memory is overwritten when it is dropped. Only
/// [`send`] reads it, to write the request.
pub struct Secret(Vec<u8>);

impl Secret {
    /// None for text that cannot be a header value: empty, too long, or with a space, a control character or a byte
    /// outside visible ASCII. That also keeps a line break out of the request.
    pub fn new(s: &str) -> Option<Secret> {
        ((1..=512).contains(&s.len()) && s.bytes().all(|b| (0x21..=0x7e).contains(&b))).then(|| Secret(s.as_bytes().to_vec()))
    }

    fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// 32 random bytes as 64 hex characters: the password of a server robind starts itself. None when the system has no
    /// random bytes.
    pub fn generate() -> Option<Secret> {
        let mut raw = Wiped(vec![0u8; 32]);
        getrandom::fill(&mut raw.0).ok()?;
        Some(Secret(raw.0.iter().flat_map(|b| [b"0123456789abcdef"[usize::from(b >> 4)], b"0123456789abcdef"[usize::from(b & 15)]]).collect()))
    }

    /// The value for the environment of the one child that needs it. Not for logs, files or arguments.
    pub fn for_child_env(&self) -> std::ffi::OsString {
        std::os::unix::ffi::OsStringExt::from_vec(self.0.clone())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn wipe(v: &mut [u8]) {
    for b in v.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference. A volatile write is not removed as a dead store.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

/// `user:secret` in base64 (standard alphabet, padded), appended to `out`. The plain text lives only in a buffer that is
/// wiped before this returns.
fn basic(user: &str, secret: &Secret, out: &mut Vec<u8>) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut plain = Wiped(Vec::with_capacity(user.len() + 1 + secret.bytes().len()));
    plain.0.extend_from_slice(user.as_bytes());
    plain.0.push(b':');
    plain.0.extend_from_slice(secret.bytes());
    for c in plain.0.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' });
        }
    }
}

/// The bytes of a request head that may hold a key: wiped when dropped.
struct Wiped(Vec<u8>);

impl Drop for Wiped {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Where a request goes: scheme, host, port, and the path every request path is added to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub tls: bool,
    /// Lower case, without the brackets of an IPv6 address.
    pub host: String,
    pub port: u16,
    /// `/v1beta/openai`, or empty. Never ends with a slash.
    pub base: String,
}

impl Origin {
    /// `http` or `https` and a host, without user name, password, query or fragment.
    pub fn parse(url: &str) -> Option<Origin> {
        let (tls, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) => (false, r),
            _ => return None,
        };
        if url.len() > 500 || !url.bytes().all(|b| b.is_ascii_graphic()) || url.contains(['@', '?', '#', '\\', '"']) {
            return None;
        }
        let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']')?;
            (h, if after.is_empty() { None } else { Some(after.strip_prefix(':')?) })
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            }
        };
        let port = match port {
            None => if tls { 443 } else { 80 },
            Some(p) => p.parse::<u16>().ok().filter(|p| *p > 0)?,
        };
        let host = host.to_ascii_lowercase();
        let host_ok = !host.is_empty()
            && (host.parse::<IpAddr>().is_ok() || host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') && !host.starts_with(['.', '-']));
        if !host_ok {
            return None;
        }
        let base = format!("/{}", path.trim_matches('/'));
        Some(Origin { tls, host, port, base: if base == "/" { String::new() } else { base } })
    }

    /// Scheme, host and port, as the Keychain account and `settings_state` name it: `https://api.example.com:443`.
    pub fn canonical(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        format!("{}://{host}:{}", if self.tls { "https" } else { "http" }, self.port)
    }

    /// This Mac (loopback only), a machine on the user's network, or the internet. Decided by the name or the
    /// address as written.
    pub fn place(&self) -> Where {
        let host = self.host.trim_end_matches('.');
        if let Ok(ip) = host.parse::<IpAddr>() {
            return ip_place(ip);
        }
        if host == "localhost" || host.ends_with(".localhost") {
            return Where::ThisMac;
        }
        let local_suffix = [".local", ".lan", ".home.arpa", ".internal", ".localdomain", ".intranet"].iter().any(|s| host.ends_with(s));
        if local_suffix || !host.contains('.') { Where::Network } else { Where::Internet }
    }
}

fn ip_place(ip: IpAddr) -> Where {
    match ip {
        IpAddr::V4(a) if a.is_loopback() => Where::ThisMac,
        IpAddr::V4(a) if a.is_private() || a.is_link_local() || a.is_unspecified() || cgnat(a) => Where::Network,
        IpAddr::V4(_) => Where::Internet,
        IpAddr::V6(a) if a.is_loopback() => Where::ThisMac,
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => ip_place(IpAddr::V4(v4)),
            None if a.is_unspecified() || a.segments()[0] & 0xfe00 == 0xfc00 || a.segments()[0] & 0xffc0 == 0xfe80 => Where::Network,
            None => Where::Internet,
        },
    }
}

/// 100.64.0.0/10, the range of carrier-grade NAT and of VPN meshes.
fn cgnat(a: Ipv4Addr) -> bool {
    a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64
}

/// Why a request was not made or did not finish. The kind only: nothing the provider said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    /// The address policy refused it before any byte left (plain `http` beyond this Mac, or to a name that resolves
    /// elsewhere than its place says).
    Refused,
    /// Nothing listens on this Mac.
    NotRunning,
    /// No connection, or it ended, or a limit of time ran out.
    Offline,
    /// No secure connection.
    Tls,
    /// A redirect. It is never followed.
    Moved,
    /// The answer is larger than the limit.
    TooBig,
    /// The answer ended before its own end.
    Cut,
    /// Not HTTP, or a form this client does not read.
    Protocol,
}

/// The limits of one request. A response head and first byte may take [`Limits::head`], then every wait for the next
/// bytes [`Limits::idle`].
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub connect: Duration,
    pub head: Duration,
    pub idle: Duration,
    /// Bytes of one answer.
    pub body: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { connect: Duration::from_secs(3), head: Duration::from_secs(30), idle: Duration::from_secs(20), body: 8 << 20 }
    }
}

/// How a request names its key.
pub enum Auth<'a> {
    /// `x-api-key: <key>`
    XApiKey(&'a Secret),
    /// `Authorization: Bearer <key>`
    Bearer(&'a Secret),
    /// `Authorization: Basic` for the user name [`LOCAL_USER`], for a server that robind started itself and that listens
    /// on a loopback address of its own. Nothing else may carry it: not another host, not a name that resolves.
    Local(&'a Secret),
}

/// The user name of a server that robind started (`opencode serve` takes it with `OPENCODE_PASSWORD`).
pub const LOCAL_USER: &str = "opencode";

/// A loopback address written as an address, not a name: nothing is looked up, so the password cannot go elsewhere.
fn loopback_literal(o: &Origin) -> bool {
    !o.tls && o.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub struct Request<'a> {
    /// Added to the origin's base path.
    pub path: &'a str,
    pub accept: &'a str,
    /// `Some`: a POST of JSON. `None`: a GET.
    pub body: Option<&'a [u8]>,
    /// Constant headers of the wire (`anthropic-version`).
    pub headers: &'a [(&'static str, &'static str)],
    pub auth: Vec<Auth<'a>>,
}

trait Stream: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Stream for T {}

static TLS: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();

/// One configuration for the process: the Mozilla roots, no client certificate, HTTP/1.1.
fn tls_config() -> Option<Arc<rustls::ClientConfig>> {
    TLS.get_or_init(|| {
        #[allow(unused_mut)]
        let mut roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // The certificate of the fake provider of the tests.
        #[cfg(test)]
        roots.add(fake::trusted().0.clone()).ok()?;
        Some(Arc::new(client_builder().ok()?.with_root_certificates(roots).with_no_client_auth()))
    })
    .clone()
}

/// Whether `origin` may be dialed at all, before any name is looked up. A key never goes over plain `http`, and plain
/// `http` goes only to this Mac, or to the user's network when `network_ok` says they allowed that.
pub fn allowed(origin: &Origin, has_key: bool, network_ok: bool) -> Result<(), Fail> {
    if origin.tls {
        return Ok(());
    }
    match origin.place() {
        _ if has_key => Err(Fail::Refused),
        Where::ThisMac => Ok(()),
        Where::Network if network_ok => Ok(()),
        _ => Err(Fail::Refused),
    }
}

/// Plain `http` goes only where its name says: this Mac to this Mac, the user's network to this Mac or the network.
fn address_ok(place: Where, ip: IpAddr) -> bool {
    matches!((place, ip_place(ip)), (Where::ThisMac, Where::ThisMac) | (Where::Network, Where::ThisMac | Where::Network))
}

/// The connection, and the address it reached.
async fn connect(origin: &Origin, limits: &Limits) -> Result<(Box<dyn Stream>, IpAddr), Fail> {
    let place = origin.place();
    let work = async {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((origin.host.as_str(), origin.port)).await.map_err(|_| Fail::Offline)?.collect();
        // Plain `http` goes only where its name says: a name that resolves elsewhere is refused before any connection.
        if !origin.tls && addrs.iter().any(|a| !address_ok(place, a.ip())) {
            return Err(Fail::Refused);
        }
        let tcp = first_ok(addrs, TcpStream::connect::<SocketAddr>)
            .await
            .map_err(|e| if e.kind() == std::io::ErrorKind::ConnectionRefused && place == Where::ThisMac { Fail::NotRunning } else { Fail::Offline })?;
        let _ = tcp.set_nodelay(true);
        keepalive(&tcp);
        let peer = tcp.peer_addr().map_err(|_| Fail::Offline)?.ip();
        if !origin.tls {
            return Ok((Box::new(tcp) as Box<dyn Stream>, peer));
        }
        let name = rustls::pki_types::ServerName::try_from(origin.host.clone()).map_err(|_| Fail::Protocol)?;
        let connector = tokio_rustls::TlsConnector::from(tls_config().ok_or(Fail::Tls)?);
        let tls = connector.connect(name, tcp).await.map_err(|e| if e.get_ref().is_some_and(|i| i.is::<rustls::Error>()) { Fail::Tls } else { Fail::Offline })?;
        Ok((Box::new(tls) as Box<dyn Stream>, peer))
    };
    tokio::time::timeout(limits.connect, work).await.map_err(|_| Fail::Offline)?
}

/// How long a connection made ahead of its request waits for it, then is closed.
pub const PRECONNECT_LIFE: Duration = Duration::from_secs(20);

/// One connection made before its request, with nothing written to it: no key, no head, no body. [`send_on`] uses it
/// only for the origin it was made for, while it is young, and only if the other side has sent nothing and not closed.
pub struct Preconnect {
    origin: Origin,
    stream: Box<dyn Stream>,
    peer: IpAddr,
    made: Instant,
}

impl Preconnect {
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The stream, if a request to `origin` may still have it. Else it is dropped and so closed.
    async fn reuse(mut self, origin: &Origin) -> Option<Box<dyn Stream>> {
        if self.origin != *origin || self.made.elapsed() >= PRECONNECT_LIFE || !(origin.tls || address_ok(origin.place(), self.peer)) {
            return None;
        }
        // A read that finds a byte or the end of the connection means it is not a fresh one. Pending means it is.
        let mut probe = [0u8; 1];
        tokio::time::timeout(Duration::ZERO, self.stream.read(&mut probe)).await.is_err().then_some(self.stream)
    }
}

/// Opens a connection for a request to come, with the checks `send` makes before it dials, and sends nothing over it.
pub async fn preconnect(origin: &Origin, has_key: bool, network_ok: bool, limits: &Limits) -> Result<Preconnect, Fail> {
    allowed(origin, has_key, network_ok)?;
    let (stream, peer) = connect(origin, limits).await?;
    Ok(Preconnect { origin: origin.clone(), stream, peer, made: Instant::now() })
}

/// The request as bytes. It may hold the key, so it is wiped when dropped.
fn write_request(origin: &Origin, req: &Request) -> Wiped {
    let mut out = Wiped(Vec::with_capacity(512 + req.body.map_or(0, <[u8]>::len)));
    let host = if (origin.tls && origin.port == 443) || (!origin.tls && origin.port == 80) {
        if origin.host.contains(':') { format!("[{}]", origin.host) } else { origin.host.clone() }
    } else {
        origin.canonical().split_once("://").map(|(_, h)| h.to_string()).unwrap_or_default()
    };
    let line = |out: &mut Wiped, s: &str| {
        out.0.extend_from_slice(s.as_bytes());
        out.0.extend_from_slice(b"\r\n");
    };
    line(&mut out, &format!("{} {}{} HTTP/1.1", if req.body.is_some() { "POST" } else { "GET" }, origin.base, req.path));
    line(&mut out, &format!("Host: {host}"));
    line(&mut out, "User-Agent: robind");
    line(&mut out, &format!("Accept: {}", req.accept));
    // Whatever the answer is compressed with, the client would have to unpack it.
    line(&mut out, "Accept-Encoding: identity");
    line(&mut out, "Connection: close");
    for (k, v) in req.headers {
        line(&mut out, &format!("{k}: {v}"));
    }
    if let Some(b) = req.body {
        line(&mut out, "Content-Type: application/json");
        line(&mut out, &format!("Content-Length: {}", b.len()));
    }
    for a in &req.auth {
        let (name, prefix, key) = match a {
            Auth::XApiKey(k) => ("x-api-key", "", k),
            Auth::Bearer(k) => ("Authorization", "Bearer ", k),
            Auth::Local(k) => {
                out.0.extend_from_slice(b"Authorization: Basic ");
                basic(LOCAL_USER, k, &mut out.0);
                out.0.extend_from_slice(b"\r\n");
                continue;
            }
        };
        out.0.extend_from_slice(format!("{name}: {prefix}").as_bytes());
        out.0.extend_from_slice(key.bytes());
        out.0.extend_from_slice(b"\r\n");
    }
    out.0.extend_from_slice(b"\r\n");
    if let Some(b) = req.body {
        out.0.extend_from_slice(b);
    }
    out
}

/// The status line and headers of an answer, and a reader for its body.
pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Body,
}

impl Response {
    /// The value of a header, by lower-case name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// Makes the request and reads the head of the answer. Dropping what it returns closes the connection.
pub async fn send(origin: &Origin, req: &Request<'_>, limits: &Limits) -> Result<Response, Fail> {
    send_on(origin, req, limits, None).await
}

/// [`send`] over `ahead` when it is still good for `origin`. Otherwise it dials as `send` does, and `ahead` is closed.
pub async fn send_on(origin: &Origin, req: &Request<'_>, limits: &Limits, ahead: Option<Preconnect>) -> Result<Response, Fail> {
    // The last line of defence: whoever calls, a key does not leave over plain http.
    if req.auth.iter().any(|a| match a {
        Auth::Local(_) => !loopback_literal(origin),
        _ => !origin.tls,
    }) {
        return Err(Fail::Refused);
    }
    let reused = match ahead {
        Some(a) => a.reuse(origin).await,
        None => None,
    };
    let mut stream = match reused {
        Some(s) => s,
        None => connect(origin, limits).await?.0,
    };
    {
        let bytes = write_request(origin, req);
        stream.write_all(&bytes.0).await.map_err(|_| Fail::Offline)?;
        stream.flush().await.map_err(|_| Fail::Offline)?;
    }
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut wait = limits.head;
    loop {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut head = httparse::Response::new(&mut headers);
        match head.parse(&buf) {
            Ok(httparse::Status::Complete(n)) => {
                let status = head.code.ok_or(Fail::Protocol)?;
                if (100..200).contains(&status) {
                    if status == 101 {
                        return Err(Fail::Protocol);
                    }
                    buf.drain(..n);
                    continue;
                }
                if (300..400).contains(&status) {
                    return Err(Fail::Moved);
                }
                let headers: Vec<(String, String)> = head.headers.iter().map(|h| (h.name.to_ascii_lowercase(), String::from_utf8_lossy(h.value).trim().to_string())).collect();
                buf.drain(..n);
                let get = |k: &str| headers.iter().filter(|(n, _)| n == k).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
                if get("content-encoding").iter().any(|v| !v.eq_ignore_ascii_case("identity")) {
                    return Err(Fail::Protocol);
                }
                let mode = if get("transfer-encoding").iter().any(|v| v.to_ascii_lowercase().contains("chunked")) {
                    Mode::Chunked(Chunked::default())
                } else {
                    let lens: Vec<Option<u64>> = get("content-length").iter().map(|v| v.parse().ok()).collect();
                    match lens.as_slice() {
                        [] => Mode::Eof,
                        [Some(n), rest @ ..] if rest.iter().all(|m| *m == Some(*n)) => Mode::Length(*n),
                        _ => return Err(Fail::Protocol),
                    }
                };
                return Ok(Response { status, headers, body: Body { stream, pending: buf, mode, done: false, total: 0, limits: *limits } });
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => return Err(Fail::Protocol),
        }
        if buf.len() > 64 << 10 {
            return Err(Fail::Protocol);
        }
        let mut chunk = [0u8; 4096];
        let n = tokio::time::timeout(wait, stream.read(&mut chunk)).await.map_err(|_| Fail::Offline)?.map_err(|_| Fail::Offline)?;
        if n == 0 {
            return Err(Fail::Cut);
        }
        wait = limits.idle;
        buf.extend_from_slice(&chunk[..n]);
    }
}

enum Mode {
    Length(u64),
    Chunked(Chunked),
    /// To the end of the connection.
    Eof,
}

/// The body of an answer, decoded, a piece at a time.
pub struct Body {
    stream: Box<dyn Stream>,
    /// Bytes read from the connection and not decoded yet.
    pending: Vec<u8>,
    mode: Mode,
    done: bool,
    total: usize,
    limits: Limits,
}

impl Body {
    /// The next decoded bytes, or None at the end of the body. An end of the connection before the end the body
    /// announced is [`Fail::Cut`]. More than [`Limits::body`] bytes is [`Fail::TooBig`].
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, Fail> {
        loop {
            let mut out = Vec::new();
            if !self.pending.is_empty() && !self.done {
                let input = std::mem::take(&mut self.pending);
                match &mut self.mode {
                    Mode::Length(left) => {
                        let take = usize::try_from(*left).unwrap_or(usize::MAX).min(input.len());
                        out.extend_from_slice(&input[..take]);
                        *left -= take as u64;
                        self.done = *left == 0;
                    }
                    Mode::Chunked(c) => self.done = c.feed(&input, &mut out).map_err(|_| Fail::Protocol)?,
                    Mode::Eof => out = input,
                }
            }
            if matches!(self.mode, Mode::Length(0)) {
                self.done = true;
            }
            self.total += out.len();
            if self.total > self.limits.body {
                return Err(Fail::TooBig);
            }
            if !out.is_empty() {
                return Ok(Some(out));
            }
            if self.done {
                return Ok(None);
            }
            let mut chunk = vec![0u8; 16 << 10];
            let read = tokio::time::timeout(self.limits.idle, self.stream.read(&mut chunk)).await.map_err(|_| Fail::Offline)?;
            let n = match read {
                Ok(n) => n,
                // A server that closes a secure connection without its close notice has ended a body that was framed by the
                // close. Any other framing still says it was cut. What the end of the answer means is checked by its reader
                // (the end mark of the stream).
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && matches!(self.mode, Mode::Eof) => 0,
                Err(_) => return Err(Fail::Offline),
            };
            if n == 0 {
                if matches!(self.mode, Mode::Eof) {
                    self.done = true;
                    continue;
                }
                return Err(Fail::Cut);
            }
            chunk.truncate(n);
            self.pending = chunk;
        }
    }

    /// The whole body, up to `max` bytes (an error body: only its kind is read).
    pub async fn all(&mut self, max: usize) -> Result<Vec<u8>, Fail> {
        let mut all = Vec::new();
        while let Some(piece) = self.next().await? {
            all.extend_from_slice(&piece);
            if all.len() >= max {
                all.truncate(max);
                break;
            }
        }
        Ok(all)
    }
}

/// A chunked body, fed in any pieces.
#[derive(Default)]
pub struct Chunked {
    state: Chunk,
    line: Vec<u8>,
}

#[derive(Default)]
enum Chunk {
    #[default]
    Size,
    Data(u64),
    /// The line break after a chunk's data.
    DataEnd,
    Trailer,
    Done,
}

impl Chunked {
    /// Decodes `input` into `out`. True once the last chunk and its trailer have been read. Bytes after that are ignored.
    #[expect(clippy::result_unit_err, reason = "The public decoder API reports a single framing failure without provider data")]
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<bool, ()> {
        let mut i = 0;
        while i < input.len() {
            match self.state {
                Chunk::Done => return Ok(true),
                Chunk::Data(left) => {
                    let take = usize::try_from(left).unwrap_or(usize::MAX).min(input.len() - i);
                    out.extend_from_slice(&input[i..i + take]);
                    i += take;
                    self.state = if left == take as u64 { Chunk::DataEnd } else { Chunk::Data(left - take as u64) };
                }
                Chunk::DataEnd => {
                    let b = input[i];
                    i += 1;
                    match b {
                        b'\r' => {}
                        b'\n' => self.state = Chunk::Size,
                        _ => return Err(()),
                    }
                }
                Chunk::Size | Chunk::Trailer => {
                    let b = input[i];
                    i += 1;
                    if b != b'\n' {
                        self.line.push(b);
                        if self.line.len() > 1024 {
                            return Err(());
                        }
                        continue;
                    }
                    let line = std::mem::take(&mut self.line);
                    let line = line.strip_suffix(b"\r").unwrap_or(&line);
                    if matches!(self.state, Chunk::Trailer) {
                        if line.is_empty() {
                            self.state = Chunk::Done;
                        }
                        continue;
                    }
                    let size = line.split(|b| *b == b';').next().unwrap_or(&[]);
                    let size = std::str::from_utf8(size).map_err(|_| ())?.trim();
                    let n = u64::from_str_radix(size, 16).map_err(|_| ())?;
                    self.state = if n == 0 { Chunk::Trailer } else { Chunk::Data(n) };
                }
            }
        }
        Ok(matches!(self.state, Chunk::Done))
    }
}

/// One event of a server-sent stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// `message` when the stream names none.
    pub event: String,
    pub data: String,
}

/// A server-sent stream, fed in any pieces. An event that was cut before its blank line is never given.
#[derive(Default)]
pub struct Sse {
    buf: Vec<u8>,
    // CR is itself a complete line ending. A following LF merely completes the same delimiter.
    after_cr: bool,
    event: String,
    data: Option<String>,
}

/// The longest line or event, so that a stream without line breaks does not grow without end.
const LINE_MAX: usize = 4 << 20;

impl Sse {
    #[expect(clippy::result_unit_err, reason = "The public decoder API reports a single framing failure without provider data")]
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, ()> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let split_crlf = std::mem::take(&mut self.after_cr) && bytes[0] == b'\n';
        self.buf.extend_from_slice(&bytes[usize::from(split_crlf)..]);
        let mut events = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i < self.buf.len() {
            let (end, next) = match self.buf[i] {
                b'\n' => (i, i + 1),
                b'\r' if i + 1 == self.buf.len() => {
                    self.after_cr = true;
                    (i, i + 1)
                }
                b'\r' if self.buf[i + 1] == b'\n' => (i, i + 2),
                b'\r' => (i, i + 1),
                _ => {
                    i += 1;
                    continue;
                }
            };
            let line = String::from_utf8_lossy(&self.buf[start..end]).into_owned();
            (start, i) = (next, next);
            if line.is_empty() {
                if let Some(data) = self.data.take() {
                    let event = std::mem::take(&mut self.event);
                    events.push(SseEvent { event: if event.is_empty() { "message".into() } else { event }, data });
                }
                self.event.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').map_or((line.as_str(), ""), |(f, v)| (f, v.strip_prefix(' ').unwrap_or(v)));
            match field {
                "event" => self.event = value.to_string(),
                "data" => {
                    let had = self.data.is_some();
                    let d = self.data.get_or_insert_with(String::new);
                    if had {
                        d.push('\n');
                    }
                    d.push_str(value);
                    if d.len() > LINE_MAX {
                        return Err(());
                    }
                }
                _ => {}
            }
        }
        self.buf.drain(..start);
        if self.buf.len() > LINE_MAX {
            return Err(());
        }
        Ok(events)
    }
}

/// A stream of one JSON object a line, fed in any pieces.
#[derive(Default)]
pub struct Lines {
    buf: Vec<u8>,
}

impl Lines {
    /// The complete lines, without their break and without empty ones.
    #[expect(clippy::result_unit_err, reason = "The public decoder API reports a single framing failure without provider data")]
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, ()> {
        self.buf.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(at) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line).trim().to_string();
            if !line.is_empty() {
                lines.push(line);
            }
        }
        if self.buf.len() > LINE_MAX {
            return Err(());
        }
        Ok(lines)
    }

    /// What is left at the end of the stream: a last line without its break.
    pub fn finish(&mut self) -> Option<String> {
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).trim().to_string();
        (!rest.is_empty()).then_some(rest)
    }
}

/// A fake provider on this Mac for the tests: a scripted answer for each connection, and what each request held.
#[cfg(test)]
pub(crate) mod fake {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    pub enum Reply {
        /// All of it at once, then the connection closes.
        Raw(Vec<u8>),
        /// In these pieces with a pause after each, then the connection closes.
        Pieces(Vec<Vec<u8>>, Duration),
        /// The request is read and never answered.
        Hang,
    }

    #[derive(Clone, Debug, Default)]
    pub struct Seen {
        pub head: String,
        pub body: Vec<u8>,
    }

    pub struct Fake {
        pub port: u16,
        pub seen: Arc<Mutex<Vec<Seen>>>,
    }

    trait Io: Read + Write {}
    impl<T: Read + Write> Io for T {}

    /// The certificate (for `localhost`) and key that the fake provider speaks TLS with, and that the client trusts in tests.
    pub fn trusted() -> &'static (rustls::pki_types::CertificateDer<'static>, Vec<u8>) {
        static CERT: OnceLock<(rustls::pki_types::CertificateDer<'static>, Vec<u8>)> = OnceLock::new();
        CERT.get_or_init(|| {
            let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
            (ck.cert.der().clone(), ck.signing_key.serialize_der())
        })
    }

    impl Fake {
        /// The first connection gets the first reply, and so on. After the last one that reply is used again.
        pub fn start(replies: Vec<Reply>) -> Fake {
            Fake::run(replies, false)
        }

        /// The same over TLS: a certificate for `localhost` that the client trusts in tests.
        pub fn start_tls(replies: Vec<Reply>) -> Fake {
            Fake::run(replies, true)
        }

        fn run(replies: Vec<Reply>, tls: bool) -> Fake {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let config = tls.then(|| {
                let (cert, key) = trusted();
                let key = rustls::pki_types::PrivateKeyDer::try_from(key.clone()).unwrap();
                Arc::new(
                    rustls::ServerConfig::builder_with_provider(crate::reach::transport::provider())
                        .with_safe_default_protocol_versions()
                        .unwrap()
                        .with_no_client_auth()
                        .with_single_cert(vec![cert.clone()], key)
                        .unwrap(),
                )
            });
            let (log, replies) = (seen.clone(), Arc::new(replies));
            std::thread::spawn(move || {
                for (n, conn) in listener.incoming().enumerate() {
                    let Ok(tcp) = conn else { continue };
                    let _ = tcp.set_nodelay(true);
                    let (log, replies, config) = (log.clone(), replies.clone(), config.clone());
                    std::thread::spawn(move || {
                        let mut conn: Box<dyn Io> = match config {
                            Some(c) => Box::new(rustls::StreamOwned::new(rustls::ServerConnection::new(c).unwrap(), tcp)),
                            None => Box::new(tcp),
                        };
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let head_end = loop {
                            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break p + 4;
                            }
                            match conn.read(&mut chunk) {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                        let want = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        while buf.len() < head_end + want {
                            match conn.read(&mut chunk) {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                            }
                        }
                        log.lock().unwrap().push(Seen { head, body: buf[head_end..head_end + want].to_vec() });
                        match &replies[n.min(replies.len() - 1)] {
                            Reply::Raw(b) => {
                                let _ = conn.write_all(b).and_then(|_| conn.flush());
                            }
                            Reply::Pieces(pieces, pause) => {
                                for p in pieces {
                                    if conn.write_all(p).and_then(|_| conn.flush()).is_err() {
                                        return;
                                    }
                                    std::thread::sleep(*pause);
                                }
                            }
                            Reply::Hang => while matches!(conn.read(&mut chunk), Ok(n) if n > 0) {},
                        }
                    });
                }
            });
            Fake { port, seen }
        }

        pub fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        pub fn requests(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    /// An answer with a body of known length.
    pub fn ok(content_type: &str, body: &str) -> Reply {
        Reply::Raw(format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes())
    }

    /// An answer whose body is `pieces`, each one chunk.
    pub fn chunked(content_type: &str, pieces: &[&str]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").into_bytes();
        for p in pieces {
            out.extend_from_slice(format!("{:x}\r\n{p}\r\n", p.len()).as_bytes());
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    pub fn status(code: u16, extra: &str, body: &str) -> Reply {
        Reply::Raw(format!("HTTP/1.1 {code} X\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    fn origin(url: &str) -> Origin {
        Origin::parse(url).unwrap_or_else(|| panic!("{url}"))
    }

    fn get(path: &str) -> Request<'_> {
        Request { path, accept: "application/json", body: None, headers: &[], auth: vec![] }
    }

    /// `input` in pieces of `n` bytes.
    fn pieces(input: &[u8], n: usize) -> impl Iterator<Item = &[u8]> {
        input.chunks(n)
    }

    #[test]
    fn an_address_is_read_into_scheme_host_port_and_base() {
        for (url, want) in [
            ("https://api.example.com", Some(("https://api.example.com:443", ""))),
            ("https://API.Example.com:8443/v1/", Some(("https://api.example.com:8443", "/v1"))),
            ("http://localhost:11434", Some(("http://localhost:11434", ""))),
            ("http://[::1]:1234/v1", Some(("http://[::1]:1234", "/v1"))),
            ("https://generativelanguage.googleapis.com/v1beta/openai", Some(("https://generativelanguage.googleapis.com:443", "/v1beta/openai"))),
            ("https://user:pw@example.com", None),
            ("https://example.com/v1?key=x", None),
            ("https://example.com/#a", None),
            ("ftp://example.com", None),
            ("https://", None),
            ("https://:8080", None),
            ("https://example.com:0", None),
            ("https://example.com:99999", None),
            ("https://exa mple.com", None),
            ("https://-example.com", None),
        ] {
            assert_eq!(Origin::parse(url).map(|o| (o.canonical(), o.base)), want.map(|(c, b)| (c.to_string(), b.to_string())), "{url}");
        }
    }

    #[test]
    fn only_loopback_is_this_mac_and_a_private_range_is_the_network() {
        use Where::*;
        for (host, want) in [
            ("localhost", ThisMac),
            ("LOCALHOST.", ThisMac),
            ("127.0.0.1", ThisMac),
            ("127.9.9.9", ThisMac),
            ("[::1]", ThisMac),
            ("[::ffff:127.0.0.1]", ThisMac),
            ("192.168.1.20", Network),
            ("10.0.0.5", Network),
            ("172.16.3.4", Network),
            ("172.32.3.4", Internet),
            ("169.254.1.1", Network),
            ("100.101.102.103", Network),
            ("0.0.0.0", Network),
            ("[fd12::1]", Network),
            ("[fe80::1]", Network),
            ("[::ffff:10.1.1.1]", Network),
            ("macmini.local", Network),
            ("nas", Network),
            ("8.8.8.8", Internet),
            ("[2001:db8::1]", Internet),
            ("api.example.com", Internet),
            // A name that only starts like a local one.
            ("localhost.example.com", Internet),
            ("local.example.com", Internet),
        ] {
            assert_eq!(origin(&format!("http://{host}:80")).place(), want, "{host}");
        }
    }

    #[test]
    fn a_key_never_goes_over_plain_http_and_plain_http_stays_where_the_user_allowed() {
        let ok = |url: &str, key: bool, net: bool| allowed(&origin(url), key, net);
        assert_eq!(ok("https://api.example.com", true, false), Ok(()));
        assert_eq!(ok("https://192.168.1.2", true, false), Ok(()));
        assert_eq!(ok("http://localhost:11434", false, false), Ok(()));
        assert_eq!(ok("http://localhost:11434", true, false), Err(Fail::Refused), "not even to this Mac");
        assert_eq!(ok("http://192.168.1.2:1234", false, false), Err(Fail::Refused), "the network needs the second switch");
        assert_eq!(ok("http://192.168.1.2:1234", false, true), Ok(()));
        assert_eq!(ok("http://192.168.1.2:1234", true, true), Err(Fail::Refused), "and never with a key");
        assert_eq!(ok("http://api.example.com", false, true), Err(Fail::Refused), "the internet is never plain");
    }

    #[test]
    fn a_secret_prints_as_secret_and_refuses_text_that_cannot_be_a_header() {
        let s = Secret::new("sk-test-123").unwrap();
        assert_eq!(format!("{s:?}"), "Secret");
        for bad in ["", "a b", "line\r\nbreak: x", "tab\t", "caf\u{e9}", &"x".repeat(513)] {
            assert!(Secret::new(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_secret_is_overwritten_when_it_is_dropped() {
        let mut v = b"sk-test-123".to_vec();
        wipe(&mut v);
        assert_eq!(v, vec![0u8; 11]);
    }

    #[test]
    fn chunked_bodies_decode_the_same_in_every_byte_split() {
        let body = b"4\r\nWiki\r\n6;ext=1\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\nTrailer: x\r\n\r\n";
        for n in 1..body.len() {
            let (mut c, mut out) = (Chunked::default(), Vec::new());
            let mut done = false;
            for p in pieces(body, n) {
                done = c.feed(p, &mut out).unwrap();
            }
            assert!(done, "split {n}");
            assert_eq!(out, b"Wikipedia in \r\n\r\nchunks.", "split {n}");
        }
        let (mut c, mut out) = (Chunked::default(), Vec::new());
        assert_eq!(c.feed(&body[..body.len() - 3], &mut out), Ok(false), "no end yet");
        assert_eq!(Chunked::default().feed(b"zz\r\n", &mut Vec::new()), Err(()), "a size that is not hex");
        assert_eq!(Chunked::default().feed(b"2\r\nabXX", &mut Vec::new()), Err(()), "data longer than its size");
    }

    fn sse_all(input: &[u8], n: usize) -> Vec<SseEvent> {
        let mut s = Sse::default();
        pieces(input, n).flat_map(|p| s.feed(p).unwrap()).collect()
    }

    #[test]
    fn a_server_sent_stream_reads_the_same_in_every_byte_split_and_line_ending() {
        let want = vec![
            SseEvent { event: "message_start".into(), data: "{\"a\":1}".into() },
            SseEvent { event: "message".into(), data: "one\ntwo".into() },
            SseEvent { event: "message".into(), data: "caf\u{e9} \u{1f600}".into() },
        ];
        let text = "event: message_start\ndata: {\"a\":1}\n\n: a comment\ndata: one\ndata: two\n\ndata: caf\u{e9} \u{1f600}\n\n";
        for eol in ["\n", "\r\n", "\r"] {
            let input = text.replace('\n', eol);
            for n in 1..input.len() {
                assert_eq!(sse_all(input.as_bytes(), n), want, "{eol:?} split {n}");
            }
        }
        assert_eq!(sse_all(b"data: cut\n", 3), vec![], "an event without its blank line never comes");
        assert!(Sse::default().feed(&vec![b'x'; LINE_MAX + 1]).is_err());
    }

    #[test]
    fn lines_of_json_read_the_same_in_every_byte_split() {
        let input = "{\"a\":1}\r\n\n{\"b\":\"caf\u{e9}\"}\n{\"done\":true}";
        for n in 1..input.len() {
            let mut l = Lines::default();
            let mut got: Vec<String> = pieces(input.as_bytes(), n).flat_map(|p| l.feed(p).unwrap()).collect();
            got.extend(l.finish());
            assert_eq!(got, ["{\"a\":1}", "{\"b\":\"caf\u{e9}\"}", "{\"done\":true}"], "split {n}");
        }
    }

    async fn read_all(r: &mut Response) -> Result<Vec<u8>, Fail> {
        r.body.all(usize::MAX).await
    }

    #[tokio::test]
    async fn a_body_with_a_length_or_chunks_or_none_is_read_whole() {
        let fake = Fake::start(vec![
            ok("application/json", "{\"a\":1}"),
            Reply::Pieces(chunked("text/plain", &["ab", "cde"]).chunks(7).map(<[u8]>::to_vec).collect(), Duration::from_millis(2)),
            Reply::Raw(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nuntil the end".to_vec()),
        ]);
        let o = origin(&fake.url());
        let mut got = vec![];
        for _ in 0..3 {
            let mut r = send(&o, &get("/x"), &Limits::default()).await.unwrap();
            assert_eq!(r.status, 200);
            got.push(String::from_utf8(read_all(&mut r).await.unwrap()).unwrap());
        }
        assert_eq!(got, ["{\"a\":1}", "abcde", "until the end"]);
        assert!(fake.requests()[0].head.starts_with("GET /x HTTP/1.1\r\n"));
        assert!(fake.requests()[0].head.contains("Accept-Encoding: identity\r\n"));
    }

    #[tokio::test]
    async fn an_answer_that_ends_before_its_own_end_is_cut() {
        let cut_length = Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort".to_vec());
        let mut cut_chunks = chunked("text/plain", &["abc"]);
        cut_chunks.truncate(cut_chunks.len() - 5);
        let fake = Fake::start(vec![cut_length, Reply::Raw(cut_chunks), Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Le".to_vec())]);
        let o = origin(&fake.url());
        for want in [Fail::Cut, Fail::Cut] {
            let mut r = send(&o, &get("/"), &Limits::default()).await.unwrap();
            assert_eq!(read_all(&mut r).await.unwrap_err(), want);
        }
        assert_eq!(send(&o, &get("/"), &Limits::default()).await.err(), Some(Fail::Cut), "in the head");
    }

    #[tokio::test]
    async fn a_redirect_is_never_followed_and_the_other_host_gets_nothing() {
        let other = Fake::start(vec![ok("text/plain", "you were sent here")]);
        let moved = |code: u16| status(code, &format!("Location: {}/elsewhere\r\n", other.url()), "");
        let fake = Fake::start(vec![moved(301), moved(302), moved(307), moved(308)]);
        let o = origin(&fake.url());
        for _ in 0..4 {
            let req = Request { path: "/v1/messages", accept: "text/event-stream", body: Some(b"{}"), headers: &[], auth: vec![] };
            assert_eq!(send(&o, &req, &Limits::default()).await.err(), Some(Fail::Moved));
        }
        assert_eq!(other.requests().len(), 0);
        assert_eq!(fake.requests().len(), 4);
    }

    #[tokio::test]
    async fn the_limits_of_time_and_size_end_a_request() {
        let slow = Reply::Pieces(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nab".to_vec(), b"cd".to_vec()], Duration::from_millis(400));
        let big = Reply::Raw(format!("HTTP/1.1 200 OK\r\nContent-Length: 2048\r\n\r\n{}", "x".repeat(2048)).into_bytes());
        let fake = Fake::start(vec![Reply::Hang, slow, big]);
        let o = origin(&fake.url());
        let quick = Limits { head: Duration::from_millis(150), idle: Duration::from_millis(150), body: 1000, ..Limits::default() };
        assert_eq!(send(&o, &get("/"), &quick).await.err(), Some(Fail::Offline), "no head in time");
        let mut r = send(&o, &get("/"), &quick).await.unwrap();
        assert_eq!(read_all(&mut r).await.unwrap_err(), Fail::Offline, "a pause between chunks that is too long");
        let mut r = send(&o, &get("/"), &quick).await.unwrap();
        assert_eq!(read_all(&mut r).await.unwrap_err(), Fail::TooBig);
    }

    #[tokio::test]
    async fn a_compressed_or_ambiguous_answer_is_refused_and_an_early_hint_is_skipped() {
        let fake = Fake::start(vec![
            Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\n\r\nx".to_vec()),
            Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nxx".to_vec()),
            Reply::Raw(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()),
        ]);
        let o = origin(&fake.url());
        assert_eq!(send(&o, &get("/"), &Limits::default()).await.err(), Some(Fail::Protocol));
        assert_eq!(send(&o, &get("/"), &Limits::default()).await.err(), Some(Fail::Protocol));
        let mut r = send(&o, &get("/"), &Limits::default()).await.unwrap();
        assert_eq!(read_all(&mut r).await.unwrap(), b"ok");
    }

    #[test]
    fn the_request_carries_the_key_in_its_header_and_the_body_it_was_given() {
        let o = Origin { base: "/api".into(), ..origin("https://api.example.com") };
        let key = Secret::new("sk-test-123").unwrap();
        let req = Request { path: "/v1/messages", accept: "text/event-stream", body: Some(b"{\"x\":1}"), headers: &[("anthropic-version", "2023-06-01")], auth: vec![Auth::XApiKey(&key), Auth::Bearer(&key)] };
        let bytes = write_request(&o, &req);
        let text = String::from_utf8(bytes.0.clone()).unwrap();
        assert!(text.starts_with("POST /api/v1/messages HTTP/1.1\r\nHost: api.example.com\r\n"), "{text}");
        for line in ["x-api-key: sk-test-123\r\n", "Authorization: Bearer sk-test-123\r\n", "anthropic-version: 2023-06-01\r\n", "Content-Length: 7\r\n", "Connection: close\r\n", "Accept-Encoding: identity\r\n"] {
            assert!(text.contains(line), "{line}");
        }
        assert!(text.ends_with("\r\n\r\n{\"x\":1}"));
        let o = origin("http://localhost:11434");
        assert!(String::from_utf8(write_request(&o, &get("/api/tags")).0.clone()).unwrap().starts_with("GET /api/tags HTTP/1.1\r\nHost: localhost:11434\r\n"));
    }

    #[test]
    fn the_local_password_is_a_basic_header_for_every_length_of_secret() {
        let o = origin("http://127.0.0.1:4096");
        for (secret, want) in [("a", "b3BlbmNvZGU6YQ=="), ("ab", "b3BlbmNvZGU6YWI="), ("abc", "b3BlbmNvZGU6YWJj"), ("pass", "b3BlbmNvZGU6cGFzcw=="), ("xxxxxxxxxx", "b3BlbmNvZGU6eHh4eHh4eHh4eA==")] {
            let key = Secret::new(secret).unwrap();
            let req = Request { path: "/api/session", accept: "application/json", body: Some(b"{}"), headers: &[], auth: vec![Auth::Local(&key)] };
            let text = String::from_utf8(write_request(&o, &req).0.clone()).unwrap();
            assert!(text.contains(&format!("Authorization: Basic {want}\r\n")), "{secret}: {text}");
        }
    }

    #[tokio::test]
    async fn the_local_password_goes_only_to_a_loopback_address_and_never_to_a_name_or_another_host() {
        let fake = Fake::start(vec![ok("application/json", "{}")]);
        let key = Secret::new("pw-1").unwrap();
        let req = Request { path: "/", accept: "*/*", body: Some(b"{}"), headers: &[], auth: vec![Auth::Local(&key)] };
        for refused in [format!("http://localhost:{}", fake.port), "http://192.168.1.2:4096".into(), "http://api.example.com".into(), format!("https://127.0.0.1:{}", fake.port)] {
            assert_eq!(send(&origin(&refused), &req, &Limits::default()).await.err(), Some(Fail::Refused), "{refused}");
        }
        assert_eq!(fake.requests().len(), 0, "nothing was written to any of them");
        let r = send(&origin(&fake.url()), &req, &Limits::default()).await.unwrap();
        assert_eq!(r.status, 200);
        assert!(fake.requests()[0].head.contains("Authorization: Basic "));
    }

    #[tokio::test]
    async fn a_secure_body_that_ends_with_the_connection_is_whole_and_one_with_a_length_that_is_cut_is_not() {
        let whole = Fake::start_tls(vec![Reply::Raw(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabc".to_vec())]);
        let mut r = send(&origin(&format!("https://localhost:{}", whole.port)), &get("/"), &Limits::default()).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert_eq!(r.body.all(100).await, Ok(b"abc".to_vec()));
        let cut = Fake::start_tls(vec![Reply::Raw(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc".to_vec())]);
        let mut r = send(&origin(&format!("https://localhost:{}", cut.port)), &get("/"), &Limits::default()).await.unwrap_or_else(|f| panic!("{f:?}"));
        assert_eq!(r.body.all(100).await.err(), Some(Fail::Offline));
    }

    #[tokio::test]
    async fn send_itself_refuses_a_key_over_plain_http_and_writes_nothing() {
        let fake = Fake::start(vec![ok("application/json", "{}")]);
        let key = Secret::new("sk-test-123").unwrap();
        let req = Request { path: "/", accept: "*/*", body: Some(b"{}"), headers: &[], auth: vec![Auth::Bearer(&key)] };
        assert_eq!(send(&origin(&fake.url()), &req, &Limits::default()).await.err(), Some(Fail::Refused));
        assert_eq!(fake.requests().len(), 0);
    }

    #[tokio::test]
    async fn a_name_that_says_this_mac_but_resolves_elsewhere_is_refused_and_nothing_listens_is_told_apart() {
        // Plain http to a public address is refused before any connection.
        let o = origin("http://192.0.2.1:80");
        assert_eq!(send(&o, &get("/"), &Limits::default()).await.err(), Some(Fail::Refused));
        // A closed port on this Mac is "not running", not "offline".
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(send(&origin(&format!("http://127.0.0.1:{port}")), &get("/"), &Limits::default()).await.err(), Some(Fail::NotRunning));
    }

    #[tokio::test]
    async fn a_secure_connection_that_cannot_be_trusted_is_a_tls_error() {
        // A server on this Mac that speaks TLS with a certificate no root signed.
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(crate::reach::transport::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key)
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let _ = acceptor.accept(tcp).await;
                });
            }
        });
        assert_eq!(send(&origin(&format!("https://localhost:{port}")), &get("/"), &Limits::default()).await.err(), Some(Fail::Tls));
    }
}
