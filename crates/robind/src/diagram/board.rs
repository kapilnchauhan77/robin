//! The local board: static page files and a WebSocket on 127.0.0.1, random port. Every request must carry the
//! current token as its first path segment (`/<token>/...`) and name this server in its Host header (so a page on
//! another site cannot reach it through DNS rebinding). The WebSocket also checks Origin.
use futures_util::{SinkExt, StreamExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{self, Sender};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tokio_tungstenite::WebSocketStream;

const MAX_HEAD: usize = 16 * 1024;
/// A scene holds the images pasted onto the board.
const MAX_WS_MESSAGE: usize = 64 << 20;
/// Open connections at once (pages and file requests). More are refused.
const MAX_CONNECTIONS: usize = 8;
/// Messages waiting for one page. A page this far behind is dropped; it reconnects and gets the latest graph.
const PAGE_QUEUE: usize = 64;
/// What a page that connects gets when no page has sent a scene yet.
const NO_SCENE: &str = r#"{"type":"scene","data":null}"#;
/// Events from pages waiting for the controller. Past this they are dropped.
pub const EVENTS_QUEUE: usize = 256;
/// A message this big is parsed off the async thread (scenes).
const BIG_MESSAGE: usize = 64 * 1024;
/// Close code telling the page this board is over (a newer one replaced it): do not reconnect.
pub const CLOSE_REPLACED: u16 = 4001;

#[derive(Debug)]
pub enum BoardEvent {
    /// The page has painted revision `rev` at `t` (epoch ms).
    Drawn { rev: u64, t: f64 },
    /// The page's whole scene as .excalidraw JSON, sent after changes (Robin's or the user's). `rev`: the last revision
    /// of the graph that is drawn in it.
    /// `asked`: it answers `{"type":"save"}`. `token`: the board it is of.
    Scene { data: String, rev: u64, asked: bool, token: String },
    /// The user changed one of Robin's shapes, arrows or groups, or the title.
    Edit(super::graph::UserEdit),
    /// "Open in editor" on the lesson's code panel (C3): a repo-relative path and a line, checked by teach.rs.
    OpenInEditor { path: String, line: u32 },
}

/// `{"type":"open_in_editor","path":"<repo-relative>","line":n}` -> the path and line (shape only: teach.rs checks the
/// path is the file the panel shows).
pub fn parse_open(v: &serde_json::Value) -> Option<(String, u32)> {
    let path = v.get("path")?.as_str()?.trim();
    let line = v.get("line").and_then(|x| x.as_u64()).unwrap_or(1);
    (!path.is_empty() && path.len() <= 400 && (1..=10_000_000).contains(&line)).then(|| (path.to_string(), line as u32))
}

/// `{"type":"edit","id":..,"x":..,"y":..}` / `{.., "label":..}` / `{.., "deleted":true}` -> the edit. `"deleted":false`
/// undoes a deletion. Instead of `id` an arrow has `from` and `to`, a group `group`, and the title `"title":true`. An
/// empty label removes that of an arrow or a group.
pub fn parse_edit(v: &serde_json::Value) -> Option<super::graph::UserEdit> {
    use super::graph::{clean_id, UserEdit};
    let undeleted = v.get("deleted").and_then(|x| x.as_bool()) == Some(false);
    let deleted = v.get("deleted").and_then(|x| x.as_bool()) == Some(true);
    let label = v.get("label").and_then(|x| x.as_str());
    if v.get("title").and_then(|x| x.as_bool()) == Some(true) {
        return match label {
            _ if deleted => Some(UserEdit::TitleDeleted),
            _ if undeleted => Some(UserEdit::TitleRestored),
            l => Some(UserEdit::Titled { label: l?.to_string() }),
        };
    }
    if let Some(g) = v.get("group") {
        let id = clean_id(g.as_str()?).ok()?;
        return match label {
            _ if deleted => Some(UserEdit::GroupDeleted { id }),
            _ if undeleted => Some(UserEdit::GroupRestored { id }),
            l => Some(UserEdit::GroupLabelled { id, label: Some(l?.to_string()) }),
        };
    }
    if let Some(from) = v.get("from") {
        let (from, to) = (clean_id(from.as_str()?).ok()?, clean_id(v.get("to")?.as_str()?).ok()?);
        if deleted {
            return Some(UserEdit::EdgeDeleted { from, to });
        }
        if undeleted {
            return Some(UserEdit::EdgeRestored { from, to });
        }
        return Some(UserEdit::EdgeLabelled { from, to, label: Some(label?.to_string()) });
    }
    let id = clean_id(v.get("id")?.as_str()?).ok()?;
    if deleted {
        return Some(UserEdit::Deleted { id });
    }
    if undeleted {
        return Some(UserEdit::Restored { id });
    }
    if let Some(l) = label {
        return Some(UserEdit::Renamed { id, label: l.to_string() });
    }
    let (x, y) = (v.get("x")?.as_f64()?, v.get("y")?.as_f64()?);
    (x.is_finite() && y.is_finite() && x.abs() < 1e7 && y.abs() < 1e7).then_some(UserEdit::Moved { id, x, y })
}

struct Client {
    tx: Sender<Message>,
}

#[derive(Default)]
struct Shared {
    token: String,
    clients: Vec<Client>,
    /// The newest scene message of a page, as it came, with its revision. Every page gets it first as it connects, so
    /// what the user drew comes back.
    last_scene: Option<(u64, Utf8Bytes)>,
    /// Sent to every page as it connects.
    last_graph: Option<String>,
    /// The lesson's current callout (C1) and code panel (C2), by type: sent after the graph to pages that connect
    /// later (the page keeps no copy).
    sticky: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Board {
    pub port: u16,
    assets: PathBuf,
    shared: Arc<Mutex<Shared>>,
    open: Arc<AtomicUsize>,
}

/// 32 hex characters from the system's random source.
pub fn random_token() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_ok();
    if !ok {
        // Never expected on macOS. Still unpredictable enough for a local token: time and pid mixed.
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        b = (t ^ ((std::process::id() as u128) << 64)).to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Compares without stopping at the first difference.
pub fn token_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Where the page's files are: $ROBIN_BOARD_DIR, the app bundle (Contents/Resources/board next to
/// Contents/MacOS/robind), or board/dist in the source tree (target/{debug,release}/robind).
pub fn find_assets() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROBIN_BOARD_DIR") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources/board"), dir.join("../../board/dist")]
        .into_iter()
        .find(|p| p.join("index.html").is_file())
        .and_then(|p| p.canonicalize().ok())
}

