//! OpenCode (docs/BRAINS.md, "OpenCode"): a model the user picked, answered by a private `opencode serve`. Optional, behind
//! the user's consent, and untested: nobody ran it with the real program. Written from the contract the parent supplied
//! (`serve --hostname --port`, `OPENCODE_PASSWORD`, Basic auth as `opencode`, `POST /api/session`, `.../prompt`,
//! `/api/experimental/session/{id}/wait`, `GET .../message`, `.../interrupt`), never from a run.
//!
//! What keeps it contained, and what happens when any of it cannot be shown:
//!
//! - It starts only inside a turn of a conversation whose model the user picked, after consent. `open` starts nothing, so
//!   no warm-up, setup, model list or fallback ever starts it.
//! - One server per robind, in its own process group, in an empty private folder of mode 0700 with its own `HOME` and
//!   `XDG_*` folders and a cleared environment. It sees no file, config, credential, plugin or MCP server of the user.
//! - It listens on `127.0.0.1` on a port robind picked, with a random password that only robind and that process know.
//!   Before the password is sent, `lsof` must show that a process of that group (and no other) listens on that port and
//!   address, and a request without the password must be refused. Else the server is stopped and nothing was sent.
//! - Every session is created with `permissions` that deny every action. The server's own description of the session
//!   must say so, in the private folder, on the model asked for. Any item of an answer that is not text, or reasoning
//!   that is thrown away, fails the turn.
//! - Only an assistant message that is new in this turn, comes after this turn's own question, and is complete without an
//!   error, is an answer. An interrupted, cut or older answer never is.
//! - Dropping the last user of the server kills its whole process group and removes the folder.
//!
//! Nothing here keeps a prompt, an answer or the password in a log, a file, an argument or an error: errors are codes.

use crate::brain::{Backend, Conversation, LocalFut, TurnEv};
use crate::http::{self, Auth, Fail, Limits, Origin, Request, Secret};
use crate::http_model::{blocks_of, classify, fail, visible, ProviderHub};
use crate::providers::OPENCODE;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::{Rc, Weak};
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::time::Instant;

/// The folders of one server start with this, under the temporary folder.
const PREFIX: &str = "robin-opencode-";
/// The file in such a folder that names the robind that made it.
const OWNER: &str = "owner";
/// The agent every session asks for. `plan` is the one that edits nothing, in case the denial below were ever ignored.
const AGENT: &str = "plan";

/// How long each part may take.
#[derive(Debug, Clone, Copy)]
pub struct Tune {
    /// From the start of the program to a listening port that is shown to be its own.
    pub start: Duration,
    /// A whole turn, from the question to the answer.
    pub turn: Duration,
}

impl Default for Tune {
    fn default() -> Self {
        Tune { start: Duration::from_secs(20), turn: Duration::from_secs(120) }
    }
}

/// The rule that denies every action on every resource.
fn deny_all() -> Value {
    json!([{"action": "*", "resource": "*", "effect": "deny"}])
}

/// OpenCode's program, only when no other user can change it. It is looked for and never run, not even for `--help`.
pub fn find_opencode() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let named = std::env::var_os("ROBIN_OPENCODE").filter(|v| !v.is_empty()).map(PathBuf::from);
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    let found = named.or_else(|| {
        path_dirs.into_iter().chain([home.join(".opencode/bin"), home.join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()]).map(|d| d.join("opencode")).find(|p| p.is_file())
    });
    found.filter(|p| crate::settings::safe_program(p))
}

/// `<company>/<model>` or `<model>` (company `opencode`): the model company that is allowed, and the model. Both are names
/// that cannot hold a path, a space or a control character.
pub fn split(model: &str) -> Option<(String, String)> {
    let name = |s: &str, more: &[u8]| (1..=100).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || more.contains(&b));
    let (company, id) = model.split_once('/').unwrap_or((OPENCODE.id, model));
    // A company is a plain name. A model may hold dots, colons and slashes, but no segment that goes up a folder.
    (name(company, b"") && name(id, b".:/") && id.split('/').all(|p| !p.is_empty() && !p.bytes().all(|b| b == b'.'))).then(|| (company.to_string(), id.to_string()))
}

/// A folder only this user can enter. Removed when dropped.
struct Private {
    root: PathBuf,
}

