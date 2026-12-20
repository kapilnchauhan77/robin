//! Robin and the user's coding agents (docs/AGENTS.md): the Claude Code and Codex sessions on this Mac.
//!
//! - Discovery reads session metadata only (ids, folders, times, running state), never a message.
//! - `robin-hook` events ("needs input", "done") become cards, held in quiet hours and while Robin is busy.
//! - "Robin, tell the robin agent to run the tests" resumes that session with the agent's own CLI after an OK.
//! - "Robin, ask ChatGPT …" hands a question to Codex (or Claude) in a project folder after an OK.
//!
//! An agent's reply is untrusted content: it is shown on a card and saved to a file, never acted on. Pure state
//! machine: time is passed in and output returned; the filesystem helpers at the end are called off the loop.
use crate::apps::normalize;
use crate::ipc::Outgoing;
use crate::memory::detail_hash;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Sessions older than this are not listed.
pub const RECENT_MS: f64 = 48.0 * 3_600_000.0;
pub const MAX_LIST: usize = 30;
/// A Codex rollout written this recently is taken as working.
pub const WORKING_MS: f64 = 120_000.0;
/// At most one "waiting for you" card per session in this time, and one "finished" card.
pub const NEEDS_GAP_MS: f64 = 300_000.0;
pub const DONE_GAP_MS: f64 = 600_000.0;
/// A held event older than this is dropped (the agent has likely moved on).
pub const HOLD_MAX_MS: f64 = 3_600_000.0;
pub const EVENT_TTL_MS: u64 = 120_000;
pub const DONE_TTL_MS: u64 = 20_000;
pub const ASK_TTL_MS: u64 = 60_000;
pub const RESULT_TTL_MS: u64 = 120_000;
pub const LIST_TTL_MS: u64 = 15_000;
/// An agent run Robin starts is stopped after this.
pub const JOB_TIMEOUT_MS: f64 = 600_000.0;
pub const MAX_JOBS: usize = 3;
pub const SUMMARY_MAX: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn as_str(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }
    /// How a card names it: Codex is the ChatGPT agent.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Codex => "Codex",
        }
    }
    pub fn parse(s: &str) -> Option<Agent> {
        match s {
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Working,
    WaitingForYou,
    Done,
    Idle,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Working => "working",
            State::WaitingForYou => "waiting for you",
            State::Done => "done",
            State::Idle => "idle",
        }
    }
    /// List order: waiting first.
    fn rank(self) -> usize {
        match self {
            State::WaitingForYou => 0,
            State::Working => 1,
            State::Done => 2,
            State::Idle => 3,
        }
    }
}

/// One session, from its metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub agent: Agent,
    pub id: String,
    pub cwd: String,
    /// Last activity (epoch ms).
    pub last: f64,
    /// A live process holds it (Claude: `~/.claude/sessions/<pid>.json`; Codex: a rollout written in the last 2 min).
    pub pid: Option<i32>,
    pub running: bool,
    /// The process says it is busy on a turn.
    pub busy: bool,
}

impl Session {
    pub fn folder(&self) -> String {
        folder_name(&self.cwd)
    }
}

pub fn folder_name(cwd: &str) -> String {
    Path::new(cwd).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| cwd.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    NeedsInput,
    Done,
}

impl EventKind {
    fn as_str(self) -> &'static str {
        match self {
            EventKind::NeedsInput => "needs_input",
            EventKind::Done => "done",
        }
    }
}

/// An `agent_event` from `robin-hook`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub agent: Agent,
    pub session: String,
    pub cwd: String,
    pub kind: EventKind,
}

impl Event {
    /// The socket frame, checked again here: robind trusts no field of it.
    pub fn parse(v: &Value) -> Option<Event> {
        if v["type"] != "agent_event" {
            return None;
        }
        let session = v["session"].as_str()?;
        let cwd = v["cwd"].as_str()?;
        let ok = !session.is_empty() && session.len() <= 100 && session.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok || !cwd.starts_with('/') || cwd.len() > 1024 {
            return None;
        }
        let kind = match v["kind"].as_str()? {
            "needs_input" => EventKind::NeedsInput,
            "done" => EventKind::Done,
            _ => return None,
        };
        Some(Event { agent: Agent::parse(v["agent"].as_str()?)?, session: session.into(), cwd: cwd.into(), kind })
    }
}

/// The state shown for a session, with the last event the hooks sent for it.
pub fn state(s: &Session, ev: Option<(EventKind, f64)>) -> State {
    match ev {
        // Activity well after the request means the user answered it.
        Some((EventKind::NeedsInput, t)) if s.last <= t + 2000.0 => State::WaitingForYou,
        _ if s.busy => State::Working,
        Some((EventKind::Done, t)) if s.last <= t + 2000.0 => State::Done,
        _ if s.running => State::Done,
        _ => State::Idle,
    }
}

// MARK: voice

/// What the user asked for (engine.rs, wake word only).
#[derive(Debug, Clone, PartialEq)]
pub enum Hook {
    /// "Robin, what are my agents doing?"
    Status,
    /// "Robin, tell the robin agent to run the tests": `target` as said, `msg` in the user's spelling.
    Tell { target: String, msg: String },
    /// "Robin, ask ChatGPT …", "Robin, ask Claude …", "Robin, research …".
    Ask { agent: Option<Agent>, question: String },
}

const STATUS: &[&str] = &[
    "what are my agents doing", "what are my agents up to", "what are the agents doing", "how are my agents doing", "how are my agents",
    "show my agents", "list my agents", "show me my agents", "agent status", "agents status", "status of my agents", "whats the status of my agents",
    "check my agents", "check on my agents", "what are my coding agents doing",
];

pub fn is_status(cmd: &str) -> bool {
    let c = cmd.trim();
    STATUS.iter().any(|p| c == *p || c.strip_prefix(p).is_some_and(|r| matches!(r.trim(), "" | "now" | "right now" | "please")))
}

/// "tell the robin agent to M", "tell claude in robin to M", "ask the api agent to M", "message the robin agent M",
/// "pass a message to the robin agent M". `cmd` is normalised; the message comes back normalised too.
pub fn tell(cmd: &str) -> Option<(String, String)> {
    let c = cmd.trim().strip_prefix("please ").unwrap_or(cmd.trim());
    let rest = ["tell ", "ask ", "message ", "pass a message to ", "send a message to ", "send "].iter().find_map(|p| c.strip_prefix(p))?;
    let words: Vec<&str> = rest.split_whitespace().collect();
    // "<target> agent [to|that] M"
    if let Some(i) = words.iter().position(|w| *w == "agent" || *w == "session") {
        let target = words[..i].iter().filter(|w| !matches!(**w, "the" | "my")).copied().collect::<Vec<_>>().join(" ");
        let mut m = &words[i + 1..];
        if let Some((&("to" | "that" | "saying" | "and"), r)) = m.split_first() {
            m = r;
        }
        return (!target.is_empty() && !m.is_empty()).then(|| (target, m.join(" ")));
    }
    // "claude in robin to M", "codex in api to M"
    let (first, after) = words.split_first()?;
    if matches!(*first, "claude" | "codex") && after.first() == Some(&"in") {
        let to = after.iter().position(|w| *w == "to")?;
        let folder = after[1..to].join(" ");
        let m = after[to + 1..].join(" ");
        return (!folder.is_empty() && !m.is_empty()).then(|| (format!("{first} {folder}"), m));
    }
    None
}

