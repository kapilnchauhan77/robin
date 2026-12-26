//! One warm `codex app-server` (JSON-RPC over stdio) on the user's ChatGPT account. See docs/BRAINS.md.
//!
//! The process starts with the daemon and stays up. It is restarted with backoff when it dies. Each conversation is
//! its own ephemeral thread, so a screenshot is in exactly one conversation and gone when the thread is dropped.
//! The model gets no tools: every tool feature is off, sandbox read-only, approvals never, and a turn that starts any
//! item other than a message or reasoning is interrupted and fails. Server requests (approvals, tool calls) are refused.
//! Nothing content-bearing is logged: errors are short codes.
use crate::agents::Group;
use crate::brain::Tokens;
use crate::sign_in::RunEnv;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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

/// Features off: no shell, shell snapshots, exec, apps, plugins, MCP, hooks, sub-agents, browser, computer use, image
/// tools or goals. Written to the `config.toml` in Robin's Codex home: `--disable` flags did not stop the shell
/// snapshot (which saved the user's environment to disk), and `unified_exec` stays on in 0.179 whatever is set, so
/// the shell tool that uses it is off. Measured on 0.179: the first turn's input drops from about 22k tokens (the
/// user's config) to about 5.4k.
const FEATURES_OFF: &[&str] = &[
    "plugins", "apps", "shell_tool", "shell_snapshot", "unified_exec", "unified_exec_tty", "write_stdin_approval",
    "command_sessions_world_state", "multi_agent", "goals", "image_generation", "browser_use", "browser_use_external",
    "browser_use_full_cdp_access", "computer_use", "in_app_browser", "in_app_local_automation", "model_catalog_in_context",
    "view_image", "tool_suggest", "sleep_tool", "collaboration_modes", "code_mode_host", "code_mode_interrupt", "hooks",
    "deferred_tool_world_state", "defer_goal_tools", "incremental_tools", "incremental_tools_legacy",
    "skill_mcp_dependency_install", "tool_call_mcp_elicitation", "remote_plugin", "workspace_dependencies",
    "external_agent_memory_import", "daemon_auto_start",
];
/// Top-level settings of the same `config.toml` (TOML, dotted keys allowed).
const CONFIG: &[&str] = &[
    "include_permissions_instructions = false",
    "include_environment_context = false",
    "include_apps_instructions = false",
    "include_collaboration_mode_instructions = false",
    "web_search = \"disabled\"",
    "skills.bundled.enabled = false",
    "cli_auth_credentials_store = \"file\"",
];
/// Items a turn may start: messages, reasoning, a proposed plan (text) and a context compaction. Anything else (a
/// command, a file change, an MCP or other tool call, a sub-agent, a web search, an image) fails the turn.
const ALLOWED_ITEMS: &[&str] = &["userMessage", "agentMessage", "reasoning", "plan", "contextCompaction"];
/// Well below every caller's timeout (Look 20 s, Hands 30 s, the monitor's own), so a failed Codex call still leaves
/// time for the Claude retry.
const RPC_WAIT: Duration = Duration::from_secs(5);
/// Launch, `initialize` and the account check together.
const START_WAIT: Duration = Duration::from_secs(4);
/// Opening a conversation: waiting for a start in progress, the start, then `thread/start`.
const OPEN_WAIT: Duration = Duration::from_secs(6);
/// After a turn fails on the sign-in or the usage limit, new conversations use Claude for this many times the minimum
/// backoff (5 min).
const PAUSE_FACTOR: u32 = 300;
/// The same after a turn that gave no text in time (1 min).
const STALL_PAUSE_FACTOR: u32 = 60;
/// How long a turn may run before its first text. Well above the slowest measured warm turn (3.9 s at low effort),
/// and short enough that Claude can still answer within the caller's timeout. Turn and item events arrive at once
/// even when the model is stuck, so they do not count.
const FIRST_TEXT_WAIT: Duration = Duration::from_secs(10);
/// The same for a turn that asks for more than low effort (lessons, the Hands strong tier): it thinks longer first.
const FIRST_TEXT_WAIT_MORE: Duration = Duration::from_secs(20);
/// An ended ephemeral thread stays loaded in the app-server (`thread/unsubscribe` does not unload it; measured on
/// 0.179). New conversations go to a fresh process after this many, and the old one exits when its last thread ends,
/// so no ended conversation stays in memory for long.
pub const RECYCLE_AFTER: u32 = 25;
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// The one that is set (`ROBIN_CODEX`, then `codex_path` in settings.json), then `codex` on PATH, then the usual
/// install places (a login item gets a bare PATH).
pub fn find_codex() -> Option<PathBuf> {
    if let Some(p) = crate::brain::set_program(crate::settings::Ai::Codex) {
        return p;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    path_dirs
        .into_iter()
        .chain(["/opt/homebrew/bin".into(), "/usr/local/bin".into(), home.join(".local/bin")])
        .map(|d| d.join("codex"))
        .find(|p| p.is_file())
}

/// Robin's own Codex home: no user AGENTS.md, skills, plugins, MCP servers or hooks. Robin's `config.toml` turns every
/// tool feature off. The directory is 0700 and every file in it 0600 (the app-server also runs with umask 077).
pub fn robin_home() -> std::io::Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("HOME"))?);
    let dir = home.join(HOME_DIR);
    set_up(&dir)?;
    Ok(dir)
}

const HOME_DIR: &str = "Library/Caches/Robin/codex";

fn set_up(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    lock_down(dir)?;
    write_private(&dir.join("config.toml"), &config_toml())
}

/// Robin's Codex home under `user_home`, ready for the history shim's app-server when robind never set it up or its
/// cache was cleared. robind may be running on it, so a home and a link that are there stay as they are. `auth`: the
/// user's sign-in. Errors are codes, as in [`link_auth`].
pub fn ready_home(user_home: &Path, auth: &Path) -> Result<(), String> {
    let dir = user_home.join(HOME_DIR);
    if std::fs::read_to_string(dir.join("config.toml")).ok() != Some(config_toml()) {
        set_up(&dir).map_err(|_| "codex_home".to_string())?;
    }
    let link = dir.join("auth.json");
    if link.is_symlink() {
        return Ok(());
    }
    link_auth(&link, auth)
}

/// Robin's `config.toml`.
pub fn config_toml() -> String {
    let mut s = String::from("# Written by Robin on every start: no tools, no shell, no snapshots. See docs/BRAINS.md.\n");
    for c in CONFIG {
        s += c;
        s.push('\n');
    }
    s += "\n[features]\n";
    for f in FEATURES_OFF {
        s += &format!("{f} = false\n");
    }
    s
}

/// Directories 0700, files 0600, all the way down. Symlinks (the sign-in) are left alone.
fn lock_down(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    for e in std::fs::read_dir(dir)?.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            lock_down(&e.path())?;
        } else if ft.is_file() {
            std::fs::set_permissions(e.path(), std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(text.as_bytes())
}

/// The user's own sign-in: `$CODEX_HOME/auth.json`, else `~/.codex/auth.json`.
pub fn user_auth() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex")).join("auth.json")
}

