//! Model sessions: every model call in robind goes through here (Look, Hands, ambient help, notification summary).
//!
//! Two backends behind one `Session`/`Pool` API. `codex` (the default, `brain` in settings.json) is one warm
//! `codex app-server` on the user's ChatGPT account, one ephemeral thread per conversation (see `codex.rs` and
//! docs/BRAINS.md). `claude` is `claude -p` in streaming JSON mode on the user's Claude subscription, one process per
//! conversation, started and warmed ahead of time. When Codex is missing, signed out or its process fails, calls fall
//! back to Claude, and the log says why once (a code, never content).
//!
//! Either way a conversation holds one question: a screenshot is in exactly one conversation and gone when it ends.
//! The Claude CLI must report `apiKeySource: "none"` (the subscription). Every API-key variable is removed from its env.
use crate::codex::{self, Codex};
use crate::settings::Ai;
use crate::sign_in::RunEnv;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::rc::Rc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const STRIP_ENV: &[&str] =
    &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX"];

/// `ROBIN_CLAUDE`, then `claude` on PATH, then the usual install places (a login item gets a bare PATH).
pub fn find_claude() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROBIN_CLAUDE").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    path_dirs
        .into_iter()
        .chain([home.join(".local/bin"), home.join(".claude/local"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()])
        .map(|d| d.join("claude"))
        .find(|p| p.is_file())
}

/// Streaming events of one turn.
pub enum TurnEv<'a> {
    FirstToken,
    Text(&'a str),
}

pub type LocalFut<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A model service: opens conversations.
pub trait Backend {
    /// `codex` or `claude` (audit records and logs).
    fn name(&self) -> &'static str;
    /// The model it runs for a caller that asked for `asked` (a Claude alias such as `haiku`).
    fn model(&self, asked: &str) -> String;
    /// A new conversation with `system` as its instructions. `warm` is a first message some backends send so the next
    /// turn starts hot (Claude); Codex threads are ready without one.
    fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>>;
}

/// One conversation with a backend.
pub trait Conversation {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>>;
    /// False when it can no longer answer (its process ended, or Codex is paused).
    fn alive(&self) -> bool {
        true
    }
}

/// `claude -p` processes.
pub struct ClaudeBackend {
    pub claude: Option<PathBuf>,
}

impl Backend for ClaudeBackend {
    fn name(&self) -> &'static str {
        "claude"
    }
    fn model(&self, asked: &str) -> String {
        asked.to_string()
    }
    fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (claude, model, system, effort, warm) = (self.claude.clone(), model.to_string(), system.to_string(), effort.to_string(), warm.map(str::to_string));
        Box::pin(async move {
            let claude = claude.ok_or("no_claude")?;
            let mut p = ClaudeProc::spawn(&claude, &model, &system, &effort).await?;
            if let Some(w) = warm {
                p.turn(json!([{"type": "text", "text": w}]), &mut |_| {}).await?;
            }
            Ok(Box::new(p) as Box<dyn Conversation>)
        })
    }
}

/// The user's own `claude`, looked for at each conversation: it may be installed while robind runs.
struct InstalledClaude;

impl Backend for InstalledClaude {
    fn name(&self) -> &'static str {
        "claude"
    }
    fn model(&self, asked: &str) -> String {
        asked.to_string()
    }
    fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        ClaudeBackend { claude: find_claude() }.open(model, system, effort, warm)
    }
}

/// The warm Codex app-server.
impl Backend for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }
    fn model(&self, _asked: &str) -> String {
        Codex::model(self).to_string()
    }
    fn open(&self, _model: &str, system: &str, effort: &str, _warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (me, system, effort) = (self.clone(), system.to_string(), effort.to_string());
        Box::pin(async move { Ok(Box::new(me.thread(&system, &effort).await?) as Box<dyn Conversation>) })
    }
}

impl Conversation for codex::Thread {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
        Box::pin(async move {
            codex::Thread::turn(self, codex::input(&content), |t| match t {
                None => on(TurnEv::FirstToken),
                Some(s) => on(TurnEv::Text(s)),
            })
            .await
        })
    }

    fn alive(&self) -> bool {
        codex::Thread::alive(self)
    }
}

/// `ROBIN_BRAIN`: Codex unless it says `claude`.
pub fn codex_selected(v: Option<&str>) -> bool {
    !v.is_some_and(|v| v.trim().eq_ignore_ascii_case("claude"))
}

/// `ROBIN_HANDS_BRAIN`: Hands runs on Claude unless it says `codex` (the Codex terra eval scored 14/20 against 19/20 on Claude).
pub fn hands_on_claude(v: Option<&str>) -> bool {
    !v.is_some_and(|v| v.trim().eq_ignore_ascii_case("codex"))
}

/// The fallback note for the log: the backends and a reason code only.
pub fn fallback_note(from: &str, reason: &str, to: &str) -> String {
    let code: String = reason.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect();
    format!("robind: brain {from} unavailable ({code}), using {to}")
}