/// "ask chatgpt about X", "ask claude whether X", "research X". None for a message to a running agent ("ask the
/// robin agent to …", "ask claude in robin to …"), which `tell` takes.
pub fn ask(cmd: &str) -> Option<(Option<Agent>, String)> {
    let c = cmd.trim().strip_prefix("please ").unwrap_or(cmd.trim());
    let (agent, rest) = if let Some(r) = c.strip_prefix("research ") {
        (None, r)
    } else {
        let r = c.strip_prefix("ask ")?;
        let (a, r) = [("chatgpt ", Agent::Codex), ("chat gpt ", Agent::Codex), ("gpt ", Agent::Codex), ("codex ", Agent::Codex), ("claude code ", Agent::Claude), ("claude ", Agent::Claude)]
            .iter()
            .find_map(|(p, a)| r.strip_prefix(p).map(|r| (*a, r)))?;
        if r.starts_with("in ") {
            return None;
        }
        (Some(a), r)
    };
    let q = rest.trim();
    let q = ["about ", "to ", "for "].iter().find_map(|p| q.strip_prefix(p)).unwrap_or(q).trim();
    (q.split_whitespace().count() >= 2).then(|| (agent, q.to_string()))
}

/// The sessions `target` names: an agent ("claude", "codex", "chatgpt") and a folder, matched on the folder name.
/// The most recent session per agent and folder. Several equally good matches are all returned (the caller asks).
pub fn resolve<'a>(target: &str, sessions: &'a [Session]) -> Vec<&'a Session> {
    let words: Vec<String> = normalize(target).split_whitespace().map(String::from).collect();
    let agent = if words.iter().any(|w| w == "claude") {
        Some(Agent::Claude)
    } else if words.iter().any(|w| matches!(w.as_str(), "codex" | "chatgpt" | "gpt")) {
        Some(Agent::Codex)
    } else {
        None
    };
    let q: Vec<&str> = words.iter().map(String::as_str).filter(|w| !matches!(*w, "claude" | "codex" | "chatgpt" | "gpt" | "code" | "in" | "the" | "my" | "folder" | "project" | "repo")).collect();
    let joined = q.join(" ");
    let score = |s: &Session| -> u32 {
        if q.is_empty() {
            return 1;
        }
        let f = folder_words(&s.folder());
        let fj = f.join(" ");
        if fj == joined || f.concat() == q.concat() {
            3
        } else if fj.contains(&joined) || (!fj.is_empty() && joined.contains(&fj)) {
            2
        } else if q.iter().any(|w| w.len() >= 3 && f.iter().any(|x| x == w)) {
            1
        } else {
            0
        }
    };
    let mut best: Vec<&Session> = vec![];
    let mut top = 0;
    let mut by_recent: Vec<&Session> = sessions.iter().filter(|s| agent.is_none_or(|a| s.agent == a)).collect();
    by_recent.sort_by(|a, b| b.last.total_cmp(&a.last));
    for s in by_recent {
        let sc = score(s);
        if sc == 0 || best.iter().any(|b| b.agent == s.agent && b.cwd == s.cwd) {
            continue;
        }
        if sc > top {
            top = sc;
            best.clear();
        }
        if sc == top {
            best.push(s);
        }
    }
    // With no folder named, a lone running session of that agent is the one meant.
    if q.is_empty() && best.len() > 1 {
        let running: Vec<&Session> = best.iter().copied().filter(|s| s.running).collect();
        if running.len() == 1 {
            return running;
        }
    }
    best
}

/// A folder name as words: "notchling-web_app" is "notchling web app".
fn folder_words(name: &str) -> Vec<String> {
    let spaced: String = name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { ' ' }).collect();
    spaced.split_whitespace().map(String::from).collect()
}

// MARK: projects

/// Where a project folder is looked for.
pub fn project_roots(home: &Path) -> Vec<PathBuf> {
    ["Desktop", "projects", "Projects", "code", "src", "Developer", "Documents", "Robin/projects"].iter().map(|d| home.join(d)).filter(|p| p.is_dir()).collect()
}

/// Folders up to two levels under the roots (not hidden, not build output), at most 3000.
pub fn list_folders(roots: &[PathBuf]) -> Vec<PathBuf> {
    const SKIP: &[&str] = &["node_modules", "target", "build", "dist", "Library", "venv", "__pycache__"];
    let mut out = vec![];
    let mut level: Vec<PathBuf> = roots.to_vec();
    for _ in 0..2 {
        let mut next = vec![];
        for d in &level {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            for e in rd.flatten().take(500) {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || SKIP.contains(&name.as_str()) || !e.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                out.push(e.path());
                next.push(e.path());
                if out.len() >= 3000 {
                    return out;
                }
            }
        }
        level = next;
    }
    out
}

const STOP: &[&str] = &[
    "the", "and", "for", "with", "about", "what", "whats", "which", "when", "where", "how", "why", "who", "does", "should", "would", "could",
    "can", "this", "that", "these", "those", "there", "their", "from", "into", "your", "have", "best", "way", "between", "are", "our", "use",
    "using", "make", "find", "out", "tell", "explain", "give", "list", "compare", "difference", "work", "works", "project", "app",
];

fn key_words(q: &str) -> Vec<String> {
    normalize(q).split_whitespace().filter(|w| w.len() >= 3 && !STOP.contains(w)).map(String::from).collect()
}

/// The folder the question is about: every word of a folder's name in the question, or a long word of it. Git
/// repositories win ties, then shallower folders. None when nothing fits.
pub fn best_project(question: &str, folders: &[(PathBuf, bool)]) -> Option<PathBuf> {
    let q = key_words(question);
    let qj = q.concat();
    let mut best: Option<(u32, &PathBuf)> = None;
    for (p, git) in folders {
        let f: Vec<String> = folder_words(&folder_name(&p.to_string_lossy())).into_iter().filter(|w| w.len() >= 2).collect();
        if f.is_empty() {
            continue;
        }
        let all = f.iter().all(|w| q.contains(w)) || (f.concat().len() >= 4 && qj.contains(&f.concat()));
        let long = f.iter().any(|w| w.len() >= 5 && !STOP.contains(&w.as_str()) && q.contains(w));
        if !all && !long {
            continue;
        }
        let depth = p.components().count() as u32;
        let score = if all { 2000 } else { 1000 } + if *git { 100 } else { 0 } + 50u32.saturating_sub(depth);
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, p));
        }
    }
    best.map(|(_, p)| p.clone())
}

/// A folder name from a question: its first four key words, lowercase, joined by dashes.
pub fn slug(question: &str) -> String {
    let w = key_words(question);
    let s = w.iter().take(4).cloned().collect::<Vec<_>>().join("-");
    if s.is_empty() { "question".into() } else { s.chars().take(60).collect() }
}

/// `~` for the home folder, for cards.
pub fn short_path(p: &Path, home: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

// MARK: discovery (filesystem, metadata only)

/// The `"cwd":"…"` value in the first 64 lines of a Claude transcript, found as text: the lines are not parsed and
/// nothing else in them is kept.
fn claude_cwd(file: &Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let f = std::fs::File::open(file).ok()?;
    let mut r = std::io::BufReader::new(f.take(1 << 20));
    let mut line = String::new();
    for _ in 0..64 {
        line.clear();
        if r.read_line(&mut line).ok()? == 0 {
            break;
        }
        if let Some(i) = line.find("\"cwd\":\"") {
            let rest = &line[i + 7..];
            let end = rest.find('"')?;
            let v = &rest[..end];
            return (v.starts_with('/') && !v.contains('\\')).then(|| v.to_string());
        }
    }
    None
}

fn mtime_ms(p: &Path) -> Option<f64> {
    let m = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64() * 1000.0)
}