/// Robin's `auth.json` is a link to the user's own, so a token refresh by either side is seen by both. A real file
/// there means the link was replaced (Codex wrote its own copy): the two sign-ins may have split. It is left as it is,
/// Codex counts as unavailable (`codex_auth_split`) and Claude answers until the user signs in again. Then the user's
/// file is the newer one, and the copy moves aside in Robin's folder. Neither file is read, and none is deleted.
/// Robin never writes to the user's Codex home.
pub fn link_auth(link: &Path, target: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(link) {
        Ok(m) if m.file_type().is_symlink() => {
            if std::fs::read_link(link).ok().as_deref() == Some(target) {
                return Ok(());
            }
            // Removing a symlink never touches the file it points to.
            std::fs::remove_file(link).map_err(|_| "codex_home".to_string())?;
        }
        Ok(own) => {
            let signed_in_since = matches!((std::fs::metadata(target).and_then(|m| m.modified()), own.modified()), (Ok(user), Ok(own)) if user > own);
            if !(own.is_file() && signed_in_since) {
                return Err("codex_auth_split".into());
            }
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
            std::fs::rename(link, link.with_file_name(format!("auth.json.old-{t}"))).map_err(|_| "codex_home".to_string())?;
        }
        Err(_) => {}
    }
    std::os::unix::fs::symlink(target, link).map_err(|_| "codex_home".to_string())
}

/// The PATH `codex` gets. It is a node script: node is next to it or in the usual places, even under a login item's bare
/// PATH.
fn codex_path(bin: &Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let dir = bin.parent().map(|d| d.display().to_string()).unwrap_or_default();
    format!("{dir}:/opt/homebrew/bin:/usr/local/bin:{home}/.local/bin:/usr/bin:/bin")
}

/// What `codex login` and `codex login status` get: the app-server's PATH and variables ([`launcher`]), but the user's
/// own Codex home, because their sign-in is there.
pub fn account_env(bin: &Path) -> RunEnv {
    const KEEP: &[&str] = &["HOME", "PATH", "CODEX_HOME", "LANG", "TMPDIR"];
    let remove = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| !KEEP.contains(&k.as_str())).collect();
    RunEnv { path: codex_path(bin).into(), remove }
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;
/// Starts one app-server: its stdin, its stdout, and the process (None for the fake in tests). Errors are codes.
pub type Launch = Arc<dyn Fn() -> Result<(Writer, Reader, Option<Child>), String> + Send + Sync>;

/// The real launcher: `codex app-server` in Robin's Codex home, with only HOME, PATH, CODEX_HOME, LANG and TMPDIR in
/// its environment (no API keys, tokens or other secrets of the user's shell) and umask 077.
pub fn launcher(bin: PathBuf, home: PathBuf) -> Launch {
    Arc::new(move || {
        if !crate::brain::may_run(&bin) {
            return Err("codex_missing".into());
        }
        link_auth(&home.join("auth.json"), &user_auth())?;
        let user_home = std::env::var("HOME").unwrap_or_default();
        // Codex may be in another folder by now: the user removed this copy and installed it another way.
        let moved = if bin.is_file() { None } else { Some(find_codex().ok_or("codex_missing")?) };
        let bin = moved.as_ref().unwrap_or(&bin);
        let mut cmd = Command::new(bin);
        cmd.arg("app-server")
            .env_clear()
            .env("HOME", &user_home)
            .env("PATH", codex_path(bin))
            .env("CODEX_HOME", &home)
            .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()))
            .env("TMPDIR", std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()))
            .current_dir(&home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Its own group: `codex` starts the server as a child, and both must stop together (`Conn::_group`).
            .process_group(0)
            .kill_on_drop(true);
        // SAFETY: umask is async-signal-safe and touches only the child's own state.
        unsafe {
            cmd.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(|_| "codex_missing".to_string())?;
        let w = child.stdin.take().ok_or("codex_missing")?;
        let r = child.stdout.take().ok_or("codex_missing")?;
        Ok((Box::new(w) as Writer, Box::new(r) as Reader, Some(child)))
    })
}

/// One running app-server: requests out, responses and per-thread notifications in. The process stops when the last
/// holder (Robin's current connection, or an open thread) lets go.
struct Conn {
    out: mpsc::UnboundedSender<String>,
    /// Kills the process and everything it started. Dropped before `_child`, while the group's id is still taken.
    _group: Group,
    _child: Option<Child>,
    /// Threads started on this process.
    started: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    threads: Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>,
    /// `turn/start` requests whose caller gave up before the answer: request id -> thread. The turn is interrupted
    /// as soon as its id arrives.
    orphans: Mutex<HashMap<u64, String>>,
    next: AtomicU64,
    alive: AtomicBool,
}

type Reply = oneshot::Receiver<Result<Value, String>>;

impl Conn {
    fn send(&self, v: Value) -> bool {
        self.out.send(format!("{v}\n")).is_ok()
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Result<Value, String>>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Sends a request. A dead process fails at once instead of after RPC_WAIT. (`alive` is read after the insert:
    /// the reader marks the process dead before it clears `pending`, so the request is failed one way or the other.)
    fn request(&self, method: &str, params: Value) -> Result<(u64, Reply), String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending().insert(id, tx);
        if !self.is_alive() || !self.send(json!({"id": id, "method": method, "params": params})) {
            self.pending().remove(&id);
            return Err("codex_down".into());
        }
        Ok((id, rx))
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let (id, mut rx) = self.request(method, params)?;
        let r = wait(&mut rx).await;
        if r.as_ref().is_err_and(|e| e == "codex_timeout") {
            self.pending().remove(&id);
        }
        r
    }

    /// A request whose answer nobody waits for (interrupt, unsubscribe). Safe from `Drop`.
    fn fire(&self, method: &str, params: Value) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.send(json!({"id": id, "method": method, "params": params}));
    }
}

async fn wait(rx: &mut Reply) -> Result<Value, String> {
    match tokio::time::timeout(RPC_WAIT, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err("codex_down".into()),
        Err(_) => Err("codex_timeout".into()),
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
                let r = if m.get("error").is_some() { Err("codex_error".to_string()) } else { Ok(m["result"].clone()) };
                // Answered under the lock: a turn guard that finds no pending entry finds the answer in its receiver.
                let mut pending = conn.pending();
                if let Some(tx) = pending.remove(&id) {
                    let _ = tx.send(r);
                } else if let Some(th) = conn.orphans.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                    drop(pending);
                    // A turn whose caller gave up before this answer: stop it now.
                    if let Some(turn) = m["result"]["turn"]["id"].as_str() {
                        conn.fire("turn/interrupt", json!({"threadId": th, "turnId": turn}));
                    }
                }
            }
            _ => {}
        }
    }
    // Recycled and released: nothing waits on it.
    let Some(conn) = weak.upgrade() else { return };
    conn.alive.store(false, Ordering::SeqCst);
    // Dropping the senders fails every waiting call and turn.
    conn.pending().clear();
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
    /// Set by a turn that failed on the sign-in, the usage limit or a stall: until then open threads would fail too.
    paused_until: Option<Instant>,
    last_err: String,
    /// The user was told (or is about to be) that the sign-ins split: once per run.
    split_told: bool,
    launches: u32,
}

