//! One warm `codex app-server` (JSON-RPC over stdio) on the user's ChatGPT account. See docs/BRAINS.md.
//!
//! The process starts with the daemon and stays up. It is restarted with backoff when it dies. Each conversation is
//! its own ephemeral thread, so a screenshot is in exactly one conversation and gone when the thread is dropped.
//! The model gets no tools: every tool feature is off, sandbox read-only, approvals never, and a turn that starts any
//! item other than a message or reasoning is interrupted and fails. Server requests (approvals, tool calls) are refused.
//! Nothing content-bearing is logged: errors are short codes.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

pub const DEFAULT_MODEL: &str = "gpt-6.1-terra";
pub const DEFAULT_EFFORT: &str = "low";

/// Features off: no shell, apps, plugins, MCP, hooks, sub-agents, browser, computer use, image tools or goals. Measured
/// on 0.179: the first turn's input drops from about 22k tokens (the user's config) to about 5.4k.
const FEATURES_OFF: &[&str] = &[
    "plugins", "apps", "shell_tool", "unified_exec", "multi_agent", "goals", "image_generation", "browser_use", "computer_use",
    "in_app_browser", "model_catalog_in_context", "view_image", "tool_suggest", "sleep_tool", "collaboration_modes",
    "code_mode_host", "code_mode_interrupt", "hooks", "deferred_tool_world_state", "defer_goal_tools", "incremental_tools",
    "incremental_tools_legacy", "skill_mcp_dependency_install",
];
const CONFIG: &[&str] = &[
    "include_permissions_instructions=false",
    "include_environment_context=false",
    "include_apps_instructions=false",
    "include_collaboration_mode_instructions=false",
    "web_search=\"disabled\"",
    "skills.bundled.enabled=false",
    "cli_auth_credentials_store=\"file\"",
];
/// The ChatGPT sign-in only: an API key would bill the user's API account.
const STRIP_ENV: &[&str] = &["OPENAI_API_KEY", "CODEX_API_KEY", "OPENAI_BASE_URL"];
/// Anything else a turn starts (a command, a tool, a sub-agent, a web search) fails the turn.
const ALLOWED_ITEMS: &[&str] = &["userMessage", "agentMessage", "reasoning"];
const RPC_WAIT: Duration = Duration::from_secs(20);
/// An ended ephemeral thread stays loaded in the app-server (`thread/unsubscribe` does not unload it; measured on
/// 0.179). New conversations go to a fresh process after this many, and the old one exits when its last thread ends,
/// so no ended conversation stays in memory for long.
pub const RECYCLE_AFTER: u32 = 25;
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// `ROBIN_CODEX`, then `codex` on PATH, then the usual install places (a login item gets a bare PATH).
pub fn find_codex() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROBIN_CODEX").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    path_dirs
        .into_iter()
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into(), home.join(".local/bin")])
        .map(|d| d.join("codex"))
        .find(|p| p.is_file())
}

/// Robin's own Codex home: no user AGENTS.md, skills, plugins, MCP servers or hooks. The sign-in is the user's own
/// `auth.json`, linked (never copied, so a token refresh by either side is seen by both).
pub fn robin_home() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("HOME"))?);
    let dir = home.join("Library/Caches/Robin/codex");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let user = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    let link = dir.join("auth.json");
    let target = user.join("auth.json");
    if std::fs::read_link(&link).ok().as_deref() != Some(target.as_path()) {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link)?;
    }
    Ok(dir)
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;
/// Starts one app-server: its stdin, its stdout, and the process (None for the fake in tests).
pub type Launch = Arc<dyn Fn() -> std::io::Result<(Writer, Reader, Option<Child>)> + Send + Sync>;