/// Claude Code and Codex sessions active in the last 48 hours, newest first, at most 30. `alive` says whether a pid
/// runs. Reads `~/.claude/sessions/*.json` (pid, id, folder, busy or idle), the mtimes of
/// `~/.claude/projects/*/*.jsonl`, and the first line of recent `~/.codex/sessions/**/rollout-*.jsonl` (id, folder).
/// Never Codex's history database.
pub fn discover(home: &Path, now: f64, alive: &dyn Fn(i32) -> bool) -> Vec<Session> {
    let mut out: Vec<Session> = vec![];
    let since = now - RECENT_MS;
    if let Ok(rd) = std::fs::read_dir(home.join(".claude/sessions")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Ok(t) = std::fs::read_to_string(&p) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
            let (Some(pid), Some(id), Some(cwd)) = (v["pid"].as_i64(), v["sessionId"].as_str(), v["cwd"].as_str()) else { continue };
            let Ok(pid) = i32::try_from(pid) else { continue };
            if !alive(pid) {
                continue;
            }
            let last = v["updatedAt"].as_f64().or_else(|| mtime_ms(&p)).unwrap_or(now);
            out.push(Session { agent: Agent::Claude, id: id.into(), cwd: cwd.into(), last, pid: Some(pid), running: true, busy: v["status"] == "busy" });
        }
    }
    if let Ok(rd) = std::fs::read_dir(home.join(".claude/projects")) {
        for d in rd.flatten() {
            let Ok(files) = std::fs::read_dir(d.path()) else { continue };
            for f in files.flatten() {
                let p = f.path();
                if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                    continue;
                }
                let Some(m) = mtime_ms(&p) else { continue };
                let Some(id) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
                if let Some(s) = out.iter_mut().find(|s| s.agent == Agent::Claude && s.id == id) {
                    s.last = s.last.max(m);
                    continue;
                }
                if m < since {
                    continue;
                }
                let Some(cwd) = claude_cwd(&p) else { continue };
                out.push(Session { agent: Agent::Claude, id, cwd, last: m, pid: None, running: false, busy: false });
            }
        }
    }
    // Codex: ~/.codex/sessions/YYYY/MM/DD, newest three day folders.
    let sorted = |p: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
        v.sort();
        v.reverse();
        v
    };
    let mut days = vec![];
    'y: for y in sorted(&home.join(".codex/sessions")) {
        for m in sorted(&y) {
            for d in sorted(&m) {
                days.push(d);
                if days.len() >= 3 {
                    break 'y;
                }
            }
        }
    }
    for d in days {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            let Some(m) = mtime_ms(&p) else { continue };
            if m < since {
                continue;
            }
            let Some((id, cwd)) = codex_meta(&p) else { continue };
            let working = now - m < WORKING_MS;
            out.push(Session { agent: Agent::Codex, id, cwd, last: m, pid: None, running: working, busy: working });
        }
    }
    out.sort_by(|a, b| b.last.total_cmp(&a.last));
    out.truncate(MAX_LIST);
    out
}

/// The id and folder from a rollout's first line (`session_meta`), at most 1 MB.
fn codex_meta(p: &Path) -> Option<(String, String)> {
    use std::io::{BufRead, Read};
    let f = std::fs::File::open(p).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(f.take(1 << 20)).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(&line).ok()?;
    let pl = &v["payload"];
    Some((pl["id"].as_str()?.to_string(), pl["cwd"].as_str()?.to_string()))
}

/// The pid of a running Claude session, from `~/.claude/sessions`.
pub fn claude_pid(home: &Path, session: &str) -> Option<i32> {
    for e in std::fs::read_dir(home.join(".claude/sessions")).ok()?.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let v: Value = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok())?;
        if v["sessionId"] == session {
            return v["pid"].as_i64().and_then(|p| i32::try_from(p).ok());
        }
    }
    None
}

/// The app that hosts process `pid` (its terminal or editor): the first ancestor whose executable is inside a
/// `.app` bundle. `parent` gives a pid's parent and executable path.
pub fn host_app(pid: i32, parent: &dyn Fn(i32) -> Option<(i32, String)>) -> Option<String> {
    let mut p = pid;
    for _ in 0..12 {
        let (pp, exe) = parent(p)?;
        if let Some(i) = exe.find(".app/") {
            return Some(exe[..i + 4].to_string());
        }
        if pp <= 1 {
            return None;
        }
        p = pp;
    }
    None
}

// MARK: state machine

/// What else is going on (main.rs).
#[derive(Debug, Clone, Copy, Default)]
pub struct Gate {
    pub busy: bool,
    pub card_up: bool,
    pub quiet: bool,
}

/// One agent run Robin starts: the agent's own CLI, non-interactive, in `cwd`, with `JOB_ENV` set.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: String,
    pub agent: Agent,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Create `cwd` first (a new project folder).
    pub mkdir: bool,
    /// Save the whole answer here (and Codex writes its last message here with `-o`).
    pub answer_file: Option<PathBuf>,
    pub timeout_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GOut {
    Send(Outgoing),
    Audit(Value),
    /// List the sessions (and, with a question, look for its project) off the loop, then call `on_scanned`.
    Scan { question: Option<String> },
    Run(Job),
    /// Bring the app hosting this Claude session to the front.
    OpenSession { session: String },
    /// Open a saved answer.
    OpenFile(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Event(Event),
    Summary,
    Confirm { agent: Agent, session: String, cwd: String, msg: String },
    Pick { cands: Vec<Session>, msg: String },
    Handoff { question: String, order: [Agent; 2], project: PathBuf, new: bool },
    Result { file: Option<PathBuf> },
}

#[derive(Debug, Clone, PartialEq)]
enum Pending {
    Event(Event, f64),
    Result { text: String, file: Option<PathBuf> },
}

#[derive(Debug, Clone)]
struct Running {
    id: String,
    agent: Agent,
    /// A message to this session, or a question in this folder.
    session: Option<String>,
    cwd: String,
    t: f64,
    project: Option<PathBuf>,
}

/// The project a question goes to.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub path: PathBuf,
    pub new: bool,
}

#[derive(Default)]
pub struct Agents {
    sessions: Vec<Session>,
    events: HashMap<String, (EventKind, f64)>,
    shown_at: HashMap<(String, EventKind), f64>,
    pending: Vec<Pending>,
    /// Held in quiet hours: session → kind (the latest).
    quiet: HashMap<String, EventKind>,
    card: Option<(String, Shown)>,
    want: Option<Hook>,
    jobs: Vec<Running>,
    next: u64,
    home: PathBuf,
    eval: bool,
}

fn audit(now: f64, event: &str, extra: Value) -> GOut {
    let mut v = json!({"t": now, "kind": "agents", "event": event});
    if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
        o.extend(e);
    }
    GOut::Audit(v)
}

/// An agent's reply for a card: control characters out, spaces collapsed, at most `n` characters.
pub fn summary(text: &str, n: usize) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        flat
    } else {
        format!("{}…", flat.chars().take(n - 1).collect::<String>().trim_end())
    }
}

fn quote(s: &str, n: usize) -> String {
    format!("\u{201c}{}\u{201d}", summary(s, n))
}

impl Agents {
    pub fn new(home: PathBuf) -> Agents {
        Agents { home, ..Default::default() }
    }

    /// An eval run: nothing from agents, no records.
    pub fn set_eval(&mut self, on: bool) {
        self.eval = on;
    }

    pub fn owns(&self, id: &str) -> bool {
        self.card.as_ref().is_some_and(|(c, _)| c == id)
    }

    /// An unasked card of ours is up (a "waiting" or "finished" card or the quiet-hours count).
    pub fn showing(&self) -> bool {
        matches!(self.card, Some((_, Shown::Event(_) | Shown::Summary)))
    }

    fn id(&mut self) -> String {
        self.next += 1;
        format!("ag{}", self.next)
    }

    fn counts(&self) -> Value {
        let mut c = [0u32; 4];
        for s in &self.sessions {
            c[state(s, self.events.get(&s.id).copied()).rank()] += 1;
        }
        json!({"waiting": c[0], "working": c[1], "done": c[2], "idle": c[3]})
    }