struct Inner {
    launch: Launch,
    cwd: PathBuf,
    model: String,
    effort: String,
    backoff_min: Duration,
    /// Another backend can answer when Codex does not (`set_fallback`).
    fallback: AtomicBool,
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
        let st = St { conn: None, fails: 0, retry_at: None, paused_until: None, last_err: String::new(), split_told: false, launches: 0 };
        let inner = Inner {
            launch, cwd, model: model.into(), effort: effort.into(), backoff_min, fallback: AtomicBool::new(true), st: Mutex::new(st), starting: tokio::sync::Mutex::new(()),
        };
        Codex { inner: Arc::new(inner) }
    }

    pub fn model(&self) -> &str {
        &self.inner.model
    }

    /// Whether Claude can answer instead (true until set). Without it a slow turn is not given up early and never
    /// pauses Codex: that would only fail questions the app-server may still answer.
    pub fn set_fallback(&self, yes: bool) {
        self.inner.fallback.store(yes, Ordering::SeqCst);
    }

    fn has_fallback(&self) -> bool {
        self.inner.fallback.load(Ordering::SeqCst)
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
            if let Err(e) = me.conn(&AtomicBool::new(false)).await {
                eprintln!("robind: codex app-server not started ({e})");
            }
        });
    }

    fn backoff(&self, fails: u32) -> Duration {
        let d = self.inner.backoff_min.saturating_mul(1u32 << fails.saturating_sub(1).min(16));
        d.min(BACKOFF_MAX.max(self.inner.backoff_min))
    }

    /// The live connection, starting the app-server if needed. Fails fast while backing off, except that a used-up
    /// process that is still alive keeps serving while a fresh one cannot start. `unasked`: nobody waits for it, so a
    /// failed start sets no backoff, which the user's next question would meet.
    async fn conn(&self, unasked: &AtomicBool) -> Result<Arc<Conn>, String> {
        let _g = self.inner.starting.lock().await;
        let old = {
            let mut st = self.st();
            let fresh = |c: &&Arc<Conn>| c.is_alive() && c.started.load(Ordering::SeqCst) < RECYCLE_AFTER as u64;
            if let Some(c) = st.conn.as_ref().filter(fresh) {
                return Ok(c.clone());
            }
            if st.retry_at.is_some_and(|t| Instant::now() < t) {
                return st.conn.as_ref().filter(|c| c.is_alive()).cloned().ok_or_else(|| st.last_err.clone());
            }
            // A used-up process is let go now: it exits when its last open thread ends.
            st.conn.take()
        };
        let r = tokio::time::timeout(START_WAIT, self.start()).await.unwrap_or_else(|_| Err("codex_timeout".into()));
        let mut st = self.st();
        match r {
            Ok(c) => {
                st.conn = Some(c.clone());
                st.retry_at = None;
                Ok(c)
            }
            Err(e) => {
                // A split sign-in started no process, and the user may sign in at any moment: the next question looks again.
                if e != "codex_auth_split" && !unasked.load(Ordering::SeqCst) {
                    st.fails += 1;
                    st.retry_at = Some(Instant::now() + self.backoff(st.fails));
                }
                st.last_err = e.clone();
                // A live old process keeps serving until a new one starts.
                st.conn = old.filter(|c| c.is_alive());
                st.conn.clone().ok_or(e)
            }
        }
    }

    async fn start(&self) -> Result<Arc<Conn>, String> {
        self.st().launches += 1;
        let (mut wr, rd, child) = (self.inner.launch)()?;
        let (out, mut orx) = mpsc::unbounded_channel::<String>();
        let group = Group(child.as_ref().and_then(Child::id).and_then(|p| i32::try_from(p).ok()));
        let conn = Arc::new(Conn {
            out, _group: group, _child: child, started: AtomicU64::new(0), pending: Mutex::new(HashMap::new()), threads: Mutex::new(HashMap::new()),
            orphans: Mutex::new(HashMap::new()), next: AtomicU64::new(1), alive: AtomicBool::new(true),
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
        self.restart();
    }

    /// Starts the app-server again as soon as the backoff or pause allows it, and keeps trying until a start works.
    fn restart(&self) {
        let weak = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let mut told = false;
            loop {
                // Nobody holds Codex any more: stop.
                let Some(inner) = weak.upgrade() else { return };
                let me = Codex { inner };
                // Read again after each wait: a turn that failed meanwhile may have set a later time.
                let left = me.st().retry_at.map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()));
                if left > Duration::ZERO {
                    drop(me);
                    tokio::time::sleep(left).await;
                    continue;
                }
                // A failed start sets a new backoff.
                let Err(e) = me.conn(&AtomicBool::new(false)).await else { return };
                if !std::mem::replace(&mut told, true) {
                    eprintln!("robind: codex app-server restart failed ({e})");
                }
                // The user has to sign in first: the next question tries again.
                if needs_sign_in(&e) {
                    return;
                }
            }
        });
    }

    fn turn_ok(&self) {
        self.st().fails = 0;
    }

    /// A turn failed on the sign-in (expired or revoked), the usage limit or a stall: new conversations go to Claude
    /// for a while instead of failing their first turn each time, and spare threads count as ended. Open conversations
    /// keep their process. The app-server starts again when the pause ends, because the live diagram uses Codex only
    /// while it is up. Not after a sign-in or limit failure while Claude is there: that would move a drawing from
    /// Claude back to a Codex that likely still refuses, which ends the drawing. Then the next question starts it.
    fn pause(&self, code: &str, factor: u32) {
        let again = code == "codex_timeout" || !self.has_fallback();
        let mut st = self.st();
        let until = Instant::now() + self.inner.backoff_min.saturating_mul(factor);
        // Without a connection a restart is already waiting, or Robin is shutting down.
        let had = st.conn.take().is_some();
        st.fails += 1;
        // A shorter pause (a stall) never ends a longer one early.
        if st.paused_until.is_some_and(|t| t > until) {
            return;
        }
        st.retry_at = Some(until);
        st.paused_until = Some(until);
        st.last_err = code.into();
        drop(st);
        if had && again {
            self.restart();
        }
    }

    /// New conversations go to the process at `home`: it runs, was not used up, and Codex is not paused.
    pub fn is_home(&self, home: &Home) -> bool {
        self.st().conn.as_ref().is_some_and(|c| c.is_alive() && std::ptr::eq(Arc::as_ptr(c), home.0.as_ptr()))
    }

    /// Lets the app-server go at shutdown: it stops with its last open thread.
    pub fn stop(&self) {
        self.st().conn = None;
    }

    /// The user signed in: the pause and the backoff end, and a new app-server starts, because the running one may have
    /// the old account. The launch checks Robin's link to the sign-in again ([`link_auth`]).
    pub fn signed_in(&self) {
        let me = self.clone();
        tokio::spawn(async move {
            {
                // A start from before the sign-in may still be running: what it says comes first.
                let _g = me.inner.starting.lock().await;
                let mut st = me.st();
                st.conn = None;
                st.fails = 0;
                st.retry_at = None;
                st.paused_until = None;
                st.last_err.clear();
            }
            me.warm();
        });
    }

    /// How long new conversations are still refused: the wait after a crash or a failed start, or a pause. None: one
    /// can open now.
    pub fn retry_in(&self) -> Option<Duration> {
        let up = self.is_up();
        self.st().retry_at.filter(|_| !up).map(|t| t.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero())
    }

    fn paused(&self) -> bool {
        self.st().paused_until.is_some_and(|t| Instant::now() < t)
    }

    /// Why there is no running app-server: the code of the failed start, the death or the turn that paused it. None while
    /// it runs or first starts.
    pub fn fault(&self) -> Option<String> {
        let up = self.is_up();
        Some(self.st().last_err.clone()).filter(|e| !up && !e.is_empty())
    }

    /// True once per run, when Codex cannot start because Robin's sign-in split from the user's ([`link_auth`]).
    pub fn take_auth_split(&self) -> bool {
        let mut st = self.st();
        st.last_err == "codex_auth_split" && !std::mem::replace(&mut st.split_told, true)
    }

    /// A new conversation: an ephemeral thread on `model` (empty: the usual one) with `system` as its only instructions.
    /// Bounded by OPEN_WAIT.
    pub async fn thread(&self, model: &str, system: &str, effort: &str) -> Result<Thread, String> {
        self.thread_for(model, system, effort, Arc::default()).await
    }

    /// `unasked`: as in `Thread`. The start of the app-server counts too, when this thread needs one.
    pub async fn thread_for(&self, model: &str, system: &str, effort: &str, unasked: Arc<AtomicBool>) -> Result<Thread, String> {
        tokio::time::timeout(OPEN_WAIT, self.open_thread(model, system, effort, unasked)).await.unwrap_or_else(|_| Err("codex_timeout".into()))
    }

    async fn open_thread(&self, model: &str, system: &str, effort: &str, unasked: Arc<AtomicBool>) -> Result<Thread, String> {
        let conn = self.conn(&unasked).await?;
        conn.started.fetch_add(1, Ordering::SeqCst);
        let params = json!({
            "model": if model.is_empty() { &self.inner.model } else { model }, "baseInstructions": system, "approvalPolicy": "never", "sandbox": "read-only",
            "ephemeral": true, "cwd": self.inner.cwd,
        });
        let r = conn.call("thread/start", params).await?;
        let id = r["thread"]["id"].as_str().ok_or("codex_error")?.to_string();
        let (tx, rx) = mpsc::unbounded_channel();
        conn.threads.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        Ok(Thread { codex: self.clone(), conn, id, rx, effort: self.effort_for(effort), unasked, alone: false, running: None, tokens: None, context: None })
    }
}