/// The real launcher: `codex app-server` in Robin's Codex home.
pub fn launcher(bin: PathBuf, home: PathBuf) -> Launch {
    Arc::new(move || {
        let mut cmd = Command::new(&bin);
        cmd.arg("app-server");
        for f in FEATURES_OFF {
            cmd.args(["--disable", f]);
        }
        for c in CONFIG {
            cmd.args(["-c", c]);
        }
        let user_home = std::env::var("HOME").unwrap_or_default();
        let path = std::env::var("PATH").unwrap_or_default();
        // `codex` is a node script: node must be on PATH even under a login item's bare PATH.
        cmd.env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin:{user_home}/.local/bin:/usr/bin:/bin"))
            .env("CODEX_HOME", &home)
            .current_dir(&home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for k in STRIP_ENV {
            cmd.env_remove(k);
        }
        let mut child = cmd.spawn()?;
        let w = child.stdin.take().ok_or_else(|| std::io::Error::other("stdin"))?;
        let r = child.stdout.take().ok_or_else(|| std::io::Error::other("stdout"))?;
        Ok((Box::new(w) as Writer, Box::new(r) as Reader, Some(child)))
    })
}

/// One running app-server: requests out, responses and per-thread notifications in. The process stops when the last
/// holder (Robin's current connection, or an open thread) lets go.
struct Conn {
    out: mpsc::UnboundedSender<String>,
    _child: Option<Child>,
    /// Threads started on this process.
    started: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    threads: Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>,
    next: AtomicU64,
    alive: AtomicBool,
}

impl Conn {
    fn send(&self, v: Value) -> bool {
        self.out.send(format!("{v}\n")).is_ok()
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        if !self.send(json!({"id": id, "method": method, "params": params})) {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err("codex_down".into());
        }
        match tokio::time::timeout(RPC_WAIT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("codex_down".into()),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err("codex_timeout".into())
            }
        }
    }

    /// A request whose answer nobody waits for (interrupt, unsubscribe). Safe from `Drop`.
    fn fire(&self, method: &str, params: Value) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.send(json!({"id": id, "method": method, "params": params}));
    }
}

fn thread_of(m: &Value) -> Option<&str> {
    m["params"]["threadId"].as_str()
}

async fn read_loop(weak: Weak<Conn>, rd: Reader, owner: Weak<Inner>) {
    let mut lines = BufReader::new(rd).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        let Some(conn) = weak.upgrade() else { return };
        let Ok(m) = serde_json::from_str::<Value>(&l) else { continue };
        match (m.get("method").and_then(Value::as_str), m.get("id")) {
            // A server request (an approval, a tool call, a token refresh): Robin allows none of them.
            (Some(_), Some(rid)) => {
                conn.send(json!({"id": rid, "error": {"code": -32000, "message": "not allowed by Robin"}}));
                if let Some(t) = thread_of(&m) {
                    if let Some(tx) = conn.threads.lock().unwrap_or_else(|e| e.into_inner()).get(t) {
                        let _ = tx.send(json!({"method": "robin/refused"}));
                    }
                }
            }
            (Some(_), None) => {
                if let Some(t) = thread_of(&m) {
                    if let Some(tx) = conn.threads.lock().unwrap_or_else(|e| e.into_inner()).get(t) {
                        let _ = tx.send(m);
                    }
                }
            }
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { continue };
                if let Some(tx) = conn.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                    let r = if m.get("error").is_some() { Err("codex_error".to_string()) } else { Ok(m["result"].clone()) };
                    let _ = tx.send(r);
                }
            }
            _ => {}
        }
    }
    // Recycled and released: nothing waits on it.
    let Some(conn) = weak.upgrade() else { return };
    conn.alive.store(false, Ordering::SeqCst);
    // Dropping the senders fails every waiting call and turn.
    conn.pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    conn.threads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if let Some(inner) = owner.upgrade() {
        Codex { inner }.died(&conn);
    }
}

struct St {
    conn: Option<Arc<Conn>>,
    /// Failed starts and deaths since the last good turn: the backoff doubles with each.
    fails: u32,
    retry_at: Option<Instant>,
    last_err: String,
    launches: u32,
}

struct Inner {
    launch: Launch,
    cwd: PathBuf,
    model: String,
    effort: String,
    backoff_min: Duration,
    st: Mutex<St>,
    /// Serialises starts: concurrent callers wait for one start instead of launching several.
    starting: tokio::sync::Mutex<()>,
}

/// The warm app-server. Clones share it.
#[derive(Clone)]
pub struct Codex {
    inner: Arc<Inner>,
}

impl Codex {
    pub fn new(launch: Launch, cwd: PathBuf, model: &str, effort: &str) -> Codex {
        Self::with_backoff(launch, cwd, model, effort, Duration::from_secs(1))
    }

    pub fn with_backoff(launch: Launch, cwd: PathBuf, model: &str, effort: &str, backoff_min: Duration) -> Codex {
        let st = St { conn: None, fails: 0, retry_at: None, last_err: String::new(), launches: 0 };
        let inner = Inner {
            launch, cwd, model: model.into(), effort: effort.into(), backoff_min, st: Mutex::new(st), starting: tokio::sync::Mutex::new(()),
        };
        Codex { inner: Arc::new(inner) }
    }