    /// A hook event. Robin's own runs never arrive (the hook skips them); one that does anyway is dropped.
    pub fn on_event(&mut self, now: f64, ev: Event, gate: Gate) -> Vec<GOut> {
        if self.eval {
            return vec![];
        }
        self.events.insert(ev.session.clone(), (ev.kind, now));
        let ours = self.jobs.iter().any(|j| j.session.as_deref() == Some(&ev.session) || (j.session.is_none() && j.cwd == ev.cwd));
        let gap = if ev.kind == EventKind::NeedsInput { NEEDS_GAP_MS } else { DONE_GAP_MS };
        let recent = self.shown_at.get(&(ev.session.clone(), ev.kind)).is_some_and(|t| now - t < gap);
        let rec = |what: &str| audit(now, ev.kind.as_str(), json!({"agent": ev.agent.as_str(), "card": what, "folder": detail_hash(&ev.cwd)}));
        if ours || recent {
            return vec![rec("dropped")];
        }
        if gate.quiet {
            let out = vec![rec("held_quiet")];
            self.quiet.insert(ev.session.clone(), ev.kind);
            return out;
        }
        let out = vec![rec("queued")];
        self.pending.retain(|p| !matches!(p, Pending::Event(e, _) if e.session == ev.session));
        self.pending.push(Pending::Event(ev, now));
        let mut out = out;
        out.extend(self.pump(now, gate));
        out
    }

    /// Shows the next held card when nothing else is going on.
    fn pump(&mut self, now: f64, gate: Gate) -> Vec<GOut> {
        if self.card.is_some() || gate.busy || gate.card_up {
            return vec![];
        }
        self.pending.retain(|p| !matches!(p, Pending::Event(_, t) if now - t > HOLD_MAX_MS));
        // A result was asked for: it shows even in quiet hours.
        if let Some(i) = self.pending.iter().position(|p| matches!(p, Pending::Result { .. })) {
            let Pending::Result { text, file } = self.pending.remove(i) else { unreachable!() };
            let id = self.id();
            let yes = if file.is_some() { "Open full answer" } else { "" };
            let m = Outgoing::AmbientCard { id: id.clone(), text, yes: yes.into(), no: "Dismiss".into(), ttl_ms: RESULT_TTL_MS, keys: false };
            self.card = Some((id, Shown::Result { file }));
            return vec![GOut::Send(m)];
        }
        if gate.quiet {
            return vec![];
        }
        if !self.quiet.is_empty() {
            let waiting = self.quiet.values().filter(|k| **k == EventKind::NeedsInput).count();
            let done = self.quiet.len() - waiting;
            self.quiet.clear();
            let mut parts = vec![];
            if waiting > 0 {
                parts.push(format!("{waiting} {} for you", if waiting == 1 { "agent waited" } else { "agents waited" }));
            }
            if done > 0 {
                parts.push(format!("{done} finished"));
            }
            let id = self.id();
            let text = format!("While it was quiet: {}.", parts.join(", "));
            self.card = Some((id.clone(), Shown::Summary));
            return vec![GOut::Send(Outgoing::AmbientCard { id, text, yes: "Show agents".into(), no: "Dismiss".into(), ttl_ms: DONE_TTL_MS, keys: false })];
        }
        let Some(i) = self.pending.iter().position(|p| matches!(p, Pending::Event(..))) else { return vec![] };
        let Pending::Event(ev, _) = self.pending.remove(i) else { unreachable!() };
        self.shown_at.insert((ev.session.clone(), ev.kind), now);
        let id = self.id();
        let place = format!("{} in {}", ev.agent.name(), folder_name(&ev.cwd));
        // Only a Claude session has a process Robin can find the window of.
        let open = if ev.agent == Agent::Claude { "Open" } else { "" };
        let m = match ev.kind {
            EventKind::NeedsInput => Outgoing::LessonCard {
                id: id.clone(),
                text: format!("{place} is waiting for you."),
                yes: open.into(),
                no: "Dismiss".into(),
                ttl_ms: EVENT_TTL_MS,
                keys: false,
                input: true,
                options: vec![],
            },
            EventKind::Done => Outgoing::AmbientCard { id: id.clone(), text: format!("{place} finished."), yes: open.into(), no: "Dismiss".into(), ttl_ms: DONE_TTL_MS, keys: false },
        };
        let rec = audit(now, "card", json!({"agent": ev.agent.as_str(), "card": ev.kind.as_str(), "folder": detail_hash(&ev.cwd)}));
        self.card = Some((id, Shown::Event(ev)));
        vec![GOut::Send(m), rec]
    }

    pub fn tick(&mut self, now: f64, gate: Gate) -> Vec<GOut> {
        if self.eval {
            return vec![];
        }
        self.pump(now, gate)
    }

    /// A deadline only while something waits to be shown (the loop calls `tick` then).
    pub fn next_deadline(&self, now: f64) -> Option<f64> {
        (!self.pending.is_empty() || !self.quiet.is_empty()).then_some(now + 2000.0)
    }

    /// What the user asked for by voice. Everything starts with a fresh list of the sessions.
    pub fn on_hook(&mut self, now: f64, h: Hook) -> Vec<GOut> {
        if self.eval {
            return vec![];
        }
        let question = match &h {
            Hook::Ask { question, .. } => Some(question.clone()),
            _ => None,
        };
        self.want = Some(h);
        vec![GOut::Scan { question }, audit(now, "asked", json!({}))]
    }

    /// Hands gave up on a task the user asked for: offer to ask ChatGPT instead.
    pub fn offer(&mut self, now: f64, goal: String) -> Vec<GOut> {
        self.on_hook(now, Hook::Ask { agent: None, question: goal })
    }

    /// The fresh list (and the project for a question): the asked-for card.
    pub fn on_scanned(&mut self, now: f64, sessions: Vec<Session>, project: Option<Project>) -> Vec<GOut> {
        self.sessions = sessions;
        let Some(want) = self.want.take() else { return vec![] };
        match want {
            Hook::Status => {
                let text = self.status_text(now);
                vec![GOut::Send(Outgoing::Card { text, ttl_ms: LIST_TTL_MS, error: false }), audit(now, "status", self.counts())]
            }
            Hook::Tell { target, msg } => {
                let found: Vec<Session> = resolve(&target, &self.sessions).into_iter().cloned().collect();
                match found.len() {
                    0 => vec![
                        GOut::Send(Outgoing::Card { text: format!("I can\u{2019}t find an agent for {}. Say \u{201c}what are my agents doing?\u{201d} to see them.", quote(&target, 40)), ttl_ms: 6000, error: true }),
                        audit(now, "message", json!({"found": 0})),
                    ],
                    1 => self.confirm(now, &found[0], msg),
                    _ => {
                        let cands: Vec<Session> = found.into_iter().take(4).collect();
                        let options = cands.iter().map(|s| format!("{} \u{b7} {}", s.agent.name(), s.folder()).chars().take(20).collect()).collect();
                        let id = self.id();
                        let rec = audit(now, "message", json!({"found": cands.len()}));
                        self.card = Some((id.clone(), Shown::Pick { cands, msg: msg.clone() }));
                        vec![GOut::Send(Outgoing::ChoiceCard { id, text: format!("Which agent should get {}?", quote(&msg, 120)), yes: String::new(), no: "Cancel".into(), ttl_ms: ASK_TTL_MS, options }), rec]
                    }
                }
            }
            Hook::Ask { agent, question } => {
                let project = project.unwrap_or_else(|| Project { path: self.home.join("Robin/projects").join(slug(&question)), new: true });
                let order = if agent == Some(Agent::Claude) { [Agent::Claude, Agent::Codex] } else { [Agent::Codex, Agent::Claude] };
                let who = |a: Agent| if a == Agent::Codex { "ChatGPT" } else { "Claude" };
                let place = if project.new {
                    format!("New project: {}", short_path(&project.path, &self.home))
                } else {
                    format!("Project: {} ({})", folder_name(&project.path.to_string_lossy()), short_path(&project.path, &self.home))
                };
                let id = self.id();
                let text = format!("Ask {} about this?\n{}\n{place}", who(order[0]), quote(&question, 200));
                let rec = audit(now, "handoff_offer", json!({"new_project": project.new}));
                self.card = Some((id.clone(), Shown::Handoff { question, order, project: project.path, new: project.new }));
                vec![GOut::Send(Outgoing::ChoiceCard { id, text, yes: String::new(), no: "Cancel".into(), ttl_ms: ASK_TTL_MS, options: order.iter().map(|a| who(*a).to_string()).collect() }), rec]
            }
        }
    }