/// The app-server refused this sign-in: starting it again changes nothing until the user signed in.
pub fn needs_sign_in(code: &str) -> bool {
    matches!(code, "codex_signed_out" | "codex_api_key" | "codex_auth_split")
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
    if info.contains("modelnotfound") {
        "codex_no_model".into()
    } else if info.contains("serveroverloaded") {
        "codex_busy".into()
    } else if info.contains("usagelimit") || info.contains("ratelimit") {
        "codex_limit".into()
    } else if info.contains("unauthorized") {
        "codex_signed_out".into()
    } else if unconnected(&turn["error"]) {
        "codex_offline".into()
    } else {
        "model".into()
    }
}

/// The connection itself failed: no HTTP status came back.
fn unconnected(error: &Value) -> bool {
    const KINDS: &[&str] = &["httpConnectionFailed", "responseStreamConnectionFailed", "responseStreamDisconnected", "responseTooManyFailedAttempts"];
    error["codexErrorInfo"].as_object().is_some_and(|o| o.iter().any(|(k, v)| KINDS.contains(&k.as_str()) && v["httpStatusCode"].is_null()))
}

/// Interrupts the turn unless it completed: a dropped (aborted, timed out) turn stops on the server too. Armed before
/// `turn/start` answers: a turn dropped while waiting for its id is interrupted when the id arrives.
struct Interrupt<'a> {
    conn: &'a Conn,
    thread: &'a str,
    /// The `turn/start` request and its answer.
    req: u64,
    rx: Reply,
    turn: Option<String>,
    armed: bool,
}

impl Drop for Interrupt<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let turn = self.turn.clone().or_else(|| {
            let mut pending = self.conn.pending();
            if pending.remove(&self.req).is_some() {
                // Not answered yet: the reader interrupts the turn when its id arrives.
                self.conn.orphans.lock().unwrap_or_else(|e| e.into_inner()).insert(self.req, self.thread.to_string());
                return None;
            }
            drop(pending);
            self.rx.try_recv().ok()?.ok()?["turn"]["id"].as_str().map(str::to_string)
        });
        if let Some(turn) = turn {
            self.conn.fire("turn/interrupt", json!({"threadId": self.thread, "turnId": turn}));
        }
    }
}

/// The app-server process a thread is on. It does not keep the process.
pub struct Home(Weak<Conn>);

/// One conversation. Dropping it unloads the thread.
pub struct Thread {
    codex: Codex,
    conn: Arc<Conn>,
    id: String,
    rx: mpsc::UnboundedReceiver<Value>,
    effort: String,
    /// Nobody waits for its turns yet: one that fails does not take Codex away from the questions people do ask.
    pub unasked: Arc<AtomicBool>,
    /// No other AI takes its turn over: the caller's own timeout is the only limit.
    pub alone: bool,
    /// The turn that has not ended on the server, and its id once that came.
    running: Option<Option<String>>,
    /// What the last turn used, and what the model can hold.
    tokens: Option<Tokens>,
    context: Option<u32>,
}

impl Thread {
    pub fn tokens(&self) -> Option<Tokens> {
        self.tokens
    }

    /// The tokens the model can hold, once a turn told.
    pub fn context(&self) -> Option<u32> {
        self.context
    }