/// Picks the backend for each conversation: the first AI (Codex, or Claude for Hands) when it works, the other
/// otherwise. Which ones there are is looked at each time, so an AI installed while robind runs is used at once.
#[derive(Clone)]
pub struct Brain {
    /// Codex when it is not the app-server below (tests).
    primary: Option<Rc<dyn Backend>>,
    /// The Codex app-server, which the live diagram uses too (it runs its own sessions). Every clone shares it, so one
    /// that starts later is there for all.
    codex: Rc<RefCell<Option<Codex>>>,
    /// The model and effort of Codex when the user picked it ([`Brain::look`]).
    codex_pick: Option<Rc<(String, String)>>,
    claude: Rc<dyn Backend>,
    /// `claude` is installed. `None`: looked up each time.
    claude_ok: Option<bool>,
    /// Hands: Claude is asked before Codex when both are there.
    claude_first: bool,
    /// The first AI and why it failed last (None while it works), so the log says it once per outage.
    down: Rc<RefCell<Option<(&'static str, String)>>>,
    faults: Faults,
}

/// Why the last request to each AI failed, by backend name. Every brain of this robind shares one (`for_hands`).
#[derive(Clone, Default)]
struct Faults(Rc<RefCell<HashMap<&'static str, Fault>>>);

struct Fault {
    code: String,
    /// It failed to open a conversation. Then one that opens ends the fault. After a failed turn only a turn that works
    /// does: a conversation also opens at the usage limit.
    opening: bool,
}

impl Faults {
    fn note<T>(&self, ai: &'static str, opening: bool, r: &Result<T, String>) {
        let mut faults = self.0.borrow_mut();
        let old = faults.get(ai);
        match r {
            Ok(_) if !opening || old.is_some_and(|f| f.opening) => {
                faults.remove(ai);
            }
            // While Codex is paused it refuses new threads with the code of the turn that paused it.
            Err(e) if old.is_none_or(|f| f.code != *e) => {
                faults.insert(ai, Fault { code: e.clone(), opening });
            }
            _ => {}
        }
    }
}

thread_local! {
    static BRAIN: RefCell<Option<Brain>> = const { RefCell::new(None) };
}

impl Brain {
    pub fn new(primary: Option<Rc<dyn Backend>>, claude: Rc<dyn Backend>, claude_ok: bool) -> Brain {
        Brain {
            primary, codex: Rc::default(), codex_pick: None, claude, claude_ok: Some(claude_ok), claude_first: false,
            down: Rc::default(), faults: Faults::default(),
        }
    }

    /// Claude only (tests, evals that ask for it, and the default before `install`).
    pub fn claude_only() -> Brain {
        Brain { claude_ok: None, ..Brain::new(None, Rc::new(InstalledClaude), false) }
    }

    /// The brain of the AI the user picked (`Settings::brain`), with `ROBIN_CODEX_MODEL` and `ROBIN_CODEX_EFFORT`.
    /// Starts the Codex app-server (needs a runtime).
    pub fn from_env(pick: Ai) -> Brain {
        let mut b = Brain::claude_only();
        if pick == Ai::Claude {
            eprintln!("robind: brain claude");
            return b;
        }
        let env = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| d.into());
        b.codex_pick = Some(Rc::new((env("ROBIN_CODEX_MODEL", codex::DEFAULT_MODEL), env("ROBIN_CODEX_EFFORT", codex::DEFAULT_EFFORT))));
        b.look();
        if b.codex.borrow().is_none() && b.fault(Ai::Codex).is_none() {
            eprintln!("{}", fallback_note("codex", "codex_missing", "claude"));
        }
        b
    }

    /// Starts Codex when the user picked it and it was not installed until now, and tells it whether Claude can take over
    /// a slow turn. Needs a runtime.
    pub fn look(&self) {
        let Some(pick) = &self.codex_pick else { return };
        let missing = self.codex.borrow().is_none();
        if let Some(bin) = missing.then(codex::find_codex).flatten() {
            let (model, effort) = &**pick;
            match codex::robin_home() {
                Ok(home) => {
                    let c = Codex::new(codex::launcher(bin, home.clone()), home, model, effort);
                    c.warm();
                    eprintln!("robind: brain codex {model} effort {effort}, warm app-server starting");
                    self.faults.0.borrow_mut().remove("codex");
                    *self.codex.borrow_mut() = Some(c);
                }
                Err(_) if self.fault(Ai::Codex).is_none() => {
                    self.faults.note::<()>("codex", true, &Err("codex_home".into()));
                    eprintln!("{}", fallback_note("codex", "codex_home", "claude"));
                }
                Err(_) => {}
            }
        }
        if let Some(c) = &*self.codex.borrow() {
            c.set_fallback(self.claude_ok());
        }
    }

    fn claude_ok(&self) -> bool {
        self.claude_ok.unwrap_or_else(|| find_claude().is_some())
    }

    /// The AI that is asked first, if there are two, and the one after it.
    fn ais(&self) -> (Option<Rc<dyn Backend>>, Rc<dyn Backend>) {
        let codex = self.primary.clone().or_else(|| self.codex().map(|c| Rc::new(c) as Rc<dyn Backend>));
        match codex {
            Some(c) if self.claude_first && self.claude_ok() => (Some(self.claude.clone()), c),
            codex => (codex, self.claude.clone()),
        }
    }

    /// The brain Hands uses. On Claude (`claude` true) its conversations open on `claude -p`, and on Codex only when
    /// that fails (signed out, at its limit). While `claude` is not installed, or this brain has no Codex to differ
    /// from, Hands asks like this brain.
    pub fn for_hands(&self, claude: bool) -> Brain {
        if !claude {
            return self.clone();
        }
        if self.ais().0.is_some() && !self.claude_ok() {
            eprintln!("robind: hands claude unavailable (no_claude), using codex");
        }
        Brain { claude_first: true, down: Rc::default(), ..self.clone() }
    }

    /// Makes this the brain every `Pool` and `Session::open` on this thread uses.
    pub fn install(self) {
        BRAIN.with(|b| *b.borrow_mut() = Some(self));
    }

    pub fn current() -> Brain {
        BRAIN.with(|b| b.borrow_mut().get_or_insert_with(Brain::claude_only).clone())
    }

    /// A model can be asked at all.
    pub fn available(&self) -> bool {
        self.look();
        self.ais().0.is_some() || self.claude_ok()
    }

    pub fn codex(&self) -> Option<Codex> {
        self.codex.borrow().clone()
    }

    /// The backend and model the next conversation will use, for audit records.
    pub fn active(&self, asked: &str) -> (&'static str, String) {
        let (first, then) = self.ais();
        let down = self.down.borrow().as_ref().map(|d| d.0);
        let ai = first.filter(|p| down != Some(p.name())).unwrap_or(then);
        (ai.name(), ai.model(asked))
    }

    /// The AIs a question can go to, in the order they are tried.
    pub fn order(&self) -> Vec<&'static str> {
        let (first, then) = self.ais();
        first.iter().map(|p| p.name()).chain([then.name()]).collect()
    }

    /// Claude answers what Codex can't, also while Codex is not installed.
    pub fn falls_back(&self) -> bool {
        self.codex_pick.is_some() || self.ais().0.is_some()
    }