    fn confirm(&mut self, now: f64, s: &Session, msg: String) -> Vec<GOut> {
        let id = self.id();
        let mut text = format!("Send this to {} in {}?\n{}", s.agent.name(), s.folder(), quote(&msg, 300));
        if s.running && s.agent == Agent::Claude {
            text += "\nIt is open in a terminal: the reply comes from a resumed copy.";
        }
        let rec = audit(now, "confirm", json!({"agent": s.agent.as_str(), "folder": detail_hash(&s.cwd)}));
        self.card = Some((id.clone(), Shown::Confirm { agent: s.agent, session: s.id.clone(), cwd: s.cwd.clone(), msg }));
        vec![GOut::Send(Outgoing::ChoiceCard { id, text, yes: "Send".into(), no: "Cancel".into(), ttl_ms: ASK_TTL_MS, options: vec![] }), rec]
    }

    /// The list card: waiting first, then working, done and idle; newest first in each. At most 8 rows.
    pub fn status_text(&self, now: f64) -> String {
        if self.sessions.is_empty() {
            return "No Claude Code or Codex sessions in the last 48 hours.".into();
        }
        let mut rows: Vec<(State, &Session)> = self.sessions.iter().map(|s| (state(s, self.events.get(&s.id).copied()), s)).collect();
        rows.sort_by(|a, b| a.0.rank().cmp(&b.0.rank()).then(b.1.last.total_cmp(&a.1.last)));
        let mut lines = vec!["Your agents:".to_string()];
        for (st, s) in rows.iter().take(8) {
            lines.push(format!("{} \u{b7} {} \u{b7} {} \u{b7} {}", s.agent.name(), s.folder(), st.as_str(), ago(now - s.last)));
        }
        if rows.len() > 8 {
            lines.push(format!("and {} more", rows.len() - 8));
        }
        lines.join("\n")
    }

    /// The answer to one of our cards. `text` is a typed reply (a "waiting" card's field). A card covered by another
    /// one never answers here: `replaced` took it first.
    pub fn on_choice(&mut self, now: f64, id: &str, ok: bool, option: Option<usize>, text: Option<&str>, gate: Gate) -> Vec<GOut> {
        let Some((cid, shown)) = self.card.take() else { return vec![] };
        if cid != id {
            self.card = Some((cid, shown));
            return vec![];
        }
        let mut out = match shown {
            Shown::Event(ev) => match (ok, text.map(str::trim).filter(|t| !t.is_empty())) {
                (true, Some(t)) => {
                    let s = Session { agent: ev.agent, id: ev.session.clone(), cwd: ev.cwd.clone(), last: now, pid: None, running: false, busy: false };
                    self.confirm(now, &s, t.to_string())
                }
                (true, None) if ev.agent == Agent::Claude => vec![GOut::OpenSession { session: ev.session }],
                _ => vec![],
            },
            Shown::Summary => {
                if ok {
                    self.on_hook(now, Hook::Status)
                } else {
                    vec![]
                }
            }
            Shown::Confirm { agent, session, cwd, msg } if ok => self.send_message(now, agent, session, cwd, msg),
            Shown::Confirm { agent, .. } => vec![audit(now, "message_cancelled", json!({"agent": agent.as_str()}))],
            Shown::Pick { cands, msg } => match option.filter(|_| ok).and_then(|i| cands.get(i)) {
                Some(s) => self.confirm(now, &s.clone(), msg),
                None => vec![],
            },
            Shown::Handoff { question, order, project, new } => match option.filter(|_| ok).and_then(|i| order.get(i)) {
                Some(a) => self.hand_off(now, *a, question, project, new),
                None => vec![audit(now, "handoff_cancelled", json!({}))],
            },
            Shown::Result { file } => match (ok, file) {
                (true, Some(f)) => vec![GOut::OpenFile(f)],
                _ => vec![],
            },
        };
        out.extend(self.pump(now, gate));
        out
    }

    fn busy_jobs(&self, now: f64) -> Option<Vec<GOut>> {
        (self.jobs.len() >= MAX_JOBS).then(|| {
            vec![
                GOut::Send(Outgoing::Card { text: format!("I\u{2019}m already waiting on {MAX_JOBS} agent replies. Try again when one is back."), ttl_ms: 6000, error: true }),
                audit(now, "busy", json!({"jobs": self.jobs.len()})),
            ]
        })
    }

    fn send_message(&mut self, now: f64, agent: Agent, session: String, cwd: String, msg: String) -> Vec<GOut> {
        if let Some(o) = self.busy_jobs(now) {
            return o;
        }
        let id = self.id();
        // A message that starts with "-" would read as an option.
        let msg = msg.trim_start_matches('-').trim().to_string();
        let args: Vec<String> = match agent {
            Agent::Claude => vec!["--resume".into(), session.clone(), "-p".into(), msg],
            Agent::Codex => vec!["exec".into(), "resume".into(), "--skip-git-repo-check".into(), session.clone(), msg],
        };
        let job = Job { id: id.clone(), agent, args, cwd: PathBuf::from(&cwd), mkdir: false, answer_file: None, timeout_ms: JOB_TIMEOUT_MS };
        let text = format!("Sent to {} in {}. I\u{2019}ll show the reply.", agent.name(), folder_name(&cwd));
        let rec = audit(now, "message_sent", json!({"agent": agent.as_str(), "folder": detail_hash(&cwd)}));
        self.jobs.push(Running { id, agent, session: Some(session), cwd, t: now, project: None });
        vec![GOut::Run(job), GOut::Send(Outgoing::Card { text, ttl_ms: 4000, error: false }), rec]
    }

    fn hand_off(&mut self, now: f64, agent: Agent, question: String, project: PathBuf, new: bool) -> Vec<GOut> {
        if let Some(o) = self.busy_jobs(now) {
            return o;
        }
        let id = self.id();
        let file = project.join(".robin/answers").join(format!("{}-{}.md", (now / 1000.0) as i64, slug(&question)));
        let q = question.trim_start_matches('-').trim().to_string();
        let args: Vec<String> = match agent {
            Agent::Codex => vec!["exec".into(), "--sandbox".into(), "read-only".into(), "--skip-git-repo-check".into(), "-o".into(), file.to_string_lossy().into_owned(), q],
            Agent::Claude => vec!["-p".into(), q, "--permission-mode".into(), "plan".into()],
        };
        let who = if agent == Agent::Codex { "ChatGPT" } else { "Claude" };
        let job = Job { id: id.clone(), agent, args, cwd: project.clone(), mkdir: new, answer_file: Some(file), timeout_ms: JOB_TIMEOUT_MS };
        let rec = audit(now, "handoff", json!({"agent": agent.as_str(), "new_project": new, "folder": detail_hash(&project.to_string_lossy())}));
        let cwd = project.to_string_lossy().into_owned();
        self.jobs.push(Running { id, agent, session: None, cwd, t: now, project: Some(project) });
        vec![GOut::Run(job), GOut::Send(Outgoing::Card { text: format!("Asked {who}. I\u{2019}ll show the answer when it is back."), ttl_ms: 4000, error: false }), rec]
    }