    /// Waits until a dropped turn ended on the server ([`Interrupt`] asked for that) and throws away what it still said.
    /// False when its process ended.
    pub async fn settle(&mut self) -> bool {
        while let Some(turn) = &self.running {
            let Some(m) = self.rx.recv().await else { return false };
            if m["method"] == "turn/completed" && turn.as_deref().is_none_or(|t| m["params"]["turn"]["id"] == t) {
                self.running = None;
            }
        }
        true
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn home(&self) -> Home {
        Home(Arc::downgrade(&self.conn))
    }

    /// False once its app-server process ended, or while Codex is paused: a turn on it fails.
    pub fn alive(&self) -> bool {
        self.conn.is_alive() && !self.codex.paused()
    }

    fn pause(&self, code: &str, factor: u32) {
        if !self.unasked.load(Ordering::SeqCst) {
            self.codex.pause(code, factor);
        }
    }

    /// Sends one user message and streams the reply text (`on(Some(text so far))`, `on(None)` before the first
    /// token). Returns the final answer.
    pub async fn turn(&mut self, input: Vec<Value>, mut on: impl FnMut(Option<&str>)) -> Result<String, String> {
        match tokio::time::timeout(crate::brain::INTERRUPT_WAIT, self.settle()).await {
            Ok(true) => {}
            Ok(false) => return Err("codex_down".into()),
            Err(_) => return Err("codex_timeout".into()),
        }
        while self.rx.try_recv().is_ok() {}
        self.tokens = None;
        let params = json!({"threadId": self.id, "input": input, "effort": self.effort});
        let (req, rx) = self.conn.request("turn/start", params)?;
        let mut guard = Interrupt { conn: &self.conn, thread: &self.id, req, rx, turn: None, armed: true };
        self.running = Some(None);
        let r = wait(&mut guard.rx).await;
        if r.as_ref().is_err_and(|e| e == "codex_error") {
            // Refused: no turn runs.
            self.running = None;
        }
        let turn_id = r?["turn"]["id"].as_str().ok_or("codex_error")?.to_string();
        guard.turn = Some(turn_id.clone());
        self.running = Some(Some(turn_id.clone()));
        let (mut text, mut done_text, mut first) = (String::new(), None::<String>, true);
        let mut offline = 0;
        let more = matches!(self.effort.as_str(), "medium" | "high" | "xhigh");
        let by = (!self.alone && self.codex.has_fallback()).then(|| Instant::now() + if more { FIRST_TEXT_WAIT_MORE } else { FIRST_TEXT_WAIT });
        loop {
            let next = match by.filter(|_| first && done_text.is_none()) {
                Some(by) => match tokio::time::timeout_at(by, self.rx.recv()).await {
                    Ok(m) => m,
                    Err(_) => {
                        self.pause("codex_timeout", STALL_PAUSE_FACTOR);
                        return Err("codex_timeout".into());
                    }
                },
                None => self.rx.recv().await,
            };
            let Some(m) = next else { return Err("codex_down".into()) };
            let p = &m["params"];
            let of_turn = p["turnId"].as_str().or(p["turn"]["id"].as_str());
            if of_turn.is_some_and(|t| t != turn_id) {
                continue;
            }
            match m["method"].as_str().unwrap_or("") {
                "robin/refused" => return Err("tool_refused".into()),
                // The server still retries (`willRetry`), for longer than the caller waits.
                "error" if unconnected(&p["error"]) => {
                    offline += 1;
                    if offline >= crate::brain::OFFLINE_RETRIES {
                        return Err("codex_offline".into());
                    }
                }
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
                "thread/tokenUsage/updated" => {
                    let u = &p["tokenUsage"];
                    let n = |k: &str| u["last"][k].as_u64().unwrap_or(0);
                    self.tokens = Some(Tokens { input: n("inputTokens"), cached: n("cachedInputTokens"), output: n("outputTokens") });
                    self.context = u["modelContextWindow"].as_u64().and_then(|n| u32::try_from(n).ok()).or(self.context);
                }
                "turn/completed" => {
                    guard.armed = false;
                    self.running = None;
                    if p["turn"]["status"] == "completed" {
                        self.codex.turn_ok();
                        return Ok(done_text.unwrap_or(text));
                    }
                    let e = error_code(&p["turn"]);
                    if matches!(e.as_str(), "codex_signed_out" | "codex_limit") {
                        self.pause(&e, PAUSE_FACTOR);
                    }
                    return Err(e);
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
        /// The `model` of each `thread/start`, and the `effort` of each `turn/start`.
        pub models: Vec<String>,
        pub efforts: Vec<String>,
        /// What each turn was sent.
        pub texts: Vec<String>,
        /// While set, every turn behaves as this text would, whatever was sent.
        pub turns_as: Option<&'static str>,
    }

    pub struct Fake {
        pub seen: Arc<Mutex<Seen>>,
        /// Fail this many launches before one works.
        pub fail_launches: Arc<AtomicU64>,
        pub account: &'static str,
        /// Close the pipe (the process "dies") after this many turns; 0 = never.
        pub die_after_turns: u64,
        /// Never answer `initialize` (a hung start).
        pub hang_start: bool,
    }

    impl Fake {
        pub fn new() -> Fake {
            Fake { seen: Arc::default(), fail_launches: Arc::new(AtomicU64::new(0)), account: "chatgpt", die_after_turns: 0, hang_start: false }
        }

        pub fn methods(&self) -> Vec<String> {
            self.seen.lock().unwrap().methods.clone()
        }

        pub fn models(&self) -> Vec<String> {
            self.seen.lock().unwrap().models.clone()
        }

        pub fn efforts(&self) -> Vec<String> {
            self.seen.lock().unwrap().efforts.clone()
        }

        pub fn launch(&self) -> Launch {
            let (seen, fails, account, die, hang) = (self.seen.clone(), self.fail_launches.clone(), self.account, self.die_after_turns, self.hang_start);
            Arc::new(move || {
                if fails.load(Ordering::SeqCst) > 0 {
                    fails.fetch_sub(1, Ordering::SeqCst);
                    return Err("codex_missing".into());
                }
                let (client_w, server_r) = tokio::io::duplex(1 << 20);
                let (server_w, client_r) = tokio::io::duplex(1 << 20);
                tokio::spawn(serve(server_r, server_w, seen.clone(), account, die, hang));
                Ok((Box::new(client_w) as Writer, Box::new(client_r) as Reader, None))
            })
        }
    }

    async fn serve(r: tokio::io::DuplexStream, mut w: tokio::io::DuplexStream, seen: Arc<Mutex<Seen>>, account: &'static str, die: u64, hang: bool) {
        let mut lines = BufReader::new(r).lines();
        let (mut threads, mut turns, mut deaf) = (0u64, 0u64, false);
        while let Ok(Some(l)) = lines.next_line().await {
            let m: Value = serde_json::from_str(&l).unwrap();
            let method = m["method"].as_str().unwrap_or("").to_string();
            seen.lock().unwrap().methods.push(method.clone());
            let id = m["id"].clone();
            let mut out: Vec<Value> = vec![];
            match method.as_str() {
                "initialize" if hang => {}
                "initialize" => out.push(json!({"id": id, "result": {}})),
                "account/read" => {
                    let acct = if account.is_empty() { Value::Null } else { json!({"type": account}) };
                    out.push(json!({"id": id, "result": {"account": acct, "requiresOpenaiAuth": true}}));
                }
                "thread/start" => {
                    threads += 1;
                    seen.lock().unwrap().models.push(m["params"]["model"].as_str().unwrap_or("").to_string());
                    out.push(json!({"id": id, "result": {"thread": {"id": format!("th{threads}")}}}));
                }
                "turn/start" => {
                    turns += 1;
                    seen.lock().unwrap().efforts.push(m["params"]["effort"].as_str().unwrap_or("").to_string());
                    seen.lock().unwrap().texts.push(m["params"]["input"][0]["text"].as_str().unwrap_or("").to_string());
                    if m["params"]["input"][0]["text"] == "late" {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let th = m["params"]["threadId"].as_str().unwrap().to_string();
                    let tu = format!("tu{turns}");
                    out.push(json!({"id": id, "result": {"turn": {"id": tu}}}));
                    let turns_as = seen.lock().unwrap().turns_as;
                    let text = turns_as.or(m["params"]["input"][0]["text"].as_str()).unwrap_or("").to_string();
                    let n = |method: &str, p: Value| {
                        let mut p = p;
                        p["threadId"] = json!(th);
                        json!({"method": method, "params": p})
                    };
                    let done = |status: &str, err: Value| n("turn/completed", json!({"turn": {"id": tu, "status": status, "error": err}}));
                    match text.as_str() {
                        "hang" => {}
                        // The process ends in the middle of the turn.
                        "die" => return,
                        // Says something, then goes on until it is stopped. "deaf" does not even stop.
                        "chat" | "deaf" => {
                            deaf = text == "deaf";
                            out.push(n("item/started", json!({"turnId": tu, "item": {"type": "agentMessage"}})));
                            out.push(n("item/agentMessage/delta", json!({"turnId": tu, "delta": "early "})));
                        }
                        "nomodel" => out.push(done("failed", json!({"message": "x", "codexErrorInfo": "modelNotFound"}))),
                        "full" => out.push(done("failed", json!({"message": "x", "codexErrorInfo": "serverOverloaded"}))),
                        "tool" => out.push(n("item/started", json!({"turnId": tu, "item": {"type": "commandExecution"}}))),
                        "ask" => out.push(json!({"id": "srv1", "method": "item/commandExecution/requestApproval", "params": {"threadId": th}})),
                        "fail" => out.push(done("failed", json!({"message": "SECRET-CONTENT leaked", "codexErrorInfo": "other"}))),
                        // Events at once, never any text.
                        "stall" => out.push(n("item/started", json!({"turnId": tu, "item": {"type": "reasoning"}}))),
                        "limit" => out.push(done("failed", json!({"message": "limit", "codexErrorInfo": "usageLimitExceeded"}))),
                        "unauth" => out.push(done("failed", json!({"message": "token revoked", "codexErrorInfo": "unauthorized"}))),
                        "offline" | "blip" => {
                            let e = json!({"message": "SECRET-CONTENT", "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": null}}});
                            let retry = n("error", json!({"turnId": tu, "willRetry": true, "error": e}));
                            out.push(retry.clone());
                            out.push(if text == "blip" { done("completed", Value::Null) } else { retry });
                        }
                        "unreachable" => out.push(done("failed", json!({"message": "x", "codexErrorInfo": {"responseTooManyFailedAttempts": {"httpStatusCode": null}}}))),
                        "busy" => out.push(done("failed", json!({"message": "x", "codexErrorInfo": {"responseTooManyFailedAttempts": {"httpStatusCode": 503}}}))),
                        "compact" => {
                            out.push(n("item/started", json!({"turnId": tu, "item": {"type": "contextCompaction"}})));
                            out.push(n("item/completed", json!({"turnId": tu, "item": {"type": "agentMessage", "text": "re:compact"}})));
                            out.push(done("completed", Value::Null));
                        }
                        t => {
                            out.push(n("item/started", json!({"turnId": tu, "item": {"type": "agentMessage"}})));
                            out.push(n("item/agentMessage/delta", json!({"turnId": tu, "delta": "re:"})));
                            out.push(n("item/agentMessage/delta", json!({"turnId": tu, "delta": t})));
                            out.push(n("item/completed", json!({"turnId": tu, "item": {"type": "agentMessage", "text": format!("re:{t}")}})));
                            let last = json!({"inputTokens": 1200, "cachedInputTokens": 1000, "outputTokens": 7});
                            out.push(n("thread/tokenUsage/updated", json!({"turnId": tu, "tokenUsage": {"last": last, "modelContextWindow": 272000}})));
                            out.push(done("completed", Value::Null));
                        }
                    }
                }
                "turn/interrupt" => {
                    out.push(json!({"id": id, "result": {}}));
                    if !deaf {
                        let (th, tu) = (&m["params"]["threadId"], &m["params"]["turnId"]);
                        out.push(json!({"method": "item/agentMessage/delta", "params": {"threadId": th, "turnId": tu, "delta": "late"}}));
                        out.push(json!({"method": "turn/completed", "params": {"threadId": th, "turn": {"id": tu, "status": "interrupted"}}}));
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
        let mut t = c.thread("", "sys", "low").await.unwrap();
        let mut seen = vec![];
        let r = t.turn(vec![json!({"type": "text", "text": "hi"})], |s| seen.push(s.map(str::to_string))).await;
        assert_eq!(r.unwrap(), "re:hi");
        assert_eq!(seen, vec![None, Some("re:".into()), Some("re:hi".into())]);
        assert_eq!(f.methods()[..4], ["initialize", "initialized", "account/read", "thread/start"]);
    }

    #[tokio::test]
    async fn codex_runs_the_model_a_conversation_asks_for() {
        let f = Fake::new();
        let c = codex(&f);
        let mut picked = c.thread("gpt-6.1-sol", "sys", "medium").await.unwrap();
        let mut usual = c.thread("", "sys", "low").await.unwrap();
        assert_eq!(ask(&mut picked, "a").await.unwrap(), "re:a");
        assert_eq!(ask(&mut usual, "b").await.unwrap(), "re:b");
        assert_eq!((f.models(), f.efforts()), (vec!["gpt-6.1-sol".into(), DEFAULT_MODEL.to_string()], vec!["medium".into(), "low".to_string()]));
        assert_eq!(c.launches(), 1, "both on the one warm process");
    }

    #[tokio::test]
    async fn an_unknown_model_and_a_busy_server_have_their_own_codes() {
        let f = Fake::new();
        let c = codex(&f);
        for (say, want) in [("nomodel", "codex_no_model"), ("full", "codex_busy")] {
            assert_eq!(ask(&mut c.thread("x", "sys", "low").await.unwrap(), say).await.unwrap_err(), want);
        }
        assert!(c.thread("", "sys", "low").await.is_ok(), "neither pauses Codex for the other conversations");
    }

    #[tokio::test]
    async fn a_turn_tells_what_it_used() {
        let f = Fake::new();
        let mut t = codex(&f).thread("", "sys", "low").await.unwrap();
        assert_eq!((t.tokens(), t.context()), (None, None));
        ask(&mut t, "hi").await.unwrap();
        assert_eq!((t.tokens(), t.context()), (Some(Tokens { input: 1200, cached: 1000, output: 7 }), Some(272_000)));
        let _ = ask(&mut t, "fail").await;
        assert_eq!(t.tokens(), None, "not the numbers of an earlier turn");
    }

    #[tokio::test]
    async fn each_conversation_is_its_own_thread_and_is_unloaded_when_dropped() {
        let f = Fake::new();
        let c = codex(&f);
        let a = c.thread("", "sys", "low").await.unwrap();
        let b = c.thread("", "sys", "low").await.unwrap();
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
        let mut t = c.thread("", "sys", "low").await.unwrap();
        let r = tokio::time::timeout(Duration::from_millis(80), ask(&mut t, "hang")).await;
        assert!(r.is_err(), "still running when cancelled");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(f.methods().contains(&"turn/interrupt".to_string()));
    }

    #[tokio::test]
    async fn a_tool_or_a_server_request_fails_the_turn_and_interrupts_it() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "sys", "low").await.unwrap();
        assert_eq!(ask(&mut t, "tool").await.unwrap_err(), "tool_refused");
        let mut t = c.thread("", "sys", "low").await.unwrap();
        assert_eq!(ask(&mut t, "ask").await.unwrap_err(), "tool_refused");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(f.methods().iter().filter(|m| *m == "turn/interrupt").count(), 2);
    }

    #[tokio::test]
    async fn a_failed_turn_is_a_code_without_its_text() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "sys", "low").await.unwrap();
        let e = ask(&mut t, "fail").await.unwrap_err();
        assert_eq!(e, "model");
        assert!(!e.contains("SECRET"));
    }

    #[tokio::test]
    async fn a_turn_without_a_connection_ends_as_offline_before_the_retries_do() {
        let f = Fake::new();
        let c = codex(&f);
        for (say, want) in [("offline", Err("codex_offline")), ("unreachable", Err("codex_offline")), ("busy", Err("model")), ("blip", Ok(""))] {
            let mut t = c.thread("", "sys", "low").await.unwrap();
            let r = tokio::time::timeout(Duration::from_secs(2), ask(&mut t, say)).await.expect("ends");
            assert_eq!(r.as_deref().map_err(String::as_str), want, "{say}");
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(f.methods().iter().filter(|m| *m == "turn/interrupt").count(), 1, "the retrying turn is stopped");
    }

    #[tokio::test]
    async fn signed_out_or_api_key_is_refused() {
        let mut f = Fake::new();
        f.account = "";
        assert_eq!(codex(&f).thread("", "s", "low").await.err().unwrap(), "codex_signed_out");
        f.account = "apiKey";
        assert_eq!(codex(&f).thread("", "s", "low").await.err().unwrap(), "codex_api_key");
    }

    #[tokio::test]
    async fn failed_starts_back_off_then_retry() {
        let f = Fake::new();
        f.fail_launches.store(1, Ordering::SeqCst);
        let c = codex(&f);
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_missing");
        // Within the backoff: no new launch, the same error at once.
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_missing");
        assert_eq!(c.launches(), 1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(c.thread("", "s", "low").await.is_ok());
        assert_eq!(c.launches(), 2);
    }

    #[tokio::test]
    async fn a_dead_process_fails_its_turn_and_is_restarted_after_the_backoff() {
        let mut f = Fake::new();
        f.die_after_turns = 1;
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        // The fake answers, then closes the pipe.
        let _ = ask(&mut t, "hi").await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!c.is_up());
        let again = tokio::time::timeout(Duration::from_secs(1), ask(&mut t, "again")).await;
        assert_eq!(again.expect("fails at once, not after RPC_WAIT"), Err("codex_down".into()), "a thread of the dead process fails");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(c.launches(), 2, "restarted on its own");
        assert!(c.is_up());
    }

    #[tokio::test]
    async fn new_conversations_move_to_a_fresh_process_after_recycle_after() {
        let f = Fake::new();
        let c = codex(&f);
        let open = c.thread("", "s", "low").await.unwrap();
        for _ in 1..RECYCLE_AFTER {
            drop(c.thread("", "s", "low").await.unwrap());
        }
        assert_eq!(c.launches(), 1);
        let mut next = c.thread("", "s", "low").await.unwrap();
        assert_eq!(c.launches(), 2, "a fresh process for the next conversation");
        assert_eq!(ask(&mut next, "hi").await.unwrap(), "re:hi");
        drop(open);
        assert!(c.is_up());
    }


    #[tokio::test]
    async fn a_waiting_thread_of_a_dead_process_fails_at_once() {
        let mut f = Fake::new();
        f.die_after_turns = 1;
        let c = codex(&f);
        let mut a = c.thread("", "s", "low").await.unwrap();
        let mut spare = c.thread("", "s", "low").await.unwrap();
        let _ = ask(&mut a, "hi").await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!spare.alive(), "a pool can see it and drop it");
        let t0 = std::time::Instant::now();
        assert_eq!(ask(&mut spare, "q").await.unwrap_err(), "codex_down");
        assert!(t0.elapsed() < Duration::from_millis(500), "{:?}", t0.elapsed());
    }

    #[tokio::test]
    async fn a_hung_start_gives_up_well_before_any_caller_timeout() {
        let mut f = Fake::new();
        f.hang_start = true;
        let c = codex(&f);
        let t0 = Instant::now();
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_timeout");
        assert!(t0.elapsed() < START_WAIT + Duration::from_millis(500), "{:?}", t0.elapsed());
        // Backing off: the next caller fails at once.
        let t1 = Instant::now();
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_timeout");
        assert!(t1.elapsed() < Duration::from_millis(50));
        assert!(RPC_WAIT.as_millis() as f64 * 2.0 < crate::look::MODEL_WAIT_MS);
    }

    #[tokio::test]
    async fn a_failed_recycle_launch_backs_off_and_the_old_process_keeps_serving() {
        let f = Fake::new();
        let c = codex(&f);
        for _ in 0..RECYCLE_AFTER {
            drop(c.thread("", "s", "low").await.unwrap());
        }
        f.fail_launches.store(5, Ordering::SeqCst);
        let mut t = c.thread("", "s", "low").await.expect("the used-up process serves");
        assert_eq!(ask(&mut t, "hi").await.unwrap(), "re:hi");
        drop(c.thread("", "s", "low").await.unwrap());
        assert_eq!(c.launches(), 2, "one failed launch, then no new attempt within the backoff");
    }

    #[tokio::test]
    async fn a_turn_dropped_before_turn_start_answers_is_interrupted_when_it_does() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(30), ask(&mut t, "late")).await.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(f.methods().contains(&"turn/interrupt".to_string()), "{:?}", f.methods());
    }

    #[tokio::test]
    async fn a_sign_in_failure_sends_new_conversations_to_claude_for_a_while() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        assert_eq!(ask(&mut t, "unauth").await.unwrap_err(), "codex_signed_out");
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_signed_out", "no new first turn that fails the same way");
        assert!(!c.is_up());
        assert_eq!(c.launches(), 1);
    }

