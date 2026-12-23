//! P4 Services: an MCP client hub.
//!
//! Servers come from `~/Robin/mcp.json` (the Claude Desktop shape). The [`Hub`] starts a server over stdio the first time
//! it is needed (newline-delimited JSON-RPC 2.0: `initialize`, `notifications/initialized`, `tools/list`, `tools/call`),
//! stops it after 10 idle minutes and restarts a dead one once per call. A call that is already sent when the server dies
//! or times out is reported as an error and never re-sent, because the tool may have run (the result is unknown).
//!
//! Nothing here logs arguments or results. Errors carry codes and the server's own error text only for JSON-RPC and tool errors,
//! which the caller shows to the model and the user, not to a log.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
pub const IDLE_STOP: Duration = Duration::from_secs(600);
pub const RESULT_CAP: usize = 8 * 1024;
/// A server that did not list its tools is asked again after this long.
const LIST_RETRY: Duration = Duration::from_secs(60);
/// Full tool entries in one planner message. Tools past it have a short description and their argument names only.
const VIEW_CAP: usize = 12 * 1024;
const SHORT_DESC: usize = 80;
const PROTOCOL_VERSION: &str = "2025-06-18";

pub fn default_config_path() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join("Robin").join("mcp.json")
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpConfig {
    pub servers: BTreeMap<String, ServerSpec>,
    /// Entries left out because they have no `command`.
    pub skipped: usize,
}

impl McpConfig {
    pub fn parse(text: &str) -> Result<McpConfig, String> {
        let v: Value = serde_json::from_str(text).map_err(|_| "config_json".to_string())?;
        let mut servers = BTreeMap::new();
        let mut skipped = 0;
        if let Some(map) = v.get("mcpServers").and_then(|m| m.as_object()) {
            for (name, s) in map {
                let Some(command) = s.get("command").and_then(|c| c.as_str()) else {
                    skipped += 1;
                    continue;
                };
                let args = s.get("args").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                let env = s
                    .get("env")
                    .and_then(|e| e.as_object())
                    .map(|e| e.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
                    .unwrap_or_default();
                servers.insert(name.clone(), ServerSpec { command: command.to_string(), args, env });
            }
        }
        Ok(McpConfig { servers, skipped })
    }

    /// A missing file is an empty config. A file that is not valid JSON is an error.
    pub fn load(path: &Path) -> Result<McpConfig, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => McpConfig::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(McpConfig::default()),
            Err(_) => Err("config_read".into()),
        }
    }
}

/// What a tool can do, for the safety policy. Anything but `Read` needs the user's OK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolRisk {
    Read,
    Write,
    Send,
    Delete,
}

impl ToolRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolRisk::Read => "read",
            ToolRisk::Write => "write",
            ToolRisk::Send => "send",
            ToolRisk::Delete => "delete",
        }
    }
}

/// What a server did so far in this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerRun {
    /// Nothing needed it yet.
    NotStarted,
    /// It listed its tools. Also after an idle stop: it starts again when needed.
    Ok,
    /// It did not start, or did not list its tools.
    Failed,
}

/// One server for the settings window. Never its command, arguments or environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState {
    pub name: String,
    pub state: ServerRun,
    /// How many tools it listed. 0 unless `state` is `Ok`.
    pub tools: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub server: String,
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub risk: ToolRisk,
}

/// `delete` or `send` when the name says so, whatever the annotations claim (a server can mislabel a tool, so the name wins over
/// `readOnlyHint`). Otherwise `read` when `readOnlyHint` is set, `delete` on `destructiveHint`, else `write`. Names are split on `_`, `-`, spaces and camelCase.
pub fn classify(name: &str, annotations: Option<&Value>) -> ToolRisk {
    let hint = |k: &str| annotations.and_then(|a| a.get(k)).and_then(|v| v.as_bool()).unwrap_or(false);
    let words = name_words(name);
    let any = |set: &[&str]| words.iter().any(|w| set.contains(&w.as_str()));
    let name_delete = any(&["delete", "remove", "trash", "destroy", "erase", "drop", "purge", "clear"]);
    let name_send = any(&["send", "post", "publish", "reply", "forward", "email", "tweet", "broadcast", "notify", "pay", "purchase", "buy", "transfer"]);
    if name_delete {
        ToolRisk::Delete
    } else if name_send {
        ToolRisk::Send
    } else if hint("readOnlyHint") {
        ToolRisk::Read
    } else if hint("destructiveHint") {
        ToolRisk::Delete
    } else {
        ToolRisk::Write
    }
}

/// The words of a tool name, lower case: `send_mail`, `send-mail` and `sendMail` are "send", "mail".
fn name_words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in name.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur).to_lowercase());
            }
        } else {
            if c.is_uppercase() && !cur.is_empty() && cur.chars().last().is_some_and(|l| l.is_lowercase()) {
                words.push(std::mem::take(&mut cur).to_lowercase());
            }
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        words.push(cur.to_lowercase());
    }
    words
}