#[derive(Debug, PartialEq)]
pub struct Head {
    pub method: String,
    pub path: String,
    pub host: Option<String>,
    pub origin: Option<String>,
    pub upgrade: bool,
    pub ws_key: Option<String>,
}

pub fn parse_head(raw: &str) -> Option<Head> {
    let mut lines = raw.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let mut h = Head { method, path, host: None, origin: None, upgrade: false, ws_key: None };
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "host" => h.host = Some(v),
            "origin" => h.origin = Some(v),
            "upgrade" => h.upgrade = v.eq_ignore_ascii_case("websocket"),
            "sec-websocket-key" => h.ws_key = Some(v),
            _ => {}
        }
    }
    Some(h)
}

#[derive(Debug, PartialEq)]
pub enum Route {
    Socket,
    File(String),
    Forbidden,
    NotFound,
}

/// Decides what a request may get. `token` is the current board token.
pub fn route(h: &Head, token: &str, port: u16) -> Route {
    let me = format!("127.0.0.1:{port}");
    if h.method != "GET" || h.host.as_deref() != Some(me.as_str()) || token.is_empty() {
        return Route::Forbidden;
    }
    let path = h.path.split(['?', '#']).next().unwrap_or("");
    let Some(rest) = path.strip_prefix('/') else { return Route::Forbidden };
    let (tok, file) = match rest.split_once('/') {
        Some(x) => x,
        None => (rest, "\0"),
    };
    if !token_eq(tok, token) {
        return Route::Forbidden;
    }
    if file == "\0" {
        // "/<token>" without the slash: relative asset paths would miss the token.
        return Route::NotFound;
    }
    if file == "ws" {
        let origin_ok = h.origin.as_deref() == Some(format!("http://{me}").as_str());
        return if h.upgrade && h.ws_key.is_some() && origin_ok { Route::Socket } else { Route::Forbidden };
    }
    let file = if file.is_empty() { "index.html" } else { file };
    let safe = file.split('/').all(|seg| {
        !seg.is_empty() && !seg.starts_with('.') && seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    });
    if safe {
        Route::File(file.to_string())
    } else {
        Route::NotFound
    }
}