    pub fn model(&self) -> &str {
        &self.inner.model
    }

    /// The effort for a caller's effort: `low` means the configured one; a caller asking for more (the Hands strong
    /// tier asks for medium) gets what it asked for.
    pub fn effort_for(&self, asked: &str) -> String {
        if asked.is_empty() || asked == "low" { self.inner.effort.clone() } else { asked.to_string() }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, St> {
        self.inner.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many times a process was launched (tests).
    pub fn launches(&self) -> u32 {
        self.st().launches
    }

    pub fn is_up(&self) -> bool {
        self.st().conn.as_ref().is_some_and(|c| c.alive.load(Ordering::SeqCst))
    }

    /// Starts the app-server in the background (daemon start).
    pub fn warm(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.conn().await {
                eprintln!("robind: codex app-server not started ({e})");
            }
        });
    }

    fn backoff(&self, fails: u32) -> Duration {
        let d = self.inner.backoff_min.saturating_mul(1u32 << fails.saturating_sub(1).min(16));
        d.min(BACKOFF_MAX.max(self.inner.backoff_min))
    }

    /// The live connection, starting the app-server if needed. Fails fast while backing off.
    async fn conn(&self) -> Result<Arc<Conn>, String> {
        let _g = self.inner.starting.lock().await;
        {
            let st = self.st();
            let fresh = |c: &&Arc<Conn>| c.alive.load(Ordering::SeqCst) && c.started.load(Ordering::SeqCst) < RECYCLE_AFTER as u64;
            if let Some(c) = st.conn.as_ref().filter(fresh) {
                return Ok(c.clone());
            }
            if st.retry_at.is_some_and(|t| Instant::now() < t) {
                return Err(st.last_err.clone());
            }
        }
        // A used-up process is let go now: it exits when its last open thread ends.
        let old = self.st().conn.take();
        let r = self.start().await;
        let mut st = self.st();
        match r {
            Ok(c) => {
                st.conn = Some(c.clone());
                st.retry_at = None;
                Ok(c)
            }
            Err(e) => {
                // A live old process keeps serving until a new one starts.
                st.conn = old.filter(|c| c.alive.load(Ordering::SeqCst));
                if let Some(c) = st.conn.clone() {
                    return Ok(c);
                }
                st.fails += 1;
                st.retry_at = Some(Instant::now() + self.backoff(st.fails));
                st.last_err = e.clone();
                Err(e)
            }
        }
    }

    async fn start(&self) -> Result<Arc<Conn>, String> {
        self.st().launches += 1;
        let (mut wr, rd, child) = (self.inner.launch)().map_err(|_| "codex_missing".to_string())?;
        let (out, mut orx) = mpsc::unbounded_channel::<String>();
        let conn = Arc::new(Conn {
            out, _child: child, started: AtomicU64::new(0), pending: Mutex::new(HashMap::new()), threads: Mutex::new(HashMap::new()), next: AtomicU64::new(1), alive: AtomicBool::new(true),
        });
        tokio::spawn(async move {
            while let Some(s) = orx.recv().await {
                if wr.write_all(s.as_bytes()).await.is_err() || wr.flush().await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(read_loop(Arc::downgrade(&conn), rd, Arc::downgrade(&self.inner)));
        let info = json!({"clientInfo": {"name": "robin", "title": "Robin", "version": env!("CARGO_PKG_VERSION")}});
        conn.call("initialize", info).await?;
        conn.send(json!({"method": "initialized"}));
        // The user's ChatGPT sign-in only, never an API key.
        let acct = conn.call("account/read", json!({})).await?;
        match acct["account"]["type"].as_str() {
            Some("chatgpt") => Ok(conn),
            None => Err("codex_signed_out".into()),
            Some(_) => Err("codex_api_key".into()),
        }
    }

    /// The process ended: forget it and start again after the backoff, so an instance stays warm.
    fn died(&self, conn: &Arc<Conn>) {
        let wait = {
            let mut st = self.st();
            if !st.conn.as_ref().is_some_and(|c| Arc::ptr_eq(c, conn)) {
                return;
            }
            st.conn = None;
            st.fails += 1;
            let wait = self.backoff(st.fails);
            st.retry_at = Some(Instant::now() + wait);
            st.last_err = "codex_down".into();
            wait
        };
        eprintln!("robind: codex app-server stopped, restarting in {} ms", wait.as_millis());
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Err(e) = me.conn().await {
                eprintln!("robind: codex app-server restart failed ({e})");
                // `conn` set a new backoff: try again after it.
                let again = me.st().retry_at.map(|t| t.saturating_duration_since(Instant::now()));
                if let Some(again) = again {
                    let me2 = me.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(again).await;
                        let _ = me2.conn().await;
                    });
                }
            }
        });
    }

    fn turn_ok(&self) {
        self.st().fails = 0;
    }

    /// A new conversation: an ephemeral thread with `system` as its only instructions.
    pub async fn thread(&self, system: &str, effort: &str) -> Result<Thread, String> {
        let conn = self.conn().await?;
        conn.started.fetch_add(1, Ordering::SeqCst);
        let params = json!({
            "model": self.inner.model, "baseInstructions": system, "approvalPolicy": "never", "sandbox": "read-only",
            "ephemeral": true, "cwd": self.inner.cwd,
        });
        let r = conn.call("thread/start", params).await?;
        let id = r["thread"]["id"].as_str().ok_or("codex_error")?.to_string();
        let (tx, rx) = mpsc::unbounded_channel();
        conn.threads.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        Ok(Thread { codex: self.clone(), conn, id, rx, effort: self.effort_for(effort) })
    }
}