    #[tokio::test]
    async fn the_usage_limit_pauses_codex_and_its_spare_threads() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        let spare = c.thread("", "s", "low").await.unwrap();
        assert_eq!(ask(&mut t, "limit").await.unwrap_err(), "codex_limit");
        assert!(!spare.alive(), "a pool drops it instead of failing the next question on it");
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_limit");
        assert_eq!(c.launches(), 1);
    }

    #[tokio::test]
    async fn a_sign_in_ends_the_pause_and_starts_a_new_app_server() {
        let f = Fake::new();
        // A pause of more than a minute: only the sign-in can end it here.
        let c = Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), DEFAULT_MODEL, DEFAULT_EFFORT, Duration::from_secs(60));
        let mut t = c.thread("", "s", "low").await.unwrap();
        assert_eq!(ask(&mut t, "unauth").await.unwrap_err(), "codex_signed_out");
        assert_eq!(c.fault().as_deref(), Some("codex_signed_out"));
        c.signed_in();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !c.is_up() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("up without a question");
        assert_eq!((c.launches(), c.fault()), (2, None));
        let mut t = c.thread("", "s", "low").await.unwrap();
        assert_eq!(ask(&mut t, "hi").await.unwrap(), "re:hi");
        // One that runs is replaced too: it may have the old account.
        c.signed_in();
        tokio::time::timeout(Duration::from_secs(5), async {
            while c.launches() < 3 || !c.is_up() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a new one");
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_without_text_gives_up_in_time_for_claude_and_the_next_question_skips_codex() {
        for (effort, wait) in [("low", FIRST_TEXT_WAIT), ("medium", FIRST_TEXT_WAIT_MORE)] {
            let f = Fake::new();
            let c = codex(&f);
            let mut t = c.thread("", "s", effort).await.unwrap();
            let t0 = Instant::now();
            let r = tokio::time::timeout(Duration::from_secs(60), ask(&mut t, "stall")).await;
            assert_eq!(r.expect("gives up"), Err("codex_timeout".into()));
            assert!(t0.elapsed() >= wait && t0.elapsed() < wait + Duration::from_secs(1), "{effort} {:?}", t0.elapsed());
            assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_timeout", "at once");
            assert!(!c.is_up());
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(f.methods().contains(&"turn/interrupt".to_string()));
            assert!(c.is_up(), "back after the pause without a question: a drawing only checks this");
            assert_eq!(c.launches(), 2);
            assert!(c.thread("", "s", "low").await.is_ok());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_limit_pause_codex_returns_on_its_own_only_when_claude_cannot_answer() {
        for claude in [true, false] {
            let f = Fake::new();
            let c = codex(&f);
            c.set_fallback(claude);
            let mut t = c.thread("", "s", "low").await.unwrap();
            assert_eq!(ask(&mut t, "limit").await.unwrap_err(), "codex_limit");
            assert!(!c.is_up());
            tokio::time::sleep(Duration::from_secs(13)).await;
            assert_eq!(c.is_up(), !claude, "a drawing on Claude is not moved back to a Codex at its limit");
        }
    }

    #[tokio::test]
    async fn a_dead_process_is_started_again_after_several_failed_launches() {
        let mut f = Fake::new();
        f.die_after_turns = 1;
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        f.fail_launches.store(3, Ordering::SeqCst);
        let _ = ask(&mut t, "hi").await;
        // Backoffs of 40, 80, 160 and 320 ms.
        tokio::time::timeout(Duration::from_secs(3), async {
            while !c.is_up() || c.launches() < 5 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("up again without a question");
    }

    #[tokio::test]
    async fn a_split_sign_in_is_told_once() {
        let c = Codex::with_backoff(Arc::new(|| Err("codex_auth_split".into())), PathBuf::from("/tmp"), DEFAULT_MODEL, DEFAULT_EFFORT, Duration::from_millis(1));
        assert!(!c.take_auth_split(), "nothing failed yet");
        let _ = c.thread("", "s", "low").await;
        assert!(c.take_auth_split());
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _ = c.thread("", "s", "low").await;
        assert!(!c.take_auth_split());
    }

    #[tokio::test]
    async fn after_a_split_the_question_right_after_the_new_sign_in_is_answered() {
        let (launch, split) = (Fake::new().launch(), Arc::new(AtomicBool::new(true)));
        let now = split.clone();
        let launch: Launch = Arc::new(move || if now.load(Ordering::SeqCst) { Err("codex_auth_split".into()) } else { launch() });
        let c = Codex::with_backoff(launch, PathBuf::from("/tmp"), DEFAULT_MODEL, DEFAULT_EFFORT, Duration::from_secs(60));
        assert_eq!(c.thread("", "s", "low").await.err().unwrap(), "codex_auth_split");
        split.store(false, Ordering::SeqCst);
        assert!(c.thread("", "s", "low").await.is_ok());
    }

    #[tokio::test]
    async fn letting_go_of_the_app_server_stops_what_it_started() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("group");
        let bin = d.join("codex");
        // Like the real one: a wrapper whose child does the work. It never answers `initialize`.
        std::fs::write(&bin, "#!/bin/sh\n/bin/sleep 300 &\necho $! > \"$CODEX_HOME/kid.tmp\"\nmv \"$CODEX_HOME/kid.tmp\" \"$CODEX_HOME/kid\"\nwait\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let c = Codex::new(launcher(bin, home.clone()), home.clone(), DEFAULT_MODEL, DEFAULT_EFFORT);
        let kid = tokio::select! {
            r = c.thread("", "s", "low") => panic!("answered: {:?}", r.err()),
            k = async {
                loop {
                    if let Ok(t) = std::fs::read_to_string(home.join("kid")) {
                        break t.trim().parse::<i32>().unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            } => k,
        };
        // SAFETY: signal 0 only checks that the process exists.
        let up = || unsafe { libc::kill(kid, 0) } == 0;
        for _ in 0..100 {
            if !up() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!up(), "the child of the let-go process is still running");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn a_context_compaction_is_not_a_tool() {
        let f = Fake::new();
        let c = codex(&f);
        let mut t = c.thread("", "s", "low").await.unwrap();
        assert_eq!(ask(&mut t, "compact").await.unwrap(), "re:compact");
    }

    #[test]
    fn config_turns_off_every_tool_feature_and_the_shell_snapshot() {
        let cfg = config_toml();
        let (top, feats) = cfg.split_once("\n[features]\n").expect("a features table");
        for f in ["shell_tool", "shell_snapshot", "unified_exec", "apps", "plugins", "hooks", "browser_use", "computer_use", "view_image"] {
            assert!(feats.lines().any(|l| l == format!("{f} = false")), "{f}");
        }
        assert!(!feats.contains('['), "no other table after features");
        for k in ["skills.bundled.enabled = false", "web_search = \"disabled\"", "cli_auth_credentials_store = \"file\""] {
            assert!(top.lines().any(|l| l == k), "{k}");
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("robin-codex-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_history_run_sets_up_a_missing_codex_home_and_keeps_a_link_that_is_there() {
        let home = scratch("ready");
        let dir = home.join("Library/Caches/Robin/codex");
        let (auth, other) = (home.join("auth.json"), home.join("other.json"));
        ready_home(&home, &auth).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("config.toml")).unwrap(), config_toml());
        assert_eq!(std::fs::read_link(dir.join("auth.json")).unwrap(), auth);
        // launchd may not have the CODEX_HOME that robind linked to.
        ready_home(&home, &other).unwrap();
        assert_eq!(std::fs::read_link(dir.join("auth.json")).unwrap(), auth);
        std::fs::remove_file(dir.join("auth.json")).unwrap();
        std::fs::write(dir.join("auth.json"), "{}").unwrap();
        assert_eq!(ready_home(&home, &auth).unwrap_err(), "codex_auth_split");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Every way a sign-in can write the user's file: Robin reads the new one, and the next launch changes nothing.
    #[test]
    fn a_new_sign_in_is_seen_through_robins_link() {
        let d = scratch("relogin");
        let (link, target) = (d.join("auth.json"), d.join("user-auth.json"));
        std::fs::write(&target, "old").unwrap();
        link_auth(&link, &target).unwrap();
        let in_place = || std::fs::write(&target, "in place").unwrap();
        let renamed = || {
            std::fs::write(d.join("tmp"), "renamed").unwrap();
            std::fs::rename(d.join("tmp"), &target).unwrap();
        };
        let removed_first = || {
            std::fs::remove_file(&target).unwrap();
            std::fs::write(&target, "removed first").unwrap();
        };
        for (sign_in, text) in [(&in_place as &dyn Fn(), "in place"), (&renamed, "renamed"), (&removed_first, "removed first")] {
            sign_in();
            assert_eq!(std::fs::read_to_string(&link).unwrap(), text);
            assert_eq!(link_auth(&link, &target), Ok(()));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The account is asked with what the app-server gets, except for the user's own Codex home.
    #[test]
    fn the_account_check_gets_none_of_the_shells_other_variables() {
        let env = account_env(Path::new("/opt/tools/bin/codex"));
        assert!(env.path.to_str().unwrap().starts_with("/opt/tools/bin:"), "node is next to codex");
        // Cargo sets this one for every test.
        assert!(env.remove.iter().any(|k| k == "CARGO_MANIFEST_DIR"));
        assert!(!env.remove.iter().any(|k| ["HOME", "PATH", "CODEX_HOME", "LANG", "TMPDIR"].contains(&k.as_str())));
    }

    #[test]
    fn a_real_auth_file_is_never_deleted_and_counts_as_a_split() {
        let d = scratch("auth");
        let (link, target) = (d.join("auth.json"), d.join("user-auth.json"));
        link_auth(&link, &target).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        // A link elsewhere is pointed back.
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(d.join("other.json"), &link).unwrap();
        link_auth(&link, &target).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        // Codex replaced the link with its own copy: left alone, and Codex is unavailable.
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "{\"tokens\":\"robin-copy\"}").unwrap();
        assert_eq!(link_auth(&link, &target).unwrap_err(), "codex_auth_split");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "{\"tokens\":\"robin-copy\"}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_sign_in_newer_than_robins_own_copy_is_linked_and_the_copy_kept() {
        let d = scratch("split-relogin");
        let (link, target) = (d.join("auth.json"), d.join("user-auth.json"));
        let write = |p: &Path, text: &str, secs: u64| {
            std::fs::write(p, text).unwrap();
            let t = std::time::UNIX_EPOCH + Duration::from_secs(secs);
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        write(&target, "first", 1000);
        for (copy, sign_in, at) in [("copy one", "second", 2000), ("copy two", "third", 4000)] {
            let _ = std::fs::remove_file(&link);
            // Codex refreshed into Robin's own copy: that one may be the only sign-in that still works.
            write(&link, copy, at);
            assert_eq!(link_auth(&link, &target).unwrap_err(), "codex_auth_split");
            assert_eq!(std::fs::read_to_string(&link).unwrap(), copy);
            write(&target, sign_in, at + 1000);
            assert_eq!(link_auth(&link, &target), Ok(()));
            assert_eq!(std::fs::read_link(&link).unwrap(), target);
            assert_eq!(std::fs::read_to_string(&target).unwrap(), sign_in);
        }
        let mut kept: Vec<String> = std::fs::read_dir(&d).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("auth.json.old-"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["copy one", "copy two"], "a second one never replaces the first");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn the_app_server_gets_a_bare_environment_and_umask_077() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("env");
        let bin = d.join("codex");
        std::fs::write(&bin, "#!/bin/sh\numask > \"$CODEX_HOME/umask\"\nenv > \"$CODEX_HOME/env\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (_w, _r, child) = (launcher(bin, home.clone()))().unwrap();
        child.unwrap().wait().await.unwrap();
        let env = std::fs::read_to_string(home.join("env")).unwrap();
        let keys: Vec<&str> = env.lines().filter_map(|l| l.split_once('=').map(|(k, _)| k)).filter(|k| !matches!(*k, "PWD" | "SHLVL" | "_" | "OLDPWD")).collect();
        let mut keys = keys;
        keys.sort();
        assert_eq!(keys, ["CODEX_HOME", "HOME", "LANG", "PATH", "TMPDIR"]);
        assert_eq!(std::fs::read_to_string(home.join("umask")).unwrap().trim(), "0077");
        assert_eq!(std::fs::metadata(home.join("env")).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&d);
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
        let mut t = c.thread("", "You answer with strict JSON only.", "low").await.expect("thread");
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
        let mut t = c.thread("", "You answer with strict JSON only.", "low").await.expect("thread");
        let t2 = std::time::Instant::now();
        let a = t.turn(input(&q), |_| {}).await.expect("image turn");
        println!("image turn {} ms: {a}", t2.elapsed().as_millis());
        assert!(a.contains("Network"), "{a}");

        let mut t = c.thread("", "You answer in plain text.", "low").await.expect("thread");
        let long = json!([{"type": "text", "text": "Write the numbers from 1 to 600 in words, separated by commas."}]);
        let r = tokio::time::timeout(Duration::from_millis(1500), t.turn(input(&long), |_| {})).await;
        assert!(r.is_err(), "cancelled while running");
        drop(t);
        let mut t = c.thread("", "You answer with strict JSON only.", "low").await.expect("thread after cancel");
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
