//! Model sessions: every model call in robind goes through here (Look, Hands, ambient help, notification summary).
//!
//! Two backends behind one `Session`/`Pool` API. `codex` (the default, `brain` in settings.json) is one warm
//! `codex app-server` on the user's ChatGPT account, one ephemeral thread per conversation (see `codex.rs` and
//! docs/BRAINS.md). `claude` is `claude -p` in streaming JSON mode on the user's Claude subscription, one process per
//! conversation, started and warmed ahead of time. A [`Brain`] is the models one role asks, first to last
//! (`providers::chain`): when one is missing, signed out or fails, the next one is asked, and the log says why once (a
//! code, never content).
//!
//! Either way a conversation holds one question: a screenshot is in exactly one conversation and gone when it ends.
//! The Claude CLI must report `apiKeySource: "none"` (the subscription). Every API-key variable is removed from its env.
use crate::codex::{self, Codex};
use crate::http_model::{HttpBackend, ProviderHub};
use crate::opencode::OpenCodeBackend;
use crate::providers;
use crate::settings::{safe_program, Ai};
use crate::sign_in::RunEnv;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const STRIP_ENV: &[&str] =
    &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX"];

/// `claude_path` and `codex_path` of settings.json. The whole process uses them: tasks, the drawing, sign-ins and jobs.
static CHOSEN: Mutex<[Option<PathBuf>; 2]> = Mutex::new([None, None]);

/// The programs the user chose in settings.json, or None for the one Robin finds.
pub fn choose_programs(codex: Option<PathBuf>, claude: Option<PathBuf>) {
    *CHOSEN.lock().unwrap_or_else(|e| e.into_inner()) = [codex, claude];
}

fn chosen(ai: Ai) -> Option<PathBuf> {
    CHOSEN.lock().unwrap_or_else(|e| e.into_inner())[ai as usize].clone()
}

/// The program that is set for `ai`: by its environment variable, else by the user. `Some(None)`: the one that is set
/// cannot be used, and no other takes its place.
pub(crate) fn set_program(ai: Ai) -> Option<Option<PathBuf>> {
    let var = if ai == Ai::Claude { "ROBIN_CLAUDE" } else { "ROBIN_CODEX" };
    pick_program(std::env::var_os(var).map(PathBuf::from), chosen(ai))
}

fn pick_program(env: Option<PathBuf>, chosen: Option<PathBuf>) -> Option<Option<PathBuf>> {
    env.map(|p| p.is_file().then_some(p)).or_else(|| chosen.map(|p| safe_program(&p).then_some(p)))
}

/// Asked right before `program` starts: one the user chose must still be one that nobody else can change.
pub(crate) fn may_run(program: &Path) -> bool {
    [Ai::Codex, Ai::Claude].iter().all(|ai| still_safe(program, chosen(*ai).as_deref()))
}

fn still_safe(program: &Path, chosen: Option<&Path>) -> bool {
    chosen != Some(program) || safe_program(program)
}