/// The tool name says it moves money. Whole words only: a webhook payload is no payment, nor is a transferred issue.
pub fn moves_money(name: &str) -> bool {
    const READS: &[&str] = &["list", "get", "search", "find", "read", "fetch", "show", "count"];
    const THINGS: &[&str] = &[
        "issue", "issues", "repo", "repository", "ownership", "owner", "project", "file", "files", "document", "data", "call", "chat", "ticket",
        "conversation", "task", "domain",
    ];
    let w = name_words(name);
    let reads = w.first().is_some_and(|f| READS.contains(&f.as_str()));
    w.iter().enumerate().any(|(i, x)| match x.as_str() {
        "pay" | "purchase" | "buy" => true,
        "payment" | "payments" | "payout" | "payouts" | "repay" | "repayment" => !reads,
        "transfer" => !reads && !w.get(i + 1).is_some_and(|n| THINGS.contains(&n.as_str())),
        _ => false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpError {
    UnknownServer,
    /// The server could not be started or did not complete `initialize`.
    Start,
    /// No answer within the call timeout. The server was stopped. The tool may or may not have run.
    Timeout,
    /// The server closed or broke the pipe mid-call. The tool may or may not have run.
    Died,
    /// JSON-RPC error object: code and message from the server.
    Rpc(i64, String),
    /// The tool ran and reported `isError`. The text is its message.
    Tool(String),
    Protocol,
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpError::UnknownServer => write!(f, "unknown_server"),
            McpError::Start => write!(f, "start_failed"),
            McpError::Timeout => write!(f, "timeout"),
            McpError::Died => write!(f, "server_died"),
            McpError::Rpc(c, m) => write!(f, "rpc_{c}: {m}"),
            McpError::Tool(m) => write!(f, "tool_error: {m}"),
            McpError::Protocol => write!(f, "protocol"),
        }
    }
}

impl McpError {
    /// The kind alone, for the log: never the server's own text.
    fn kind(&self) -> &'static str {
        match self {
            McpError::UnknownServer => "unknown_server",
            McpError::Start => "start_failed",
            McpError::Timeout => "timeout",
            McpError::Died => "server_died",
            McpError::Rpc(..) => "rpc_error",
            McpError::Tool(_) => "tool_error",
            McpError::Protocol => "protocol",
        }
    }
}

/// The PATH a server gets: the usual tool folders, then the inherited one (a login item's has neither `npx` nor `uvx`).
fn tool_path(home: &Path, inherited: Option<std::ffi::OsString>) -> std::ffi::OsString {
    let mut path: Vec<PathBuf> = [".local/bin", ".cargo/bin", ".bun/bin"].iter().map(|d| home.join(d)).collect();
    path.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    path.extend(inherited.iter().flat_map(std::env::split_paths));
    std::env::join_paths(path).unwrap_or_else(|_| inherited.unwrap_or_default())
}

pub fn truncate_bytes(s: &str, cap: usize) -> String {
    if s.len() <= cap {
        return s.to_string();
    }
    let mut cut = cap;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s[..cut].to_string()
}

struct Conn {
    child: Child,
    /// The server's own process group, until it is killed.
    group: Option<i32>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: i64,
    last_used: Instant,
}

/// However the connection ends (stop, a cancelled call, a failed start), the server's own children end with it: `npx`
/// starts the real server as a child.
impl Drop for Conn {
    fn drop(&mut self) {
        self.kill_group();
    }
}