/// Claude-style content blocks (text, base64 image) as app-server input. Images go inline as data URLs, so no
/// screenshot is written to disk.
pub fn input(content: &Value) -> Vec<Value> {
    let blocks = match content {
        Value::Array(a) => a.clone(),
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        _ => vec![],
    };
    blocks
        .iter()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => Some(json!({"type": "text", "text": b["text"].as_str().unwrap_or("")})),
            Some("image") => {
                let mt = b["source"]["media_type"].as_str().unwrap_or("image/jpeg");
                let data = b["source"]["data"].as_str()?;
                Some(json!({"type": "image", "url": format!("data:{mt};base64,{data}")}))
            }
            _ => None,
        })
        .collect()
}

/// A failed turn's reason as a code: the error's text is never kept.
fn error_code(turn: &Value) -> String {
    let info = turn["error"]["codexErrorInfo"].to_string().to_lowercase();
    if info.contains("usagelimit") || info.contains("ratelimit") {
        "codex_limit".into()
    } else if info.contains("unauthorized") {
        "codex_signed_out".into()
    } else {
        "model".into()
    }
}

/// Interrupts the turn unless it completed: a dropped (aborted, timed out) turn stops on the server too.
struct Interrupt<'a> {
    conn: &'a Conn,
    thread: &'a str,
    turn: String,
    armed: bool,
}

impl Drop for Interrupt<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.conn.fire("turn/interrupt", json!({"threadId": self.thread, "turnId": self.turn}));
        }
    }
}

/// One conversation. Dropping it unloads the thread.
pub struct Thread {
    codex: Codex,
    conn: Arc<Conn>,
    id: String,
    rx: mpsc::UnboundedReceiver<Value>,
    effort: String,
}