    /// A run ended: its answer (untrusted, shown only) or an error. The result card waits for a free moment.
    pub fn on_job_done(&mut self, now: f64, id: &str, res: Result<String, String>, file: Option<PathBuf>, gate: Gate) -> Vec<GOut> {
        let Some(i) = self.jobs.iter().position(|j| j.id == id) else { return vec![] };
        let j = self.jobs.remove(i);
        let place = folder_name(&j.cwd);
        let who = match (j.session.is_some(), j.agent) {
            (true, a) => format!("{} in {place}", a.name()),
            (false, Agent::Codex) => format!("ChatGPT ({place})"),
            (false, Agent::Claude) => format!("Claude ({place})"),
        };
        let ok = res.as_ref().is_ok_and(|t| !t.trim().is_empty());
        let text = match &res {
            Ok(t) if !t.trim().is_empty() => format!("{who} {}:\n{}", if j.session.is_some() { "replied" } else { "answered" }, summary(t, SUMMARY_MAX)),
            Ok(_) => format!("{who} gave no answer."),
            Err(e) => format!("{who} did not answer ({}).", summary(e, 60)),
        };
        let file = file.filter(|_| ok && j.project.is_some());
        let mut out = vec![audit(now, "result", json!({"agent": j.agent.as_str(), "ok": ok, "latency_ms": (now - j.t).round(), "handoff": j.session.is_none()}))];
        self.pending.push(Pending::Result { text, file });
        out.extend(self.pump(now, gate));
        out
    }

    /// Covered by another card (main.rs sees a newer card go out): ours is gone from the screen. A "waiting" card
    /// comes back when the screen is free.
    pub fn replaced(&mut self, now: f64) {
        if let Some((_, Shown::Event(ev))) = self.card.take() {
            if ev.kind == EventKind::NeedsInput {
                self.pending.push(Pending::Event(ev, now));
            }
        }
    }
}