fn content_type(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn csp(port: u16) -> String {
    format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
         font-src 'self' data:; connect-src 'self' ws://127.0.0.1:{port}; worker-src 'self' blob:; frame-src 'none'; object-src 'none'; \
         base-uri 'none'; form-action 'none'"
    )
}

impl Board {
    /// Binds 127.0.0.1 on a free port and starts serving. Events from pages go to `events`.
    pub async fn start(assets: PathBuf, events: Sender<BoardEvent>) -> std::io::Result<Board> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let board = Board { port, assets, shared: Arc::new(Mutex::new(Shared::default())), open: Arc::new(AtomicUsize::new(0)) };
        let b = board.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else {
                    // Out of file descriptors: the connection stays waiting, so do not spin on it.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                };
                if !peer.ip().is_loopback() || b.open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    continue;
                }
                b.open.fetch_add(1, Ordering::SeqCst);
                let b = b.clone();
                let ev = events.clone();
                tokio::spawn(async move {
                    let _ = b.serve(stream, ev).await;
                    b.open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Ok(board)
    }

    /// A new board: new token (old pages are closed and cannot reconnect), no graph yet. Returns the page URL.
    pub fn reset(&self) -> String {
        let token = random_token();
        let mut s = self.shared.lock().unwrap();
        for c in s.clients.drain(..) {
            let _ = c.tx.try_send(Message::Close(Some(CloseFrame { code: CloseCode::from(CLOSE_REPLACED), reason: "replaced".into() })));
        }
        s.last_scene = None;
        s.last_graph = None;
        s.sticky.clear();
        s.token = token.clone();
        format!("http://127.0.0.1:{}/{token}/", self.port)
    }

    /// Sends a message to every page. With `keep`, it is also sent to pages that connect later.
    pub fn broadcast(&self, msg: String, keep: bool) {
        let mut s = self.shared.lock().unwrap();
        s.clients.retain(|c| c.tx.try_send(Message::text(msg.clone())).is_ok());
        if keep {
            s.last_graph = Some(msg);
        }
    }

    /// Sends a lesson message (callout, code panel) to every page and keeps the latest of its type for pages that
    /// connect later. A message that clears (`"node": null`, `"path": null`) forgets its type.
    pub fn broadcast_sticky(&self, msg: &serde_json::Value) {
        let kind = msg.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let text = msg.to_string();
        let mut s = self.shared.lock().unwrap();
        s.clients.retain(|c| c.tx.try_send(Message::text(text.clone())).is_ok());
        let clears = msg.get("node").is_some_and(|n| n.is_null()) || msg.get("path").is_some_and(|p| p.is_null());
        s.sticky.retain(|(k, _)| *k != kind);
        if !clears && !kind.is_empty() {
            s.sticky.push((kind, text));
        }
    }

    /// The lesson ended: open pages close the code panel and the callout, and later pages get neither.
    pub fn clear_sticky(&self) {
        let mut s = self.shared.lock().unwrap();
        for m in [r#"{"type":"code","path":null}"#, r#"{"type":"callout","node":null,"text":""}"#] {
            s.clients.retain(|c| c.tx.try_send(Message::text(m)).is_ok());
        }
        s.sticky.clear();
    }

    /// Keeps the scene message `t` of the page `from` and passes it on to the other pages. False when it shows an older
    /// revision than the one kept, as from a tab in the background: only the other pages get it then.
    fn take_scene(&self, token: &str, from: &Sender<Message>, rev: u64, t: Utf8Bytes) -> bool {
        let mut s = self.shared.lock().unwrap();
        // Only the current board may save: a page left open from an older board cannot overwrite.
        if s.token != token {
            return false;
        }
        s.clients.retain(|c| c.tx.same_channel(from) || c.tx.try_send(Message::Text(t.clone())).is_ok());
        let new = s.last_scene.as_ref().is_none_or(|(r, _)| rev >= *r);
        if new {
            s.last_scene = Some((rev, t));
        }
        new
    }

    pub fn is_current(&self, token: &str) -> bool {
        self.shared.lock().unwrap().token == token
    }

    pub fn page_count(&self) -> usize {
        let mut s = self.shared.lock().unwrap();
        s.clients.retain(|c| !c.tx.is_closed());
        s.clients.len()
    }

    async fn serve(&self, stream: TcpStream, events: Sender<BoardEvent>) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        // The request head must arrive promptly, and no more of it than MAX_HEAD is read. A WebSocket then stays
        // open as long as the page does.
        let got = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let left = (MAX_HEAD + 1).saturating_sub(head.len()) as u64;
                let n = (&mut reader).take(left).read_line(&mut head).await?;
                if n == 0 || head.len() > MAX_HEAD {
                    return Ok::<bool, std::io::Error>(false);
                }
                if head.ends_with("\r\n\r\n") {
                    return Ok(true);
                }
            }
        })
        .await;
        if !matches!(got, Ok(Ok(true))) {
            return Ok(());
        }
        let Some(h) = parse_head(&head) else { return Ok(()) };
        let token = self.shared.lock().unwrap().token.clone();
        match route(&h, &token, self.port) {
            Route::Forbidden => respond(reader.get_mut(), 403, "text/plain", b"forbidden", "").await,
            Route::NotFound => respond(reader.get_mut(), 404, "text/plain", b"not found", "").await,
            Route::File(f) => {
                let path = self.assets.join(&f);
                match read_inside(&self.assets, &path).await {
                    Some(body) => {
                        let cache = if f == "index.html" { "no-store" } else { "max-age=3600" };
                        let extra = format!("Cache-Control: {cache}\r\nContent-Security-Policy: {}\r\n", csp(self.port));
                        respond(reader.get_mut(), 200, content_type(&f), &body, &extra).await
                    }
                    None => respond(reader.get_mut(), 404, "text/plain", b"not found", "").await,
                }
            }
            Route::Socket => {
                let key = h.ws_key.unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                    derive_accept_key(key.as_bytes())
                );
                reader.get_mut().write_all(resp.as_bytes()).await?;
                let cfg = WebSocketConfig::default().max_message_size(Some(MAX_WS_MESSAGE)).max_frame_size(Some(MAX_WS_MESSAGE));
                let ws = WebSocketStream::from_raw_socket(reader, Role::Server, Some(cfg)).await;
                self.socket(ws, token, events).await;
                Ok(())
            }
        }
    }

    async fn socket<S>(&self, ws: WebSocketStream<S>, token: String, events: Sender<BoardEvent>)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::channel::<Message>(PAGE_QUEUE);
        let me = tx.downgrade();
        {
            let mut s = self.shared.lock().unwrap();
            if s.token != token {
                return;
            }
            // Also when there is none: the page sends no scene before this message.
            let scene = s.last_scene.as_ref().map_or(Utf8Bytes::from_static(NO_SCENE), |(_, t)| t.clone());
            let _ = tx.try_send(Message::Text(scene));
            if let Some(g) = &s.last_graph {
                let _ = tx.try_send(Message::text(g.clone()));
            }
            for (_, m) in &s.sticky {
                let _ = tx.try_send(Message::text(m.clone()));
            }
            s.clients.push(Client { tx });
        }
        // Ends true once it sent a Close: the page still answers that.
        let mut writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let close = matches!(m, Message::Close(_));
                if sink.send(m).await.is_err() {
                    return false;
                }
                if close {
                    return true;
                }
            }
            false
        });
        let mut writing = true;
        loop {
            let m = tokio::select! {
                closing = &mut writer, if writing => {
                    writing = false;
                    if matches!(closing, Ok(true)) {
                        continue;
                    }
                    // Dropped for being behind: close the socket, so the page connects again.
                    break;
                }
                m = stream.next() => m,
            };
            let Some(Ok(m)) = m else { break };
            let Message::Text(t) = m else {
                continue;
            };
            let raw = t.clone();
            let parsed = if t.len() > BIG_MESSAGE {
                tokio::task::spawn_blocking(move || serde_json::from_str::<serde_json::Value>(t.as_str())).await.ok()
            } else {
                Some(serde_json::from_str::<serde_json::Value>(t.as_str()))
            };
            let Some(Ok(v)) = parsed else { continue };
            match v.get("type").and_then(|x| x.as_str()) {
                Some("drawn") => {
                    if let (Some(rev), Some(t)) = (v.get("rev").and_then(|x| x.as_u64()), v.get("t").and_then(|x| x.as_f64())) {
                        let _ = events.try_send(BoardEvent::Drawn { rev, t });
                    }
                }
                Some("edit") => {
                    if let Some(e) = parse_edit(&v) {
                        if self.shared.lock().unwrap().token == token {
                            let _ = events.try_send(BoardEvent::Edit(e));
                        }
                    }
                }
                Some("open_in_editor") => {
                    if let Some((path, line)) = parse_open(&v) {
                        if self.shared.lock().unwrap().token == token {
                            let _ = events.try_send(BoardEvent::OpenInEditor { path, line });
                        }
                    }
                }
                Some("scene") => {
                    if let Some(d) = v.get("data").and_then(|x| x.as_str()) {
                        let rev = v.get("rev").and_then(|x| x.as_u64()).unwrap_or(0);
                        if me.upgrade().is_some_and(|tx| self.take_scene(&token, &tx, rev, raw)) {
                            let asked = v.get("asked").and_then(|x| x.as_bool()) == Some(true);
                            let _ = events.try_send(BoardEvent::Scene { data: d.to_string(), rev, asked, token: token.clone() });
                        }
                    }
                }
                _ => {}
            }
        }
        writer.abort();
    }
}