impl Thread {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Sends one user message and streams the reply text (`on(Some(text so far))`, `on(None)` before the first
    /// token). Returns the final answer.
    pub async fn turn(&mut self, input: Vec<Value>, mut on: impl FnMut(Option<&str>)) -> Result<String, String> {
        while self.rx.try_recv().is_ok() {}
        let params = json!({"threadId": self.id, "input": input, "effort": self.effort});
        let r = self.conn.call("turn/start", params).await?;
        let turn_id = r["turn"]["id"].as_str().ok_or("codex_error")?.to_string();
        let mut guard = Interrupt { conn: &self.conn, thread: &self.id, turn: turn_id.clone(), armed: true };
        let (mut text, mut done_text, mut first) = (String::new(), None::<String>, true);
        loop {
            let Some(m) = self.rx.recv().await else { return Err("codex_down".into()) };
            let p = &m["params"];
            let of_turn = p["turnId"].as_str().or(p["turn"]["id"].as_str());
            if of_turn.is_some_and(|t| t != turn_id) {
                continue;
            }
            match m["method"].as_str().unwrap_or("") {
                "robin/refused" => return Err("tool_refused".into()),
                "item/started" => {
                    let ty = p["item"]["type"].as_str().unwrap_or("");
                    if !ALLOWED_ITEMS.contains(&ty) {
                        return Err("tool_refused".into());
                    }
                    if ty == "agentMessage" {
                        text.clear();
                    }
                }
                "item/agentMessage/delta" => {
                    if first {
                        first = false;
                        on(None);
                    }
                    text.push_str(p["delta"].as_str().unwrap_or(""));
                    on(Some(&text));
                }
                "item/completed" if p["item"]["type"] == "agentMessage" => {
                    done_text = p["item"]["text"].as_str().map(str::to_string);
                }
                "turn/completed" => {
                    guard.armed = false;
                    return if p["turn"]["status"] == "completed" {
                        self.codex.turn_ok();
                        Ok(done_text.unwrap_or(text))
                    } else {
                        Err(error_code(&p["turn"]))
                    };
                }
                _ => {}
            }
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.conn.threads.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
        self.conn.fire("thread/unsubscribe", json!({"threadId": self.id}));
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A scripted app-server over an in-memory pipe. The user text picks the behaviour.
    use super::*;

    #[derive(Default)]
    pub struct Seen {
        pub methods: Vec<String>,
    }

    pub struct Fake {
        pub seen: Arc<Mutex<Seen>>,
        /// Fail this many launches before one works.
        pub fail_launches: Arc<AtomicU64>,
        pub account: &'static str,
        /// Close the pipe (the process "dies") after this many turns; 0 = never.
        pub die_after_turns: u64,
    }

    impl Fake {
        pub fn new() -> Fake {
            Fake { seen: Arc::default(), fail_launches: Arc::new(AtomicU64::new(0)), account: "chatgpt", die_after_turns: 0 }
        }

        pub fn methods(&self) -> Vec<String> {
            self.seen.lock().unwrap().methods.clone()
        }

        pub fn launch(&self) -> Launch {
            let (seen, fails, account, die) = (self.seen.clone(), self.fail_launches.clone(), self.account, self.die_after_turns);
            Arc::new(move || {
                if fails.load(Ordering::SeqCst) > 0 {
                    fails.fetch_sub(1, Ordering::SeqCst);
                    return Err(std::io::Error::other("no codex"));
                }
                let (client_w, server_r) = tokio::io::duplex(1 << 20);
                let (server_w, client_r) = tokio::io::duplex(1 << 20);
                tokio::spawn(serve(server_r, server_w, seen.clone(), account, die));
                Ok((Box::new(client_w) as Writer, Box::new(client_r) as Reader, None))
            })
        }
    }

    async fn serve(r: tokio::io::DuplexStream, mut w: tokio::io::DuplexStream, seen: Arc<Mutex<Seen>>, account: &'static str, die: u64) {
        let mut lines = BufReader::new(r).lines();
        let (mut threads, mut turns) = (0u64, 0u64);
        while let Ok(Some(l)) = lines.next_line().await {
            let m: Value = serde_json::from_str(&l).unwrap();
            let method = m["method"].as_str().unwrap_or("").to_string();
            seen.lock().unwrap().methods.push(method.clone());
            let id = m["id"].clone();
            let mut out: Vec<Value> = vec![];
            match method.as_str() {
                "initialize" => out.push(json!({"id": id, "result": {}})),
                "account/read" => {
                    let acct = if account.is_empty() { Value::Null } else { json!({"type": account}) };
                    out.push(json!({"id": id, "result": {"account": acct, "requiresOpenaiAuth": true}}));
                }
                "thread/start" => {
                    threads += 1;
                    out.push(json!({"id": id, "result": {"thread": {"id": format!("th{threads}")}}}));
                }
                "turn/start" => {
                    turns += 1;
                    let th = m["params"]["threadId"].as_str().unwrap().to_string();
                    let tu = format!("tu{turns}");
                    out.push(json!({"id": id, "result": {"turn": {"id": tu}}}));
                    let text = m["params"]["input"][0]["text"].as_str().unwrap_or("").to_string();
                    let n = |method: &str, p: Value| {
                        let mut p = p;
                        p["threadId"] = json!(th);
                        json!({"method": method, "params": p})
                    };
                    let done = |status: &str, err: Value| n("turn/completed", json!({"turn": {"id": tu, "status": status, "error": err}}));
                    match text.as_str() {
                        "hang" => {}
                        "tool" => out.push(n("item/started", json!({"turnId": tu, "item": {"type": "commandExecution"}}))),
                        "ask" => out.push(json!({"id": "srv1", "method": "item/commandExecution/requestApproval", "params": {"threadId": th}})),
                        "fail" => out.push(done("failed", json!({"message": "SECRET-CONTENT leaked", "codexErrorInfo": "other"}))),
                        t => {
                            out.push(n("item/started", json!({"turnId": tu, "item": {"type": "agentMessage"}})));
                            out.push(n("item/agentMessage/delta", json!({"turnId": tu, "delta": "re:"})));
                            out.push(n("item/agentMessage/delta", json!({"turnId": tu, "delta": t})));
                            out.push(n("item/completed", json!({"turnId": tu, "item": {"type": "agentMessage", "text": format!("re:{t}")}})));
                            out.push(done("completed", Value::Null));
                        }
                    }
                }
                _ => {
                    if !id.is_null() {
                        out.push(json!({"id": id, "result": {}}));
                    }
                }
            }
            for o in out {
                if w.write_all(format!("{o}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
            if die > 0 && turns >= die && method == "turn/start" {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;

    fn codex(f: &Fake) -> Codex {
        Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), DEFAULT_MODEL, DEFAULT_EFFORT, Duration::from_millis(40))
    }

    async fn ask(t: &mut Thread, text: &str) -> Result<String, String> {
        t.turn(vec![json!({"type": "text", "text": text})], |_| {}).await
    }

    #[tokio::test]
    async fn a_turn_streams_and_returns_the_final_text() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("sys", "low").await.unwrap();
        let mut seen = vec![];
        let r = t.turn(vec![json!({"type": "text", "text": "hi"})], |s| seen.push(s.map(str::to_string))).await;
        assert_eq!(r.unwrap(), "re:hi");
        assert_eq!(seen, vec![None, Some("re:".into()), Some("re:hi".into())]);
        assert_eq!(f.methods()[..4], ["initialize", "initialized", "account/read", "thread/start"]);
    }

    #[tokio::test]
    async fn each_conversation_is_its_own_thread_and_is_unloaded_when_dropped() {
        let f = Fake::new();
        let c = codex(&f);
        let a = c.thread("sys", "low").await.unwrap();
        let b = c.thread("sys", "low").await.unwrap();
        assert_ne!(a.id(), b.id());
        drop(a);
        drop(b);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(f.methods().iter().filter(|m| *m == "thread/unsubscribe").count(), 2);
        assert_eq!(c.launches(), 1, "one warm process serves every thread");
    }

    #[tokio::test]
    async fn a_dropped_turn_is_interrupted_on_the_server() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("sys", "low").await.unwrap();
        let r = tokio::time::timeout(Duration::from_millis(80), ask(&mut t, "hang")).await;
        assert!(r.is_err(), "still running when cancelled");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(f.methods().contains(&"turn/interrupt".to_string()));
    }

    #[tokio::test]
    async fn a_tool_or_a_server_request_fails_the_turn_and_interrupts_it() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("sys", "low").await.unwrap();
        assert_eq!(ask(&mut t, "tool").await.unwrap_err(), "tool_refused");
        let mut t = c.thread("sys", "low").await.unwrap();
        assert_eq!(ask(&mut t, "ask").await.unwrap_err(), "tool_refused");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(f.methods().iter().filter(|m| *m == "turn/interrupt").count(), 2);
    }

    #[tokio::test]
    async fn a_failed_turn_is_a_code_without_its_text() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("sys", "low").await.unwrap();
        let e = ask(&mut t, "fail").await.unwrap_err();
        assert_eq!(e, "model");
        assert!(!e.contains("SECRET"));
    }

    #[tokio::test]
    async fn signed_out_or_api_key_is_refused() {
        let mut f = Fake::new();
        f.account = "";
        assert_eq!(codex(&f).thread("s", "low").await.err().unwrap(), "codex_signed_out");
        f.account = "apiKey";
        assert_eq!(codex(&f).thread("s", "low").await.err().unwrap(), "codex_api_key");
    }

    #[tokio::test]
    async fn failed_starts_back_off_then_retry() {
        let f = Fake::new();
        f.fail_launches.store(1, Ordering::SeqCst);
        let c = codex(&f);
        assert_eq!(c.thread("s", "low").await.err().unwrap(), "codex_missing");
        // Within the backoff: no new launch, the same error at once.
        assert_eq!(c.thread("s", "low").await.err().unwrap(), "codex_missing");
        assert_eq!(c.launches(), 1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(c.thread("s", "low").await.is_ok());
        assert_eq!(c.launches(), 2);
    }

    #[tokio::test]
    async fn a_dead_process_fails_its_turn_and_is_restarted_after_the_backoff() {
        let mut f = Fake::new();
        f.die_after_turns = 1;
        let c = codex(&f);
        let mut t = c.thread("s", "low").await.unwrap();
        // The fake answers, then closes the pipe.
        let _ = ask(&mut t, "hi").await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!c.is_up());
        assert!(ask(&mut t, "again").await.is_err(), "a thread of the dead process fails");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(c.launches(), 2, "restarted on its own");
        assert!(c.is_up());
    }

    #[tokio::test]
    async fn new_conversations_move_to_a_fresh_process_after_recycle_after() {
        let f = Fake::new();
        let c = codex(&f);
        let open = c.thread("s", "low").await.unwrap();
        for _ in 1..RECYCLE_AFTER {
            drop(c.thread("s", "low").await.unwrap());
        }
        assert_eq!(c.launches(), 1);
        let mut next = c.thread("s", "low").await.unwrap();
        assert_eq!(c.launches(), 2, "a fresh process for the next conversation");
        assert_eq!(ask(&mut next, "hi").await.unwrap(), "re:hi");
        drop(open);
        assert!(c.is_up());
    }

    #[test]
    fn content_blocks_become_inline_input() {
        let c = json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}, {"type": "text", "text": "q"}]);
        assert_eq!(input(&c), vec![json!({"type": "image", "url": "data:image/png;base64,QUJD"}), json!({"type": "text", "text": "q"})]);
    }