fn ago(ms: f64) -> String {
    let m = (ms.max(0.0) / 60_000.0) as i64;
    match m {
        0 => "now".into(),
        1..=59 => format!("{m} min ago"),
        60..=2879 => format!("{} h ago", m / 60),
        _ => format!("{} d ago", m / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess(agent: Agent, id: &str, cwd: &str, last: f64, running: bool, busy: bool) -> Session {
        Session { agent, id: id.into(), cwd: cwd.into(), last, pid: running.then_some(42), running, busy }
    }

    fn sends(o: &[GOut]) -> Vec<&Outgoing> {
        o.iter().filter_map(|x| if let GOut::Send(m) = x { Some(m) } else { None }).collect()
    }

    fn card_id(o: &[GOut]) -> String {
        sends(o)
            .iter()
            .find_map(|m| match m {
                Outgoing::ChoiceCard { id, .. } | Outgoing::AmbientCard { id, .. } | Outgoing::LessonCard { id, .. } => Some(id.clone()),
                _ => None,
            })
            .expect("a card")
    }

    fn card_text(o: &[GOut]) -> String {
        sends(o)
            .iter()
            .find_map(|m| match m {
                Outgoing::ChoiceCard { text, .. } | Outgoing::AmbientCard { text, .. } | Outgoing::LessonCard { text, .. } | Outgoing::Card { text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("a card")
    }

    fn ev(kind: EventKind, session: &str, cwd: &str) -> Event {
        Event { agent: Agent::Claude, session: session.into(), cwd: cwd.into(), kind }
    }

    const FREE: Gate = Gate { busy: false, card_up: false, quiet: false };

    #[test]
    fn event_frames_are_checked() {
        let v = json!({"type":"agent_event","agent":"codex","session":"019a-b","cwd":"/Users/k/api","kind":"done"});
        assert_eq!(Event::parse(&v).unwrap(), Event { agent: Agent::Codex, session: "019a-b".into(), cwd: "/Users/k/api".into(), kind: EventKind::Done });
        for bad in [json!({"type":"agent_event","agent":"x","session":"a","cwd":"/a","kind":"done"}), json!({"type":"agent_event","agent":"claude","session":"a b","cwd":"/a","kind":"done"}), json!({"type":"agent_event","agent":"claude","session":"a","cwd":"a","kind":"done"}), json!({"type":"agent_event","agent":"claude","session":"a","cwd":"/a","kind":"ping"})] {
            assert!(Event::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn states_follow_the_hooks_and_the_process() {
        let s = sess(Agent::Claude, "a", "/r", 1000.0, true, false);
        assert_eq!(state(&s, Some((EventKind::NeedsInput, 1000.0))), State::WaitingForYou);
        // The user answered: activity after the request.
        let later = Session { last: 9000.0, busy: true, ..s.clone() };
        assert_eq!(state(&later, Some((EventKind::NeedsInput, 1000.0))), State::Working);
        assert_eq!(state(&s, None), State::Done);
        assert_eq!(state(&Session { running: false, ..s.clone() }, None), State::Idle);
        assert_eq!(state(&Session { running: false, ..s }, Some((EventKind::Done, 1000.0))), State::Done);
    }

    #[test]
    fn voice_phrases() {
        assert!(is_status("what are my agents doing") && is_status("what are my agents doing right now") && is_status("agent status"));
        assert!(!is_status("what are my agents doing tomorrow at the office"));
        assert_eq!(tell("tell the robin agent to run the tests"), Some(("robin".into(), "run the tests".into())));
        assert_eq!(tell("tell my notchling web agent that the build is fixed"), Some(("notchling web".into(), "the build is fixed".into())));
        assert_eq!(tell("tell claude in robin to commit"), Some(("claude robin".into(), "commit".into())));
        assert_eq!(tell("ask the api agent to add a test"), Some(("api".into(), "add a test".into())));
        assert_eq!(tell("tell me a joke"), None);
        assert_eq!(tell("tell the robin agent"), None, "no message");
        assert_eq!(ask("ask chatgpt about rust lifetimes in closures"), Some((Some(Agent::Codex), "rust lifetimes in closures".into())));
        assert_eq!(ask("ask claude whether sqlite can do this"), Some((Some(Agent::Claude), "whether sqlite can do this".into())));
        assert_eq!(ask("research the best vector database for robin"), Some((None, "the best vector database for robin".into())));
        assert_eq!(ask("ask claude in robin to run tests"), None, "a message to an agent");
        assert_eq!(ask("ask chatgpt hi"), None, "too short");
        assert_eq!(ask("ask mom about dinner"), None);
    }

    #[test]
    fn targets_resolve_by_folder_and_agent() {
        let s = vec![
            sess(Agent::Claude, "c1", "/Users/k/Desktop/open/robin", 5.0, true, false),
            sess(Agent::Claude, "c0", "/Users/k/Desktop/open/robin", 4.0, false, false),
            sess(Agent::Codex, "x1", "/Users/k/code/robin-web", 3.0, false, false),
            sess(Agent::Codex, "x2", "/Users/k/code/api_server", 2.0, false, false),
        ];
        let ids = |t: &str| resolve(t, &s).iter().map(|x| x.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("robin"), ["c1"], "exact folder beats a partial one, newest session of the folder");
        assert_eq!(ids("api server"), ["x2"]);
        assert_eq!(ids("codex robin"), ["x1"], "the agent filters");
        assert_eq!(ids("claude"), ["c1"], "one running Claude");
        assert!(ids("nothing here").is_empty());
        let two = vec![sess(Agent::Claude, "a", "/x/web-app", 2.0, false, false), sess(Agent::Codex, "b", "/y/web-site", 1.0, false, false)];
        assert_eq!(resolve("web", &two).len(), 2, "ambiguous: both offered");
    }

    #[test]
    fn projects_match_folder_names() {
        let f = vec![
            (PathBuf::from("/h/Desktop/open/robin"), true),
            (PathBuf::from("/h/Desktop/notchling"), true),
            (PathBuf::from("/h/Desktop/projects/isabelle_chatbot"), true),
            (PathBuf::from("/h/Documents/work"), false),
        ];
        assert_eq!(best_project("how does robin route a wake word", &f), Some(PathBuf::from("/h/Desktop/open/robin")));
        assert_eq!(best_project("why does the isabelle chatbot time out", &f), Some(PathBuf::from("/h/Desktop/projects/isabelle_chatbot")));
        assert_eq!(best_project("best vector database for embeddings", &f), None);
        assert_eq!(best_project("what should I work on", &f), None, "a stop word is not a match");
        assert_eq!(slug("the best vector database for embeddings"), "vector-database-embeddings");
    }

    #[test]
    fn needs_input_card_reply_confirms_then_resumes() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let o = a.on_event(1000.0, ev(EventKind::NeedsInput, "s1", "/h/robin"), FREE);
        assert_eq!(card_text(&o), "Claude in robin is waiting for you.");
        assert!(sends(&o).iter().any(|m| matches!(m, Outgoing::LessonCard { input: true, keys: false, yes, .. } if yes == "Open")));
        let id = card_id(&o);
        let o = a.on_choice(2000.0, &id, true, None, Some("use the second option"), FREE);
        assert!(card_text(&o).starts_with("Send this to Claude in robin?\n\u{201c}use the second option\u{201d}"));
        assert!(!o.iter().any(|x| matches!(x, GOut::Run(_))), "nothing runs before the OK");
        let id = card_id(&o);
        let o = a.on_choice(3000.0, &id, true, None, None, FREE);
        let job = o.iter().find_map(|x| if let GOut::Run(j) = x { Some(j.clone()) } else { None }).unwrap();
        assert_eq!((job.agent, job.args.clone(), job.cwd.clone()), (Agent::Claude, vec!["--resume".to_string(), "s1".into(), "-p".into(), "use the second option".into()], PathBuf::from("/h/robin")));
        // The reply comes back as a card; it is never acted on.
        let o = a.on_job_done(9000.0, &job.id, Ok("Done.\n\nI picked option two.".into()), None, FREE);
        assert_eq!(card_text(&o), "Claude in robin replied:\nDone. I picked option two.");
        assert!(o.iter().any(|x| matches!(x, GOut::Audit(v) if v["latency_ms"] == 6000.0 && v.get("folder").is_none())));
    }

    #[test]
    fn open_and_dismiss() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let o = a.on_event(0.0, ev(EventKind::NeedsInput, "s1", "/h/robin"), FREE);
        let o = a.on_choice(10.0, &card_id(&o), true, None, None, FREE);
        assert_eq!(o, vec![GOut::OpenSession { session: "s1".into() }]);
        // A Codex card has no Open button.
        let o = a.on_event(20.0, Event { agent: Agent::Codex, session: "x".into(), cwd: "/h/api".into(), kind: EventKind::Done }, FREE);
        assert!(sends(&o).iter().any(|m| matches!(m, Outgoing::AmbientCard { yes, text, .. } if yes.is_empty() && text == "Codex in api finished.")));
    }

    #[test]
    fn rate_limit_dedupe_and_gates() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let busy = Gate { busy: true, ..FREE };
        // Held while Robin is busy; two events of one session become one card.
        assert!(sends(&a.on_event(0.0, ev(EventKind::Done, "s1", "/h/r"), busy)).is_empty());
        assert!(sends(&a.on_event(10.0, ev(EventKind::NeedsInput, "s1", "/h/r"), busy)).is_empty());
        let o = a.tick(20.0, FREE);
        assert_eq!(card_text(&o), "Claude in r is waiting for you.");
        a.on_choice(30.0, &card_id(&o), false, None, None, FREE);
        // The same session asks again within 5 minutes: no second card.
        let o = a.on_event(60_000.0, ev(EventKind::NeedsInput, "s1", "/h/r"), FREE);
        assert!(sends(&o).is_empty() && o.iter().any(|x| matches!(x, GOut::Audit(v) if v["card"] == "dropped")));
        let o = a.on_event(400_000.0, ev(EventKind::NeedsInput, "s1", "/h/r"), FREE);
        assert_eq!(sends(&o).len(), 1);
    }

    #[test]
    fn a_covered_waiting_card_comes_back() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let o = a.on_event(0.0, ev(EventKind::NeedsInput, "s1", "/h/r"), FREE);
        let id = card_id(&o);
        a.replaced(10.0);
        assert!(!a.owns(&id) && a.on_choice(20.0, &id, false, None, None, FREE).is_empty());
        assert!(a.tick(30.0, Gate { card_up: true, ..FREE }).is_empty());
        assert_eq!(card_text(&a.tick(40.0, FREE)), "Claude in r is waiting for you.");
    }

    #[test]
    fn quiet_hours_hold_and_count() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let quiet = Gate { quiet: true, ..FREE };
        for (s, k) in [("a", EventKind::NeedsInput), ("b", EventKind::NeedsInput), ("c", EventKind::Done)] {
            assert!(sends(&a.on_event(0.0, ev(k, s, "/h/r"), quiet)).is_empty());
        }
        assert!(a.tick(1000.0, quiet).is_empty());
        let o = a.tick(2000.0, FREE);
        assert_eq!(card_text(&o), "While it was quiet: 2 agents waited for you, 1 finished.");
        let o = a.on_choice(3000.0, &card_id(&o), true, None, None, FREE);
        assert!(o.contains(&GOut::Scan { question: None }), "Show agents lists them");
    }

    #[test]
    fn robins_own_runs_are_not_announced() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let o = a.on_event(0.0, ev(EventKind::NeedsInput, "s1", "/h/r"), FREE);
        let o = a.on_choice(1.0, &card_id(&o), true, None, Some("go"), FREE);
        a.on_choice(2.0, &card_id(&o), true, None, None, FREE);
        let o = a.on_event(5000.0, ev(EventKind::Done, "s1", "/h/r"), FREE);
        assert!(sends(&o).is_empty());
    }

    #[test]
    fn tell_resolves_or_asks_which() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let s = vec![sess(Agent::Claude, "a", "/x/web-app", 2.0, false, false), sess(Agent::Codex, "b", "/y/web-site", 1.0, false, false)];
        let o = a.on_hook(0.0, Hook::Tell { target: "web".into(), msg: "rebase".into() });
        assert_eq!(o[0], GOut::Scan { question: None });
        let o = a.on_scanned(10.0, s.clone(), None);
        let (id, options) = sends(&o).iter().find_map(|m| if let Outgoing::ChoiceCard { id, options, .. } = m { Some((id.clone(), options.clone())) } else { None }).unwrap();
        assert_eq!(options, ["Claude \u{b7} web-app", "Codex \u{b7} web-site"]);
        let o = a.on_choice(20.0, &id, true, Some(1), None, FREE);
        assert!(card_text(&o).starts_with("Send this to Codex in web-site?"));
        let o = a.on_choice(30.0, &card_id(&o), true, None, None, FREE);
        let job = o.iter().find_map(|x| if let GOut::Run(j) = x { Some(j.clone()) } else { None }).unwrap();
        assert_eq!(job.args, ["exec", "resume", "--skip-git-repo-check", "b", "rebase"]);
        // Nobody by that name.
        a.on_hook(40.0, Hook::Tell { target: "payments".into(), msg: "x".into() });
        let o = a.on_scanned(50.0, s, None);
        assert!(card_text(&o).starts_with("I can\u{2019}t find an agent for"));
    }

    #[test]
    fn handoff_defaults_to_chatgpt_in_a_new_project() {
        let mut a = Agents::new(PathBuf::from("/h"));
        let o = a.on_hook(0.0, Hook::Ask { agent: None, question: "best vector database for embeddings".into() });
        assert_eq!(o[0], GOut::Scan { question: Some("best vector database for embeddings".into()) });
        let o = a.on_scanned(10.0, vec![], None);
        assert_eq!(card_text(&o), "Ask ChatGPT about this?\n\u{201c}best vector database for embeddings\u{201d}\nNew project: ~/Robin/projects/vector-database-embeddings");
        assert!(sends(&o).iter().any(|m| matches!(m, Outgoing::ChoiceCard { options, .. } if options == &["ChatGPT", "Claude"])));
        let o = a.on_choice(20.0, &card_id(&o), true, Some(0), None, FREE);
        let job = o.iter().find_map(|x| if let GOut::Run(j) = x { Some(j.clone()) } else { None }).unwrap();
        assert!(job.mkdir && job.cwd == Path::new("/h/Robin/projects/vector-database-embeddings"));
        assert_eq!(&job.args[..4], ["exec", "--sandbox", "read-only", "--skip-git-repo-check"]);
        let f = job.answer_file.clone().unwrap();
        assert!(f.starts_with("/h/Robin/projects/vector-database-embeddings/.robin/answers"));
        let long = "word ".repeat(200);
        let o = a.on_job_done(5000.0, &job.id, Ok(long), Some(f.clone()), FREE);
        let text = card_text(&o);
        assert!(text.starts_with("ChatGPT (vector-database-embeddings) answered:\n") && text.chars().count() <= 400 + 60, "{text}");
        let o = a.on_choice(6000.0, &card_id(&o), true, None, None, FREE);
        assert_eq!(o, vec![GOut::OpenFile(f)]);
    }

    #[test]
    fn handoff_to_claude_in_an_existing_project_is_read_only() {
        let mut a = Agents::new(PathBuf::from("/h"));
        a.on_hook(0.0, Hook::Ask { agent: Some(Agent::Claude), question: "how does robin route wake words".into() });
        let o = a.on_scanned(10.0, vec![], Some(Project { path: "/h/Desktop/open/robin".into(), new: false }));
        assert!(card_text(&o).ends_with("Project: robin (~/Desktop/open/robin)"));
        let o = a.on_choice(20.0, &card_id(&o), true, Some(0), None, FREE);
        let job = o.iter().find_map(|x| if let GOut::Run(j) = x { Some(j.clone()) } else { None }).unwrap();
        assert_eq!(job.agent, Agent::Claude);
        assert!(!job.mkdir && job.args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        // Cancel runs nothing.
        a.on_hook(30.0, Hook::Ask { agent: None, question: "something else entirely".into() });
        let o = a.on_scanned(40.0, vec![], None);
        let o = a.on_choice(50.0, &card_id(&o), false, None, None, FREE);
        assert!(!o.iter().any(|x| matches!(x, GOut::Run(_))));
    }

    #[test]
    fn results_wait_for_a_free_moment_and_failures_say_so() {
        let mut a = Agents::new(PathBuf::from("/h"));
        a.on_hook(0.0, Hook::Ask { agent: None, question: "a long enough question".into() });
        let o = a.on_scanned(1.0, vec![], None);
        let o = a.on_choice(2.0, &card_id(&o), true, Some(0), None, FREE);
        let job = o.iter().find_map(|x| if let GOut::Run(j) = x { Some(j.clone()) } else { None }).unwrap();
        let o = a.on_job_done(3.0, &job.id, Err("timeout".into()), None, Gate { card_up: true, ..FREE });
        assert!(sends(&o).is_empty());
        let o = a.tick(4.0, Gate { quiet: true, ..FREE });
        assert_eq!(card_text(&o), "ChatGPT (long-enough-question) did not answer (timeout).");
        assert!(sends(&o).iter().any(|m| matches!(m, Outgoing::AmbientCard { yes, .. } if yes.is_empty())));
    }

    #[test]
    fn status_lists_waiting_first() {
        let mut a = Agents::new(PathBuf::from("/h"));
        a.on_event(100_000.0, ev(EventKind::NeedsInput, "w", "/h/api"), Gate { busy: true, ..FREE });
        a.on_hook(0.0, Hook::Status);
        let s = vec![sess(Agent::Codex, "k", "/h/web", 200_000.0, true, true), sess(Agent::Claude, "w", "/h/api", 100_000.0, true, false), sess(Agent::Claude, "o", "/h/old", 0.0, false, false)];
        let o = a.on_scanned(260_000.0, s, None);
        assert_eq!(card_text(&o), "Your agents:\nClaude \u{b7} api \u{b7} waiting for you \u{b7} 2 min ago\nCodex \u{b7} web \u{b7} working \u{b7} 1 min ago\nClaude \u{b7} old \u{b7} idle \u{b7} 4 min ago");
        assert!(o.iter().any(|x| matches!(x, GOut::Audit(v) if v["event"] == "status" && v["waiting"] == 1 && v["working"] == 1)));
        a.on_hook(0.0, Hook::Status);
        assert_eq!(card_text(&a.on_scanned(0.0, vec![], None)), "No Claude Code or Codex sessions in the last 48 hours.");
    }

    #[test]
    fn eval_mode_is_silent() {
        let mut a = Agents::new(PathBuf::from("/h"));
        a.set_eval(true);
        assert!(a.on_event(0.0, ev(EventKind::NeedsInput, "s", "/h/r"), FREE).is_empty());
        assert!(a.on_hook(0.0, Hook::Status).is_empty());
    }

    #[test]
    fn discovery_reads_metadata_only() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let now = 1_800_000_000_000.0;
        std::fs::create_dir_all(h.join(".claude/sessions")).unwrap();
        std::fs::write(h.join(".claude/sessions/77.json"), r#"{"pid":77,"sessionId":"live-1","cwd":"/w/robin","status":"busy","updatedAt":1799999990000}"#).unwrap();
        std::fs::write(h.join(".claude/sessions/88.json"), r#"{"pid":88,"sessionId":"dead-1","cwd":"/w/gone","status":"idle"}"#).unwrap();
        std::fs::write(h.join(".claude/sessions/77.abc.key"), "secret").unwrap();
        let p = h.join(".claude/projects/-w-api");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("old-1.jsonl"), "{\"type\":\"user\",\"cwd\":\"/w/api\",\"message\":\"hello\"}\n").unwrap();
        let c = h.join(".codex/sessions/2027/01/15");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("rollout-2027-01-15T10-00-00-019a.jsonl"), "{\"type\":\"session_meta\",\"payload\":{\"id\":\"019a\",\"cwd\":\"/w/web\",\"base_instructions\":\"long\"}}\n{\"type\":\"response_item\"}\n").unwrap();
        // Files written now: inside the 48 h window when `now` is the real clock.
        let real_now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0;
        let s = discover(h, real_now, &|pid| pid == 77);
        let ids: Vec<(&str, &str, bool)> = s.iter().map(|x| (x.id.as_str(), x.cwd.as_str(), x.busy)).collect();
        assert!(ids.contains(&("live-1", "/w/robin", true)), "{ids:?}");
        assert!(ids.contains(&("old-1", "/w/api", false)));
        assert!(ids.contains(&("019a", "/w/web", true)), "a rollout written just now is working");
        assert!(!ids.iter().any(|x| x.0 == "dead-1"), "a gone process is not running");
        // Out of the window: nothing but the live one.
        let s = discover(h, now + RECENT_MS * 10.0, &|pid| pid == 77);
        assert_eq!(s.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["live-1"]);
        assert_eq!(claude_pid(h, "live-1"), Some(77));
    }

    #[test]
    fn host_app_walks_up_to_a_bundle() {
        let tree = |p: i32| match p {
            10 => Some((9, "/opt/homebrew/bin/claude".to_string())),
            9 => Some((8, "/bin/zsh".to_string())),
            8 => Some((1, "/Applications/iTerm.app/Contents/MacOS/iTerm2".to_string())),
            _ => None,
        };
        assert_eq!(host_app(10, &tree), Some("/Applications/iTerm.app".into()));
        assert_eq!(host_app(9, &|p| if p == 9 { Some((1, "/bin/zsh".into())) } else { None }), None);
    }

    #[test]
    fn summaries_are_flat_and_short() {
        assert_eq!(summary("a\n\n b\u{1b}[31m c", 100), "a b [31m c");
        assert_eq!(summary(&"x".repeat(500), 400).chars().count(), 400);
    }
}