    /// Why the last request to this AI failed, as a code. None when it worked or nothing was asked.
    pub fn fault(&self, ai: Ai) -> Option<String> {
        let codex = self.codex().filter(|_| ai == Ai::Codex).and_then(|c| c.fault());
        codex.or_else(|| self.faults.0.borrow().get(ai.name()).map(|f| f.code.clone()))
    }

    /// The user signed in to this AI: its last failure is forgotten, and Codex starts again at once.
    pub fn signed_in(&self, ai: Ai) {
        self.faults.0.borrow_mut().remove(ai.name());
        if let Some(c) = self.codex().filter(|_| ai == Ai::Codex) {
            c.signed_in();
        }
    }

    /// The AI asked first failed with `reason`, and `then` is asked.
    fn failed(&self, first: &'static str, reason: &str, then: &'static str) {
        let mut d = self.down.borrow_mut();
        if d.as_ref().is_none_or(|d| d.0 != first || d.1 != reason) {
            eprintln!("{}", fallback_note(first, reason, then));
            *d = Some((first, reason.to_string()));
        }
    }

    /// The AI asked first answered.
    fn works(&self, first: &'static str) {
        if self.down.borrow_mut().take().is_some() {
            eprintln!("robind: brain {first} back");
        }
    }

    /// A conversation on `then` after the first AI failed with `why`. When this one fails with nothing the user can fix
    /// (it is not installed, say), the first one's limit, sign-in or missing network stays the reason.
    async fn open_fallback(&self, then: &Rc<dyn Backend>, model: &str, system: &str, effort: &str, warm: Option<&str>, why: Option<&str>) -> Result<Box<dyn Conversation>, String> {
        let fixable = |c: &str| ["_limit", "_signed_out", "_offline"].iter().any(|k| c.ends_with(k));
        let r = then.open(model, system, effort, warm).await;
        // A program that is not there did not fail: once it is installed, nothing is known against it.
        if !matches!(&r, Err(e) if e == "no_claude" && !self.claude_ok()) {
            self.faults.note(then.name(), true, &r);
        }
        r.map_err(|e| match why {
            Some(w) if fixable(w) && !fixable(&e) => w.to_string(),
            _ => e,
        })
    }

    /// A new conversation: the first AI's when it opens, the other's otherwise.
    pub async fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> Result<Session, String> {
        self.look();
        let (first, then) = self.ais();
        let mut why = None;
        if let Some(p) = first {
            let r = p.open(model, system, effort, warm).await;
            self.faults.note(p.name(), true, &r);
            match r {
                Ok(conv) => {
                    let backend = p.name();
                    let retry = Retry { brain: self.clone(), first: p, then, model: model.into(), system: system.into(), effort: effort.into() };
                    return Ok(Session { conv, backend, turns: 0, retry: Some(retry), faults: self.faults.clone() });
                }
                Err(e) => {
                    self.failed(p.name(), &e, then.name());
                    why = Some(e);
                }
            }
        }
        let conv = self.open_fallback(&then, model, system, effort, warm, why.as_deref()).await?;
        Ok(Session { conv, backend: then.name(), turns: 0, retry: None, faults: self.faults.clone() })
    }
}

/// What a primary conversation needs to start again on the fallback.
struct Retry {
    brain: Brain,
    first: Rc<dyn Backend>,
    then: Rc<dyn Backend>,
    model: String,
    system: String,
    effort: String,
}

/// One conversation. Dropping it ends it (the Claude process is killed, the Codex thread unloaded).
pub struct Session {
    conv: Box<dyn Conversation>,
    backend: &'static str,
    turns: u32,
    retry: Option<Retry>,
    faults: Faults,
}

impl Session {
    /// A conversation from the installed brain.
    pub async fn open(model: &str, system: &str, effort: &str) -> Result<Session, String> {
        Brain::current().open(model, system, effort, None).await
    }

    pub fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn alive(&self) -> bool {
        self.conv.alive()
    }

    /// Sends one user message and streams the reply. Returns the whole text. When the first turn of a primary
    /// conversation fails (the process died, signed out, a refused tool), it is asked once more on the fallback. A
    /// later turn is not: the fallback would not have the conversation so far.
    pub async fn turn(&mut self, content: Value, mut on: impl FnMut(TurnEv)) -> Result<String, String> {
        let first = self.turns == 0;
        self.turns += 1;
        let r = self.conv.turn(content.clone(), &mut on).await;
        self.faults.note(self.backend, false, &r);
        let Some(retry) = self.retry.as_ref() else { return r };
        match r {
            Ok(t) => {
                retry.brain.works(retry.first.name());
                Ok(t)
            }
            Err(e) if first => {
                let rt = self.retry.take().expect("checked");
                // The server refused the request (an idle thread it unloaded): once more on a fresh primary thread.
                if e == "codex_error" {
                    if let Ok(mut conv) = rt.first.open(&rt.model, &rt.system, &rt.effort, None).await {
                        if let Ok(t) = conv.turn(content.clone(), &mut on).await {
                            self.conv = conv;
                            let r = Ok(t);
                            self.faults.note(self.backend, false, &r);
                            return r;
                        }
                    }
                }
                rt.brain.failed(rt.first.name(), &e, rt.then.name());
                self.conv = rt.brain.open_fallback(&rt.then, &rt.model, &rt.system, &rt.effort, None, Some(&e)).await?;
                self.backend = rt.then.name();
                let r = self.conv.turn(content, &mut on).await;
                self.faults.note(self.backend, false, &r);
                r
            }
            Err(e) => Err(e),
        }
    }
}

/// Why a Claude turn failed, as a code: `code` is the CLI's own, `text` the failed reply (never kept).
fn claude_error(code: Option<&str>, text: &str) -> &'static str {
    use crate::diagram::session::Problem;
    let t = text.to_lowercase();
    let has = |k: &[&str]| k.iter().any(|k| t.contains(k));
    // A busy server, sent with the same code as a usage limit: asking again works.
    if has(&["not your usage limit", "temporarily limiting"]) {
        return "model";
    }
    match Problem::of(code, "") {
        Some(Problem::Limit) => return "claude_limit",
        Some(Problem::SignIn) => return "claude_signed_out",
        None => {}
    }
    if has(&["unable to connect", "connection error"]) {
        return "claude_offline";
    }
    // "Context limit reached" and other limits are not the plan's.
    if has(&["usage limit", "spend limit"]) || (has(&["hit your", "limit reached"]) && t.contains("limit") && !t.contains("context")) {
        return "claude_limit";
    }
    match Problem::of(None, text) {
        Some(Problem::SignIn) => "claude_signed_out",
        _ => "model",
    }
}