/// The one that is set ([`set_program`]), then `claude` on PATH, then the usual install places (a login item gets a
/// bare PATH).
pub fn find_claude() -> Option<PathBuf> {
    if let Some(p) = set_program(Ai::Claude) {
        return p;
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

/// What one turn used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    /// All that was sent, with the `cached` part.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

/// A model service: opens conversations.
pub trait Backend {
    /// `codex` or `claude` (audit records and logs).
    fn name(&self) -> &'static str;
    /// The model it runs when the chain names none, for a caller that asked for `asked` (a Claude alias such as `haiku`).
    fn model(&self, asked: &str) -> String;
    /// Its program is there. Without it every `open` fails.
    fn installed(&self) -> bool {
        true
    }
    /// A new conversation on `model` with `system` as its instructions. `warm` is a first message some backends send so the next
    /// turn starts hot (Claude); Codex threads are ready without one.
    fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>>;
    /// The wake word was heard and this is the backend the next request goes to. It may prepare the connection that
    /// request will use, never send anything over it.
    fn wake(&self) {}
    /// Another model was chosen: drops what `wake` prepared.
    fn cool(&self) {}
}

/// One conversation with a backend.
pub trait Conversation {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>>;
    /// False when it can no longer answer (its process ended, or Codex is paused).
    fn alive(&self) -> bool {
        true
    }
    /// Ends a turn whose caller went away and throws away what it still says. False when that cannot work any more.
    fn interrupt(&mut self) -> LocalFut<'_, bool> {
        Box::pin(async { true })
    }
    /// Whether no other AI takes over when it fails: then it is not given up early.
    fn alone(&mut self, _yes: bool) {}
    fn tokens(&self) -> Option<Tokens> {
        None
    }
    /// The tokens its model can hold, once that is known.
    fn context(&self) -> Option<u32> {
        None
    }
    fn sees_images(&self) -> bool {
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
    fn installed(&self) -> bool {
        self.claude.is_some()
    }
    fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (claude, model, system, effort, warm) = (self.claude.clone(), model.to_string(), system.to_string(), effort.to_string(), warm.map(str::to_string));
        Box::pin(async move {
            let claude = claude.filter(|p| may_run(p)).ok_or("no_claude")?;
            let mut p = ClaudeProc::spawn(&claude, &model, &system, &effort).await?;
            if let Some(w) = warm {
                p.turn(json!([{"type": "text", "text": w}]), &mut |_| {}).await?;
            }
            Ok(Box::new(p) as Box<dyn Conversation>)
        })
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
    fn open(&self, model: &str, system: &str, effort: &str, _warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (me, model, system, effort) = (self.clone(), model.to_string(), system.to_string(), effort.to_string());
        Box::pin(async move { Ok(Box::new(me.thread(&model, &system, &effort).await?) as Box<dyn Conversation>) })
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
    fn interrupt(&mut self) -> LocalFut<'_, bool> {
        Box::pin(self.settle())
    }
    fn alone(&mut self, yes: bool) {
        self.alone = yes;
    }
    fn tokens(&self) -> Option<Tokens> {
        codex::Thread::tokens(self)
    }
    fn context(&self) -> Option<u32> {
        codex::Thread::context(self)
    }
}

/// `ROBIN_BRAIN`: Codex unless it says `claude`.
pub fn codex_selected(v: Option<&str>) -> bool {
    !v.is_some_and(|v| v.trim().eq_ignore_ascii_case("claude"))
}

/// The fallback note for the log: the backends and a reason code only.
pub fn fallback_note(from: &str, reason: &str, to: &str) -> String {
    let code: String = reason.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect();
    format!("robind: brain {from} unavailable ({code}), using {to}")
}

/// One model a role asks: `backend` is the AI (`claude`, `codex`). An empty `model` or `effort` is the caller's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub backend: String,
    pub model: String,
    pub effort: String,
}

impl Step {
    pub fn new(backend: &str, model: &str, effort: &str) -> Step {
        Step { backend: backend.into(), model: model.into(), effort: effort.into() }
    }
}

/// The AIs this robind can ask, by name, and why the last request to each failed. Every brain shares them.
#[derive(Clone, Default)]
pub struct Ais(Rc<AisInner>);

/// An AI, and a number that changes when another program takes its place.
type Program = (Rc<dyn Backend>, u32);

#[derive(Default)]
struct AisInner {
    backends: RefCell<BTreeMap<&'static str, Program>>,
    /// Where `claude` was found last (None: never looked), and which `codex` runs.
    claude_at: RefCell<Option<Option<PathBuf>>>,
    codex_at: RefCell<Option<PathBuf>>,
    /// The Codex app-server itself, for the live diagram (it runs its own sessions).
    codex: RefCell<Option<Codex>>,
    /// Some role asks Codex: it starts as soon as it is installed ([`Ais::look`]).
    codex_wanted: Cell<bool>,
    faults: Faults,
}

impl Ais {
    /// The AIs as the settings have them now: `claude` where it is, and the Codex app-server while a role asks it (needs
    /// a runtime). One whose program is still the same is left alone, with its warm sessions. True when one changed.
    pub fn refresh(&self, codex_wanted: bool) -> bool {
        let moved = self.use_claude(find_claude());
        self.0.codex_wanted.set(codex_wanted);
        let bin = if codex_wanted { codex::find_codex() } else { None };
        if codex_wanted && bin.is_none() {
            eprintln!("robind: brain codex unavailable (codex_missing)");
        }
        if *self.0.codex_at.borrow() == bin {
            return moved;
        }
        // The old app-server ends with its last open thread: a running task keeps its own.
        if let Some(c) = self.0.codex.borrow_mut().take() {
            c.stop();
        }
        self.0.backends.borrow_mut().remove("codex");
        *self.0.codex_at.borrow_mut() = None;
        if let Some(bin) = bin {
            self.start_codex(bin);
        }
        true
    }

    /// An AI that was installed since is used from now on (needs a runtime). A Codex that runs already stays as it is.
    pub fn look(&self) {
        // One that was never set up from the settings (tests) has only what was added to it.
        if self.0.claude_at.borrow().is_none() {
            return;
        }
        self.use_claude(find_claude());
        if self.0.codex_wanted.get() && self.codex().is_none() {
            if let Some(bin) = codex::find_codex() {
                self.start_codex(bin);
            }
        }
    }

    fn use_claude(&self, at: Option<PathBuf>) -> bool {
        if self.0.claude_at.borrow().as_ref() == Some(&at) {
            return false;
        }
        *self.0.claude_at.borrow_mut() = Some(at.clone());
        self.0.faults.0.borrow_mut().remove("claude");
        self.add(Rc::new(ClaudeBackend { claude: at }));
        if let Some(c) = self.codex() {
            c.set_fallback(self.installed("claude"));
        }
        true
    }

    /// The providers that ask over HTTP, as the settings have them now: each has its backend, and the ones whose address
    /// or picture setting changed (`changed`) get a new one, so no warm conversation goes on to the old address. True
    /// when one that was there changed.
    pub fn use_providers(&self, hub: &ProviderHub, changed: &[&str]) -> bool {
        let mut moved = false;
        for row in &providers::TABLE {
            let there = self.0.backends.borrow().contains_key(row.id);
            if !there || changed.contains(&row.id) {
                self.add(Rc::new(HttpBackend::new(hub.clone(), row)));
                moved |= there;
            }
        }
        // OpenCode has a backend from the start, and it starts nothing: its server runs only inside a turn the user asked for.
        if !self.0.backends.borrow().contains_key(providers::OPENCODE.id) {
            self.add(Rc::new(OpenCodeBackend::new(hub.clone())));
        }
        moved
    }

    /// Adds an AI, or puts another program in its place.
    pub fn add(&self, b: Rc<dyn Backend>) {
        let mut all = self.0.backends.borrow_mut();
        let n = all.get(b.name()).map_or(1, |(_, n)| n + 1);
        all.insert(b.name(), (b, n));
    }

    /// Starts the Codex app-server, with `ROBIN_CODEX_MODEL` and `ROBIN_CODEX_EFFORT`.
    fn start_codex(&self, bin: PathBuf) {
        let env = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| d.into());
        let (model, effort) = (env("ROBIN_CODEX_MODEL", codex::DEFAULT_MODEL), env("ROBIN_CODEX_EFFORT", codex::DEFAULT_EFFORT));
        let Ok(home) = codex::robin_home() else {
            // Tried again at each look, and told once.
            if self.0.faults.0.borrow().get("codex").is_none_or(|f| f.code != "codex_home") {
                eprintln!("robind: brain codex unavailable (codex_home)");
            }
            self.0.faults.note::<()>("codex", true, &Err("codex_home".into()));
            return;
        };
        self.0.faults.0.borrow_mut().remove("codex");
        let c = Codex::new(codex::launcher(bin.clone(), home.clone()), home, &model, &effort);
        c.warm();
        eprintln!("robind: brain codex {model} effort {effort}, warm app-server starting");
        *self.0.codex_at.borrow_mut() = Some(bin);
        self.set_codex(c);
    }

    /// Codex, told whether Claude can take over a slow turn.
    fn set_codex(&self, c: Codex) {
        c.set_fallback(self.installed("claude"));
        *self.0.codex.borrow_mut() = Some(c.clone());
        self.add(Rc::new(c));
    }

    pub fn codex(&self) -> Option<Codex> {
        self.0.codex.borrow().clone()
    }

    pub fn installed(&self, name: &str) -> bool {
        self.0.backends.borrow().get(name).is_some_and(|(b, _)| b.installed())
    }

    /// The brain that asks `steps`, first to last.
    pub fn brain(&self, steps: Vec<Step>) -> Brain {
        Brain { ais: self.clone(), steps, at: Rc::default() }
    }
}

/// Asks the models of its chain for each conversation: the first when it works, the next one otherwise.
#[derive(Clone)]
pub struct Brain {
    ais: Ais,
    steps: Vec<Step>,
    /// How many targets at the front failed last, and why: the log says it once per outage.
    at: Rc<RefCell<(usize, String)>>,
}

/// A step whose AI this robind has.
#[derive(Clone)]
struct Target {
    backend: Rc<dyn Backend>,
    /// Which program of the AI ([`AisInner::backends`]).
    program: u32,
    step: Step,
}