    /// The real app-server on this Mac's ChatGPT sign-in: `cargo test -p robind -- --ignored codex_live --nocapture`.
    /// Costs a few small model calls.
    #[tokio::test]
    #[ignore]
    async fn codex_live_text_image_cancel() {
        let bin = find_codex().expect("codex CLI");
        let home = robin_home().unwrap();
        let c = Codex::new(launcher(bin, home.clone()), home, DEFAULT_MODEL, DEFAULT_EFFORT);
        let t0 = std::time::Instant::now();
        let mut t = c.thread("You answer with strict JSON only.", "low").await.expect("thread");
        let warm_ms = t0.elapsed().as_millis();
        let q = json!([{"type": "text", "text": "Is 17 a prime number? Reply {\"prime\":true|false}"}]);
        let t1 = std::time::Instant::now();
        let a = t.turn(input(&q), |_| {}).await.expect("text turn");
        println!("start+thread {warm_ms} ms, text turn {} ms: {a}", t1.elapsed().as_millis());
        assert!(a.replace(' ', "").contains("\"prime\":true"), "{a}");

        let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ink-settings.png")).unwrap();
        let b64 = crate::look::b64(&png);
        let q = json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": b64}},
            {"type": "text", "text": "In the left sidebar, which item is directly below Bluetooth? Reply {\"item\":\"<label>\"}"},
        ]);
        let mut t = c.thread("You answer with strict JSON only.", "low").await.expect("thread");
        let t2 = std::time::Instant::now();
        let a = t.turn(input(&q), |_| {}).await.expect("image turn");
        println!("image turn {} ms: {a}", t2.elapsed().as_millis());
        assert!(a.contains("Network"), "{a}");

        let mut t = c.thread("You answer in plain text.", "low").await.expect("thread");
        let long = json!([{"type": "text", "text": "Write the numbers from 1 to 600 in words, separated by commas."}]);
        let r = tokio::time::timeout(Duration::from_millis(1500), t.turn(input(&long), |_| {})).await;
        assert!(r.is_err(), "cancelled while running");
        drop(t);
        let mut t = c.thread("You answer with strict JSON only.", "low").await.expect("thread after cancel");
        let q = json!([{"type": "text", "text": "Reply {\"ok\":true}"}]);
        let t3 = std::time::Instant::now();
        let a = t.turn(input(&q), |_| {}).await.expect("turn after cancel");
        println!("turn after a cancelled one {} ms: {a}", t3.elapsed().as_millis());
        assert_eq!(c.launches(), 1, "one process throughout");
    }

    #[test]
    fn effort_low_means_the_configured_one() {
        let c = Codex::new(Fake::new().launch(), PathBuf::from("/tmp"), DEFAULT_MODEL, "minimal");
        assert_eq!(c.effort_for("low"), "minimal");
        assert_eq!(c.effort_for("medium"), "medium");
    }
}