/// Reads a file only if it really is inside `root` (no symlink escapes).
async fn read_inside(root: &Path, path: &Path) -> Option<Vec<u8>> {
    let real = tokio::fs::canonicalize(path).await.ok()?;
    if !real.starts_with(root) {
        return None;
    }
    let mut f = tokio::fs::File::open(&real).await.ok()?;
    let mut v = Vec::new();
    f.read_to_end(&mut v).await.ok()?;
    Some(v)
}

async fn respond<W: AsyncWriteExt + Unpin>(w: &mut W, code: u16, ctype: &str, body: &[u8], extra: &str) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    w.write_all(head.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOK: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn edits_from_the_page() {
        use crate::diagram::graph::UserEdit;
        let e = |s: &str| parse_edit(&serde_json::from_str(s).unwrap());
        assert_eq!(e(r#"{"type":"edit","id":"api","x":10.5,"y":-3}"#), Some(UserEdit::Moved { id: "api".into(), x: 10.5, y: -3.0 }));
        assert_eq!(e(r#"{"type":"edit","id":"api","label":"Gateway"}"#), Some(UserEdit::Renamed { id: "api".into(), label: "Gateway".into() }));
        assert_eq!(e(r#"{"type":"edit","id":"api","deleted":true}"#), Some(UserEdit::Deleted { id: "api".into() }));
        assert_eq!(e(r#"{"type":"edit","from":"api","to":"db","deleted":true}"#), Some(UserEdit::EdgeDeleted { from: "api".into(), to: "db".into() }));
        assert_eq!(e(r#"{"type":"edit","from":"api","to":"db","deleted":false}"#), Some(UserEdit::EdgeRestored { from: "api".into(), to: "db".into() }));
        assert_eq!(e(r#"{"type":"edit","from":"api","to":"db","label":"reads"}"#), Some(UserEdit::EdgeLabelled { from: "api".into(), to: "db".into(), label: Some("reads".into()) }));
        assert_eq!(e(r#"{"type":"edit","title":true,"label":"Shop"}"#), Some(UserEdit::Titled { label: "Shop".into() }));
        assert_eq!(e(r#"{"type":"edit","id":"api","deleted":false}"#), Some(UserEdit::Restored { id: "api".into() }));
        assert_eq!(e(r#"{"type":"edit","title":true,"deleted":true}"#), Some(UserEdit::TitleDeleted));
        assert_eq!(e(r#"{"type":"edit","title":true,"deleted":false}"#), Some(UserEdit::TitleRestored));
        assert_eq!(e(r#"{"type":"edit","group":"be","label":""}"#), Some(UserEdit::GroupLabelled { id: "be".into(), label: Some(String::new()) }));
        assert_eq!(e(r#"{"type":"edit","group":"be","deleted":true}"#), Some(UserEdit::GroupDeleted { id: "be".into() }));
        assert_eq!(e(r#"{"type":"edit","group":"be","deleted":false}"#), Some(UserEdit::GroupRestored { id: "be".into() }));
        assert_eq!(e(r#"{"type":"edit","from":"api","to":"db"}"#), None);
        assert_eq!(e(r#"{"type":"edit","id":"api"}"#), None);
        assert_eq!(e(r#"{"type":"edit","id":"api","x":1e9,"y":0}"#), None);
        assert_eq!(e(r#"{"type":"edit","x":1,"y":2}"#), None);
    }

    fn head(path: &str, host: &str) -> Head {
        Head { method: "GET".into(), path: path.into(), host: Some(host.into()), origin: None, upgrade: false, ws_key: None }
    }

    #[test]
    fn token_is_required() {
        let h = |p: &str| route(&head(p, "127.0.0.1:5000"), TOK, 5000);
        assert_eq!(h(&format!("/{TOK}/")), Route::File("index.html".into()));
        assert_eq!(h(&format!("/{TOK}")), Route::NotFound);
        assert_eq!(h(&format!("/{TOK}/main.js?x=1")), Route::File("main.js".into()));
        assert_eq!(h(&format!("/{TOK}/fonts/Nunito/a.woff2")), Route::File("fonts/Nunito/a.woff2".into()));
        assert_eq!(h("/"), Route::Forbidden);
        assert_eq!(h("/index.html"), Route::Forbidden);
        assert_eq!(h("/0123456789abcdef0123456789abcdee/"), Route::Forbidden);
        assert_eq!(h(&format!("/{}/", &TOK[..31])), Route::Forbidden);
        // no token configured yet: nothing is served
        assert_eq!(route(&head("//", "127.0.0.1:5000"), "", 5000), Route::Forbidden);
    }

    #[test]
    fn host_method_and_paths() {
        let p = format!("/{TOK}/");
        assert_eq!(route(&head(&p, "localhost:5000"), TOK, 5000), Route::Forbidden);
        assert_eq!(route(&head(&p, "evil.example:5000"), TOK, 5000), Route::Forbidden);
        assert_eq!(route(&head(&p, "127.0.0.1:5001"), TOK, 5000), Route::Forbidden);
        let mut post = head(&p, "127.0.0.1:5000");
        post.method = "POST".into();
        assert_eq!(route(&post, TOK, 5000), Route::Forbidden);
        for bad in ["../secret", "fonts/../../x", ".env", "a//b", "x%2e%2e/y"] {
            assert_eq!(route(&head(&format!("/{TOK}/{bad}"), "127.0.0.1:5000"), TOK, 5000), Route::NotFound, "{bad}");
        }
    }

    #[test]
    fn websocket_needs_origin() {
        let mut h = head(&format!("/{TOK}/ws"), "127.0.0.1:5000");
        h.upgrade = true;
        h.ws_key = Some("dGhlIHNhbXBsZSBub25jZQ==".into());
        assert_eq!(route(&h, TOK, 5000), Route::Forbidden);
        h.origin = Some("http://evil.example".into());
        assert_eq!(route(&h, TOK, 5000), Route::Forbidden);
        h.origin = Some("http://127.0.0.1:5000".into());
        assert_eq!(route(&h, TOK, 5000), Route::Socket);
        h.upgrade = false;
        assert_eq!(route(&h, TOK, 5000), Route::Forbidden);
    }

    #[test]
    fn head_parsing_and_tokens() {
        let h = parse_head("GET /x/ws HTTP/1.1\r\nHost: 127.0.0.1:1\r\nUpgrade: WebSocket\r\nSec-WebSocket-Key: k\r\nOrigin: o\r\n\r\n").unwrap();
        assert_eq!((h.path.as_str(), h.upgrade, h.ws_key.as_deref(), h.origin.as_deref()), ("/x/ws", true, Some("k"), Some("o")));
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(token_eq(&a, &a.clone()));
        assert!(!token_eq(&a, &b));
        assert!(!token_eq("ab", "abc"));
    }

    async fn connect(board: Board, token: String, tx: Sender<BoardEvent>) -> WebSocketStream<tokio::io::DuplexStream> {
        let (a, b) = tokio::io::duplex(1 << 16);
        let server = WebSocketStream::from_raw_socket(a, Role::Server, None).await;
        tokio::spawn(async move { board.socket(server, token, tx).await });
        WebSocketStream::from_raw_socket(b, Role::Client, None).await
    }

    async fn next(c: &mut WebSocketStream<tokio::io::DuplexStream>) -> Option<String> {
        tokio::time::timeout(std::time::Duration::from_millis(300), c.next()).await.ok().flatten().and_then(Result::ok).map(|m| m.into_text().unwrap().to_string())
    }

    #[tokio::test]
    async fn a_page_gets_what_the_last_one_had_before_the_graph_and_other_pages_get_each_scene() {
        let (tx, mut rx) = mpsc::channel(EVENTS_QUEUE);
        let board = Board::start(std::env::temp_dir(), tx.clone()).await.unwrap();
        board.reset();
        let token = board.shared.lock().unwrap().token.clone();
        board.broadcast(r#"{"type":"graph"}"#.into(), true);
        let open = || connect(board.clone(), token.clone(), tx.clone());
        let mut first = open().await;
        assert_eq!(next(&mut first).await.unwrap(), NO_SCENE);
        assert_eq!(next(&mut first).await.unwrap(), r#"{"type":"graph"}"#);
        let mut second = open().await;
        assert_eq!((next(&mut second).await.unwrap().as_str(), next(&mut second).await.is_some()), (NO_SCENE, true));
        let scene = |rev: u64, what: &str| format!(r#"{{"type":"scene","rev":{rev},"gone":{{"old":3}},"data":"{what}"}}"#);
        first.send(Message::text(scene(4, "mine"))).await.unwrap();
        assert!(matches!(rx.recv().await, Some(BoardEvent::Scene { data, rev: 4, asked: false, .. }) if data == "mine"));
        assert_eq!(next(&mut second).await.unwrap(), scene(4, "mine"));
        // A tab that is behind: the others get what is new on it, and the file keeps what shows more.
        second.send(Message::text(scene(3, "late"))).await.unwrap();
        assert_eq!(next(&mut first).await.unwrap(), scene(3, "late"));
        assert!(rx.try_recv().is_err());
        drop((first, second));
        let mut again = open().await;
        assert_eq!(next(&mut again).await.unwrap(), scene(4, "mine"));
        // A new board starts empty, and what the page of the old one sends is dropped.
        board.reset();
        let token = board.shared.lock().unwrap().token.clone();
        let _ = again.send(Message::text(scene(9, "old"))).await;
        let mut new = connect(board.clone(), token, tx.clone()).await;
        assert_eq!(next(&mut new).await.unwrap(), NO_SCENE);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_page_that_connects_late_gets_the_lessons_callout_and_code_and_can_ask_to_open_it() {
        let dir = std::env::temp_dir().join(format!("robin-board-test-{}", random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, mut rx) = mpsc::channel(EVENTS_QUEUE);
        let board = Board::start(dir.canonicalize().unwrap(), tx.clone()).await.unwrap();
        board.reset();
        let token = board.shared.lock().unwrap().token.clone();
        board.broadcast(r#"{"type":"graph"}"#.into(), true);
        board.broadcast_sticky(&serde_json::json!({"type": "callout", "node": "api", "text": "Takes requests"}));
        board.broadcast_sticky(&serde_json::json!({"type": "code", "path": "src/a.rs", "start": 1, "lines": ["x"]}));
        board.broadcast_sticky(&serde_json::json!({"type": "callout", "node": "db", "text": "Stores rows"}));
        let mut page = connect(board.clone(), token.clone(), tx.clone()).await;
        assert_eq!(next(&mut page).await.unwrap(), NO_SCENE);
        assert_eq!(next(&mut page).await.unwrap(), r#"{"type":"graph"}"#);
        assert!(next(&mut page).await.unwrap().contains("src/a.rs"));
        assert!(next(&mut page).await.unwrap().contains("Stores rows"), "only the latest callout");
        assert_eq!(next(&mut page).await, None);
        page.send(Message::text(r#"{"type":"open_in_editor","path":"src/a.rs","line":12}"#)).await.unwrap();
        let ev = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await.unwrap().unwrap();
        assert!(matches!(ev, BoardEvent::OpenInEditor { ref path, line: 12 } if path == "src/a.rs"), "{ev:?}");
        // The panel closed: a new page gets no code; the lesson ended: no callout either.
        board.broadcast_sticky(&serde_json::json!({"type": "code", "path": null}));
        let mut late = connect(board.clone(), token.clone(), tx.clone()).await;
        assert_eq!(next(&mut late).await.unwrap(), NO_SCENE);
        assert_eq!(next(&mut late).await.unwrap(), r#"{"type":"graph"}"#);
        assert!(next(&mut late).await.unwrap().contains("Stores rows"));
        assert_eq!(next(&mut late).await, None);
        board.clear_sticky();
        assert_eq!(next(&mut late).await.unwrap(), r#"{"type":"code","path":null}"#, "an open page closes the panel");
        assert_eq!(next(&mut late).await.unwrap(), r#"{"type":"callout","node":null,"text":""}"#, "and the callout");
        let mut last = connect(board.clone(), token, tx).await;
        assert_eq!(next(&mut last).await.unwrap(), NO_SCENE);
        assert_eq!(next(&mut last).await.unwrap(), r#"{"type":"graph"}"#);
        assert_eq!(next(&mut last).await, None);
        assert_eq!(parse_open(&serde_json::json!({"type": "open_in_editor", "path": "", "line": 3})), None);
        assert_eq!(parse_open(&serde_json::json!({"type": "open_in_editor", "path": "a.rs", "line": 0})), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_closed_page_does_not_count_and_a_page_that_fell_behind_is_closed() {
        let (tx, _rx) = mpsc::channel(EVENTS_QUEUE);
        let board = Board::start(std::env::temp_dir(), tx.clone()).await.unwrap();
        board.reset();
        let token = board.shared.lock().unwrap().token.clone();
        let connect = || {
            let (a, b) = tokio::io::duplex(256);
            let (board, token, tx) = (board.clone(), token.clone(), tx.clone());
            tokio::spawn(async move { board.socket(WebSocketStream::from_raw_socket(a, Role::Server, None).await, token, tx).await });
            WebSocketStream::from_raw_socket(b, Role::Client, None)
        };
        let settle = || tokio::time::sleep(std::time::Duration::from_millis(30));
        let page = connect().await;
        settle().await;
        assert_eq!(board.page_count(), 1);
        drop(page);
        settle().await;
        assert_eq!(board.page_count(), 0);
        // This page stops reading: its queue fills and it is dropped. Once it reads again, its socket ends.
        let mut slow = connect().await;
        settle().await;
        for _ in 0..PAGE_QUEUE + 2 {
            board.broadcast("x".repeat(300), false);
        }
        let end = tokio::time::timeout(std::time::Duration::from_secs(2), async { while let Some(Ok(_)) = slow.next().await {} }).await;
        assert!(end.is_ok(), "still open");
    }

    #[tokio::test]
    async fn serves_files_and_refuses_without_token() {
        let dir = std::env::temp_dir().join(format!("robin-board-test-{}", random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<p>hi</p>").unwrap();
        let (tx, _rx) = mpsc::channel(EVENTS_QUEUE);
        let board = Board::start(dir.canonicalize().unwrap(), tx).await.unwrap();
        let url = board.reset();
        let get = |path: String, host: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", board.port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        let host = format!("127.0.0.1:{}", board.port);
        let path = url.trim_start_matches(&format!("http://{host}")).to_string();
        let ok = get(path.clone(), host.clone()).await;
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("Content-Security-Policy"));
        assert!(ok.ends_with("<p>hi</p>"));
        assert!(get("/index.html".into(), host.clone()).await.starts_with("HTTP/1.1 403"));
        assert!(get(path.clone(), "localhost".into()).await.starts_with("HTTP/1.1 403"));
        // a new board invalidates the old token
        board.reset();
        assert!(get(path, host).await.starts_with("HTTP/1.1 403"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