impl Target {
    fn name(&self) -> &'static str {
        self.backend.name()
    }

    fn model(&self, asked: &str) -> String {
        if self.step.model.is_empty() { self.backend.model(asked) } else { self.step.model.clone() }
    }

    fn same(&self, other: &Target) -> bool {
        self.step == other.step && self.program == other.program
    }
}

/// Why the last request to each AI failed, by backend name. Every brain of this robind shares one.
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
            // The model that was asked for, or a busy minute: the AI itself works.
            Err(e) if e.ends_with("_no_model") || e.ends_with("_busy") => {}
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

/// The user can do something about it: such a reason is told rather than one of an AI that was asked after it.
fn fixable(code: &str) -> bool {
    ["_limit", "_signed_out", "_offline", "_no_model", "_no_credit", "_bad_key", "_no_key", "_not_approved", "_tls", "_not_running"].iter().any(|k| code.ends_with(k))
}

impl Brain {
    /// Claude only (tests, evals that ask for it, and the default before `install`).
    pub fn claude_only() -> Brain {
        let ais = Ais::default();
        ais.refresh(false);
        ais.brain(vec![Step::new("claude", "", "")])
    }

    /// The eval tools' brain: Codex first, or Claude alone, with the model each call asks for.
    pub fn from_env(pick: Ai) -> Brain {
        let b = Brain::claude_only();
        if pick == Ai::Claude {
            return b;
        }
        b.ais.refresh(true);
        b.with_chain(vec![Step::new("codex", "", ""), Step::new("claude", "", "")])
    }

    pub fn ais(&self) -> &Ais {
        &self.ais
    }

    /// The same AIs, asked in another order.
    pub fn with_chain(&self, steps: Vec<Step>) -> Brain {
        self.ais.brain(steps)
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Makes this the brain every `Session::open` on this thread uses.
    pub fn install(self) {
        BRAIN.with(|b| *b.borrow_mut() = Some(self));
    }

    pub fn current() -> Brain {
        BRAIN.with(|b| b.borrow_mut().get_or_insert_with(Brain::claude_only).clone())
    }

    fn targets(&self) -> Vec<Target> {
        let all = self.ais.0.backends.borrow();
        self.steps.iter().filter_map(|s| all.get(s.backend.as_str()).map(|(b, n)| Target { backend: b.clone(), program: *n, step: s.clone() })).collect()
    }

    /// A model can be asked at all.
    pub fn available(&self) -> bool {
        self.ais.look();
        self.targets().iter().any(|t| t.backend.installed())
    }

    pub fn codex(&self) -> Option<Codex> {
        self.ais.codex()
    }

    /// The last working fallback can be the one preconnected at wake.
    fn active_target<'a>(&self, targets: &'a [Target]) -> Option<&'a Target> {
        targets.get(self.at.borrow().0).or_else(|| targets.last())
    }

    /// The backend and model the next conversation will use, for audit records.
    pub fn active(&self, asked: &str) -> (&'static str, String) {
        let t = self.targets();
        self.active_target(&t).map_or(("none", String::new()), |t| (t.name(), t.model(asked)))
    }

    /// The AIs a question can go to, in the order they are tried.
    pub fn order(&self) -> Vec<&'static str> {
        self.targets().iter().map(Target::name).collect()
    }

    /// The AI that answers what the first one of the chain can't, also while that one is not installed.
    pub fn fallback(&self) -> Option<Ai> {
        let first = &self.steps.first()?.backend;
        self.steps.iter().filter(|s| s.backend != *first).find_map(|s| [Ai::Codex, Ai::Claude].into_iter().find(|a| a.name() == s.backend))
    }

    /// Why the last request to this AI failed, as a code. None when it worked or nothing was asked.
    pub fn fault(&self, ai: Ai) -> Option<String> {
        let codex = self.codex().filter(|_| ai == Ai::Codex).and_then(|c| c.fault());
        codex.or_else(|| self.ais.0.faults.0.borrow().get(ai.name()).map(|f| f.code.clone()))
    }

    /// The user signed in to this AI: its last failure is forgotten, and Codex starts again at once.
    pub fn signed_in(&self, ai: Ai) {
        self.ais.0.faults.0.borrow_mut().remove(ai.name());
        if let Some(c) = self.codex().filter(|_| ai == Ai::Codex) {
            c.signed_in();
        }
    }

    /// The wake word was heard: the backend the next conversation will use may prepare its connection.
    pub fn wake(&self) {
        let t = self.targets();
        if let Some(t) = self.active_target(&t) {
            t.backend.wake();
        }
    }

    /// A new conversation: on the first model of the chain that opens one.
    pub async fn open(&self, model: &str, system: &str, effort: &str, warm: Option<&str>) -> Result<Session, String> {
        self.ais.look();
        let start = Start { brain: self.clone(), targets: self.targets(), model: model.into(), system: system.into(), effort: effort.into() };
        let (conv, at) = start.open_from(0, None, warm).await?;
        Ok(Session { conv, at, backend: start.targets[at].name(), turns: 0, start })
    }
}

/// What a conversation needs to start again, on the same model or the next one of its chain.
struct Start {
    brain: Brain,
    targets: Vec<Target>,
    model: String,
    system: String,
    effort: String,
}

impl Start {
    async fn open_at(&self, at: usize, warm: Option<&str>) -> Result<Box<dyn Conversation>, String> {
        let t = &self.targets[at];
        let effort = if t.step.effort.is_empty() { &self.effort } else { &t.step.effort };
        let mut r = t.backend.open(&t.model(&self.model), &self.system, effort, warm).await;
        // A program that is not there did not fail: once it is installed, nothing is known against it.
        if t.backend.installed() {
            self.brain.ais.0.faults.note(t.name(), true, &r);
        }
        if let Ok(conv) = &mut r {
            conv.alone(self.last(at));
        }
        r
    }

    /// No other AI can take over from this one.
    fn last(&self, at: usize) -> bool {
        !self.targets[at + 1..].iter().any(|t| t.backend.installed())
    }

    /// A conversation on the first model from `at` on that opens one. `why`: the reason the one before it failed. It
    /// stays the reason when the later ones fail with nothing the user can fix (not installed, say).
    async fn open_from(&self, at: usize, mut why: Option<String>, warm: Option<&str>) -> Result<(Box<dyn Conversation>, usize), String> {
        for at in at..self.targets.len() {
            match self.open_at(at, warm).await {
                Ok(conv) => return Ok((conv, at)),
                Err(e) => {
                    self.failed(at, &e);
                    why = why.filter(|w| fixable(w) && !fixable(&e)).or(Some(e));
                }
            }
        }
        // The chain names no AI that this robind has.
        let absent = || if self.brain.steps.iter().any(|s| s.backend == "codex") { "codex_missing" } else { "no_provider" };
        Err(why.unwrap_or_else(|| absent().into()))
    }