impl Conn {
    async fn start(spec: &ServerSpec, timeout: Duration) -> Result<Conn, McpError> {
        let mut cmd = Command::new(&spec.command);
        cmd.args(&spec.args)
            .env("PATH", tool_path(&std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(), std::env::var_os("PATH")))
            .envs(&spec.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        let mut child = cmd.spawn().map_err(|_| McpError::Start)?;
        let group = child.id().and_then(|p| i32::try_from(p).ok());
        let stdin = child.stdin.take().ok_or(McpError::Start)?;
        let stdout = child.stdout.take().ok_or(McpError::Start)?;
        let mut c = Conn { child, group, stdin, lines: BufReader::new(stdout).lines(), next_id: 1, last_used: Instant::now() };
        let init = json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": {"name": "robin", "version": env!("CARGO_PKG_VERSION")}});
        c.request("initialize", init, timeout).await.map_err(|_| McpError::Start)?;
        c.notify("notifications/initialized").await.map_err(|_| McpError::Start)?;
        Ok(c)
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    async fn send(&mut self, v: &Value) -> Result<(), McpError> {
        let mut line = v.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.map_err(|_| McpError::Died)?;
        self.stdin.flush().await.map_err(|_| McpError::Died)
    }

    async fn notify(&mut self, method: &str) -> Result<(), McpError> {
        self.send(&json!({"jsonrpc": "2.0", "method": method})).await
    }

    /// Sends a request and waits for its response. Notifications and requests from the server are skipped.
    async fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let wait = async {
            // In the time limit too: a server that stopped reading fills the pipe and would block here.
            self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
            loop {
                let line = self.lines.next_line().await.map_err(|_| McpError::Died)?.ok_or(McpError::Died)?;
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if v.get("method").is_some() || v.get("id") != Some(&json!(id)) {
                    continue;
                }
                if let Some(e) = v.get("error") {
                    return Err(McpError::Rpc(e["code"].as_i64().unwrap_or(0), e["message"].as_str().unwrap_or("").to_string()));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        };
        let r = tokio::time::timeout(timeout, wait).await.map_err(|_| McpError::Timeout)?;
        self.last_used = Instant::now();
        r
    }

    fn kill_group(&mut self) {
        if let Some(pg) = self.group.take().filter(|p| *p > 1) {
            // SAFETY: killpg only sends a signal to the group this server was started in (process_group(0)).
            unsafe {
                libc::killpg(pg, libc::SIGKILL);
            }
        }
    }

    async fn stop(mut self) {
        self.kill_group();
        let _ = self.child.kill().await;
    }
}

struct Slot {
    spec: ServerSpec,
    conn: Option<Conn>,
    starts: u32,
    /// The tools it listed, and when listing them last failed.
    tools: Option<Vec<ToolInfo>>,
    list_failed: Option<Instant>,
    /// The last try to start it failed.
    start_failed: bool,
}

/// Starts MCP servers on demand and talks to them. Cheap to clone.
#[derive(Clone)]
pub struct Hub {
    slots: Arc<BTreeMap<String, Mutex<Slot>>>,
    /// Each server as [`Hub::states`] last read it, for while its slot is locked.
    seen: Arc<std::sync::Mutex<BTreeMap<String, (ServerRun, usize)>>>,
    /// Why the file could not be used, and its entries without a `command`.
    file_error: Option<String>,
    skipped: usize,
    call_timeout: Duration,
    idle_stop: Duration,
}

impl Hub {
    pub fn new(config: McpConfig) -> Hub {
        Hub::with_timings(config, CALL_TIMEOUT, IDLE_STOP)
    }

    pub fn with_timings(config: McpConfig, call_timeout: Duration, idle_stop: Duration) -> Hub {
        let slots = config.servers.into_iter().map(|(n, spec)| (n, Mutex::new(Slot { spec, conn: None, starts: 0, tools: None, list_failed: None, start_failed: false }))).collect();
        Hub { slots: Arc::new(slots), seen: Arc::default(), file_error: None, skipped: config.skipped, call_timeout, idle_stop }
    }

    pub fn from_file(path: &Path) -> Result<Hub, String> {
        Ok(Hub::new(McpConfig::load(path)?))
    }

    /// Like [`Self::from_file`], but a file that cannot be used gives a hub without servers that knows why.
    pub fn open(path: &Path) -> Hub {
        Hub::from_file(path).unwrap_or_else(|e| Hub { file_error: Some(e), ..Hub::new(McpConfig::default()) })
    }

    /// Why `mcp.json` could not be used: "config_json" (not JSON) or "config_read".
    pub fn file_error(&self) -> Option<&str> {
        self.file_error.as_deref()
    }

    /// How many entries of `mcp.json` have no `command`.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Every server and what it did so far. Starts nothing and waits for nothing: a server that is busy, for example
    /// starting, is reported as it was the last time.
    pub fn states(&self) -> Vec<ServerState> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let one = |(name, slot): (&String, &Mutex<Slot>)| {
            if let Ok(s) = slot.try_lock() {
                let now = match &s.tools {
                    _ if s.start_failed => (ServerRun::Failed, 0),
                    Some(t) => (ServerRun::Ok, t.len()),
                    None if s.list_failed.is_some() => (ServerRun::Failed, 0),
                    None => (ServerRun::NotStarted, 0),
                };
                seen.insert(name.clone(), now);
            }
            let (state, tools) = seen.get(name).copied().unwrap_or((ServerRun::NotStarted, 0));
            ServerState { name: name.clone(), state, tools }
        };
        self.slots.iter().map(one).collect()
    }

    pub fn server_names(&self) -> Vec<String> {
        self.slots.keys().cloned().collect()
    }

    /// Makes sure the slot has a live connection. Starts it, or restarts it once if the process died.
    async fn ensure(&self, slot: &mut Slot) -> Result<(), McpError> {
        if let Some(c) = slot.conn.as_mut() {
            if c.alive() {
                return Ok(());
            }
            slot.conn = None;
        }
        let conn = Conn::start(&slot.spec, self.call_timeout).await;
        slot.start_failed = conn.is_err();
        slot.conn = Some(conn?);
        slot.starts += 1;
        Ok(())
    }

    /// Runs `f` on a live connection. A broken or timed-out connection is dropped so the next call starts fresh. So is
    /// one whose call was cancelled part way: a half-written request would garble the next one.
    async fn with_conn<T, F>(&self, server: &str, f: F) -> Result<T, McpError>
    where
        F: for<'a> FnOnce(&'a mut Conn, Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, McpError>> + Send + 'a>>,
    {
        let slot = self.slots.get(server).ok_or(McpError::UnknownServer)?;
        let mut slot = slot.lock().await;
        self.ensure(&mut slot).await?;
        let mut c = slot.conn.take().expect("ensured");
        let r = f(&mut c, self.call_timeout).await;
        if matches!(r, Err(McpError::Timeout | McpError::Died | McpError::Protocol)) {
            c.stop().await;
        } else {
            slot.conn = Some(c);
        }
        r
    }

    pub async fn list_server_tools(&self, server: &str) -> Result<Vec<ToolInfo>, McpError> {
        let name = server.to_string();
        self.with_conn(server, move |c, t| {
            Box::pin(async move {
                let mut out = Vec::new();
                let mut cursor: Option<String> = None;
                for _ in 0..20 {
                    let params = cursor.as_ref().map(|c| json!({"cursor": c})).unwrap_or_else(|| json!({}));
                    let res = c.request("tools/list", params, t).await?;
                    for tool in res["tools"].as_array().ok_or(McpError::Protocol)? {
                        let Some(n) = tool["name"].as_str() else { continue };
                        out.push(ToolInfo {
                            server: name.clone(),
                            name: n.to_string(),
                            description: tool["description"].as_str().unwrap_or("").to_string(),
                            schema: tool.get("inputSchema").cloned().unwrap_or(json!({"type": "object"})),
                            risk: classify(n, tool.get("annotations")),
                        });
                    }
                    cursor = res["nextCursor"].as_str().map(String::from);
                    if cursor.is_none() {
                        break;
                    }
                }
                Ok(out)
            })
        })
        .await
    }

    /// Tools of every configured server, and how many servers gave none because they failed to start or answer. A
    /// server that listed its tools is not asked again. One that failed is, a minute later at the earliest.
    pub async fn list_tools(&self) -> (Vec<ToolInfo>, usize) {
        let (mut all, mut failed) = (Vec::new(), 0);
        for (i, (name, slot)) in self.slots.iter().enumerate() {
            {
                let s = slot.lock().await;
                if let Some(t) = &s.tools {
                    all.extend(t.iter().cloned());
                    continue;
                }
                if s.list_failed.is_some_and(|at| at.elapsed() < LIST_RETRY) {
                    failed += 1;
                    continue;
                }
            }
            let r = self.list_server_tools(name).await;
            let mut s = slot.lock().await;
            match r {
                Ok(t) => {
                    all.extend(t.iter().cloned());
                    s.tools = Some(t);
                }
                Err(e) => {
                    eprintln!("robind: connector {} listed no tools ({})", i + 1, e.kind());
                    s.list_failed = Some(Instant::now());
                    failed += 1;
                }
            }
        }
        (all, failed)
    }

    /// Calls a tool. The result is the tool's text content cut to 8 KB.
    pub async fn call(&self, server: &str, tool: &str, args: Value) -> Result<String, McpError> {
        self.reap_idle().await;
        let tool = tool.to_string();
        self.with_conn(server, move |c, t| {
            Box::pin(async move {
                let res = c.request("tools/call", json!({"name": tool, "arguments": args}), t).await?;
                let text = res["content"]
                    .as_array()
                    .map(|parts| parts.iter().filter_map(|p| (p["type"] == "text").then(|| p["text"].as_str()).flatten()).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let text = truncate_bytes(&text, RESULT_CAP);
                if res["isError"].as_bool().unwrap_or(false) {
                    Err(McpError::Tool(text))
                } else {
                    Ok(text)
                }
            })
        })
        .await
    }

    /// Stops servers idle for longer than the idle limit. Returns how many were stopped.
    pub async fn reap_idle(&self) -> usize {
        let mut n = 0;
        for slot in self.slots.values() {
            // A busy slot is locked by its caller, so it is not idle.
            let Ok(mut s) = slot.try_lock() else { continue };
            if s.conn.as_ref().is_some_and(|c| c.last_used.elapsed() >= self.idle_stop) {
                if let Some(c) = s.conn.take() {
                    c.stop().await;
                    n += 1;
                }
            }
        }
        n
    }

    /// Reaps idle servers every `every` until the handle is aborted.
    pub fn spawn_reaper(&self, every: Duration) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                hub.reap_idle().await;
            }
        })
    }

    /// Servers with a live process right now.
    pub async fn running(&self) -> Vec<String> {
        let mut v = Vec::new();
        for (n, slot) in self.slots.iter() {
            if let Ok(mut s) = slot.try_lock() {
                if s.conn.as_mut().is_some_and(|c| c.alive()) {
                    v.push(n.clone());
                }
            } else {
                v.push(n.clone());
            }
        }
        v
    }

    /// How many times each server has been started, for audit counts.
    pub async fn start_counts(&self) -> BTreeMap<String, u32> {
        let mut m = BTreeMap::new();
        for (n, slot) in self.slots.iter() {
            m.insert(n.clone(), slot.lock().await.starts);
        }
        m
    }

    /// Stops every server: first those with no call running, which need no wait.
    pub async fn shutdown(&self) {
        for slot in self.slots.values() {
            if let Some(c) = slot.try_lock().ok().and_then(|mut s| s.conn.take()) {
                c.stop().await;
            }
        }
        for slot in self.slots.values() {
            if let Some(c) = slot.lock().await.conn.take() {
                c.stop().await;
            }
        }
    }
}