impl Private {
    const PARTS: [&'static str; 7] = ["home", "config", "data", "state", "cache", "tmp", "work"];

    /// An empty folder tree. A folder that is there already is never reused.
    fn create() -> Result<Private, ()> {
        let base = std::fs::canonicalize(std::env::temp_dir()).map_err(|_| ())?;
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|_| ())?;
        let root = base.join(format!("{PREFIX}{}", id.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        let mut b = std::fs::DirBuilder::new();
        b.mode(0o700);
        // Only a folder this call made is ever removed by it.
        b.create(&root).map_err(|_| ())?;
        let private = Private { root };
        for part in Self::PARTS {
            b.create(private.root.join(part)).map_err(|_| ())?;
        }
        // Whose folder this is, so a later robind can tell a left-over one from one that is in use.
        std::fs::write(private.root.join(OWNER), std::process::id().to_string()).map_err(|_| ())?;
        Ok(private)
    }

    fn part(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Removes the folders that an earlier robind left when it was killed: ours, named so, older than ten minutes, and made by a
/// robind that is not running. A server that such a robind started is not stopped here: it was started in a group of its own
/// and nothing of it is known but that folder.
fn sweep_old() {
    let Ok(base) = std::fs::canonicalize(std::env::temp_dir()) else { return };
    let Ok(entries) = std::fs::read_dir(base) else { return };
    for e in entries.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(600));
        if !(e.file_name().to_string_lossy().starts_with(PREFIX) && old && e.file_type().is_ok_and(|t| t.is_dir())) {
            continue;
        }
        let owner = std::fs::read_to_string(e.path().join(OWNER)).ok().and_then(|p| p.trim().parse::<i32>().ok());
        // SAFETY: signal 0 only asks whether the process exists. EPERM says it does.
        let running = owner.is_some_and(|p| unsafe { libc::kill(p, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM));
        if !running {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A running private server. Dropping it ends the whole process group and removes the folder.
struct Server {
    /// Before `_private`: the group ends before its folder goes.
    child: Child,
    /// The group the program leads. It is ended even when the program itself already ended: what it started may not have.
    pgid: i32,
    _private: Private,
    origin: Origin,
    password: Secret,
    work: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: killpg only sends a signal. The group is the one this server started, and its id is not given to another
        // group while a process of it is left.
        unsafe { libc::killpg(self.pgid, libc::SIGKILL) };
    }
}

fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").ok()?.local_addr().ok().map(|a| a.port())
}

/// True when a process of group `pgid` listens on `127.0.0.1:port`. An answer that is not a clear yes is a no.
async fn group_listens(pgid: u32, port: u16) -> bool {
    let mut cmd = Command::new("/usr/sbin/lsof");
    cmd.args(["-nP", "-a", "-g", &pgid.to_string(), &format!("-iTCP@127.0.0.1:{port}"), "-sTCP:LISTEN", "-Fp"]).env_clear().stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(run) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else { return false };
    matches!(run, Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).lines().any(|l| l.starts_with('p')))
}

const QUICK: Limits = Limits { connect: Duration::from_secs(2), head: Duration::from_secs(15), idle: Duration::from_secs(15), body: 1 << 20 };

impl Server {
    /// Starts the program in its private folder. Errors are codes, and the group is gone when one comes back.
    async fn start(program: &Path, tune: &Tune) -> Result<Server, &'static str> {
        if !crate::brain::may_run(program) {
            return Err("not_running");
        }
        sweep_old();
        let private = Private::create().map_err(|_| "not_running")?;
        let password = Secret::generate().ok_or("not_running")?;
        let port = free_port().ok_or("not_running")?;
        let origin = Origin::parse(&format!("http://127.0.0.1:{port}")).ok_or("not_running")?;
        let work = private.part("work").to_string_lossy().into_owned();
        let mut cmd = Command::new(program);
        cmd.args(["serve", "--hostname", "127.0.0.1", "--port", &port.to_string()])
            .env_clear()
            .env("HOME", private.part("home"))
            .env("XDG_CONFIG_HOME", private.part("config"))
            .env("XDG_DATA_HOME", private.part("data"))
            .env("XDG_STATE_HOME", private.part("state"))
            .env("XDG_CACHE_HOME", private.part("cache"))
            .env("TMPDIR", private.part("tmp"))
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "en_US.UTF-8")
            .env("OPENCODE_PASSWORD", password.for_child_env())
            .current_dir(private.part("work"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        // SAFETY: umask is async-signal-safe and touches only the child's own state.
        unsafe {
            cmd.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(|_| "not_running");
        // The command holds the password in its environment until it is dropped.
        drop(cmd);
        let child = child?;
        let pgid = child.id().and_then(|p| i32::try_from(p).ok()).ok_or("down")?;
        let mut server = Server { child, pgid, _private: private, origin, password, work };
        server.ready(port, tune.start).await?;
        server.requires_password().await?;
        Ok(server)
    }

    /// Waits for the port. Then it must be this server's own, on loopback, before anything else is sent.
    async fn ready(&mut self, port: u16, limit: Duration) -> Result<(), &'static str> {
        let end = Instant::now() + limit;
        let pgid = self.pgid.unsigned_abs();
        loop {
            if self.child.try_wait().map_err(|_| "down")?.is_some() {
                return Err("down");
            }
            let up = tokio::time::timeout(Duration::from_millis(200), tokio::net::TcpStream::connect(("127.0.0.1", port))).await;
            if matches!(up, Ok(Ok(_))) {
                // Something listens. It is ours or it is not: nothing is sent to it unless the group owns the port.
                return if group_listens(pgid, port).await { Ok(()) } else { Err("unverified") };
            }
            if Instant::now() >= end {
                return Err("offline");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A request without the password must be refused. A server that answers one is not enforcing the password.
    async fn requires_password(&self) -> Result<(), &'static str> {
        let req = Request { path: "/api/session", accept: "application/json", body: Some(b"{}"), headers: &[], auth: vec![] };
        match http::send(&self.origin, &req, &QUICK).await {
            Ok(r) if r.status == 401 => Ok(()),
            _ => Err("unverified"),
        }
    }

    /// One request with the password. `Ok` holds the status and the body (at most `max` bytes).
    async fn call(&self, path: &str, body: Option<&[u8]>, limits: &Limits, max: usize) -> Result<(u16, Vec<u8>), &'static str> {
        let req = Request { path, accept: "application/json", body, headers: &[], auth: vec![Auth::Local(&self.password)] };
        let mut r = http::send(&self.origin, &req, limits).await.map_err(local_fail)?;
        let body = r.body.all(max).await.map_err(local_fail)?;
        Ok((r.status, body))
    }

    /// `call` for a request that must succeed. A status that is not a 2xx is a code. Nothing the server said is kept.
    async fn ok(&self, path: &str, body: Option<&[u8]>, limits: &Limits, max: usize) -> Result<Vec<u8>, &'static str> {
        let (status, body) = self.call(path, body, limits, max).await?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        Err(match classify(status, "") {
            // The password was refused: this is not the server robind started.
            "bad_key" => "unverified",
            w => w,
        })
    }
}

fn local_fail(f: Fail) -> &'static str {
    match fail(f) {
        // The address policy refused: only a loopback address written as one may carry the password.
        "not_approved" | "tls" | "moved" => "unverified",
        w => w,
    }
}

/// What every conversation of one backend shares.
struct Shared {
    hub: ProviderHub,
    server: RefCell<Weak<Server>>,
    tune: Cell<Tune>,
}

/// OpenCode as a backend. It holds no process: a conversation starts the server in its first turn.
pub struct OpenCodeBackend(Rc<Shared>);

impl OpenCodeBackend {
    pub fn new(hub: ProviderHub) -> OpenCodeBackend {
        OpenCodeBackend(Rc::new(Shared { hub, server: RefCell::new(Weak::new()), tune: Cell::new(Tune::default()) }))
    }

    #[cfg(test)]
    pub fn tune(&self, t: Tune) {
        self.0.tune.set(t);
    }
}

fn code(what: &str) -> String {
    format!("{}_{what}", OPENCODE.id)
}

impl Backend for OpenCodeBackend {
    #[expect(clippy::misnamed_getters, reason = "Backend::name returns the stable provider ID")]
    fn name(&self) -> &'static str {
        OPENCODE.id
    }

    fn model(&self, _asked: &str) -> String {
        self.0.hub.default_model(OPENCODE.id)
    }

    fn installed(&self) -> bool {
        self.0.hub.opencode_program().is_some()
    }

    /// Checks, and starts nothing and sends nothing: a warm-up, a spare conversation and a conversation that is never asked
    /// cost no process.
    fn open(&self, model: &str, system: &str, _effort: &str, _warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (shared, model, system) = (self.0.clone(), model.to_string(), system.to_string());
        Box::pin(async move {
            let hub = &shared.hub;
            let result = async {
                if hub.opencode_program().is_none() {
                    return Err("not_running");
                }
                let (company, id) = split(&model).ok_or("no_model")?;
                if !hub.opencode_consent(&company).await {
                    return Err("not_approved");
                }
                Ok(Conv { shared: shared.clone(), server: None, session: None, company, model: id, system: Some(system), open_turn: false, broken: false, seen: BTreeSet::new() })
            }
            .await;
            result.map(|c| Box::new(c) as Box<dyn Conversation>).map_err(|w| {
                hub.fault(&OPENCODE, w);
                code(w)
            })
        })
    }
}

/// One conversation: one session of the server, started with the first question.
struct Conv {
    shared: Rc<Shared>,
    server: Option<Rc<Server>>,
    session: Option<String>,
    /// The one model company that is allowed, and its model.
    company: String,
    model: String,
    /// Sent with the first question, because a session takes no instructions of its own.
    system: Option<String>,
    /// A question was sent and its answer was not read: the server may still be writing it.
    open_turn: bool,
    /// It cannot answer any more.
    broken: bool,
    /// Ids of the messages the session held before the question.
    seen: BTreeSet<String>,
}

/// A session id goes into a path: only plain characters.
fn plain_id(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Conv {
    /// The server of this robind, started now when it is not running.
    async fn server(&mut self) -> Result<Rc<Server>, &'static str> {
        if let Some(s) = &self.server {
            return Ok(s.clone());
        }
        let live = self.shared.server.borrow().upgrade();
        let server = match live {
            Some(s) => s,
            None => {
                let program = self.shared.hub.opencode_program().ok_or("not_running")?;
                let s = Rc::new(Server::start(&program, &self.shared.tune.get()).await?);
                *self.shared.server.borrow_mut() = Rc::downgrade(&s);
                s
            }
        };
        self.server = Some(server.clone());
        Ok(server)
    }

    /// A session that denies every action, in the private folder, on the model that was allowed. What the server says
    /// about it must agree. Anything else is "unverified", and the session is not used.
    async fn create(&self, server: &Server) -> Result<String, &'static str> {
        let body = json!({"location": {"directory": server.work}, "agent": AGENT, "model": {"id": self.model, "providerID": self.company}, "permissions": deny_all()});
        let raw = server.ok("/api/session", Some(body.to_string().as_bytes()), &QUICK, 1 << 20).await?;
        let v: Value = serde_json::from_slice(&raw).map_err(|_| "model")?;
        let info = &v["data"];
        let id = info["id"].as_str().filter(|i| plain_id(i)).ok_or("unverified")?;
        let directory = info["location"]["directory"].as_str().or_else(|| info["directory"].as_str());
        let model_ok = !info["model"].is_object() || (info["model"]["id"] == json!(self.model) && info["model"]["providerID"] == json!(self.company));
        if directory != Some(server.work.as_str()) || info["permissions"] != deny_all() || !model_ok {
            return Err("unverified");
        }
        Ok(id.to_string())
    }