    /// The next model takes over.
    fn failed(&self, at: usize, reason: &str) {
        let Some(next) = self.targets.get(at + 1) else { return };
        let mut now = self.brain.at.borrow_mut();
        if now.0 != at + 1 || now.1 != reason {
            eprintln!("{}", fallback_note(self.targets[at].name(), reason, next.name()));
            *now = (at + 1, reason.to_string());
        }
    }

    fn worked(&self, at: usize) {
        let mut now = self.brain.at.borrow_mut();
        if now.0 > at {
            eprintln!("robind: brain {} back", self.targets[at].name());
            *now = (at, String::new());
        }
    }
}

/// How long a dropped turn may take to end before its session is replaced.
pub const INTERRUPT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// What a model can hold while its own number is not known.
const CONTEXT: u32 = 200_000;

/// One conversation. Dropping it ends it (the Claude process is killed, the Codex thread unloaded).
pub struct Session {
    conv: Box<dyn Conversation>,
    /// The target it is on.
    at: usize,
    backend: &'static str,
    turns: u32,
    start: Start,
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

    /// Ends the turn that was dropped and throws its late text away. False when that did not work within
    /// [`INTERRUPT_WAIT`]: use another session.
    pub async fn interrupt(&mut self) -> bool {
        tokio::time::timeout(INTERRUPT_WAIT, self.conv.interrupt()).await.unwrap_or(false)
    }

    /// What the last turn used, when the AI told.
    pub fn tokens(&self) -> Option<Tokens> {
        self.conv.tokens()
    }

    pub fn sees_images(&self) -> bool {
        self.conv.sees_images()
    }

    /// The tokens the model can hold.
    pub fn context(&self) -> u32 {
        self.conv.context().unwrap_or(CONTEXT)
    }

    /// The chain of its role changed. False when the model it is on is not at its place any more: drop it.
    fn follow(&mut self, brain: &Brain) -> bool {
        let targets = brain.targets();
        if !targets.get(self.at).is_some_and(|t| t.same(&self.start.targets[self.at])) {
            return false;
        }
        (self.start.brain, self.start.targets) = (brain.clone(), targets);
        self.conv.alone(self.start.last(self.at));
        true
    }

    async fn ask(&mut self, content: &Value, said: &mut bool, on: &mut dyn FnMut(TurnEv)) -> Result<String, String> {
        let mut tell = |ev: TurnEv| {
            *said = true;
            on(ev);
        };
        let r = self.conv.turn(content.clone(), &mut tell).await;
        self.start.brain.ais.0.faults.note(self.backend, false, &r);
        if r.is_ok() {
            self.start.worked(self.at);
        }
        r
    }

    /// Sends one user message and streams the reply. Returns the whole text. When the first turn of a conversation
    /// fails before any text (the process died, signed out, a refused tool), it is asked once more on the next model of
    /// the chain. Never after text: the person has read or heard that. A later turn is not either: the next model would
    /// not have the conversation so far.
    pub async fn turn(&mut self, content: Value, mut on: impl FnMut(TurnEv)) -> Result<String, String> {
        let first = self.turns == 0;
        self.turns += 1;
        let mut said = false;
        let mut r = self.ask(&content, &mut said, &mut on).await;
        // The server refused the request (an idle thread it unloaded): once more on a fresh one.
        if first && !said && r.as_ref().is_err_and(|e| e == "codex_error") {
            if let Ok(conv) = self.start.open_at(self.at, None).await {
                self.conv = conv;
                r = self.ask(&content, &mut said, &mut on).await;
            }
        }
        while first && !said && self.at + 1 < self.start.targets.len() {
            let Err(e) = &r else { break };
            self.start.failed(self.at, e);
            (self.conv, self.at) = self.start.open_from(self.at + 1, Some(e.clone()), None).await?;
            self.backend = self.start.targets[self.at].name();
            r = self.ask(&content, &mut said, &mut on).await;
        }
        r
    }
}