/// How many `$ref`s inside each other [`slim`] follows.
const MAX_REFS: usize = 4;

/// A schema as the planner needs it: property names, types, enums and what is required, without the prose. Local
/// `$ref`s are replaced by what they point at.
fn slim(schema: &Value) -> Value {
    slim_in(schema, schema, &mut vec![])
}

/// `refs`: the `$ref`s being followed. One inside itself, or one too deep, ends as `{}`.
fn slim_in<'a>(root: &'a Value, schema: &'a Value, refs: &mut Vec<&'a str>) -> Value {
    let Some(o) = schema.as_object() else { return schema.clone() };
    let mut out = serde_json::Map::new();
    if let Some(r) = o.get("$ref").and_then(Value::as_str) {
        if let Some(target) = r.strip_prefix('#').and_then(|p| root.pointer(p)).filter(|_| refs.len() < MAX_REFS && !refs.contains(&r)) {
            refs.push(r);
            if let Value::Object(t) = slim_in(root, target, refs) {
                out = t;
            }
            refs.pop();
        }
    }
    for (k, v) in o {
        let v = match k.as_str() {
            "type" | "enum" | "const" | "required" => v.clone(),
            "items" => slim_in(root, v, refs),
            "properties" => Value::Object(v.as_object().into_iter().flatten().map(|(n, p)| (n.clone(), slim_in(root, p, refs))).collect()),
            "anyOf" | "oneOf" | "allOf" => Value::Array(v.as_array().into_iter().flatten().map(|x| slim_in(root, x, refs)).collect()),
            _ => continue,
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

/// A slim schema cut to what a call cannot do without: the required arguments with their types, and the names of the
/// others under `optional`.
fn brief(slim: &Value) -> Value {
    let Some(o) = slim.as_object() else { return slim.clone() };
    let required: Vec<&str> = o.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let mut out = serde_json::Map::new();
    for (k, v) in o {
        let v = match k.as_str() {
            "type" | "const" | "required" => v.clone(),
            "enum" if !o.contains_key("type") => v.clone(),
            "items" => brief(v),
            "anyOf" | "oneOf" | "allOf" => Value::Array(v.as_array().into_iter().flatten().map(brief).collect()),
            "properties" => {
                let (need, rest): (Vec<_>, Vec<_>) = v.as_object().into_iter().flatten().partition(|(n, _)| required.contains(&n.as_str()));
                if !rest.is_empty() {
                    out.insert("optional".into(), rest.into_iter().map(|(n, _)| n.as_str()).collect());
                }
                if need.is_empty() {
                    continue;
                }
                Value::Object(need.into_iter().map(|(n, p)| (n.clone(), brief(p))).collect())
            }
            _ => continue,
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

/// Lower-case words of `text` for [`relevance`], without a plural "s" and without the short and common ones.
fn topic_words(text: &str) -> std::collections::HashSet<String> {
    const COMMON: &[&str] = &["the", "and", "for", "with", "from", "that", "thi", "you", "please", "robin", "can", "into", "all", "tool"];
    name_words(text).into_iter().map(|w| w.strip_suffix('s').map(str::to_string).unwrap_or(w)).filter(|w| w.chars().count() > 2 && !COMMON.contains(&w.as_str())).collect()
}

/// How well a tool fits the goal: its server counts most, then its name, then its description.
fn relevance(t: &ToolInfo, goal: &std::collections::HashSet<String>) -> usize {
    let hits = |s: &str| topic_words(s).intersection(goal).count();
    if goal.is_empty() {
        return 0;
    }
    8 * hits(&t.server) + 4 * hits(&t.name) + hits(&t.description).min(3)
}

/// The tool list as the planner sees it: name, description and schema, each trimmed. Every plan carries it, so only
/// [`VIEW_CAP`] of it is in full, for the tools that fit `goal` best. The others have a short description and their
/// [`brief`] schema.
pub fn planner_view(tools: &[ToolInfo], desc_cap: usize, goal: &str) -> Value {
    let goal = topic_words(goal);
    let mut order: Vec<usize> = (0..tools.len()).collect();
    order.sort_by_cached_key(|&i| std::cmp::Reverse(relevance(&tools[i], &goal)));
    let mut size = 0;
    let mut view = vec![Value::Null; tools.len()];
    for i in order {
        let t = &tools[i];
        let entry = |cap: usize, schema: Value| json!({"server": t.server, "name": t.name, "description": truncate_bytes(&t.description, cap), "risk": t.risk.as_str(), "schema": schema});
        let schema = slim(&t.schema);
        let short = brief(&schema);
        let full = entry(desc_cap, schema);
        let len = full.to_string().len();
        view[i] = if size + len <= VIEW_CAP {
            size += len;
            full
        } else {
            entry(desc_cap.min(SHORT_DESC), short)
        };
    }
    Value::Array(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_config(count_file: Option<&Path>) -> McpConfig {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_mcp.py");
        let mut env = BTreeMap::new();
        if let Some(p) = count_file {
            env.insert("FAKE_MCP_STARTS".to_string(), p.display().to_string());
        }
        let mut servers = BTreeMap::new();
        servers.insert("fake".to_string(), ServerSpec { command: "python3".into(), args: vec![script.into()], env });
        McpConfig { servers, skipped: 0 }
    }

    fn starts(p: &Path) -> usize {
        std::fs::read_to_string(p).map(|s| s.lines().count()).unwrap_or(0)
    }

    #[test]
    fn config_shape_and_missing_file() {
        let c = McpConfig::parse(r#"{"mcpServers":{"gh":{"command":"npx","args":["-y","x"],"env":{"T":"1"}},"bad":{"args":[]}}}"#).unwrap();
        assert_eq!(c.servers.len(), 1);
        assert_eq!(c.servers["gh"], ServerSpec { command: "npx".into(), args: vec!["-y".into(), "x".into()], env: [("T".to_string(), "1".to_string())].into() });
        assert!(McpConfig::parse("not json").is_err());
        assert!(McpConfig::parse("{}").unwrap().servers.is_empty());
        let d = tempfile::tempdir().unwrap();
        assert!(McpConfig::load(&d.path().join("none.json")).unwrap().servers.is_empty());
    }

    #[test]
    fn the_shipped_example_parses_and_holds_no_secrets() {
        let text = include_str!("../../../docs/mcp.example.json");
        let c = McpConfig::parse(text).unwrap();
        for n in ["mail", "calendar", "slack", "github"] {
            assert!(c.servers.contains_key(n), "{n}");
        }
        assert!(!text.contains("xoxb-") && !text.contains("ghp_"), "placeholders only");
    }

    #[test]
    fn risk_classes() {
        let ro = json!({"readOnlyHint": true});
        assert_eq!(classify("search_issues", Some(&ro)), ToolRisk::Read);
        assert_eq!(classify("delete_everything", Some(&ro)), ToolRisk::Delete, "a delete word in the name beats readOnlyHint");
        assert_eq!(classify("send_message", Some(&ro)), ToolRisk::Send, "a send word in the name beats readOnlyHint");
        assert_eq!(classify("pay_invoice", Some(&ro)), ToolRisk::Send);
        assert_eq!(classify("get_thing", Some(&json!({"readOnlyHint": true, "destructiveHint": true}))), ToolRisk::Read);
        assert_eq!(classify("create_issue", None), ToolRisk::Write);
        assert_eq!(classify("send_message", None), ToolRisk::Send);
        assert_eq!(classify("sendEmail", None), ToolRisk::Send);
        assert_eq!(classify("slack-post-message", None), ToolRisk::Send);
        assert_eq!(classify("delete_file", None), ToolRisk::Delete);
        assert_eq!(classify("removeLabel", None), ToolRisk::Delete);
        assert_eq!(classify("list_things", None), ToolRisk::Write, "no hint means not read");
        assert_eq!(classify("update_thing", Some(&json!({"destructiveHint": true}))), ToolRisk::Delete);
        assert_eq!(classify("resend_nothing", None), ToolRisk::Write, "words, not substrings");
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let s = "é".repeat(10);
        assert_eq!(truncate_bytes(&s, 5), "éé");
        assert_eq!(truncate_bytes("abc", 8), "abc");
    }

    #[tokio::test]
    async fn lists_tools_with_risk_after_a_lazy_start() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let hub = Hub::new(fake_config(Some(&cf)));
        assert!(hub.running().await.is_empty());
        assert_eq!(starts(&cf), 0, "nothing starts until used");
        let (tools, failed) = hub.list_tools().await;
        assert_eq!(failed, 0);
        let by = |n: &str| tools.iter().find(|t| t.name == n).unwrap();
        assert_eq!(by("read_note").risk, ToolRisk::Read);
        assert_eq!(by("send_mail").risk, ToolRisk::Send);
        assert_eq!(by("delete_file").risk, ToolRisk::Delete);
        assert_eq!(by("create_item").risk, ToolRisk::Write);
        assert_eq!(by("echo").server, "fake");
        assert_eq!(by("echo").schema["type"], "object");
        assert_eq!(hub.running().await, vec!["fake"]);
        assert_eq!(starts(&cf), 1);
        let v = planner_view(&tools, 20, "");
        assert_eq!(v.as_array().unwrap().len(), tools.len());
    }

    #[tokio::test]
    async fn calls_return_text_and_big_results_are_cut() {
        let hub = Hub::new(fake_config(None));
        assert_eq!(hub.call("fake", "echo", json!({"text": "hello"})).await.unwrap(), "echo: hello");
        let big = hub.call("fake", "big", json!({})).await.unwrap();
        assert_eq!(big.len(), RESULT_CAP);
        assert_eq!(hub.call("fake", "two_parts", json!({})).await.unwrap(), "one\ntwo");
        assert_eq!(hub.call("nope", "echo", json!({})).await, Err(McpError::UnknownServer));
        match hub.call("fake", "fail", json!({})).await {
            Err(McpError::Tool(m)) => assert_eq!(m, "it broke"),
            other => panic!("{other:?}"),
        }
        match hub.call("fake", "no_such_tool", json!({})).await {
            Err(McpError::Rpc(code, _)) => assert_eq!(code, -32601),
            other => panic!("{other:?}"),
        }
        // The same process served all of that.
        assert_eq!(hub.start_counts().await["fake"], 1);
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn a_slow_call_times_out_and_the_next_call_works() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let hub = Hub::with_timings(fake_config(Some(&cf)), Duration::from_millis(1500), IDLE_STOP);
        assert_eq!(hub.call("fake", "sleep", json!({"secs": 3})).await, Err(McpError::Timeout));
        assert!(hub.running().await.is_empty(), "a server that timed out is stopped");
        assert_eq!(hub.call("fake", "echo", json!({"text": "again"})).await.unwrap(), "echo: again");
        assert_eq!(starts(&cf), 2);
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn a_dead_server_is_restarted_once_on_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let hub = Hub::new(fake_config(Some(&cf)));
        assert_eq!(hub.call("fake", "echo", json!({"text": "a"})).await.unwrap(), "echo: a");
        // The server exits right after answering, so the next call finds it dead and restarts it.
        assert_eq!(hub.call("fake", "exit_after_reply", json!({})).await.unwrap(), "bye");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(hub.call("fake", "echo", json!({"text": "b"})).await.unwrap(), "echo: b");
        assert_eq!(starts(&cf), 2);
        // Dying mid-call is reported and the call is not re-sent. The next call restarts.
        assert_eq!(hub.call("fake", "die_mid_call", json!({})).await, Err(McpError::Died));
        assert_eq!(hub.call("fake", "echo", json!({"text": "c"})).await.unwrap(), "echo: c");
        assert_eq!(starts(&cf), 3);
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn idle_servers_are_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let hub = Hub::with_timings(fake_config(Some(&cf)), CALL_TIMEOUT, Duration::from_millis(100));
        hub.call("fake", "echo", json!({"text": "x"})).await.unwrap();
        assert_eq!(hub.reap_idle().await, 0, "just used");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(hub.reap_idle().await, 1);
        assert!(hub.running().await.is_empty());
        hub.call("fake", "echo", json!({"text": "y"})).await.unwrap();
        assert_eq!(starts(&cf), 2);
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn a_server_that_will_not_start_is_an_error_not_a_hang() {
        let mut servers = BTreeMap::new();
        servers.insert("ghost".to_string(), ServerSpec { command: "/nonexistent/robin-mcp".into(), ..Default::default() });
        let hub = Hub::new(McpConfig { servers, skipped: 0 });
        assert_eq!(hub.call("ghost", "x", json!({})).await, Err(McpError::Start));
    }

    #[tokio::test]
    async fn one_failed_server_is_counted_and_the_others_keep_their_tools() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let mut config = fake_config(Some(&cf));
        config.servers.insert("ghost".to_string(), ServerSpec { command: "/nonexistent/robin-mcp".into(), ..Default::default() });
        let hub = Hub::new(config);
        let (tools, failed) = hub.list_tools().await;
        assert!(!tools.is_empty() && tools.iter().all(|t| t.server == "fake"));
        assert_eq!(failed, 1);
        hub.shutdown().await;
        // Asking again keeps what is known and does not start the good server for it.
        assert_eq!(hub.list_tools().await, (tools, 1));
        assert_eq!(starts(&cf), 1);
    }

    fn state(name: &str, state: ServerRun, tools: usize) -> ServerState {
        ServerState { name: name.into(), state, tools }
    }

    #[tokio::test]
    async fn states_say_what_each_server_did_and_start_none() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let mut config = fake_config(Some(&cf));
        config.servers.insert("ghost".to_string(), ServerSpec { command: "/nonexistent/robin-mcp".into(), ..Default::default() });
        let hub = Hub::with_timings(config, CALL_TIMEOUT, Duration::ZERO);
        assert_eq!(hub.states(), vec![state("fake", ServerRun::NotStarted, 0), state("ghost", ServerRun::NotStarted, 0)]);
        assert_eq!(starts(&cf), 0);
        let (tools, _) = hub.list_tools().await;
        let want = vec![state("fake", ServerRun::Ok, tools.len()), state("ghost", ServerRun::Failed, 0)];
        assert_eq!(hub.states(), want);
        // Stopped because it was idle: still a server that works.
        assert_eq!(hub.reap_idle().await, 1);
        assert_eq!(hub.states(), want);
        assert_eq!(starts(&cf), 1);
    }

    #[tokio::test]
    async fn a_busy_server_keeps_its_last_state() {
        let hub = Hub::new(fake_config(None));
        hub.list_tools().await;
        let known = hub.states();
        assert_eq!(known[0].state, ServerRun::Ok);
        let call = hub.call("fake", "sleep", json!({"secs": 20}));
        tokio::pin!(call);
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut call).await.is_err());
        assert!(hub.slots["fake"].try_lock().is_err(), "the call holds it");
        assert_eq!(hub.states(), known);
    }

    #[tokio::test]
    async fn a_server_that_no_longer_starts_is_failed_until_it_does() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("python");
        let mut config = fake_config(None);
        let spec = config.servers.get_mut("fake").unwrap();
        let real = std::mem::replace(&mut spec.command, link.to_string_lossy().into_owned());
        let script = |body: &str| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&link, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&link, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script(&format!("exec {real} \"$@\""));
        let hub = Hub::new(config);
        let n = hub.list_tools().await.0.len();
        hub.shutdown().await;
        script("exit 1");
        assert_eq!(hub.call("fake", "echo", json!({})).await, Err(McpError::Start));
        assert_eq!(hub.states(), vec![state("fake", ServerRun::Failed, 0)]);
        script(&format!("exec {real} \"$@\""));
        hub.call("fake", "echo", json!({"text": "a"})).await.unwrap();
        assert_eq!(hub.states(), vec![state("fake", ServerRun::Ok, n)]);
        hub.shutdown().await;
    }

    #[test]
    fn the_hub_knows_what_is_wrong_with_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mcp.json");
        assert_eq!((Hub::open(&p).file_error(), Hub::open(&p).skipped()), (None, 0), "no file: nothing is wrong");
        std::fs::write(&p, r#"{"mcpServers": {"a": {"command": "x"}, "b": {"url": "https://example.com"}, "c": {"command": 1}}}"#).unwrap();
        let hub = Hub::open(&p);
        assert_eq!((hub.file_error(), hub.skipped(), hub.server_names()), (None, 2, vec!["a".to_string()]));
        std::fs::write(&p, r#"{"mcpServers": {"a": "#).unwrap();
        let hub = Hub::open(&p);
        assert_eq!((hub.file_error(), hub.states()), (Some("config_json"), vec![]));
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        assert_eq!(Hub::open(&p).file_error(), Some("config_read"));
    }

    #[tokio::test]
    async fn a_server_gets_the_usual_tool_folders_on_its_path_unless_it_names_one() {
        assert_eq!(
            tool_path(Path::new("/Users/x"), Some("/usr/bin:/bin".into())),
            "/Users/x/.local/bin:/Users/x/.cargo/bin:/Users/x/.bun/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
        );
        let hub = Hub::new(fake_config(None));
        assert!(hub.call("fake", "path", json!({})).await.unwrap().contains("/.local/bin:"));
        let mut config = fake_config(None);
        config.servers.get_mut("fake").unwrap().env.insert("PATH".into(), "/usr/bin:/bin".into());
        assert_eq!(Hub::new(config).call("fake", "path", json!({})).await.unwrap(), "/usr/bin:/bin");
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    async fn gone(pid: i32) -> bool {
        for _ in 0..40 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_servers_own_children_end_with_it() {
        let hub = Hub::new(fake_config(None));
        let child: i32 = hub.call("fake", "spawn_child", json!({})).await.unwrap().parse().unwrap();
        assert!(alive(child));
        hub.shutdown().await;
        assert!(gone(child).await, "stopped");
        // A hub dropped without a shutdown takes them along too.
        let hub = Hub::new(fake_config(None));
        let child: i32 = hub.call("fake", "spawn_child", json!({})).await.unwrap().parse().unwrap();
        drop(hub);
        assert!(gone(child).await, "dropped");
    }

    #[tokio::test]
    async fn a_server_that_stops_reading_times_out() {
        let hub = Hub::with_timings(fake_config(None), Duration::from_millis(2000), IDLE_STOP);
        hub.call("fake", "stop_reading", json!({})).await.unwrap();
        // More than a pipe holds.
        let r = tokio::time::timeout(Duration::from_secs(5), hub.call("fake", "echo", json!({"text": "x".repeat(1 << 20)}))).await;
        assert_eq!(r.expect("the call ends by itself"), Err(McpError::Timeout));
    }

    #[tokio::test]
    async fn a_cancelled_call_does_not_leave_its_connection_to_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let cf = dir.path().join("starts");
        let hub = Hub::new(fake_config(Some(&cf)));
        hub.call("fake", "echo", json!({"text": "a"})).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), hub.call("fake", "sleep", json!({"secs": 20}))).await.is_err());
        let r = tokio::time::timeout(Duration::from_secs(5), hub.call("fake", "echo", json!({"text": "b"}))).await;
        assert_eq!(r.expect("not behind the cancelled call").unwrap(), "echo: b");
        assert_eq!(starts(&cf), 2);
        hub.shutdown().await;
    }

    #[test]
    fn the_planner_view_drops_schema_prose_and_has_a_total_cap() {
        let tool = |n: usize| ToolInfo {
            server: "s".into(),
            name: format!("tool_{n}"),
            description: "d".repeat(500),
            schema: json!({"type": "object", "title": "T", "required": ["description"], "properties": {
                "description": {"type": "string", "description": "y".repeat(3000), "examples": ["z"]},
                "state": {"enum": ["open", "closed"], "default": "open"},
                "labels": {"type": "array", "items": {"type": "string", "title": "L"}},
            }}),
            risk: ToolRisk::Write,
        };
        assert_eq!(
            planner_view(&[tool(0)], 300, "")[0]["schema"],
            json!({"type": "object", "required": ["description"], "properties": {
                "description": {"type": "string"}, "state": {"enum": ["open", "closed"]}, "labels": {"type": "array", "items": {"type": "string"}},
            }})
        );
        let v = planner_view(&(0..100).map(tool).collect::<Vec<_>>(), 300, "");
        let last = &v[99];
        assert_eq!((last["name"].as_str(), last["risk"].as_str()), (Some("tool_99"), Some("write")), "every tool is still named");
        assert_eq!(last["schema"], json!({"type": "object", "required": ["description"], "properties": {"description": {"type": "string"}}, "optional": ["labels", "state"]}));
        assert_eq!(last["description"].as_str().unwrap().len(), SHORT_DESC);
        assert!(v.to_string().len() < 40_000, "{}", v.to_string().len());
    }

    #[test]
    fn the_tools_that_fit_the_goal_keep_their_full_schema() {
        let tool = |server: &str, name: &str| ToolInfo {
            server: server.into(),
            name: name.into(),
            description: "d".repeat(300),
            schema: json!({"type": "object", "required": ["channel_id"], "properties": {"channel_id": {"type": "string"}, "text": {"type": "string"}}}),
            risk: ToolRisk::Write,
        };
        let mut tools: Vec<ToolInfo> = (0..60).map(|n| tool("github", &format!("tool_{n}"))).collect();
        tools.push(tool("slack", "post_message"));
        let props = |goal: &str| planner_view(&tools, 300, goal)[60]["schema"]["properties"].as_object().unwrap().len();
        assert_eq!(props("open the repo on github"), 1, "past the cap: what is required");
        assert_eq!(props("post the summary to the team channel on Slack"), 2);
        assert_eq!(planner_view(&tools, 300, "slack")[0]["name"], "tool_0", "the order stays");
    }

    #[test]
    fn a_referenced_argument_keeps_its_fields() {
        let s = json!({
            "type": "object", "required": ["issue"],
            "properties": {"issue": {"$ref": "#/$defs/Issue", "description": "x"}, "far": {"$ref": "https://example.com/x"}},
            "$defs": {"Issue": {"type": "object", "title": "Issue", "required": ["title"], "properties": {
                "title": {"type": "string"}, "state": {"$ref": "#/$defs/State"}, "parent": {"$ref": "#/$defs/Issue"},
            }}, "State": {"enum": ["open", "closed"]}},
        });
        assert_eq!(slim(&s), json!({"type": "object", "required": ["issue"], "properties": {
            "issue": {"type": "object", "required": ["title"], "properties": {"title": {"type": "string"}, "state": {"enum": ["open", "closed"]}, "parent": {}}},
            "far": {},
        }}));
        assert_eq!(brief(&slim(&s))["properties"]["issue"]["properties"], json!({"title": {"type": "string"}}));
    }

    #[test]
    fn only_a_tool_that_pays_moves_money() {
        for n in ["pay_invoice", "send_payment", "createPayment", "buy", "transfer_funds", "create-transfer", "make.purchase", "create_payout", "createPayout"] {
            assert!(moves_money(n), "{n}");
        }
        for n in ["list_payments", "get_payment", "get_webhook_payload", "transfer_issue", "transferRepository", "list_transfers", "payroll_report", "list_payouts"] {
            assert!(!moves_money(n), "{n}");
        }
    }

    #[tokio::test]
    async fn the_handshake_is_complete_before_tools_list() {
        // The fake rejects tools/list unless notifications/initialized came first.
        let hub = Hub::new(fake_config(None));
        assert!(!hub.list_server_tools("fake").await.unwrap().is_empty());
        hub.shutdown().await;
    }
}