    /// The messages of the session, as items with an id and a kind.
    async fn messages(&self, server: &Server, session: &str) -> Result<Vec<Value>, &'static str> {
        let raw = server.ok(&format!("/api/session/{session}/message"), None, &QUICK, 8 << 20).await?;
        let v: Value = serde_json::from_slice(&raw).map_err(|_| "model")?;
        v["data"].as_array().cloned().ok_or("model")
    }

    async fn interrupt_now(&mut self) -> bool {
        let (Some(server), Some(session)) = (self.server.clone(), self.session.clone()) else { return true };
        let sent = server.ok(&format!("/api/session/{session}/interrupt"), Some(b"{}"), &QUICK, 1 << 16).await.is_ok();
        self.open_turn = !sent;
        if !sent {
            self.broken = true;
        }
        sent
    }

    async fn run(&mut self, content: Value, on: &mut dyn FnMut(TurnEv)) -> Result<String, &'static str> {
        if self.broken {
            return Err("down");
        }
        // The answer of a turn that was dropped is stopped first, so none of it reaches this one.
        if self.open_turn && !self.interrupt_now().await {
            return Err("down");
        }
        // The user can take the consent back at any time.
        if !self.shared.hub.opencode_consent(&self.company).await {
            return Err("not_approved");
        }
        let blocks = blocks_of(content);
        let images: Vec<&Value> = blocks.iter().filter(|b| b["type"] == "image").collect();
        // Read at each turn: a user who turned pictures off is not sent one by a conversation that opened before.
        if !self.shared.hub.opencode_images() && !images.is_empty() {
            return Err("no_images");
        }
        let server = self.server().await?;
        let session = match self.session.clone() {
            Some(s) => s,
            None => {
                let s = self.create(&server).await?;
                self.session = Some(s.clone());
                s
            }
        };
        self.seen = self.messages(&server, &session).await?.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect();
        let mut text: Vec<String> = self.system.iter().cloned().collect();
        text.extend(blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str().map(str::to_string)));
        let mut prompt = json!({"text": text.join("\n\n")});
        if !images.is_empty() {
            prompt["files"] = json!(images.iter().map(|b| json!({"uri": format!("data:{};base64,{}", b["source"]["media_type"].as_str().unwrap_or("image/png"), b["source"]["data"].as_str().unwrap_or(""))})).collect::<Vec<_>>());
        }
        self.open_turn = true;
        let tune = self.shared.tune.get();
        let result = tokio::time::timeout(tune.turn, async {
            server.ok(&format!("/api/session/{session}/prompt"), Some(prompt.to_string().as_bytes()), &QUICK, 1 << 16).await?;
            let long = Limits { connect: QUICK.connect, head: tune.turn, idle: tune.turn, body: 1 << 20 };
            server.ok(&format!("/api/experimental/session/{session}/wait"), Some(b"{}"), &long, 1 << 20).await?;
            self.messages(&server, &session).await
        })
        .await;
        let items = match result {
            Ok(Ok(items)) => items,
            Ok(Err(w)) => return Err(self.fail_turn(w).await),
            Err(_) => return Err(self.fail_turn("offline").await),
        };
        match answer(&items, &self.seen) {
            Ok(text) => {
                self.open_turn = false;
                self.system = None;
                let text = visible(&text, true);
                if text.trim().is_empty() {
                    return Err("model");
                }
                on(TurnEv::FirstToken);
                on(TurnEv::Text(&text));
                Ok(text)
            }
            Err(w) => Err(self.fail_turn(w).await),
        }
    }

    /// A turn that did not end well: the server is told to stop, and the conversation is not used again.
    async fn fail_turn(&mut self, what: &'static str) -> &'static str {
        let _ = self.interrupt_now().await;
        self.broken = true;
        what
    }
}