/// Why a Claude turn failed, as a code: `code` is the CLI's own, `text` the failed reply (never kept).
fn claude_error(code: Option<&str>, text: &str) -> &'static str {
    use crate::diagram::session::Problem;
    let t = text.to_lowercase();
    let has = |k: &[&str]| k.iter().any(|k| t.contains(k));
    // A busy server, sent with the same code as a usage limit: asking again works.
    if has(&["not your usage limit", "temporarily limiting", "overloaded"]) {
        return "claude_busy";
    }
    if code == Some("model_not_found") {
        return "claude_no_model";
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

/// Ends the turn that runs. The CLI then ends it with a result line, also when it had just finished.
const INTERRUPT: &str = "{\"type\":\"control_request\",\"request_id\":\"robin-interrupt\",\"request\":{\"subtype\":\"interrupt\"}}\n";

/// Where the turn of a [`ClaudeProc`] is.
#[derive(Clone, Copy, PartialEq)]
enum Run {
    No,
    /// A line is on its way in. When that was dropped half way, the process cannot be used any more.
    Writing,
    Yes,
    /// [`INTERRUPT`] is sent.
    Stopping,
}

/// One `claude -p` process.
struct ClaudeProc {
    child: RefCell<Child>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    run: Run,
    tokens: Option<Tokens>,
    context: Option<u32>,
}

/// What a result line says about the turn: its tokens, and what the model can hold (the smallest of them, when the CLI
/// used a second one).
fn usage(result: &Value) -> (Option<Tokens>, Option<u32>) {
    let n = |k: &str| result["usage"][k].as_u64();
    let cached = n("cache_read_input_tokens").unwrap_or(0);
    let tokens = n("input_tokens").map(|new| Tokens { input: new + n("cache_creation_input_tokens").unwrap_or(0) + cached, cached, output: n("output_tokens").unwrap_or(0) });
    let windows = result["modelUsage"].as_object().into_iter().flatten().filter_map(|(_, m)| u32::try_from(m["contextWindow"].as_u64()?).ok());
    (tokens, windows.filter(|n| *n > 0).min())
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
        Ok(ClaudeProc { child: RefCell::new(child), stdin, lines: BufReader::new(stdout).lines(), run: Run::No, tokens: None, context: None })
    }

    async fn write(&mut self, line: &str, then: Run) -> std::io::Result<()> {
        self.run = Run::Writing;
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;
        self.run = then;
        Ok(())
    }

    async fn interrupt(&mut self) -> bool {
        if self.run == Run::Yes && self.write(INTERRUPT, Run::Stopping).await.is_err() {
            return false;
        }
        while self.run == Run::Stopping {
            let Ok(Some(line)) = self.lines.next_line().await else { return false };
            if serde_json::from_str::<Value>(&line).is_ok_and(|ev| ev["type"] == "result") {
                self.run = Run::No;
            }
        }
        self.run == Run::No
    }

    async fn turn(&mut self, content: Value, on: &mut dyn FnMut(TurnEv)) -> Result<String, String> {
        // Text of a turn that was dropped never reads as the answer to this one.
        if !tokio::time::timeout(INTERRUPT_WAIT, self.interrupt()).await.unwrap_or(false) {
            return Err("model".into());
        }
        self.tokens = None;
        let mut msg = json!({"type": "user", "message": {"role": "user", "content": content}}).to_string();
        msg.push('\n');
        self.write(&msg, Run::Yes).await.map_err(|_| "model")?;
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
                    self.run = Run::No;
                    if ev["is_error"] == true {
                        return Err(claude_error(code.as_deref(), ev["result"].as_str().unwrap_or("")).into());
                    }
                    let (tokens, context) = usage(&ev);
                    (self.tokens, self.context) = (tokens, context.or(self.context));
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

    fn interrupt(&mut self) -> LocalFut<'_, bool> {
        Box::pin(ClaudeProc::interrupt(self))
    }

    fn tokens(&self) -> Option<Tokens> {
        self.tokens
    }

    fn context(&self) -> Option<u32> {
        self.context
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
    /// What `brain` stood for when it was set: an AI's program can change later.
    chain: Vec<Target>,
    model: String,
    system: String,
    effort: String,
    warm: String,
    spares: usize,
    ready: VecDeque<Session>,
    /// Warm-ups of this `gen`.
    warming: usize,
    last_active: f64,
    asleep: bool,
    /// It was asked for sessions once.
    started: bool,
    /// Bumped on sleep and on a change of model: a warm-up that finishes afterwards is dropped.
    gen: u64,
}

impl PoolInner {
    /// Ends the spares. Dropping one ends its conversation.
    fn clear(&mut self) {
        self.gen += 1;
        self.warming = 0;
        self.ready.clear();
    }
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
            chain: brain.targets(), brain, model: model.into(), system: system.into(), effort: "low".into(), warm: LOOK_WARM.into(), spares, ready: VecDeque::new(), warming: 0,
            last_active: now, asleep: false, started: false, gen: 0,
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
        let brain = self.inner.borrow().brain.clone();
        brain.wake();
    }

    /// Stops the warm sessions after IDLE_SLEEP_MS without use. True when it went to sleep now.
    pub fn sleep_if_idle(&self, now: f64) -> bool {
        let mut i = self.inner.borrow_mut();
        if i.asleep || now < i.last_active + IDLE_SLEEP_MS {
            return false;
        }
        i.asleep = true;
        i.clear();
        true
    }

    /// The role's models, first to last, from the next request on. A running session keeps its own. The spares go only
    /// when the first model (or its program) is another one, and new ones are warmed at once: a change behind it, as when
    /// another role moves to another AI, costs no warm session.
    pub fn set_chain(&self, steps: Vec<Step>, now: f64) {
        {
            let mut i = self.inner.borrow_mut();
            let brain = i.brain.with_chain(steps);
            let (old, new) = (std::mem::take(&mut i.chain), brain.targets());
            let same = |a: &[Target], b: &[Target]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b));
            let unchanged = same(&old, &new) && i.brain.steps == brain.steps;
            let head = old.first().zip(new.first()).is_some_and(|(a, b)| a.same(b));
            i.chain = new;
            if unchanged {
                return;
            }
            // The new chain starts at its head. Drop the connection the old one actually warmed.
            if let Some(t) = i.brain.active_target(&old) {
                if i.chain.first().is_none_or(|next| !t.same(next)) {
                    t.backend.cool();
                }
            }
            i.brain = brain.clone();
            if head {
                i.ready.retain_mut(|s| s.follow(&brain));
            } else {
                i.clear();
                // The new spares get their full idle time.
                i.last_active = i.last_active.max(now);
            }
            // Tasks warm up at the first wake word, not because of a setting.
            if !i.started {
                return;
            }
        }
        self.fill();
    }

    /// The same prompt on other models for one task ("Use Claude this time"): no spares, and this pool stays as it is.
    pub fn once(&self, steps: Vec<Step>, now: f64) -> Pool {
        let i = self.inner.borrow();
        Pool::with_options(i.brain.with_chain(steps), &i.model, &i.system, 0, now, &i.effort, &i.warm)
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
        self.inner.borrow_mut().started = true;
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
                if i.gen != gen {
                    return; // asleep, or another model, meanwhile: dropped, which ends it
                }
                i.warming -= 1;
                match r {
                    Ok(mut s) => {
                        if s.follow(&i.brain) {
                            i.ready.push_back(s);
                        }
                    }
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

    /// A backend that answers "<name>:<text>", or fails opening / the first turn.
    struct FakeBackend {
        name: &'static str,
        fail_open: bool,
        fail_turns: Rc<Cell<u32>>,
        opened: Rc<Cell<u32>>,
        /// The model and effort of each conversation.
        asked: Rc<RefCell<Vec<(String, String)>>>,
    }

    struct FakeConv {
        name: &'static str,
        fail_turns: Rc<Cell<u32>>,
    }

    impl Conversation for FakeConv {
        fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
            Box::pin(async move {
                // "half": some text, then a failure.
                if content[0]["text"] == "half" {
                    on(TurnEv::Text("ha"));
                    return Err("codex_down".into());
                }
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
        fn open(&self, m: &str, _s: &str, e: &str, _w: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
            self.opened.set(self.opened.get() + 1);
            self.asked.borrow_mut().push((m.into(), e.into()));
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
        Rc::new(FakeBackend { name, fail_open, fail_turns: Rc::new(Cell::new(fail_turns)), opened: Rc::default(), asked: Rc::default() })
    }

    /// A brain that asks these AIs in this order, each on the model the caller names.
    fn brain(ais: &[Rc<dyn Backend>]) -> Brain {
        let all = Ais::default();
        ais.iter().for_each(|b| all.add(b.clone()));
        all.brain(usual(&ais.iter().map(|b| b.name()).collect::<Vec<_>>()))
    }

    fn usual(names: &[&str]) -> Vec<Step> {
        names.iter().map(|n| Step::new(n, "", "")).collect()
    }

    fn no_claude() -> Rc<dyn Backend> {
        Rc::new(ClaudeBackend { claude: None })
    }

    /// A program that is this shell script.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join(name);
        std::fs::write(&bin, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn text(t: &str) -> Value {
        json!([{"type": "text", "text": t}])
    }

    #[tokio::test]
    async fn an_ai_that_is_installed_while_robind_runs_is_asked_at_once() {
        let d = tempfile::tempdir().unwrap();
        let ais = Ais::default();
        let b = ais.brain(usual(&["codex", "claude"]));
        ais.use_claude(None);
        assert!(!ais.installed("claude"));
        // `open_from`, because `open` would find the Claude of this Mac.
        let open = || {
            let start = Start { brain: b.clone(), targets: b.targets(), model: "haiku".into(), system: "sys".into(), effort: "low".into() };
            async move { start.open_from(0, None, None).await.map(|(_, at)| start.targets[at].name()) }
        };
        assert_eq!(open().await.unwrap_err(), "no_claude");
        assert_eq!(b.fault(Ai::Claude), None, "nothing failed: it is not there");
        assert!(ais.use_claude(Some(script(d.path(), "claude", "cat >/dev/null"))));
        assert_eq!(open().await.unwrap(), "claude");
        assert_eq!((b.order(), b.fallback()), (vec!["claude"], Some(Ai::Claude)), "it answers for the Codex that is not there");
    }

    #[test]
    fn a_picked_model_has_no_other_ai_to_name() {
        let b = brain(&[fake("codex", false, 0), fake("claude", false, 0)]);
        assert_eq!(b.fallback(), Some(Ai::Claude));
        assert_eq!(b.with_chain(usual(&["claude", "codex"])).fallback(), Some(Ai::Codex));
        assert_eq!(b.with_chain(vec![Step::new("codex", "sol", "")]).fallback(), None);
    }

    #[test]
    fn codex_is_the_default_and_claude_is_chosen_by_name() {
        assert!(codex_selected(None));
        assert!(codex_selected(Some("codex")));
        assert!(codex_selected(Some("")));
        assert!(!codex_selected(Some("claude")));
        assert!(!codex_selected(Some(" Claude ")));
    }

    #[tokio::test]
    async fn two_roles_ask_the_same_ais_in_their_own_order() {
        let base = brain(&[fake("codex", false, 0), fake("claude", false, 1)]);
        let hands = base.with_chain(usual(&["claude", "codex"]));
        assert_eq!(hands.active("haiku"), ("claude", "haiku".into()), "audit names Claude and the asked model");
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "codex:q", "signed out or at the limit: asked on Codex");
        assert_eq!(hands.active("haiku"), ("codex", "terra".into()));
        assert_eq!(base.active("haiku"), ("codex", "terra".into()));
        assert_eq!(base.open("haiku", "sys", "low", None).await.unwrap().backend(), "codex");
        let mut s = hands.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q", "Claude is tried again");
        assert_eq!(hands.active("haiku"), ("claude", "haiku".into()));
    }

    #[tokio::test]
    async fn a_step_that_names_a_model_and_an_effort_wins_over_the_caller() {
        let claude = fake("claude", false, 0);
        let b = brain(&[claude.clone() as Rc<dyn Backend>]).with_chain(vec![Step::new("claude", "opus", "high")]);
        b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(*claude.asked.borrow(), [("opus".to_string(), "high".to_string())]);
        assert_eq!(b.active("haiku"), ("claude", "opus".into()));
    }

    #[tokio::test]
    async fn a_picked_model_that_fails_opens_no_other_ai() {
        let (codex, claude) = (fake("codex", false, 1), fake("claude", false, 0));
        let b = brain(&[codex, claude.clone()]).with_chain(vec![Step::new("codex", "sol", "")]);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap_err(), "codex_down");
        let b = brain(&[fake("codex", true, 0), claude.clone()]).with_chain(vec![Step::new("codex", "sol", "")]);
        assert_eq!(b.open("haiku", "sys", "low", None).await.err().unwrap(), "codex_signed_out");
        assert_eq!(claude.opened.get(), 0, "nothing went to the company the user did not pick");
        // This robind does not have the AI at all.
        let gone = brain(&[claude.clone() as Rc<dyn Backend>]).with_chain(vec![Step::new("codex", "sol", "")]);
        assert!(!gone.available());
        assert_eq!(gone.open("haiku", "sys", "low", None).await.err().unwrap(), "codex_missing");
        assert_eq!(claude.opened.get(), 0);
    }

    #[tokio::test]
    async fn a_turn_is_not_asked_again_once_the_person_saw_text() {
        let claude = fake("claude", false, 0);
        let mut s = brain(&[fake("codex", false, 0), claude.clone()]).open("haiku", "sys", "low", None).await.unwrap();
        let mut seen = vec![];
        let r = s.turn(text("half"), |e| if let TurnEv::Text(t) = e { seen.push(t.to_string()) }).await;
        assert_eq!((r.unwrap_err().as_str(), seen), ("codex_down", vec!["ha".to_string()]));
        assert_eq!(claude.opened.get(), 0);
    }

    #[tokio::test]
    async fn the_last_failure_of_each_ai_is_kept_until_it_works_again() {
        let base = brain(&[fake("codex", false, 1), fake("claude", false, 1)]);
        assert_eq!(base.order(), ["codex", "claude"]);
        let hands = base.with_chain(usual(&["claude", "codex"]));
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
        let b = brain(&[fake("codex", true, 0), fake("claude", false, 0)]);
        b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!((b.fault(Ai::Codex).as_deref(), b.fault(Ai::Claude)), (Some("codex_signed_out"), None));
        b.ais().add(fake("codex", false, 0));
        b.open("haiku", "sys", "low", None).await.unwrap();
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
                let p = Pool::with_brain(brain(&[Rc::new(Hangs)]), "haiku", "sys", 1, 0.0);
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
        let b = brain(&[fake("codex", false, 0), fake("claude", false, 0)]);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.backend(), "codex");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "codex:q");
        assert_eq!(b.active("haiku"), ("codex", "terra".into()));
    }

    #[tokio::test]
    async fn claude_answers_when_codex_cannot_open() {
        let claude = fake("claude", false, 0);
        let b = brain(&[fake("codex", true, 0), claude.clone()]);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.backend(), "claude");
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap(), "claude:q");
        assert_eq!(b.active("haiku"), ("claude", "haiku".into()), "audit names the backend actually in use");
        assert_eq!(claude.opened.get(), 1);
    }

    #[tokio::test]
    async fn without_claude_code_the_codex_sign_in_stays_the_reason() {
        let b = brain(&[fake("codex", true, 0), no_claude()]);
        assert_eq!(b.open("haiku", "sys", "low", None).await.err().unwrap(), "codex_signed_out");
        // Codex down says nothing the user can act on: "is one of them installed" stays.
        let b = brain(&[fake("codex", false, 1), no_claude()]);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!(s.turn(text("q"), |_| {}).await.unwrap_err(), "no_claude");
    }

    #[tokio::test]
    async fn claude_tells_what_a_turn_used_and_what_the_model_holds() {
        let d = tempfile::tempdir().unwrap();
        let ok = r#"{"type":"result","result":"hi","usage":{"input_tokens":10,"cache_creation_input_tokens":200,"cache_read_input_tokens":3000,"output_tokens":5},"modelUsage":{"x":{"contextWindow":1000000}}}"#;
        let bin = script(d.path(), "claude", &format!("read l\necho '{ok}'\nread l\necho '{{\"type\":\"result\",\"is_error\":true,\"result\":\"x\"}}'\nread l\n"));
        let mut s = brain(&[Rc::new(ClaudeBackend { claude: Some(bin) })]).open("haiku", "sys", "low", None).await.unwrap();
        assert_eq!((s.tokens(), s.context()), (None, 200_000), "not known yet");
        s.turn(text("q"), |_| {}).await.unwrap();
        assert_eq!((s.tokens(), s.context()), (Some(Tokens { input: 3210, cached: 3000, output: 5 }), 1_000_000));
        s.turn(text("q"), |_| {}).await.unwrap_err();
        assert_eq!((s.tokens(), s.context()), (None, 1_000_000), "not the numbers of an earlier turn");
    }

    /// Says "early" to its first message, then waits. When told to stop it says "late" and ends the turn, as the CLI
    /// does. Every later message is answered with "new".
    const STOPS: &str = r#"