/// Failed connections in one turn after which it ends as offline. Both CLIs retry for longer than the callers wait.
pub const OFFLINE_RETRIES: u32 = 2;

/// The PATH `claude` gets: its own folder, Robin's PATH, then the usual places. An npm `claude` is a node script, and
/// an app opened from Finder has a PATH without node.
pub(crate) fn claude_path(claude: &Path) -> String {
    let dir = claude.parent().map(|d| d.display().to_string()).unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{dir}:{path}:{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
}

/// What `claude auth login` and `claude auth status` get: the PATH and the removed variables of every `claude` here.
pub fn account_env(claude: &Path) -> RunEnv {
    RunEnv { path: claude_path(claude).into(), remove: STRIP_ENV.iter().map(|k| k.to_string()).collect() }
}

/// One `claude -p` process.
struct ClaudeProc {
    child: RefCell<Child>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl ClaudeProc {
    async fn spawn(claude: &Path, model: &str, system: &str, effort: &str) -> Result<ClaudeProc, String> {
        let mut cmd = Command::new(claude);
        cmd.args(["-p", "--model", model, "--effort", effort, "--system-prompt", system, "--tools", ""])
            .args(["--settings", "{\"disableAllHooks\":true}", "--strict-mcp-config", "--disable-slash-commands"])
            .args(["--no-session-persistence", "--input-format", "stream-json", "--output-format", "stream-json"])
            .args(["--include-partial-messages", "--verbose"])
            // No CLAUDE.md or project context: only the system prompt, the image and the question.
            .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
            .env("PATH", claude_path(claude))
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for k in STRIP_ENV {
            cmd.env_remove(k);
        }
        let mut child = cmd.spawn().map_err(|_| "no_claude".to_string())?;
        let stdin = child.stdin.take().ok_or("no_claude")?;
        let stdout = child.stdout.take().ok_or("no_claude")?;
        Ok(ClaudeProc { child: RefCell::new(child), stdin, lines: BufReader::new(stdout).lines() })
    }

    async fn turn(&mut self, content: Value, on: &mut dyn FnMut(TurnEv)) -> Result<String, String> {
        let mut msg = json!({"type": "user", "message": {"role": "user", "content": content}}).to_string();
        msg.push('\n');
        self.stdin.write_all(msg.as_bytes()).await.map_err(|_| "model")?;
        self.stdin.flush().await.map_err(|_| "model")?;
        let mut text = String::new();
        let mut first = true;
        // The CLI's error code comes on the made-up reply before the result.
        let mut code: Option<String> = None;
        let mut unconnected = 0;
        while let Some(line) = self.lines.next_line().await.map_err(|_| "model")? {
            let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
            match ev["type"].as_str() {
                Some("system") if ev["subtype"] == "init" => {
                    if ev["apiKeySource"] != "none" {
                        return Err("api_key".into());
                    }
                }
                // No HTTP status: the connection itself failed.
                Some("system") if ev["subtype"] == "api_retry" && ev["error_status"].is_null() => {
                    unconnected += 1;
                    if unconnected >= OFFLINE_RETRIES {
                        return Err("claude_offline".into());
                    }
                }
                Some("stream_event") if ev["event"]["type"] == "content_block_delta" => {
                    if let Some(d) = ev["event"]["delta"]["text"].as_str() {
                        if first {
                            first = false;
                            on(TurnEv::FirstToken);
                        }
                        text.push_str(d);
                        on(TurnEv::Text(&text));
                    }
                }
                Some("assistant") => {
                    if let Some(c) = ev["error"].as_str() {
                        code = Some(c.to_string());
                    }
                }
                Some("result") => {
                    if ev["is_error"] == true {
                        return Err(claude_error(code.as_deref(), ev["result"].as_str().unwrap_or("")).into());
                    }
                    if text.is_empty() {
                        text = ev["result"].as_str().unwrap_or("").to_string();
                    }
                    return Ok(text);
                }
                _ => {}
            }
        }
        Err("model".into())
    }
}

impl Conversation for ClaudeProc {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
        Box::pin(ClaudeProc::turn(self, content, on))
    }

    fn alive(&self) -> bool {
        matches!(self.child.borrow_mut().try_wait(), Ok(None))
    }
}

pub const LOOK_WARM: &str = "Warm-up, no screenshot yet. Reply {\"marks\":[],\"say\":\"ok\"}";

/// After this long without a question or a wake word the warm conversations are stopped (a Claude process is about
/// 150 MB; the Codex app-server itself stays up).
pub const IDLE_SLEEP_MS: f64 = 600_000.0;

/// How long one warm-up may take.
const WARM_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Keeps `spares` warmed sessions ready. Single-threaded (robind runs a current-thread runtime).
/// Sleeps (stops them) after IDLE_SLEEP_MS without use, and warms again on the wake word.
#[derive(Clone)]
pub struct Pool {
    inner: Rc<RefCell<PoolInner>>,
}

struct PoolInner {
    brain: Brain,
    model: String,
    system: String,
    effort: String,
    warm: String,
    spares: usize,
    ready: VecDeque<Session>,
    warming: usize,
    last_active: f64,
    asleep: bool,
    /// Bumped on sleep: a warm-up that finishes afterwards is dropped.
    gen: u64,
}

impl Pool {
    pub fn new(model: &str, system: &str, spares: usize, now: f64) -> Self {
        Self::with_brain(Brain::current(), model, system, spares, now)
    }

    /// A pool with its own effort and warm-up message (Hands: low for the fast tier, medium for the strong one).
    pub fn with_options(brain: Brain, model: &str, system: &str, spares: usize, now: f64, effort: &str, warm: &str) -> Self {
        let p = Self::with_brain(brain, model, system, spares, now);
        {
            let mut i = p.inner.borrow_mut();
            i.effort = effort.into();
            i.warm = warm.into();
        }
        p
    }

    pub fn with_brain(brain: Brain, model: &str, system: &str, spares: usize, now: f64) -> Self {
        let inner = PoolInner {
            brain, model: model.into(), system: system.into(), effort: "low".into(), warm: LOOK_WARM.into(), spares, ready: VecDeque::new(), warming: 0,
            last_active: now, asleep: false, gen: 0,
        };
        Pool { inner: Rc::new(RefCell::new(inner)) }
    }

    /// The wake word was heard: warm up again if asleep.
    pub fn wake(&self, now: f64) {
        {
            let mut i = self.inner.borrow_mut();
            i.last_active = now;
            i.asleep = false;
        }
        self.fill();
    }

    /// Stops the warm sessions after IDLE_SLEEP_MS without use. True when it went to sleep now.
    pub fn sleep_if_idle(&self, now: f64) -> bool {
        let mut i = self.inner.borrow_mut();
        if i.asleep || now < i.last_active + IDLE_SLEEP_MS {
            return false;
        }
        i.asleep = true;
        i.gen += 1;
        i.ready.clear(); // dropping ends each conversation
        true
    }

    /// When `sleep_if_idle` has work to do.
    pub fn idle_deadline(&self) -> Option<f64> {
        let i = self.inner.borrow();
        (!i.asleep).then_some(i.last_active + IDLE_SLEEP_MS)
    }

    pub fn ready_or_warming(&self) -> usize {
        let i = self.inner.borrow();
        i.ready.len() + i.warming
    }

    pub fn model(&self) -> String {
        self.inner.borrow().model.clone()
    }

    /// The backend and model the next session will use (audit records).
    pub fn active(&self) -> (&'static str, String) {
        let i = self.inner.borrow();
        i.brain.active(&i.model)
    }

    /// A model can be asked at all.
    pub fn available(&self) -> bool {
        self.inner.borrow().brain.available()
    }

    /// Starts warming sessions until `spares` are ready or warming. Needs a `LocalSet`.
    pub fn fill(&self) {
        let (brain, model, system, effort, warm, n, gen) = {
            let i = self.inner.borrow();
            if !i.brain.available() || i.asleep {
                return;
            }
            let n = i.spares.saturating_sub(i.ready.len() + i.warming);
            (i.brain.clone(), i.model.clone(), i.system.clone(), i.effort.clone(), i.warm.clone(), n, i.gen)
        };
        for _ in 0..n {
            self.inner.borrow_mut().warming += 1;
            let me = self.clone();
            let (b, m, s, e, w) = (brain.clone(), model.clone(), system.clone(), effort.clone(), warm.clone());
            tokio::task::spawn_local(async move {
                // A warm-up that never answers must not hold its place: dropping it kills its process.
                let r = tokio::time::timeout(WARM_WAIT, b.open(&m, &s, &e, Some(&w))).await.unwrap_or_else(|_| Err("model_timeout".into()));
                let mut i = me.inner.borrow_mut();
                i.warming -= 1;
                match r {
                    Ok(s) if i.gen == gen => i.ready.push_back(s),
                    Ok(_) => {} // went to sleep meanwhile: dropped, which ends it
                    Err(e) => eprintln!("robind: model warm-up failed ({e})"),
                }
            });
        }
    }

    /// A warmed session if one is ready, otherwise a fresh one (slower). Refills in the background. A warmed session
    /// whose process ended is dropped: its turn would fail and leave no time for the fallback.
    pub async fn take(&self, now: f64) -> Result<Session, String> {
        let ready = {
            let mut i = self.inner.borrow_mut();
            i.last_active = now;
            i.asleep = false;
            i.ready.retain(Session::alive);
            i.ready.pop_front()
        };
        self.fill();
        if let Some(s) = ready {
            return Ok(s);
        }
        let (brain, model, system, effort) = {
            let i = self.inner.borrow();
            (i.brain.clone(), i.model.clone(), i.system.clone(), i.effort.clone())
        };
        brain.open(&model, &system, &effort, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A backend that answers "<name>:<text>", or fails opening / the first turn.
    struct FakeBackend {
        name: &'static str,
        fail_open: bool,
        fail_turns: Rc<Cell<u32>>,
        opened: Rc<Cell<u32>>,
    }

    struct FakeConv {
        name: &'static str,
        fail_turns: Rc<Cell<u32>>,
    }

    impl Conversation for FakeConv {
        fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
            Box::pin(async move {
                if self.fail_turns.get() > 0 {
                    self.fail_turns.set(self.fail_turns.get() - 1);
                    return Err("codex_down".into());
                }
                let t = format!("{}:{}", self.name, content[0]["text"].as_str().unwrap_or(""));
                on(TurnEv::FirstToken);
                on(TurnEv::Text(&t));
                Ok(t)
            })
        }
    }

    impl Backend for FakeBackend {
        fn name(&self) -> &'static str {
            self.name
        }
        fn model(&self, asked: &str) -> String {
            if self.name == "codex" { "terra".into() } else { asked.into() }
        }
        fn open(&self, _m: &str, _s: &str, _e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
            self.opened.set(self.opened.get() + 1);
            let (fail, name, ft) = (self.fail_open, self.name, self.fail_turns.clone());
            Box::pin(async move {
                if fail {
                    return Err("codex_signed_out".into());
                }
                Ok(Box::new(FakeConv { name, fail_turns: ft }) as Box<dyn Conversation>)
            })
        }
    }

    fn fake(name: &'static str, fail_open: bool, fail_turns: u32) -> Rc<FakeBackend> {
        Rc::new(FakeBackend { name, fail_open, fail_turns: Rc::new(Cell::new(fail_turns)), opened: Rc::default() })
    }

    fn text(t: &str) -> Value {
        json!([{"type": "text", "text": t}])
    }

    #[test]
    fn hands_ask_claude_first_once_it_is_installed() {
        let mut hands = Brain::new(Some(fake("codex", false, 0)), fake("claude", false, 0), false).for_hands(true);
        assert_eq!(hands.order(), ["codex", "claude"]);
        hands.claude_ok = Some(true);
        assert_eq!(hands.order(), ["claude", "codex"]);
    }

    #[test]
    fn codex_is_the_default_and_claude_is_chosen_by_name() {
        assert!(codex_selected(None));
        assert!(codex_selected(Some("codex")));
        assert!(codex_selected(Some("")));
        assert!(!codex_selected(Some("claude")));
        assert!(!codex_selected(Some(" Claude ")));
    }

    #[test]
    fn hands_run_on_claude_unless_the_env_says_codex() {
        assert!(hands_on_claude(None));
        assert!(hands_on_claude(Some("")));
        assert!(hands_on_claude(Some("claude")));
        assert!(!hands_on_claude(Some("codex")));
        assert!(!hands_on_claude(Some(" Codex ")));
    }

    #[tokio::test]
    async fn hands_open_on_claude_by_default_and_everything_else_stays_on_codex() {
        let (codex, claude) = (fake("codex", false, 0), fake("claude", false, 0));
        let base = Brain::new(Some(codex.clone()), claude.clone(), true);
        let hands = base.for_hands(true);
        let pool = Pool::with_options(hands.clone(), "haiku", "sys", 0, 0.0, "low", "warm");
        assert_eq!(pool.active(), ("claude", "haiku".into()), "audit names Claude and the asked model");
        let mut s = pool.take(1.0).await.unwrap();
        assert_eq!(s.backend(), "claude");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q");
        assert_eq!(codex.opened.get(), 0, "Codex is not asked while Claude works");
        let o = base.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(o.backend(), "codex", "Look and ambient stay on Codex");
        assert_eq!(base.active("haiku"), ("codex", "terra".into()));
    }

    #[tokio::test]
    async fn hands_open_on_codex_when_asked_to() {
        let b = Brain::new(Some(fake("codex", false, 0)), fake("claude", false, 0), true).for_hands(false);
        let pool = Pool::with_options(b, "haiku", "sys", 0, 0.0, "low", "warm");
        assert_eq!(pool.active(), ("codex", "terra".into()));
        assert_eq!(pool.take(1.0).await.unwrap().backend(), "codex");
    }

    #[tokio::test]
    async fn hands_fall_back_to_codex_when_claude_is_missing() {
        let b = Brain::new(Some(fake("codex", false, 0)), fake("claude", false, 0), false).for_hands(true);
        assert_eq!(b.active("haiku"), ("codex", "terra".into()));
        assert_eq!(b.open("haiku", "sys", "low", None).await.unwrap().backend(), "codex");
    }

    #[tokio::test]
    async fn hands_move_to_codex_when_claude_fails_and_leave_the_others_alone() {
        let base = Brain::new(Some(fake("codex", false, 0)), fake("claude", false, 1), true);
        let hands = base.for_hands(true);
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "codex:q", "signed out or at the limit: asked on Codex");
        assert_eq!(hands.active("haiku"), ("codex", "terra".into()));
        assert_eq!(base.active("haiku"), ("codex", "terra".into()));
        assert!(base.down.borrow().is_none(), "Look does not think Codex is down");
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q", "Claude is tried again");
        assert_eq!(hands.active("haiku"), ("claude", "haiku".into()));
    }

    #[tokio::test]
    async fn the_last_failure_of_each_ai_is_kept_until_it_works_again() {
        let base = Brain::new(Some(fake("codex", false, 1)), fake("claude", false, 1), true);
        assert_eq!(base.order(), ["codex", "claude"]);
        let hands = base.for_hands(true);
        assert_eq!(hands.order(), ["claude", "codex"]);
        let faults = || (base.fault(Ai::Codex), base.fault(Ai::Claude));
        let down = || Some("codex_down".to_string());

        // Hands asks Claude, then Codex: both fail their first turn, and every brain sees it.
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert!(s.turn(text("q"), |_| {}).await.is_err());
        assert_eq!(faults(), (down(), down()));

        // A conversation that only opens proves nothing after a failed turn.
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(faults(), (down(), down()));
        s.turn(text("q"), |_| {}).await.unwrap();
        assert_eq!(faults(), (down(), None), "Claude answered");
        base.signed_in(Ai::Codex);
        assert_eq!(faults(), (None, None));
    }

    #[tokio::test]
    async fn an_ai_that_could_not_start_is_fine_again_once_it_starts() {
        let b = Brain::new(Some(fake("codex", true, 0)), fake("claude", false, 0), true);
        b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!((b.fault(Ai::Codex).as_deref(), b.fault(Ai::Claude)), (Some("codex_signed_out"), None));
        let again = Brain { primary: Some(fake("codex", false, 0)), ..b.clone() };
        again.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(b.fault(Ai::Codex), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_warm_up_that_never_answers_gives_its_place_back() {
        struct Hangs;
        impl Backend for Hangs {
            fn name(&self) -> &'static str {
                "claude"
            }
            fn model(&self, a: &str) -> String {
                a.into()
            }
            fn open(&self, _m: &str, _s: &str, _e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
                Box::pin(std::future::pending())
            }
        }
        tokio::task::LocalSet::new()
            .run_until(async {
                let p = Pool::with_brain(Brain::new(None, Rc::new(Hangs), true), "haiku", "sys", 1, 0.0);
                p.fill();
                assert_eq!(p.ready_or_warming(), 1);
                tokio::time::sleep(WARM_WAIT * 2).await;
                assert_eq!(p.ready_or_warming(), 0, "the next fill starts a new one");
            })
            .await;
    }

    #[tokio::test]
    async fn a_warm_claude_process_that_ended_is_not_alive() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("claude");
        // Answers the warm-up, then ends when told to. `helper` is only on the PATH through claude's own folder.
        std::fs::write(d.path().join("helper"), "#!/bin/sh\necho '{\"type\":\"result\",\"result\":\"ok\"}'\n").unwrap();
        std::fs::write(&bin, "#!/bin/sh\nread l\nhelper\nread l\n").unwrap();
        for f in ["helper", "claude"] {
            std::fs::set_permissions(d.path().join(f), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut p = ClaudeProc::spawn(&bin, "haiku", "sys", "low").await.unwrap();
        assert_eq!(p.turn(text("warm"), &mut |_| {}).await.unwrap(), "ok");
        assert!(Conversation::alive(&p));
        p.stdin.write_all(b"end\n").await.unwrap();
        for _ in 0..100 {
            if !Conversation::alive(&p) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("still counts as alive");
    }

    #[tokio::test]
    async fn the_primary_answers_when_it_works() {
        let b = Brain::new(Some(fake("codex", false, 0)), fake("claude", false, 0), true);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.backend(), "codex");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "codex:q");
        assert_eq!(b.active("haiku"), ("codex", "terra".into()));
    }

    #[tokio::test]
    async fn claude_answers_when_codex_cannot_open() {
        let claude = fake("claude", false, 0);
        let b = Brain::new(Some(fake("codex", true, 0)), claude.clone(), true);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.backend(), "claude");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q");
        assert_eq!(b.active("haiku"), ("claude", "haiku".into()), "audit names the backend actually in use");
        assert_eq!(claude.opened.get(), 1);
    }

    #[tokio::test]
    async fn without_claude_code_the_codex_sign_in_stays_the_reason() {
        let missing = || Rc::new(ClaudeBackend { claude: None });
        let b = Brain::new(Some(fake("codex", true, 0)), missing(), false);
        assert_eq!(b.open("haiku", "sys", "low", None).await.err().unwrap(), "codex_signed_out");
        // Codex down says nothing the user can act on: "is one of them installed" stays.
        let b = Brain::new(Some(fake("codex", false, 1)), missing(), false);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap_err(), "no_claude");
    }

    #[tokio::test]
    async fn a_failed_claude_turn_gives_its_reason_as_a_code() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("robin-brain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, (code, reply, want)) in [
            (r#""error":"rate_limit","#, "x", "claude_limit"),
            (r#""error":"authentication_failed","#, "x", "claude_signed_out"),
            ("", "Not logged in", "claude_signed_out"),
            ("", "API Error: Unable to connect to API (ENOTFOUND)", "claude_offline"),
            ("", "API Error: 500", "model"),
            ("", "API Error: Server is temporarily limiting requests (not your usage limit)", "model"),
            (r#""error":"rate_limit","#, "API Error: Server is temporarily limiting requests (not your usage limit)", "model"),
            ("", "Context limit reached", "model"),
            ("", "input length and max_tokens exceed context limit", "model"),
            ("", "You have hit your session limit", "claude_limit"),
            ("", "5-hour limit reached", "claude_limit"),
        ].into_iter().enumerate() {
            let bin = dir.join(format!("claude{i}"));
            let sh = format!("#!/bin/sh\nread l\necho '{{\"type\":\"assistant\",{code}\"message\":{{}}}}'\necho '{{\"type\":\"result\",\"is_error\":true,\"result\":\"{reply}\"}}'\n");
            std::fs::write(&bin, sh).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut s = Brain::new(None, Rc::new(ClaudeBackend { claude: Some(bin) }), true).open("haiku", "sys", "low", None).await.unwrap();
            assert_eq!(s.turn(text("q"), |_| {}).await.unwrap_err(), want);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_turn_that_keeps_failing_to_connect_ends_as_offline_while_the_cli_still_retries() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("robin-offline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let retry = |status: &str| format!("echo '{{\"type\":\"system\",\"subtype\":\"api_retry\",\"error_status\":{status}}}'\n");
        let ok = "echo '{\"type\":\"result\",\"is_error\":false,\"result\":\"hi\"}'\n";
        for (i, (lines, want)) in [
            // Never a result: the CLI is still waiting for its next try.
            (format!("{}{}exec sleep 30\n", retry("null"), retry("null")), Err("claude_offline".to_string())),
            (format!("{}{ok}", retry("null")), Ok("hi".to_string())),
            (format!("{}{}{ok}", retry("529"), retry("529")), Ok("hi".to_string())),
        ].into_iter().enumerate() {
            let bin = dir.join(format!("claude{i}"));
            std::fs::write(&bin, format!("#!/bin/sh\nread l\n{lines}")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut s = Brain::new(None, Rc::new(ClaudeBackend { claude: Some(bin) }), true).open("haiku", "sys", "low", None).await.unwrap();
            let r = tokio::time::timeout(std::time::Duration::from_secs(10), s.turn(text("q"), |_| {})).await.expect("does not wait for the retries");
            assert_eq!(r, want, "{i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_failed_first_codex_turn_is_asked_again_on_claude_but_a_later_one_is_not() {
        let b = Brain::new(Some(fake("codex", false, 1)), fake("claude", false, 0), true);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        let mut streamed = vec![];
        let r = s.turn(text("q"), |e| if let TurnEv::Text(t) = e { streamed.push(t.to_string()) }).await;
        assert_eq!(r.unwrap(), "claude:q");
        assert_eq!(streamed, vec!["claude:q"]);
        assert_eq!(s.backend(), "claude");

        let codex = fake("codex", false, 0);
        let b = Brain::new(Some(codex.clone()), fake("claude", false, 0), true);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("one"), |_| {}).await.unwrap(), "codex:one");
        codex.fail_turns.set(1);
        assert_eq!(s.turn(text("two"), |_| {}).await.unwrap_err(), "codex_down", "Claude would not have turn one");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_codex_turn_goes_to_claude_and_without_claude_leaves_codex_in_use() {
        use std::time::Duration;
        for claude_ok in [true, false] {
            let f = codex::fake::Fake::new();
            let c = Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), "m", "low", Duration::from_secs(1));
            let claude: Rc<dyn Backend> = if claude_ok { fake("claude", false, 0) } else { Rc::new(ClaudeBackend { claude: None }) };
            let b = Brain::new(None, claude, claude_ok);
            c.set_fallback(claude_ok);
            *b.codex.borrow_mut() = Some(c);
            let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
            let r = tokio::time::timeout(Duration::from_secs(20), s.turn(text("stall"), |_| {})).await;
            assert_eq!(r.ok(), claude_ok.then(|| Ok("claude:stall".to_string())), "without Claude only the caller's timeout ends it");
            let mut s = b.open("haiku", "sys", "low", None).await.expect("the next question is answered");
            let want = if claude_ok { "claude:q" } else { "re:q" };
            assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), want);
        }
    }

    #[tokio::test]
    async fn a_refused_request_is_asked_once_more_on_a_fresh_codex_thread() {
        struct Refused;
        impl Conversation for Refused {
            fn turn<'a>(&'a mut self, _c: Value, _on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
                Box::pin(async { Err("codex_error".to_string()) })
            }
        }
        struct Once(Rc<Cell<u32>>);
        impl Backend for Once {
            fn name(&self) -> &'static str {
                "codex"
            }
            fn model(&self, _a: &str) -> String {
                "terra".into()
            }
            fn open(&self, _m: &str, _s: &str, _e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
                let n = self.0.clone();
                n.set(n.get() + 1);
                Box::pin(async move {
                    if n.get() == 1 {
                        Ok(Box::new(Refused) as Box<dyn Conversation>)
                    } else {
                        Ok(Box::new(FakeConv { name: "codex", fail_turns: Rc::default() }) as Box<dyn Conversation>)
                    }
                })
            }
        }
        let opened = Rc::new(Cell::new(0));
        let b = Brain::new(Some(Rc::new(Once(opened.clone()))), fake("claude", false, 0), true);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "codex:q");
        assert_eq!(opened.get(), 2);
        assert_eq!(s.backend(), "codex");
    }

    #[tokio::test]
    async fn the_pool_drops_a_warmed_session_whose_codex_process_ended() {
        let alive = Rc::new(Cell::new(true));
        struct Conv(Rc<Cell<bool>>, &'static str);
        impl Conversation for Conv {
            fn turn<'a>(&'a mut self, _c: Value, _on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
                let r = if self.0.get() { Ok(self.1.to_string()) } else { Err("codex_down".to_string()) };
                Box::pin(async move { r })
            }
            fn alive(&self) -> bool {
                self.0.get()
            }
        }
        struct Dies(Rc<Cell<bool>>);
        impl Backend for Dies {
            fn name(&self) -> &'static str {
                "codex"
            }
            fn model(&self, _a: &str) -> String {
                "terra".into()
            }
            fn open(&self, _m: &str, _s: &str, _e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
                let up = self.0.clone();
                Box::pin(async move {
                    if up.get() { Ok(Box::new(Conv(up, "codex")) as Box<dyn Conversation>) } else { Err("codex_down".into()) }
                })
            }
        }
        let b = Brain::new(Some(Rc::new(Dies(alive.clone()))), fake("claude", false, 0), true);
        let p = Pool::with_brain(b, "haiku", "sys", 0, 0.0);
        let brain = p.inner.borrow().brain.clone();
        let s = brain.open("haiku", "sys", "low", None).await.unwrap();
        p.inner.borrow_mut().ready.push_back(s);
        alive.set(false);
        let mut s = p.take(1.0).await.unwrap();
        assert_eq!(s.backend(), "claude", "the dead warmed session is not handed out");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q");
    }

    /// The real app-server killed under a warm session: the next question is answered on Claude, and how long that
    /// takes. `cargo test -p robind --lib -- --ignored codex_live --nocapture`. Costs one Codex and one Claude call.
    #[tokio::test]
    #[ignore]
    async fn codex_live_fallback_after_the_app_server_is_killed() {
        let home = codex::robin_home().unwrap();
        let c = Codex::new(codex::launcher(codex::find_codex().expect("codex CLI"), home.clone()), home, codex::DEFAULT_MODEL, codex::DEFAULT_EFFORT);
        let claude = find_claude();
        let ok = claude.is_some();
        let b = Brain::new(Some(Rc::new(c.clone())), Rc::new(ClaudeBackend { claude }), ok);
        let p = Pool::with_brain(b.clone(), "haiku", "You answer with strict JSON only.", 0, 0.0);
        let warm = b.open("haiku", "You answer with strict JSON only.", "low", None).await.unwrap();
        assert_eq!(warm.backend(), "codex");
        p.inner.borrow_mut().ready.push_back(warm);
        let mut held = b.open("haiku", "You answer with strict JSON only.", "low", None).await.unwrap();
        // Kill the app-server (our only child process) and everything under it.
        let me = std::process::id().to_string();
        let kids = String::from_utf8(std::process::Command::new("pgrep").args(["-P", &me]).output().unwrap().stdout).unwrap();
        for k in kids.split_whitespace() {
            let _ = std::process::Command::new("pkill").args(["-9", "-P", k]).status();
            let _ = std::process::Command::new("kill").args(["-9", k]).status();
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!c.is_up(), "killed");
        let q = json!([{"type": "text", "text": "Reply {\"ok\":true}"}]);
        let t0 = std::time::Instant::now();
        let mut s = p.take(1.0).await.unwrap();
        let a = s.turn(q.clone(), |_| {}).await.expect("an answer");
        println!("pooled session after kill: backend {} in {} ms: {a}", s.backend(), t0.elapsed().as_millis());
        assert_eq!(s.backend(), "claude");
        let t1 = std::time::Instant::now();
        let a = held.turn(q, |_| {}).await.expect("an answer");
        println!("open session after kill: backend {} in {} ms: {a}", held.backend(), t1.elapsed().as_millis());
        assert_eq!(held.backend(), "claude");
    }

    #[test]
    fn the_fallback_note_carries_a_code_only() {
        let n = fallback_note("codex", "codex_down: user said \"my password is hunter2\"", "claude");
        assert_eq!(n, "robind: brain codex unavailable (codex_down), using claude");
    }

    #[test]
    fn pool_sleeps_after_ten_idle_minutes_and_wakes_on_the_wake_word() {
        let p = Pool::with_brain(Brain::new(None, Rc::new(ClaudeBackend { claude: None }), false), "haiku", "", 2, 1000.0);
        assert_eq!(p.idle_deadline(), Some(1000.0 + IDLE_SLEEP_MS));
        assert!(!p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS - 1.0));
        assert!(p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS));
        assert!(!p.sleep_if_idle(1000.0 + IDLE_SLEEP_MS * 2.0), "once");
        assert_eq!(p.idle_deadline(), None);
        p.wake(2_000_000.0);
        assert_eq!(p.idle_deadline(), Some(2_000_000.0 + IDLE_SLEEP_MS));
        // without a model nothing is started
        assert_eq!(p.ready_or_warming(), 0);
    }
}