/// The text of the answer to this turn, or why there is none. Items of the session in order: `seen` are the ids there
/// were before the question.
fn answer(items: &[Value], seen: &BTreeSet<String>) -> Result<String, &'static str> {
    let kind = |m: &Value| m["type"].as_str().or_else(|| m["role"].as_str()).unwrap_or("").to_string();
    let fresh: Vec<&Value> = items.iter().filter(|m| m["id"].as_str().is_some_and(|id| !seen.contains(id))).collect();
    // An item without an id cannot be told from an old one.
    if items.iter().any(|m| m["id"].as_str().is_none()) {
        return Err("model");
    }
    // An older answer that was still being written when this turn began comes before this turn's own question.
    let question = fresh.iter().position(|m| kind(m) == "user").ok_or("model")?;
    let replies: Vec<&Value> = fresh[question..].iter().copied().filter(|m| kind(m) == "assistant").collect();
    if replies.is_empty() {
        return Err("model");
    }
    let mut text = String::new();
    for (i, m) in replies.iter().enumerate() {
        if !m["error"].is_null() || m["time"]["completed"].is_null() || m["finish"].as_str().is_some_and(|f| !matches!(f, "stop" | "end_turn")) {
            return Err("model");
        }
        for part in m["content"].as_array().ok_or("model")? {
            match part["type"].as_str() {
                // The last reply is the answer. What came before it in the same turn is not shown.
                Some("text") if i + 1 == replies.len() => text.push_str(part["text"].as_str().ok_or("model")?),
                Some("text" | "reasoning") => {}
                // A tool, a file, a sub-task or anything this version does not know: the turn is refused.
                _ => return Err("tool_refused"),
            }
        }
    }
    Ok(text)
}