say() { echo "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"$1\"}}}"; }
read l; say early
read l; case "$l" in *interrupt*) ;; *) exit 1 ;; esac
echo '{"type":"control_response"}'; say late; echo '{"type":"result","is_error":true,"result":"x"}'
while read l; do say new; echo '{"type":"result","result":"new"}'; done
"#;

    /// One turn, dropped at its first text.
    async fn drop_a_turn(s: &mut Session) {
        let seen = tokio::sync::Notify::new();
        tokio::select! {
            r = s.turn(text("chat"), |e| if matches!(e, TurnEv::Text(_)) { seen.notify_one() }) => panic!("ended by itself: {r:?}"),
            _ = seen.notified() => {}
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => panic!("no text"),
        }
    }

    #[tokio::test]
    async fn no_late_text_of_a_dropped_claude_turn_is_in_the_next_one() {
        for told in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let mut s = brain(&[Rc::new(ClaudeBackend { claude: Some(script(d.path(), "claude", STOPS)) })]).open("haiku", "sys", "low", None).await.unwrap();
            drop_a_turn(&mut s).await;
            if told {
                assert!(s.interrupt().await);
            }
            let mut seen = vec![];
            let r = s.turn(text("next"), |e| if let TurnEv::Text(t) = e { seen.push(t.to_string()) }).await;
            assert_eq!((r.unwrap(), seen), ("new".to_string(), vec!["new".to_string()]), "interrupt called: {told}");
        }
    }

    #[tokio::test]
    async fn no_late_text_of_a_dropped_codex_turn_is_in_the_next_one() {
        let f = codex::fake::Fake::new();
        let c = Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), "m", "low", std::time::Duration::from_secs(1));
        let mut s = brain(&[Rc::new(c)]).open("haiku", "sys", "low", None).await.unwrap();
        drop_a_turn(&mut s).await;
        assert!(s.interrupt().await);
        let mut seen = vec![];
        let r = s.turn(text("next"), |e| if let TurnEv::Text(t) = e { seen.push(t.to_string()) }).await;
        assert_eq!(r.unwrap(), "re:next");
        assert!(seen.iter().all(|t| !t.contains("late") && !t.contains("early")), "{seen:?}");
        assert!(s.interrupt().await, "nothing runs: at once");
    }

    #[tokio::test]
    async fn an_interrupt_that_never_ends_asks_for_another_session_after_a_second() {
        let d = tempfile::tempdir().unwrap();
        let deaf = STOPS.replace("read l; case", "sleep 30; read l; case");
        let f = codex::fake::Fake::new();
        f.seen.lock().unwrap().turns_as = Some("deaf");
        let c = Codex::with_backoff(f.launch(), PathBuf::from("/tmp"), "m", "low", std::time::Duration::from_secs(1));
        let ais: [Rc<dyn Backend>; 2] = [Rc::new(ClaudeBackend { claude: Some(script(d.path(), "claude", &deaf)) }), Rc::new(c)];
        for ai in ais {
            let mut s = brain(&[ai]).open("haiku", "sys", "low", None).await.unwrap();
            drop_a_turn(&mut s).await;
            let t0 = std::time::Instant::now();
            assert!(!s.interrupt().await, "{}", s.backend());
            assert!((900..5000).contains(&t0.elapsed().as_millis()), "{:?}", t0.elapsed());
            // A caller that asks anyway gets an error, never the old turn's text as an answer.
            assert!(s.turn(text("next"), |_| panic!("text of the old turn")).await.is_err());
        }
    }

    /// A pool with two warm spares on Claude's haiku, and the AI that made them.
    async fn warm_pool() -> (Pool, Rc<FakeBackend>, Rc<FakeBackend>) {
        let (claude, codex) = (fake("claude", false, 0), fake("codex", false, 0));
        let b = brain(&[claude.clone(), codex.clone()]).with_chain(vec![Step::new("claude", "haiku", ""), Step::new("codex", "", "")]);
        let p = Pool::with_brain(b, "haiku", "sys", 2, 0.0);
        p.fill();
        warmed(&p).await;
        assert_eq!(claude.opened.get(), 2);
        (p, claude, codex)
    }

    async fn warmed(p: &Pool) {
        while p.inner.borrow().warming > 0 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_new_model_is_used_by_the_next_request_and_the_running_session_keeps_its_own() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (p, claude, codex) = warm_pool().await;
                let mut running = p.take(1.0).await.unwrap();
                warmed(&p).await;
                p.set_chain(vec![Step::new("codex", "sol", "")], 2.0);
                assert_eq!(p.active(), ("codex", "sol".into()));
                warmed(&p).await;
                assert_eq!(p.ready_or_warming(), 2, "warmed before anybody asks");
                assert_eq!(p.take(3.0).await.unwrap().backend(), "codex");
                assert!(codex.asked.borrow().iter().all(|(m, _)| m == "sol"));
                let before = claude.opened.get();
                assert_eq!(running.turn(text("next step"), |_| {}).await.unwrap(), "claude:next step");
                assert_eq!(claude.opened.get(), before);
            })
            .await;
    }

    #[tokio::test]
    async fn the_same_chain_or_a_change_behind_the_first_model_costs_no_warm_session() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (p, claude, codex) = warm_pool().await;
                p.set_chain(vec![Step::new("claude", "haiku", ""), Step::new("codex", "", "")], 1.0);
                p.set_chain(vec![Step::new("claude", "haiku", "")], 2.0);
                warmed(&p).await;
                assert_eq!(claude.opened.get(), 2, "nothing was opened again");
                // The kept spare follows the new chain: no other AI after the pick.
                claude.fail_turns.set(1);
                assert!(p.take(3.0).await.unwrap().turn(text("q"), |_| {}).await.is_err());
                assert_eq!(codex.opened.get(), 0);
            })
            .await;
    }

    #[tokio::test]
    async fn a_warm_up_on_the_old_model_is_not_handed_out() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let p = Pool::with_brain(brain(&[fake("claude", false, 0), fake("codex", false, 0)]), "haiku", "sys", 2, 0.0);
                p.fill(); // still warming on Claude
                p.set_chain(usual(&["codex"]), 1.0);
                for _ in 0..50 {
                    tokio::task::yield_now().await;
                }
                assert_eq!(p.ready_or_warming(), 2);
                for _ in 0..2 {
                    assert_eq!(p.take(2.0).await.unwrap().backend(), "codex");
                }
            })
            .await;
    }

    #[tokio::test]
    async fn another_program_for_an_ai_replaces_its_warm_sessions_and_the_same_one_does_not() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (p, claude, _) = warm_pool().await;
                let steps = p.inner.borrow().brain.steps().to_vec();
                let newer = fake("claude", false, 0);
                p.inner.borrow().brain.ais().add(newer.clone());
                p.set_chain(steps.clone(), 1.0);
                warmed(&p).await;
                p.set_chain(steps, 2.0);
                warmed(&p).await;
                assert_eq!((claude.opened.get(), newer.opened.get()), (2, 2));

                let ais = Ais::default();
                ais.use_claude(Some("/a/claude".into()));
                let b = ais.brain(usual(&["claude"]));
                let program = || b.targets()[0].program;
                let first = program();
                ais.use_claude(Some("/a/claude".into()));
                assert_eq!(program(), first, "found again at the same place");
                ais.use_claude(Some("/b/claude".into()));
                assert_ne!(program(), first);
            })
            .await;
    }

    #[tokio::test]
    async fn once_asks_another_ai_for_one_task_and_the_pool_keeps_its_own() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let (p, _, codex) = warm_pool().await;
                let one = p.once(usual(&["codex"]), 1.0);
                assert_eq!(one.take(1.0).await.unwrap().backend(), "codex");
                assert_eq!((one.ready_or_warming(), codex.opened.get()), (0, 1), "no spares for one task");
                assert_eq!((p.ready_or_warming(), p.take(2.0).await.unwrap().backend()), (2, "claude"));
            })
            .await;
    }

    #[test]
    fn the_environment_then_the_users_program_wins_and_an_unsafe_one_is_never_replaced_by_another() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let (env, mine, gone) = (script(d.path(), "env", ""), script(d.path(), "mine", ""), d.path().join("gone"));
        let is = |env: &Path, chosen: Option<&PathBuf>| pick_program(Some(env.into()), chosen.cloned());
        assert_eq!(is(&env, Some(&mine)), Some(Some(env.clone())));
        assert_eq!(is(&gone, Some(&mine)), Some(None));
        assert_eq!(pick_program(None, Some(mine.clone())), Some(Some(mine.clone())));
        assert_eq!(pick_program(None, None), None, "Robin looks for it");
        assert!(still_safe(&mine, Some(&mine)));
        // Another user can write to it from now on: refused where it is looked for, and right before it runs.
        std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(pick_program(None, Some(mine.clone())), Some(None));
        assert!(!still_safe(&mine, Some(&mine)));
        assert!(still_safe(&env, Some(&mine)), "a program Robin found itself is not the user's choice");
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
            ("", "API Error: Server is temporarily limiting requests (not your usage limit)", "claude_busy"),
            (r#""error":"rate_limit","#, "API Error: Server is temporarily limiting requests (not your usage limit)", "claude_busy"),
            ("", "API Error: 529 Overloaded", "claude_busy"),
            (r#""error":"model_not_found","#, "It may not exist or you may not have access to it", "claude_no_model"),
            ("", "Context limit reached", "model"),
            ("", "input length and max_tokens exceed context limit", "model"),
            ("", "You have hit your session limit", "claude_limit"),
            ("", "5-hour limit reached", "claude_limit"),
        ].into_iter().enumerate() {
            let bin = dir.join(format!("claude{i}"));
            let sh = format!("#!/bin/sh\nread l\necho '{{\"type\":\"assistant\",{code}\"message\":{{}}}}'\necho '{{\"type\":\"result\",\"is_error\":true,\"result\":\"{reply}\"}}'\n");
            std::fs::write(&bin, sh).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut s = brain(&[Rc::new(ClaudeBackend { claude: Some(bin) })]).open("haiku", "sys", "low", None).await.unwrap();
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
            let mut s = brain(&[Rc::new(ClaudeBackend { claude: Some(bin) })]).open("haiku", "sys", "low", None).await.unwrap();
            let r = tokio::time::timeout(std::time::Duration::from_secs(10), s.turn(text("q"), |_| {})).await.expect("does not wait for the retries");
            assert_eq!(r, want, "{i}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_failed_first_codex_turn_is_asked_again_on_claude_but_a_later_one_is_not() {
        let b = brain(&[fake("codex", false, 1), fake("claude", false, 0)]);
        let mut s = b.open("haiku", "sys", "low", None).await.unwrap();
        let mut streamed = vec![];
        let r = s.turn(text("q"), |e| if let TurnEv::Text(t) = e { streamed.push(t.to_string()) }).await;
        assert_eq!(r.unwrap(), "claude:q");
        assert_eq!(streamed, vec!["claude:q"]);
        assert_eq!(s.backend(), "claude");

        let codex = fake("codex", false, 0);
        let b = brain(&[codex.clone(), fake("claude", false, 0)]);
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
            let claude: Rc<dyn Backend> = if claude_ok { fake("claude", false, 0) } else { no_claude() };
            let ais = brain(&[claude]).ais().clone();
            ais.set_codex(c);
            let b = ais.brain(usual(&["codex", "claude"]));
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
        let b = brain(&[Rc::new(Once(opened.clone())), fake("claude", false, 0)]);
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
        let b = brain(&[Rc::new(Dies(alive.clone())), fake("claude", false, 0)]);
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
        let b = brain(&[Rc::new(c.clone()), Rc::new(ClaudeBackend { claude: find_claude() })]);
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
        let p = Pool::with_brain(brain(&[no_claude()]), "haiku", "", 2, 1000.0);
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