impl Conversation for Conv {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
        Box::pin(async move {
            let hub = self.shared.hub.clone();
            match self.run(content, on).await {
                Ok(t) => {
                    hub.worked(&OPENCODE);
                    Ok(t)
                }
                Err(w) => {
                    hub.fault(&OPENCODE, w);
                    // Only the kind of the failure: nothing that was asked or answered.
                    eprintln!("robind: provider {} turn failed ({w})", OPENCODE.id);
                    Err(code(w))
                }
            }
        })
    }

    fn alive(&self) -> bool {
        !self.broken
    }

    /// Stops the answer of a turn whose caller went away. False when that did not work, and the caller takes another one.
    fn interrupt(&mut self) -> LocalFut<'_, bool> {
        Box::pin(async move {
            if self.broken {
                return false;
            }
            !self.open_turn || self.interrupt_now().await
        })
    }

    fn alone(&mut self, _yes: bool) {}

    fn sees_images(&self) -> bool {
        self.shared.hub.opencode_images()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_model::KeyStore;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const TEST_TUNE: Tune = Tune { start: Duration::from_secs(15), turn: Duration::from_secs(20) };
    const PROMPT: &str = "POST /api/session/ses_1/prompt auth=yes";
    const WAIT: &str = "POST /api/experimental/session/ses_1/wait auth=yes";
    const INTERRUPT: &str = "POST /api/session/ses_1/interrupt auth=yes";

    #[derive(Default)]
    struct Items(Mutex<HashMap<String, String>>);

    impl KeyStore for Items {
        fn read(&self, account: &str) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(account).cloned())
        }
    }

    /// What a test works with: a recording folder, the fake program in it, a hub whose Keychain is `keys`.
    struct World {
        rec: tempfile::TempDir,
        keys: Arc<Items>,
        hub: ProviderHub,
        backend: OpenCodeBackend,
    }

    fn decode_basic(v: &str) -> String {
        const A: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bits = 0u32;
        let (mut n, mut out) = (0, Vec::new());
        for c in v.bytes().filter(|c| *c != b'=') {
            bits = bits << 6 | A.find(c as char).unwrap() as u32;
            n += 6;
            if n >= 8 {
                n -= 8;
                out.push((bits >> n & 0xff) as u8);
            }
        }
        String::from_utf8(out).unwrap()
    }

    /// The fake OpenCode. It is this test binary, started again by a shell script that records what it was given, and it
    /// serves the contract the parent supplied. Run by the script only (`--ignored`), never by a test run.
    #[test]
    #[ignore]
    fn serve_fake() {
        let Ok(port) = std::env::var("FAKE_OC_PORT") else { return };
        let (rec, mode) = (PathBuf::from(std::env::var("FAKE_OC_REC").unwrap()), std::env::var("FAKE_OC_MODE").unwrap_or_default());
        let host = if mode == "wildcard" { "0.0.0.0" } else { "127.0.0.1" };
        let listener = TcpListener::bind(format!("{host}:{port}")).unwrap();
        let password = std::env::var("OPENCODE_PASSWORD").unwrap_or_default();
        let cwd = std::fs::canonicalize(".").unwrap().to_string_lossy().into_owned();
        #[derive(Default)]
        struct St {
            messages: Vec<Value>,
            n: u32,
            interrupted: bool,
            hang: bool,
            keyword: String,
        }
        let st = Arc::new(Mutex::new(St::default()));
        let log = move |line: String| {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(rec.join("requests")).unwrap();
            writeln!(f, "{line}").unwrap();
        };
        let log = Arc::new(log);
        for conn in listener.incoming() {
            let Ok(mut tcp) = conn else { continue };
            let (st, log, mode, password, cwd) = (st.clone(), log.clone(), mode.clone(), password.clone(), cwd.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    match tcp.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let want = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                while buf.len() < head_end + want {
                    match tcp.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let body: Value = serde_json::from_slice(&buf[head_end..head_end + want]).unwrap_or(Value::Null);
                let first = head.lines().next().unwrap_or("").to_string();
                let mut parts = first.split(' ');
                let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
                let auth = head.lines().find_map(|l| l.strip_prefix("Authorization: Basic ")).map(decode_basic);
                let authed = auth.as_deref() == Some(&format!("opencode:{password}"));
                log(format!("{method} {path} auth={}", if authed { "yes" } else if auth.is_some() { "wrong" } else { "no" }));
                let mut reply = |status: u16, v: Value| {
                    let b = v.to_string();
                    let _ = write!(tcp, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
                };
                if !authed && mode != "open" {
                    return reply(401, json!({"error": "no"}));
                }
                let assistant = |id: String, parts: Value, done: bool, error: Value| json!({"id": id, "type": "assistant", "content": parts, "time": {"created": 1, "completed": if done { json!(2) } else { Value::Null }}, "error": error});
                let mut s = st.lock().unwrap();
                match (method.as_str(), path.as_str()) {
                    ("POST", "/api/session") => {
                        let ok = body["permissions"] == json!([{"action": "*", "resource": "*", "effect": "deny"}]) && body["location"]["directory"] == json!(cwd) && body["agent"] == json!("plan");
                        if !ok {
                            return reply(400, json!({"error": "refused"}));
                        }
                        let perms = if mode == "lax" { json!([]) } else { body["permissions"].clone() };
                        let dir = if mode == "elsewhere" { json!("/tmp") } else { body["location"]["directory"].clone() };
                        reply(200, json!({"data": {"id": "ses_1", "location": {"directory": dir}, "permissions": perms, "model": body["model"]}}));
                    }
                    ("GET", "/api/session/ses_1/message") => reply(200, json!({"data": s.messages})),
                    ("POST", "/api/session/ses_1/prompt") => {
                        s.n += 1;
                        if body["files"] == json!([{"uri": "data:image/png;base64,AAAA"}]) {
                            log("fixture picture received".into());
                        }
                        let text = body["text"].as_str().unwrap_or("");
                        s.keyword = ["TOOL", "REASON", "CUT", "ERR", "STALE", "NOREPLY", "HANG"].iter().find(|k| text.contains(*k)).map_or("", |k| k).to_string();
                        s.hang = s.keyword == "HANG";
                        s.interrupted = false;
                        let n = s.n;
                        if s.keyword == "STALE" {
                            s.messages.push(assistant(format!("old{n}"), json!([{"type": "text", "text": "stale"}]), true, Value::Null));
                        }
                        s.messages.push(json!({"id": format!("u{n}"), "type": "user", "content": []}));
                        reply(202, json!({}));
                    }
                    ("POST", "/api/experimental/session/ses_1/wait") => {
                        let n = s.n;
                        if s.hang {
                            drop(s);
                            for _ in 0..600 {
                                std::thread::sleep(std::time::Duration::from_millis(100));
                                if st.lock().unwrap().interrupted {
                                    break;
                                }
                            }
                            return reply(200, json!({}));
                        }
                        let (parts, done, error) = match s.keyword.as_str() {
                            "TOOL" => (json!([{"type": "text", "text": "x"}, {"type": "tool", "name": "bash"}]), true, Value::Null),
                            "REASON" => (json!([{"type": "reasoning", "text": "secret thoughts"}, {"type": "text", "text": "visible"}]), true, Value::Null),
                            "CUT" => (json!([{"type": "text", "text": "half"}]), false, Value::Null),
                            "ERR" => (json!([{"type": "text", "text": "x"}]), true, json!({"name": "ProviderError"})),
                            "NOREPLY" => (json!([]), true, Value::Null),
                            _ => (json!([{"type": "text", "text": format!("reply {n}")}]), true, Value::Null),
                        };
                        if s.keyword != "NOREPLY" {
                            s.messages.push(assistant(format!("a{n}"), parts, done, error));
                        }
                        reply(200, json!({}));
                    }
                    ("POST", "/api/session/ses_1/interrupt") => {
                        s.interrupted = true;
                        let n = s.n;
                        if s.hang {
                            // The answer to the question that was stopped arrives late.
                            s.messages.push(assistant(format!("late{n}"), json!([{"type": "text", "text": "late answer"}]), true, Value::Null));
                        }
                        reply(200, json!({}));
                    }
                    _ => reply(404, json!({})),
                }
            });
        }
    }

    impl World {
        fn new(mode: &str, extra: &str) -> World {
            let rec = tempfile::tempdir().unwrap();
            let me = std::env::current_exe().unwrap();
            let stat_mode = if cfg!(target_os = "linux") {
                "stat -c %a"
            } else {
                "stat -f %Lp"
            };
            let script = format!(
                r#"#!/bin/sh
REC='{rec}'
echo "$$" > "$REC/pid"
pwd -P > "$REC/cwd"
ls -A . > "$REC/cwd_entries"
{stat_mode} .. > "$REC/root_mode"
echo "$HOME" > "$REC/home"
env | cut -d= -f1 | sort > "$REC/env_names"
printf '%s\n' "$@" > "$REC/args"
case "$*" in *"$OPENCODE_PASSWORD"*) echo leaked > "$REC/leak";; esac
( sleep 600 & echo $! > "$REC/grandchild" )
{extra}
FAKE_OC_PORT="$5" FAKE_OC_REC="$REC" FAKE_OC_MODE='{mode}' exec '{me}' --exact opencode::tests::serve_fake --ignored --nocapture
"#,
                rec = rec.path().display(),
                me = me.display(),
            );
            let program = rec.path().join("opencode");
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            let keys = Arc::new(Items::default());
            let hub = ProviderHub::new(keys.clone());
            hub.find_opencode_with(Rc::new({
                let program = program.clone();
                move || Some(program.clone())
            }));
            let backend = OpenCodeBackend::new(hub.clone());
            backend.tune(TEST_TUNE);
            World { rec, keys, hub, backend }
        }

        fn consent(&self, company: &str) {
            self.keys.0.lock().unwrap().insert(format!("opencode local:{company}"), "none".into());
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.rec.path().join(name)).unwrap_or_default()
        }

        fn requests(&self) -> Vec<String> {
            self.read("requests").lines().map(str::to_string).collect()
        }

        fn started(&self) -> bool {
            self.rec.path().join("pid").exists()
        }

        async fn open(&self, model: &str) -> Result<Box<dyn Conversation>, String> {
            self.backend.open(model, "SYSTEM RULES", "", None).await
        }
    }

    async fn ask(conv: &mut Box<dyn Conversation>, text: &str) -> Result<String, String> {
        conv.turn(json!([{"type": "text", "text": text}]), &mut |_| {}).await
    }

    async fn drop_turn_while_waiting(w: &World, conv: &mut Box<dyn Conversation>) {
        // The client sends /wait only after the prompt is acknowledged. Once it is recorded,
        // leaving select drops the pending ask.
        tokio::select! {
            biased;
            result = ask(conv, "HANG") => {
                panic!("turn returned before cancellation ({})", result.err().as_deref().unwrap_or("success"));
            }
            _ = tokio::time::sleep(TEST_TUNE.start + TEST_TUNE.turn) => {
                panic!("fake OpenCode did not record {WAIT} before the cancellation deadline");
            }
            _ = async {
                while !w.requests().iter().any(|line| line == WAIT) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    }

    fn assert_cancellation_requests(w: &World) {
        let log = w.requests();
        let session_posts: Vec<&str> = log
            .iter()
            .map(String::as_str)
            .filter(|line| {
                line.starts_with("POST /api/session/ses_1/") || line.starts_with("POST /api/experimental/session/ses_1/")
            })
            .collect();
        assert_eq!(session_posts, [PROMPT, WAIT, INTERRUPT, PROMPT, WAIT]);
    }

    fn alive(pid: &str) -> bool {
        let pid: i32 = pid.trim().parse().unwrap();
        // SAFETY: signal 0 only asks whether the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    async fn gone(pid: &str) -> bool {
        for _ in 0..60 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_conversation_that_opens_starts_nothing_and_needs_the_program_and_the_consent() {
        let w = World::new("", "");
        assert_eq!(w.open("m").await.err().as_deref(), Some("opencode_not_approved"));
        w.consent("acme");
        assert_eq!(w.open("m").await.err().as_deref(), Some("opencode_not_approved"), "consent is for one model company");
        w.consent("opencode");
        assert!(w.open("m").await.is_ok());
        assert!(w.open("acme/m").await.is_ok());
        assert_eq!(w.open("bad model").await.err().as_deref(), Some("opencode_no_model"));
        assert_eq!(w.open("../x/m").await.err().as_deref(), Some("opencode_no_model"));
        // No program is started by any of it: not by opening, not by the state, the Keychain read or the list of models.
        w.hub.refresh(None).await;
        let _ = w.hub.states();
        assert!(!w.started());
        w.hub.find_opencode_with(Rc::new(|| None));
        assert_eq!(w.open("m").await.err().as_deref(), Some("opencode_not_running"));
    }

    #[tokio::test]
    async fn a_turn_runs_in_a_private_folder_with_a_bare_environment_and_returns_only_the_answer() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut conv = w.open("m1").await.unwrap();
        let mut said = vec![];
        let r = conv.turn(json!([{"type": "text", "text": "hello"}]), &mut |e| said.push(match e {
            TurnEv::FirstToken => "first".to_string(),
            TurnEv::Text(t) => t.to_string(),
        }))
        .await;
        assert_eq!(r.as_deref(), Ok("reply 1"));
        assert_eq!(said, ["first", "reply 1"]);
        let args: Vec<String> = w.read("args").lines().map(str::to_string).collect();
        assert_eq!(&args[..4], ["serve", "--hostname", "127.0.0.1", "--port"]);
        assert_eq!(args.len(), 5, "{args:?}");
        assert!(!w.rec.path().join("leak").exists(), "the password is in no argument");
        let mut names: Vec<String> = w.read("env_names").lines().map(str::to_string).filter(|n| !["PWD", "OLDPWD", "SHLVL", "_"].contains(&n.as_str())).collect();
        names.sort();
        assert_eq!(names, ["HOME", "LANG", "OPENCODE_PASSWORD", "PATH", "TMPDIR", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"]);
        let (cwd, home) = (w.read("cwd"), w.read("home"));
        let root = Path::new(cwd.trim()).parent().unwrap().to_path_buf();
        assert!(root.file_name().unwrap().to_string_lossy().starts_with(PREFIX));
        assert!(Path::new(home.trim()).starts_with(&root), "HOME is inside the private folder");
        assert_eq!(w.read("cwd_entries").trim(), "", "it starts in an empty folder");
        assert_eq!(w.read("root_mode").trim(), "700");
        // The order of what was asked, and that only the first request has no password.
        let seen = w.requests();
        assert_eq!(
            seen,
            [
                "POST /api/session auth=no",
                "POST /api/session auth=yes",
                "GET /api/session/ses_1/message auth=yes",
                "POST /api/session/ses_1/prompt auth=yes",
                "POST /api/experimental/session/ses_1/wait auth=yes",
                "GET /api/session/ses_1/message auth=yes"
            ]
        );
        // The second turn is in the same session and starts no second program.
        assert_eq!(ask(&mut conv, "again").await.as_deref(), Ok("reply 2"));
        assert_eq!(w.read("pid").lines().count(), 1);
    }

    #[tokio::test]
    async fn the_whole_process_group_ends_and_the_folder_goes_when_the_last_conversation_does() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut a = w.open("m").await.unwrap();
        let mut b = w.open("m").await.unwrap();
        ask(&mut a, "x").await.unwrap();
        ask(&mut b, "y").await.unwrap();
        assert_eq!(w.read("pid").lines().count(), 1, "two conversations, one server");
        let (child, cwd) = (w.read("grandchild"), w.read("cwd"));
        assert!(alive(&child));
        drop(a);
        assert!(alive(&child), "the server stays while a conversation uses it");
        drop(b);
        assert!(gone(&child).await, "a process of the group is still there");
        assert!(!Path::new(cwd.trim()).exists() && !Path::new(cwd.trim()).parent().unwrap().exists());
    }

    #[tokio::test]
    async fn a_server_that_cannot_be_shown_to_be_contained_gets_nothing_and_is_ended() {
        // lax: it says the session does not deny everything. elsewhere: it works in another folder. open: it does not ask
        // for the password. wildcard: it listens on every address.
        for mode in ["lax", "elsewhere", "open", "wildcard"] {
            let w = World::new(mode, "");
            w.consent("opencode");
            let mut conv = w.open("m").await.unwrap();
            let r = ask(&mut conv, "PRIVATE-TEXT").await;
            assert_eq!(r, Err("opencode_unverified".into()), "{mode}");
            assert!(w.requests().iter().all(|l| !l.contains("/prompt")), "{mode}: no question was sent");
            let sent_with_password = w.requests().iter().filter(|l| l.ends_with("auth=yes")).count();
            assert_eq!(sent_with_password, if mode == "lax" || mode == "elsewhere" { 1 } else { 0 }, "{mode}: {:?}", w.requests());
            drop(conv);
            assert!(gone(&w.read("grandchild")).await, "{mode}");
        }
    }

    #[tokio::test]
    async fn a_port_that_another_process_owns_gets_nothing() {
        // The program serves from a group of its own: the port is not one of the program's group.
        let me = std::env::current_exe().unwrap();
        let extra = format!(
            "FAKE_OC_PORT=\"$5\" FAKE_OC_REC=\"$REC\" FAKE_OC_MODE= /usr/bin/perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' '{}' --exact opencode::tests::serve_fake --ignored --nocapture &\necho $! > \"$REC/impostor\"\nsleep 600",
            me.display()
        );
        let w = World::new("", &extra);
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        let r = ask(&mut conv, "x").await;
        let impostor: i32 = w.read("impostor").trim().parse().unwrap_or(0);
        if impostor > 0 {
            // SAFETY: the pid was written by the fake program of this test, which is the process to end.
            unsafe { libc::kill(impostor, libc::SIGKILL) };
        }
        assert_eq!(r, Err("opencode_unverified".into()));
        assert!(w.requests().iter().all(|l| !l.ends_with("auth=yes")), "{:?}", w.requests());
        drop(conv);
        assert!(gone(&w.read("grandchild")).await);
    }

    #[tokio::test]
    async fn a_program_that_ends_at_once_is_down_and_leaves_no_folder() {
        let w = World::new("", "exit 1");
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        assert_eq!(ask(&mut conv, "x").await, Err("opencode_down".into()));
        let cwd = w.read("cwd");
        assert!(!Path::new(cwd.trim()).exists());
        assert!(gone(&w.read("grandchild")).await, "what the program started is ended with it");
    }

    #[tokio::test]
    async fn an_answer_with_a_tool_or_without_an_end_or_with_an_error_is_never_text_and_reasoning_is_dropped() {
        let w = World::new("", "");
        w.consent("opencode");
        // One conversation per kind of answer: a refused one cannot be used again.
        for (word, want) in [("TOOL", Err("opencode_tool_refused")), ("CUT", Err("opencode_model")), ("ERR", Err("opencode_model")), ("NOREPLY", Err("opencode_model"))] {
            let mut conv = w.open("m").await.unwrap();
            let r = ask(&mut conv, &format!("please {word}")).await;
            assert_eq!(r, want.map_err(String::from), "{word}");
            assert!(!conv.alive(), "{word}");
        }
        let mut conv = w.open("m").await.unwrap();
        let r = ask(&mut conv, "REASON").await;
        assert_eq!(r.as_deref(), Ok("visible"));
        assert!(!r.unwrap().contains("secret"));
    }

    #[tokio::test]
    async fn an_older_answer_is_never_the_answer_to_the_question_that_was_asked() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        assert_eq!(ask(&mut conv, "one").await.as_deref(), Ok("reply 1"));
        // This turn's own reply never comes. The one from before is still in the session.
        assert_eq!(ask(&mut conv, "NOREPLY").await, Err("opencode_model".into()));
        // An older message that arrived after the previous snapshot, before this question.
        let mut conv = w.open("m").await.unwrap();
        // The fake's session is shared by the conversations of one server: this one starts from the same messages.
        assert_eq!(ask(&mut conv, "STALE and more").await.as_deref(), Ok("reply 3"), "the stale message is not the answer");
    }

    #[tokio::test]
    async fn a_turn_that_is_dropped_is_stopped_and_its_late_answer_is_not_the_next_one() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        drop_turn_while_waiting(&w, &mut conv).await;
        assert!(conv.interrupt().await);
        assert!(w.requests().iter().any(|l| l == INTERRUPT));
        assert!(conv.alive());
        // The late answer of the stopped question is in the session now. It is not this question's.
        assert_eq!(ask(&mut conv, "next").await.as_deref(), Ok("reply 2"));
        // Nothing to stop: no second request.
        let before = w.requests().len();
        assert!(conv.interrupt().await);
        assert_eq!(w.requests().len(), before);
        assert_cancellation_requests(&w);
    }

    #[tokio::test]
    async fn a_turn_that_is_dropped_and_not_interrupted_is_stopped_before_the_next_question() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        drop_turn_while_waiting(&w, &mut conv).await;
        assert_eq!(ask(&mut conv, "next").await.as_deref(), Ok("reply 2"));
        assert_cancellation_requests(&w);
    }

    #[tokio::test]
    async fn consent_taken_back_between_turns_ends_the_next_one_before_any_request() {
        let w = World::new("", "");
        w.consent("opencode");
        let mut conv = w.open("m").await.unwrap();
        ask(&mut conv, "one").await.unwrap();
        let before = w.requests().len();
        w.keys.0.lock().unwrap().clear();
        w.hub.forget("opencode");
        assert_eq!(ask(&mut conv, "two").await, Err("opencode_not_approved".into()));
        assert_eq!(w.requests().len(), before);
    }

    #[tokio::test]
    async fn pictures_go_only_while_the_user_says_on() {
        let w = World::new("", "");
        w.consent("opencode");
        let settings = |images: &str| crate::settings::parse(&json!({"providers": {"opencode": {"images": images}}}).to_string(), &|_| None).unwrap();
        let picture = json!([{"type": "text", "text": "what is this"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]);
        // Auto is not enough, even for a name that says it sees.
        w.hub.set(&settings("auto"));
        let mut conv = w.open("gemini-x").await.unwrap();
        assert!(!conv.sees_images());
        assert_eq!(conv.turn(picture.clone(), &mut |_| {}).await, Err("opencode_no_images".into()));
        assert!(!w.started(), "refused before anything started");
        // On, and then off again: the conversation that opened while it was on does not send one after.
        w.hub.set(&settings("on"));
        let mut conv = w.open("m").await.unwrap();
        assert!(conv.sees_images());
        w.hub.set(&settings("off"));
        assert!(!conv.sees_images());
        assert_eq!(conv.turn(picture.clone(), &mut |_| {}).await, Err("opencode_no_images".into()));
        assert!(!w.started());

        // A running session must get the approved picture, and stop receiving pictures on revocation.
        w.hub.set(&settings("on"));
        assert_eq!(conv.turn(picture.clone(), &mut |_| {}).await.as_deref(), Ok("reply 1"));
        let before = w.requests();
        assert_eq!(before.iter().filter(|line| *line == "fixture picture received").count(), 1);
        w.hub.set(&settings("off"));
        assert_eq!(conv.turn(picture, &mut |_| {}).await, Err("opencode_no_images".into()));
        assert_eq!(w.requests(), before);
    }

    #[tokio::test]
    async fn the_state_of_opencode_says_what_is_missing_and_never_starts_it() {
        let w = World::new("", "");
        let state = || w.hub.states().into_iter().find(|s| s.id == "opencode").unwrap();
        w.hub.refresh(None).await;
        let s = state();
        assert_eq!((s.state, s.approved, s.has_key, s.origin.clone(), s.tested), (crate::settings::ProviderStatus::Not(crate::settings::ProviderCode::NotApproved), false, false, None, false));
        w.consent("opencode");
        w.hub.refresh(Some("opencode")).await;
        let s = state();
        assert_eq!((s.state, s.approved, s.place), (crate::settings::ProviderStatus::Ready, true, Some(crate::settings::Where::Internet)));
        w.hub.find_opencode_with(Rc::new(|| None));
        assert_eq!(state().state, crate::settings::ProviderStatus::Not(crate::settings::ProviderCode::NotRunning));
        assert!(!w.started());
        assert!(crate::providers::table("opencode").is_none(), "no table walk reaches it");
    }

    #[test]
    fn a_model_is_a_company_and_a_name_that_cannot_hold_a_path() {
        assert_eq!(split("m"), Some(("opencode".into(), "m".into())));
        assert_eq!(split("acme/m-1.2:x/y"), Some(("acme".into(), "m-1.2:x/y".into())));
        for bad in ["", "a b", "../m", "acme/", "/m", "acme/m\n", &"x".repeat(101), "a\\b", "acme/a/../b", "acme/./m", "ac.me/m", "acme/m//x"] {
            assert_eq!(split(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_left_over_folder_of_a_robind_that_is_gone_is_swept() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let tag = std::process::id().to_string();
        let make = |name: &str, owner: &str, age: u64| {
            let dir = base.join(format!("{PREFIX}sweep-{tag}-{name}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(OWNER), owner).unwrap();
            let when = std::time::SystemTime::now() - Duration::from_secs(age);
            std::fs::File::open(&dir).unwrap().set_modified(when).unwrap();
            dir
        };
        let (gone, running, fresh, unnamed) = (make("gone", "999999", 3600), make("running", &std::process::id().to_string(), 3600), make("fresh", "999999", 5), make("nobody", "", 3600));
        let other = base.join(format!("not-{PREFIX}{tag}"));
        std::fs::create_dir_all(&other).unwrap();
        std::fs::File::open(&other).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
        sweep_old();
        let there = |p: &Path| p.exists();
        assert_eq!((there(&gone), there(&running), there(&fresh), there(&unnamed), there(&other)), (false, true, true, false, true));
        for d in [running, fresh, other] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
