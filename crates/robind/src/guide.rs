//! P6 demo guides: a guide written by the user or another agent, run live step by step. docs/GUIDES.md.
//!
//! A guide is Markdown or JSON: a title, optional `app` and `url`, and numbered steps. Each step is a Hands goal
//! ("Open Settings > Billing") with an optional talking point (`say`), an element to ink (`highlight`) and a pause for
//! the presenter (`wait: next`). Steps run through the normal Hands loop, so every approval and refusal rule holds:
//! a guide never runs shell or AppleScript, and what it sends, deletes or pays still needs the OK.
//!
//! Pure: time is passed in, output is returned. The caller starts the Hands tasks this module asks for, gives it each
//! task's audit record ([`Guides::on_audit`]) and the screens it asked for ([`Guides::on_screen`]).
use crate::engine::Out;
use crate::hands::Hook as HandsHook;
use crate::ipc::{Outgoing, PresenceState};
use crate::look::{Mark, MarkKind, Screen};
use serde::Deserialize;
use serde_json::{json, Value};

pub const MAX_BYTES: usize = 64 * 1024;
pub const MAX_STEPS: usize = 50;
const MAX_TITLE: usize = 100;
const MAX_DO: usize = 500;
const MAX_SAY: usize = 400;
const MAX_HIGHLIGHT: usize = 80;
const MAX_APP: usize = 60;
/// How long the talking point and the highlight show before the step acts (Hands clears them when it starts).
pub const DWELL_MIN_MS: f64 = 2500.0;
pub const DWELL_MAX_MS: f64 = 6000.0;
/// A highlight glance with no answer in this time is skipped.
const GLANCE_WAIT_MS: f64 = 3000.0;
/// A guide waiting for "next" or paused this long stops.
pub const WAIT_MAX_MS: f64 = 30.0 * 60_000.0;
/// The offer card for a dropped guide.
pub const OFFER_TTL_MS: u64 = 30_000;
/// After its time and this, an unanswered Run card no longer holds other cards back.
const OFFER_GRACE_MS: f64 = 5_000.0;
const ESC_TWICE_MS: f64 = 1000.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub instruction: String,
    pub say: Option<String>,
    pub highlight: Option<String>,
    pub wait_next: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guide {
    /// A short hash of the text: what the audit names.
    pub id: String,
    pub title: String,
    pub app: Option<String>,
    pub url: Option<String>,
    /// The steps to run, with "Open <app>" and "Open <url>" first when the guide names them.
    pub steps: Vec<Step>,
}

// MARK: parsing

fn bad(msg: impl Into<String>) -> String {
    msg.into()
}

fn field(v: &str, max: usize, what: &str) -> Result<String, String> {
    let v = v.trim();
    if v.is_empty() {
        return Err(bad(format!("{what} is empty")));
    }
    if v.chars().count() > max {
        return Err(bad(format!("{what} is longer than {max} characters")));
    }
    if v.chars().any(|c| c.is_control()) {
        return Err(bad(format!("{what} has control characters")));
    }
    Ok(v.to_string())
}

fn finish(text: &str, title: String, app: Option<String>, url: Option<String>, steps: Vec<Step>) -> Result<Guide, String> {
    let title = field(&title, MAX_TITLE, "the title")?;
    let app = app.map(|a| field(&a, MAX_APP, "app")).transpose()?;
    let url = url.map(|u| field(&u, 2000, "url")).transpose()?;
    if let Some(u) = &url {
        if !u.starts_with("https://") || u.contains(char::is_whitespace) {
            return Err(bad("url must be one https:// address"));
        }
    }
    if steps.is_empty() {
        return Err(bad("no steps"));
    }
    let mut all = vec![];
    if let Some(a) = &app {
        all.push(Step { instruction: format!("Open the app {a}"), say: None, highlight: None, wait_next: false });
    }
    if let Some(u) = &url {
        all.push(Step { instruction: format!("Open {u} in the browser"), say: None, highlight: None, wait_next: false });
    }
    all.extend(steps);
    // The cap counts the "Open the app" and "Open <url>" steps too.
    if all.len() > MAX_STEPS {
        return Err(bad(format!("more than {MAX_STEPS} steps (with the app and url steps)")));
    }
    let id = crate::memory::detail_hash(text)[..8].to_string();
    Ok(Guide { id, title, app, url, steps: all })
}

fn step(instruction: &str, say: Option<&str>, highlight: Option<&str>, wait: Option<&str>, n: usize) -> Result<Step, String> {
    let at = |e: String| format!("step {n}: {e}");
    let wait_next = match wait.map(str::trim) {
        None => false,
        Some(w) if w.eq_ignore_ascii_case("next") => true,
        Some(_) => return Err(at(bad("wait must be \u{201C}next\u{201D}"))),
    };
    Ok(Step {
        instruction: field(instruction, MAX_DO, "the instruction").map_err(at)?,
        say: say.map(|s| field(s, MAX_SAY, "say")).transpose().map_err(at)?,
        highlight: highlight.map(|s| field(s, MAX_HIGHLIGHT, "highlight")).transpose().map_err(at)?,
        wait_next,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JGuide {
    #[serde(rename = "robin-guide", alias = "robin_guide", default)]
    _marker: Option<Value>,
    title: String,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    url: Option<String>,
    steps: Vec<JStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JStep {
    #[serde(rename = "do")]
    instruction: String,
    #[serde(default)]
    say: Option<String>,
    #[serde(default)]
    highlight: Option<String>,
    #[serde(default)]
    wait: Option<String>,
}

fn parse_json(text: &str) -> Result<Guide, String> {
    let g: JGuide = serde_json::from_str(text).map_err(|e| format!("not a guide: {e}"))?;
    if g.steps.len() > MAX_STEPS {
        return Err(bad(format!("more than {MAX_STEPS} steps")));
    }
    let steps = g.steps.iter().enumerate()
        .map(|(i, s)| step(&s.instruction, s.say.as_deref(), s.highlight.as_deref(), s.wait.as_deref(), i + 1))
        .collect::<Result<Vec<_>, _>>()?;
    finish(text, g.title, g.app, g.url, steps)
}

/// `1. text` or `1) text`: the number and the text.
fn numbered(line: &str) -> Option<(usize, &str)> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &line[digits..];
    let rest = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    rest.starts_with(' ').then(|| (line[..digits].parse().unwrap_or(0), rest.trim()))
}

/// `say: …`, `- highlight: …`, `wait: next`: the key (lower case) and the value.
fn key_line(line: &str) -> Option<(String, &str)> {
    let l = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line);
    let (k, v) = l.split_once(':')?;
    let k = k.trim().to_ascii_lowercase();
    matches!(k.as_str(), "say" | "highlight" | "wait").then_some((k, v.trim()))
}

fn parse_md(text: &str) -> Result<Guide, String> {
    let mut lines = text.lines().enumerate().peekable();
    let (mut title, mut app, mut url) = (None::<String>, None::<String>, None::<String>);
    // Front matter.
    while lines.peek().is_some_and(|(_, l)| l.trim().is_empty()) {
        lines.next();
    }
    if lines.peek().is_some_and(|(_, l)| l.trim() == "---") {
        lines.next();
        let mut closed = false;
        for (n, l) in lines.by_ref() {
            let l = l.trim();
            if l == "---" {
                closed = true;
                break;
            }
            if l.is_empty() {
                continue;
            }
            let (k, v) = l.split_once(':').ok_or_else(|| format!("line {}: front matter needs key: value", n + 1))?;
            let v = v.trim().to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "robin-guide" | "robin_guide" => {}
                "title" => title = Some(v),
                "app" => app = Some(v),
                "url" => url = Some(v),
                other => return Err(format!("line {}: unknown front matter key {other}", n + 1)),
            }
        }
        if !closed {
            return Err(bad("front matter is not closed with ---"));
        }
    }
    struct Raw {
        n: usize,
        instruction: String,
        say: Option<String>,
        highlight: Option<String>,
        wait: Option<String>,
    }
    let mut steps: Vec<Raw> = vec![];
    for (n, line) in lines {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        if let Some(h) = l.strip_prefix("# ") {
            if title.is_some() || !steps.is_empty() {
                return Err(format!("line {}: a second title", n + 1));
            }
            title = Some(h.trim().to_string());
            continue;
        }
        if let Some((_, t)) = numbered(l) {
            if steps.len() >= MAX_STEPS {
                return Err(bad(format!("more than {MAX_STEPS} steps")));
            }
            steps.push(Raw { n: steps.len() + 1, instruction: t.to_string(), say: None, highlight: None, wait: None });
            continue;
        }
        match (steps.last_mut(), key_line(l)) {
            (Some(s), Some((k, v))) => {
                let slot = match k.as_str() {
                    "say" => &mut s.say,
                    "highlight" => &mut s.highlight,
                    _ => &mut s.wait,
                };
                if slot.is_some() {
                    return Err(format!("line {}: {k} given twice for step {}", n + 1, s.n));
                }
                *slot = Some(v.to_string());
            }
            // Text between the title and the first step describes the guide and is not run.
            (None, _) => {}
            (Some(_), None) => return Err(format!("line {}: not a step, say, highlight or wait", n + 1)),
        }
    }
    let title = title.ok_or_else(|| bad("no title (a # heading or title: in the front matter)"))?;
    let steps = steps.iter()
        .map(|r| step(&r.instruction, r.say.as_deref(), r.highlight.as_deref(), r.wait.as_deref(), r.n))
        .collect::<Result<Vec<_>, _>>()?;
    finish(text, title, app, url, steps)
}

/// A guide from Markdown or JSON (JSON when it starts with `{`). At most 64 KB and 50 steps. Errors are short and
/// name the line or step; they never quote the guide.
pub fn parse(text: &str) -> Result<Guide, String> {
    if text.len() > MAX_BYTES {
        return Err(bad("the guide is larger than 64 KB"));
    }
    if text.trim_start().starts_with('{') {
        parse_json(text)
    } else {
        parse_md(text)
    }
}

/// A dropped file that is a guide: `.md`, `.markdown` or `.json`, named `*guide*` or with a `robin-guide` marker.
pub fn looks_like_guide(path: &str, head: &str) -> bool {
    let p = std::path::Path::new(path);
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let name = p.file_stem().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let head: String = head.chars().take(2048).collect();
    matches!(ext.as_str(), "md" | "markdown" | "json") && (name.contains("guide") || head.contains("robin-guide") || head.contains("robin_guide"))
}

/// The title of a guide that may not parse.
fn title_of(text: &str) -> Option<String> {
    if text.trim_start().starts_with('{') {
        return serde_json::from_str::<Value>(text).ok()?["title"].as_str().map(|t| t.trim().to_string());
    }
    text.lines().find_map(|l| l.trim().strip_prefix("# ").or_else(|| l.trim().strip_prefix("title:"))).map(|t| t.trim().to_string())
}

// MARK: phrases

/// "Robin, run this demo" and close variants.
pub fn is_run(cmd: &str) -> bool {
    let c = cmd.trim().trim_start_matches("please ").trim_start_matches("can you ").trim_start_matches("could you ").trim_end_matches(" please");
    const RUN: &[&str] = &[
        "run this demo", "run the demo", "run demo", "run the demo guide", "run this demo guide", "run the guide", "run this guide",
        "start the demo", "start this demo", "start the demo guide", "play the demo", "do the demo", "run my demo", "give the demo",
    ];
    RUN.contains(&c)
}

/// What the runner is doing, for the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Idle,
    /// Showing a step or running it.
    Running,
    /// Waiting for "next" (`wait: next`).
    Waiting,
    /// Paused by the user or by a failed step.
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hook {
    Run,
    Next,
    Back,
    Skip,
    Pause,
    Stop,
    Retry,
}

/// A spoken reply while a guide runs. `hands` is the task's mode: while a task waits for an OK or is paused, its own
/// replies win ("yes", "no", "go on"), except stopping the demo.
pub fn reply(cmd: &str, mode: Mode, hands: crate::hands::Mode) -> Option<Hook> {
    let c = cmd.trim().trim_end_matches(" please").trim_end_matches(" robin").trim();
    // No demo runs: "next" alone is answered ("No demo is running."), when no task is up.
    if mode == Mode::Idle {
        return (hands == crate::hands::Mode::Idle && ["next", "next step", "next one"].contains(&c)).then_some(Hook::Next);
    }
    const STOP: &[&str] = &["stop", "stop the demo", "end the demo", "stop demo", "cancel the demo", "stop the guide", "end the guide"];
    let h = if STOP.contains(&c) {
        Hook::Stop
    } else if ["next", "next step", "go on", "continue", "carry on", "keep going", "next one"].contains(&c) {
        Hook::Next
    } else if ["back", "go back", "previous", "previous step", "repeat that", "say that again"].contains(&c) {
        Hook::Back
    } else if ["skip", "skip it", "skip this", "skip this step", "skip step", "skip that"].contains(&c) {
        Hook::Skip
    } else if ["pause", "pause the demo", "hold on", "wait"].contains(&c) {
        Hook::Pause
    } else if ["retry", "try again", "again", "retry it", "retry that"].contains(&c) {
        Hook::Retry
    } else {
        return None;
    };
    // A task's question takes the next utterance as its answer: "next" or "go back" may be one.
    if h != Hook::Stop && (hands == crate::hands::Mode::Asking || matches!(hands, crate::hands::Mode::Waiting | crate::hands::Mode::Paused) && crate::hands::reply(c, hands).is_some()) {
        return None;
    }
    Some(h)
}

/// [`reply`] to words said to Robin: "stop it", "cancel" and the like end the demo too. A task keeps them for itself.
pub fn named_reply(cmd: &str, mode: Mode, hands: crate::hands::Mode) -> Option<Hook> {
    let stop = mode != Mode::Idle && hands == crate::hands::Mode::Idle && crate::hands::is_stop(cmd);
    reply(cmd, mode, hands).or(stop.then_some(Hook::Stop))
}

// MARK: runner

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    /// Waiting for the highlight glance `cap` (until `until`).
    Glancing { cap: String, until: f64 },
    /// The talking point and highlight are up until `until`, then the step acts.
    Showing { until: f64 },
    /// Hands task `task` runs the step.
    Acting { task: String },
    /// The step is done and has `wait: next`.
    WaitNext { since: f64 },
    /// Paused by the user ("next" starts step `resume`), or step `i` failed (`failed`).
    Paused { since: f64, failed: bool, resume: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepEnd {
    Ok,
    Failed,
    Skipped,
}

struct Run {
    guide: Guide,
    i: usize,
    phase: Phase,
    /// Per step: how it ended and how long it took.
    results: Vec<Option<(StepEnd, f64)>>,
    step_start: f64,
    started: f64,
    pause_after: bool,
}

pub struct Guides {
    /// The most recent guide given (dropped, or from `robin-guide`).
    latest: Option<Guide>,
    /// The file the latest guide was dropped as.
    latest_path: Option<String>,
    run: Option<Run>,
    /// The Run card on screen: its id, when it showed and the id of the guide it offers.
    offer: Option<(String, f64, String)>,
    /// A Run card waiting for Robin to be idle (no task, approval or other card up): since when and for which guide.
    queued: Option<(f64, String)>,
    /// A queued Run card waits until this time, so it does not wipe a result card the user is still reading.
    hold_until: f64,
    /// Eval mode: no Run card, no guide over the socket.
    eval: bool,
    next: u64,
    last_esc: Option<f64>,
}

impl Default for Guides {
    fn default() -> Self {
        Self::new()
    }
}

fn card(out: &mut Vec<Out>, text: String) {
    let ttl = (8000 + 60 * text.chars().count() as u64).min(40_000);
    out.push(Out::Send(Outgoing::Card { text, ttl_ms: ttl, error: false }));
}

fn presence(out: &mut Vec<Out>, state: PresenceState, label: &str) {
    out.push(Out::Send(Outgoing::Presence { state, label: Some(label.chars().take(40).collect()) }));
}

/// A short reason for a failed step, from the task record's `why`.
fn reason(why: &str) -> &'static str {
    match why {
        "denied" => "you said no",
        "approval_timeout" => "no answer to the OK",
        "secure_field" => "it needed a password field",
        "rule" => "your rules forbid it",
        "ignored_app" => "the app is on your ignore list",
        "ax_denied" => "Accessibility is off",
        "loop" => "it kept repeating itself",
        "limit" => "it took too many steps",
        "time" => "it took too long",
        "model" | "no_model" => "no usable plan",
        "gave_up" => "Robin could not find a way",
        "replaced" => "another task took over",
        "paused_too_long" => "it was paused too long",
        _ => "it did not finish",
    }
}

impl Guides {
    pub fn new() -> Self {
        Guides { latest: None, latest_path: None, run: None, offer: None, queued: None, hold_until: 0.0, eval: false, next: 0, last_esc: None }
    }

    /// Eval mode (ROBIN_EVAL=1): guides from the socket are refused and a dropped guide shows no card.
    pub fn set_eval(&mut self, on: bool) {
        self.eval = on;
        if on {
            self.queued = None;
        }
    }

    pub fn mode(&self) -> Mode {
        match self.run.as_ref().map(|r| &r.phase) {
            None => Mode::Idle,
            Some(Phase::WaitNext { .. }) => Mode::Waiting,
            Some(Phase::Paused { .. }) => Mode::Paused,
            Some(_) => Mode::Running,
        }
    }

    /// A guide runs (no unasked cards meanwhile).
    pub fn active(&self) -> bool {
        self.run.is_some()
    }

    pub fn latest_title(&self) -> Option<&str> {
        self.latest.as_ref().map(|g| g.title.as_str())
    }

    /// The Run card is up (no other unasked card may show meanwhile).
    pub fn showing(&self) -> bool {
        self.offer.is_some()
    }

    /// The offer card `id` is ours.
    pub fn owns(&self, id: &str) -> bool {
        self.offer.as_ref().is_some_and(|(o, ..)| o == id)
    }

    pub fn owns_screen(&self, id: &str) -> bool {
        matches!(self.run.as_ref().map(|r| &r.phase), Some(Phase::Glancing { cap, .. }) if cap == id)
    }

    pub fn next_deadline(&self) -> Option<f64> {
        let offer = self.offer.as_ref().map(|(_, shown, _)| shown + OFFER_TTL_MS as f64 + OFFER_GRACE_MS);
        let hold = self.queued.as_ref().and(Some(self.hold_until)).filter(|h| *h > 0.0);
        let run = match self.run.as_ref().map(|r| &r.phase) {
            Some(Phase::Glancing { until, .. } | Phase::Showing { until }) => Some(*until),
            Some(Phase::WaitNext { since } | Phase::Paused { since, .. }) => Some(since + WAIT_MAX_MS),
            _ => None,
        };
        [offer, run, hold].into_iter().flatten().reduce(f64::min)
    }

    /// A Run card the app never answered (no connection) stops counting as shown after its time.
    fn expire_offer(&mut self, now: f64) {
        if self.offer.as_ref().is_some_and(|(_, shown, _)| now >= shown + OFFER_TTL_MS as f64 + OFFER_GRACE_MS) {
            self.offer = None;
        }
    }

    /// A guide arrived. It becomes the latest; with `offer` (a dropped file, `robin-guide run`) a card asks
    /// "Run demo: <title>?", now when `busy` is false, else once Robin is idle ([`Guides::show_queued`]).
    pub fn load(&mut self, now: f64, g: Guide, offer: bool, busy: bool) -> Vec<Out> {
        let mut out = vec![out_audit("load", &g, json!({}))];
        let g_id = g.id.clone();
        self.latest = Some(g);
        if offer && !self.eval {
            self.queued = Some((now, g_id));
            out.extend(self.show_queued(now, busy));
        }
        out
    }

    /// The demo guide in a drop of `files` (path and text): the first that parses, else why it is refused. A file that
    /// only has "guide" in its name (brand-guide.md) and does not parse is no demo guide: None. One is meant as a demo
    /// guide with the marker, a name that says demo, or the path or title of the latest guide.
    pub fn dropped(&mut self, files: &[(String, String)]) -> Option<Result<Guide, String>> {
        let mut refused = None;
        for (path, text) in files.iter().filter(|(p, t)| looks_like_guide(p, t)) {
            match parse(text) {
                Ok(g) => {
                    self.latest_path = Some(path.clone());
                    return Some(Ok(g));
                }
                Err(e) => {
                    let name = std::path::Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
                    let same = self.latest.as_ref().is_some_and(|g| self.latest_path.as_ref() == Some(path) || title_of(text).is_some_and(|t| t == g.title));
                    if !name.contains("guide") || name.contains("demo") || same || looks_like_guide("x.md", text) {
                        refused.get_or_insert(e);
                    }
                }
            }
        }
        refused.map(Err)
    }

    /// A dropped guide could not be read: says why (parse errors never quote the guide). "Run the demo" then has no guide,
    /// rather than the one before.
    pub fn refuse(&mut self, why: &str) -> Vec<Out> {
        self.latest = None;
        self.queued = None;
        let mut out = vec![];
        card(&mut out, format!("That guide was not loaded: {why}"));
        out
    }

    /// The queued Run card, when nothing is `busy` (a task, an approval, a question, a demo or another card). It is
    /// dropped after 30 minutes unshown.
    pub fn show_queued(&mut self, now: f64, busy: bool) -> Vec<Out> {
        let mut out = vec![];
        let Some((since, for_guide)) = self.queued.clone() else { return out };
        if now >= since + WAIT_MAX_MS || self.latest.is_none() {
            self.queued = None;
            return out;
        }
        if now < self.hold_until {
            return out;
        }
        self.hold_until = 0.0;
        self.expire_offer(now);
        if busy || self.offer.is_some() {
            return out;
        }
        self.queued = None;
        // Another guide became the latest since the request: it was not asked for, so say so instead of offering it.
        if self.latest.as_ref().is_some_and(|g| g.id != for_guide) {
            let title: String = self.latest.as_ref().map_or(String::new(), |g| g.title.chars().take(60).collect());
            card(&mut out, format!("The demo changed; say run the demo to start {title}"));
            return out;
        }
        let Some(g) = &self.latest else { return out };
        self.next += 1;
        let id = format!("gd{}", self.next);
        self.offer = Some((id.clone(), now, g.id.clone()));
        let title: String = g.title.chars().take(60).collect();
        out.push(Out::Send(Outgoing::AmbientCard { id, text: format!("Run demo: {title}?"), yes: "Run".into(), no: "Not now".into(), ttl_ms: OFFER_TTL_MS, keys: false }));
        out
    }

    /// A `robin-guide` request: `{"type":"guide","text","run"}`. The guide only ever loads: with `run` the Run card asks
    /// the user (queued while busy). It never starts by itself. Refused in eval mode.
    pub fn from_socket(&mut self, now: f64, text: &str, run: bool, busy: bool) -> (Value, Vec<Out>) {
        if self.eval {
            return (json!({"type": "guide_error", "error": "Robin runs an eval: guides are off"}), vec![]);
        }
        match parse(text) {
            Ok(g) => {
                self.latest_path = None;
                let ans = json!({"type": "guide_ok", "id": g.id, "title": g.title, "steps": g.steps.len(), "asked": run});
                (ans, self.load(now, g, run, busy))
            }
            Err(e) => (json!({"type": "guide_error", "error": e}), vec![]),
        }
    }

    /// The Run card's answer. A yes while a task or approval is up (`hands_busy`) never replaces it: the card comes
    /// back once Robin is idle.
    pub fn on_choice(&mut self, now: f64, id: &str, ok: bool, hands_busy: bool, next_task: &str) -> Vec<Out> {
        if !self.owns(id) {
            return vec![];
        }
        let offered = self.offer.take().map(|(_, _, g)| g);
        if !ok {
            return vec![];
        }
        // The latest guide was replaced while the card was up: ask again for the new one, never run it unasked.
        match &self.latest {
            Some(g) if offered.as_deref() != Some(g.id.as_str()) => {
                self.queued = Some((now, g.id.clone()));
                vec![]
            }
            _ => self.on_hook(now, &Hook::Run, hands_busy, next_task),
        }
    }

    /// A result card (a task's answer, an error) is on screen for `ttl_ms`: a queued Run card waits for it.
    pub fn hold(&mut self, now: f64, ttl_ms: u64) {
        self.hold_until = self.hold_until.max(now + ttl_ms as f64);
    }

    /// Another card took the offer's place.
    pub fn replaced(&mut self) {
        self.offer = None;
    }

    /// `hands_busy`: a Hands task or its approval is up. A Run then never replaces it: the Run card is queued.
    pub fn on_hook(&mut self, now: f64, h: &Hook, hands_busy: bool, next_task: &str) -> Vec<Out> {
        let mut out = vec![];
        match h {
            Hook::Run => {
                let Some(g) = self.latest.clone() else {
                    card(&mut out, "No demo guide yet. Drop one on Robin or run robin-guide.".into());
                    return out;
                };
                if hands_busy {
                    self.queued = Some((now, g.id.clone()));
                    return out;
                }
                // A visible Run card must not restart the demo at step 1 later.
                if let Some((id, ..)) = self.offer.take() {
                    out.push(Out::Send(Outgoing::DismissChoice { id }));
                }
                self.queued = None;
                self.end(now, "replaced", &mut out);
                let n = g.steps.len();
                self.run = Some(Run { guide: g, i: 0, phase: Phase::Showing { until: now }, results: vec![None; n], step_start: now, started: now, pause_after: false });
                self.begin(now, 0, next_task, &mut out);
            }
            Hook::Stop => {
                // The step's own task, or one the user asked for during the demo.
                if hands_busy || matches!(self.run.as_ref().map(|r| &r.phase), Some(Phase::Acting { .. })) {
                    out.push(Out::Hands(HandsHook::Stop));
                }
                if self.end(now, "stopped", &mut out) {
                    card(&mut out, "Demo stopped.".into());
                }
            }
            Hook::Next | Hook::Skip | Hook::Retry => {
                let Some(r) = self.run.as_mut() else {
                    // After a restart, or once a demo ended: say so rather than nothing.
                    card(&mut out, "No demo is running.".into());
                    return out;
                };
                // The task that runs is the user's own request, not this step: the next step must not replace it.
                if hands_busy && !matches!(r.phase, Phase::Acting { .. }) {
                    card(&mut out, "Robin is still doing your request. Say next when it is done.".into());
                    return out;
                }
                let i = r.i;
                match (&r.phase, h) {
                    (Phase::WaitNext { .. }, Hook::Next | Hook::Skip) => self.begin(now, i + 1, next_task, &mut out),
                    (Phase::Paused { failed: false, resume, .. }, Hook::Next | Hook::Skip) => {
                        let at = *resume;
                        self.begin(now, at, next_task, &mut out)
                    }
                    (Phase::Paused { failed: true, .. }, Hook::Next | Hook::Skip) => {
                        r.results[i] = Some((StepEnd::Skipped, now - r.step_start));
                        self.step_audit(now, &mut out);
                        self.begin(now, i + 1, next_task, &mut out)
                    }
                    (Phase::Paused { failed: true, .. }, Hook::Retry) => self.begin(now, i, next_task, &mut out),
                    (Phase::Acting { .. } | Phase::Showing { .. } | Phase::Glancing { .. }, Hook::Skip) => {
                        if matches!(r.phase, Phase::Acting { .. }) {
                            // Without a card: this step's end shows after the next step's talking point.
                            out.push(Out::Hands(HandsHook::Skip));
                        }
                        r.results[i] = Some((StepEnd::Skipped, now - r.step_start));
                        self.step_audit(now, &mut out);
                        self.begin(now, i + 1, next_task, &mut out)
                    }
                    _ => {}
                }
            }
            Hook::Back => {
                let Some(r) = self.run.as_ref() else { return out };
                // The talking point before the current one, again. Nothing is undone.
                let prev = r.guide.steps[..r.i].iter().rev().find_map(|s| s.say.clone());
                card(&mut out, prev.unwrap_or_else(|| "No earlier talking point.".into()));
            }
            Hook::Pause => {
                let Some(r) = self.run.as_mut() else { return out };
                match r.phase {
                    Phase::Acting { .. } => r.pause_after = true,
                    // Done and waiting: "next" runs the next step. Not acted yet: "next" runs this one.
                    Phase::WaitNext { .. } | Phase::Showing { .. } | Phase::Glancing { .. } => {
                        let resume = if matches!(r.phase, Phase::WaitNext { .. }) { r.i + 1 } else { r.i };
                        r.phase = Phase::Paused { since: now, failed: false, resume };
                        presence(&mut out, PresenceState::Heard, "Demo paused. Say \u{201C}next\u{201D}");
                    }
                    Phase::Paused { .. } => {}
                }
            }
        }
        out
    }

    /// Shows step `i` (or ends the guide after the last one).
    fn begin(&mut self, now: f64, i: usize, next_task: &str, out: &mut Vec<Out>) {
        let Some(r) = self.run.as_mut() else { return };
        if i >= r.guide.steps.len() {
            let title = r.guide.title.clone();
            self.end(now, "done", out);
            card(out, format!("Demo done: {title}"));
            return;
        }
        r.i = i;
        r.step_start = now;
        r.pause_after = false;
        let s = r.guide.steps[i].clone();
        let n = r.guide.steps.len();
        presence(out, PresenceState::Acting, &format!("Demo step {}/{n}", i + 1));
        let dwell = s.say.as_ref().map_or(0.0, |t| (DWELL_MIN_MS + 40.0 * t.chars().count() as f64).min(DWELL_MAX_MS));
        if let Some(say) = &s.say {
            card(out, say.clone());
        }
        if s.highlight.is_some() {
            self.next += 1;
            let cap = format!("gs{}", self.next);
            out.push(Out::Send(Outgoing::Glance { id: cap.clone(), ax: true, ax_only: true }));
            r.phase = Phase::Glancing { cap, until: now + GLANCE_WAIT_MS };
            return;
        }
        if dwell > 0.0 {
            r.phase = Phase::Showing { until: now + dwell };
            return;
        }
        self.act(now, next_task, out);
    }

    fn act(&mut self, _now: f64, next_task: &str, out: &mut Vec<Out>) {
        let Some(r) = self.run.as_mut() else { return };
        let goal = r.guide.steps[r.i].instruction.clone();
        r.phase = Phase::Acting { task: next_task.to_string() };
        // A guide was not typed by the user: only a press or click on a control the step names (or opening the app it
        // names) runs without the OK, and Hands keeps every other approval rule (docs/GUIDES.md "Running").
        out.push(Out::Hands(HandsHook::Start { utt: 0, goal, speech_end: None, trust: crate::hands::Trust::Guide }));
    }

    /// The highlight glance: ink the element whose label matches best, then show for a moment and act.
    pub fn on_screen(&mut self, now: f64, sc: &Screen) -> Vec<Out> {
        let mut out = vec![];
        let Some(r) = self.run.as_mut() else { return out };
        let Phase::Glancing { cap, .. } = &r.phase else { return out };
        if *cap != sc.id {
            return out;
        }
        let s = &r.guide.steps[r.i];
        let want = crate::apps::normalize(s.highlight.as_deref().unwrap_or(""));
        let found = sc.elements.iter().filter(|e| !e.secure && e.frame.w > 0.0 && e.frame.h > 0.0).map(|e| (crate::apps::normalize(&e.label), e))
            .filter(|(l, _)| !l.is_empty())
            .min_by_key(|(l, _)| if *l == want { 0 } else if l.contains(&want) { 1 } else if want.contains(l.as_str()) && l.len() >= 3 { 2 } else { 9 })
            .filter(|(l, _)| *l == want || l.contains(&want) || (want.contains(l.as_str()) && l.len() >= 3))
            .map(|(_, e)| e.frame);
        if let Some(f) = found {
            self.next += 1;
            let mark = Mark { kind: MarkKind::Rect, x: f.x, y: f.y, w: f.w, h: f.h, text: None };
            out.push(Out::Send(Outgoing::Ink { id: format!("gi{}", self.next), marks: vec![mark], ttl_ms: DWELL_MAX_MS as u64 + 2000 }));
        }
        let dwell = s.say.as_ref().map_or(DWELL_MIN_MS, |t| (DWELL_MIN_MS + 40.0 * t.chars().count() as f64).min(DWELL_MAX_MS));
        r.phase = Phase::Showing { until: now + dwell };
        out
    }

    /// A Hands record went to the audit: the end of the current step's task moves the guide on.
    pub fn on_audit(&mut self, now: f64, v: &Value, next_task: &str) -> Vec<Out> {
        let mut out = vec![];
        if v["kind"] != "task" {
            return out;
        }
        let Some(r) = self.run.as_mut() else { return out };
        let Phase::Acting { task } = &r.phase else { return out };
        if v["id"].as_str() != Some(task.as_str()) {
            return out;
        }
        let i = r.i;
        let why = v["why"].as_str().unwrap_or("");
        if v["ended"] == "done" {
            r.results[i] = Some((StepEnd::Ok, now - r.step_start));
            self.step_audit(now, &mut out);
            let r = self.run.as_mut().unwrap();
            if r.pause_after {
                r.phase = Phase::Paused { since: now, failed: false, resume: i + 1 };
                presence(&mut out, PresenceState::Heard, "Demo paused. Say \u{201C}next\u{201D}");
            } else if r.guide.steps[i].wait_next && i + 1 < r.guide.steps.len() {
                r.phase = Phase::WaitNext { since: now };
                presence(&mut out, PresenceState::Heard, "Say \u{201C}next\u{201D} to go on");
            } else {
                self.begin(now, i + 1, next_task, &mut out);
            }
            return out;
        }
        // The user's own request replaced the step's task: pause on this step, it did not fail.
        if why == "replaced" {
            self.pause_for_user(now, i, &mut out);
            return out;
        }
        // Esc twice or "Robin, stop" said to the task ends the whole demo.
        if why == "esc" || why == "user" {
            r.results[i] = Some((StepEnd::Failed, now - r.step_start));
            self.step_audit(now, &mut out);
            self.end(now, if why == "esc" { "esc" } else { "stopped" }, &mut out);
            card(&mut out, "Demo stopped.".into());
            return out;
        }
        r.results[i] = Some((StepEnd::Failed, now - r.step_start));
        r.phase = Phase::Paused { since: now, failed: true, resume: i };
        self.step_audit(now, &mut out);
        card(&mut out, format!("Step {} failed: {}. Say retry, skip or stop.", i + 1, reason(why)));
        presence(&mut out, PresenceState::Heard, "Demo paused");
        out
    }

    /// Esc twice while no step runs stops the demo (a running step's task handles its own Esc).
    pub fn on_user_input(&mut self, now: f64, kind: &str, key: Option<&str>) -> Vec<Out> {
        let mut out = vec![];
        if self.run.as_ref().is_none_or(|r| matches!(r.phase, Phase::Acting { .. })) {
            return out;
        }
        let esc = kind == "esc" || key.is_some_and(|k| k.eq_ignore_ascii_case("esc") || k.eq_ignore_ascii_case("escape"));
        let twice = kind == "stop" || (esc && self.last_esc.is_some_and(|t| now - t <= ESC_TWICE_MS));
        if esc {
            self.last_esc = Some(now);
        }
        if twice {
            self.last_esc = None;
            self.end(now, "esc", &mut out);
            card(&mut out, "Demo stopped.".into());
        }
        out
    }

    /// `hands_busy`: a Hands task or its approval is up. While no step's task runs, it is the user's own request.
    pub fn tick(&mut self, now: f64, hands_busy: bool, next_task: &str) -> Vec<Out> {
        let mut out = vec![];
        self.expire_offer(now);
        let Some(r) = self.run.as_mut() else { return out };
        match r.phase {
            Phase::Glancing { until, .. } if now >= until => r.phase = Phase::Showing { until: now },
            Phase::WaitNext { since } | Phase::Paused { since, .. } if now >= since + WAIT_MAX_MS => {
                self.end(now, "timeout", &mut out);
                return out;
            }
            _ => {}
        }
        if let Some(Phase::Showing { until }) = self.run.as_ref().map(|r| &r.phase) {
            if now >= *until {
                if hands_busy {
                    // The user started their own task during the dwell: never replace it with the step's.
                    self.pause_for_user(now, self.run.as_ref().map_or(0, |r| r.i), &mut out);
                } else {
                    self.act(now, next_task, &mut out);
                }
            }
        }
        out
    }

    /// Pauses the demo at step `resume` because Robin is doing the user's own request. "Next" runs the step then.
    fn pause_for_user(&mut self, now: f64, resume: usize, out: &mut Vec<Out>) {
        let Some(r) = self.run.as_mut() else { return };
        r.phase = Phase::Paused { since: now, failed: false, resume };
        card(out, "Demo paused while Robin does your request. Say next to go on.".into());
        presence(out, PresenceState::Heard, "Demo paused. Say \u{201C}next\u{201D}");
    }

    fn step_audit(&self, _now: f64, out: &mut Vec<Out>) {
        let Some(r) = &self.run else { return };
        if let Some(Some((end, ms))) = r.results.get(r.i) {
            let ok = match end {
                StepEnd::Ok => json!(true),
                StepEnd::Failed => json!(false),
                StepEnd::Skipped => Value::Null,
            };
            out.push(Out::Audit(json!({"kind": "guide_step", "guide": r.guide.id, "step": r.i + 1, "ok": ok, "skipped": *end == StepEnd::Skipped, "ms": ms.round()})));
        }
    }

    /// Ends the run with `ended`. False when none ran.
    fn end(&mut self, now: f64, ended: &str, out: &mut Vec<Out>) -> bool {
        let Some(r) = self.run.take() else { return false };
        let count = |e: StepEnd| r.results.iter().filter(|x| x.is_some_and(|(k, _)| k == e)).count();
        out.push(out_audit("run", &r.guide, json!({
            "ended": ended, "done": count(StepEnd::Ok), "failed": count(StepEnd::Failed), "skipped": count(StepEnd::Skipped),
            "ms": (now - r.started).round(),
        })));
        if ended != "replaced" {
            presence(out, PresenceState::Idle, "");
        }
        true
    }
}

fn out_audit(event: &str, g: &Guide, extra: Value) -> Out {
    let mut v = json!({"kind": "guide", "event": event, "id": g.id, "steps": g.steps.len()});
    if let (Some(m), Value::Object(e)) = (v.as_object_mut(), extra) {
        m.extend(e);
    }
    Out::Audit(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::{Element, Rect};

    const MD: &str = "---\nrobin-guide: 1\napp: Linear\n---\n# Billing tour\n\nA short tour.\n\n1. Open Settings > Billing\n   say: Billing lives under Settings.\n   highlight: Billing\n2. Click Upgrade\n   - wait: next\n3) Close the dialog\n";

    fn audits(o: &[Out]) -> Vec<Value> {
        o.iter().filter_map(|x| if let Out::Audit(v) = x { Some(v.clone()) } else { None }).collect()
    }
    fn goal(o: &[Out]) -> Option<String> {
        o.iter().find_map(|x| if let Out::Hands(HandsHook::Start { goal, utt: 0, .. }) = x { Some(goal.clone()) } else { None })
    }
    fn cards(o: &[Out]) -> Vec<String> {
        o.iter().filter_map(|x| if let Out::Send(Outgoing::Card { text, .. }) = x { Some(text.clone()) } else { None }).collect()
    }
    fn glance(o: &[Out]) -> Option<String> {
        o.iter().find_map(|x| if let Out::Send(Outgoing::Glance { id, ax_only: true, .. }) = x { Some(id.clone()) } else { None })
    }
    fn done(id: &str) -> Value {
        json!({"kind": "task", "id": id, "ended": "done", "why": "done"})
    }

    #[test]
    fn markdown_parses_with_front_matter_and_prelude() {
        let g = parse(MD).unwrap();
        assert_eq!(g.title, "Billing tour");
        assert_eq!(g.app.as_deref(), Some("Linear"));
        assert_eq!(g.steps.len(), 4, "Open the app first");
        assert_eq!(g.steps[0].instruction, "Open the app Linear");
        assert_eq!(g.steps[1], Step { instruction: "Open Settings > Billing".into(), say: Some("Billing lives under Settings.".into()), highlight: Some("Billing".into()), wait_next: false });
        assert!(g.steps[2].wait_next);
        assert_eq!(g.steps[3].instruction, "Close the dialog");
        assert_eq!(g.id.len(), 8);
    }

    #[test]
    fn json_parses_strictly() {
        let j = r#"{"robin-guide":1,"title":"Tour","url":"https://example.com/app","steps":[{"do":"Click Start","say":"Here we go","wait":"next"},{"do":"Open Reports","highlight":"Reports"}]}"#;
        let g = parse(j).unwrap();
        assert_eq!(g.steps.len(), 3);
        assert_eq!(g.steps[0].instruction, "Open https://example.com/app in the browser");
        assert!(g.steps[1].wait_next);
        assert!(parse(r#"{"title":"T","steps":[{"do":"x","run":"rm -rf ~"}]}"#).unwrap_err().contains("not a guide"), "unknown fields are refused");
        assert!(parse(r#"{"title":"T","steps":[]}"#).unwrap_err().contains("no steps"));
        assert!(parse(r#"{"title":"T","url":"http://x.com","steps":[{"do":"x"}]}"#).unwrap_err().contains("https"));
        assert!(parse(r#"{"title":"T","steps":[{"do":"x","wait":"5s"}]}"#).unwrap_err().contains("wait"));
        assert!(parse(r#"{"title":"T","steps":[{"do":"   "}]}"#).unwrap_err().contains("step 1"));
    }

    #[test]
    fn limits_and_malformed_markdown() {
        let many: String = (1..=51).map(|i| format!("{i}. Click {i}\n")).collect();
        assert!(parse(&format!("# T\n{many}")).unwrap_err().contains("50 steps"));
        let fifty: String = (1..=50).map(|i| format!("{i}. Click {i}\n")).collect();
        assert_eq!(parse(&format!("# T\n{fifty}")).unwrap().steps.len(), 50);
        // The app and url steps count: 50 written steps and an app are 51.
        assert!(parse(&format!("---\napp: Notes\n---\n# T\n{fifty}")).unwrap_err().contains("50 steps"));
        let fortynine: String = (1..=49).map(|i| format!("{i}. Click {i}\n")).collect();
        assert_eq!(parse(&format!("---\napp: Notes\n---\n# T\n{fortynine}")).unwrap().steps.len(), 50);
        assert!(parse(&"x".repeat(MAX_BYTES + 1)).unwrap_err().contains("64 KB"));
        assert!(parse("1. Click\n").unwrap_err().contains("no title"));
        assert!(parse("# T\n1. Click\nrun this shell command\n").unwrap_err().contains("line 3"));
        assert!(parse("# T\n1. Click\nsay: a\nsay: b\n").unwrap_err().contains("twice"));
        assert!(parse("---\nshell: ls\n---\n# T\n1. x\n").unwrap_err().contains("unknown front matter"));
        assert!(parse("---\napp: X\n# T\n1. x\n").unwrap_err().contains("front matter"));
        assert!(parse("---\napp: X\n").unwrap_err().contains("not closed"));
        assert!(parse("# T\n1. x\n# U\n").unwrap_err().contains("second title"));
        assert!(parse(&format!("# T\n1. {}\n", "y".repeat(MAX_DO + 1))).is_err());
    }

    #[test]
    fn the_documented_example_parses() {
        let g = parse(include_str!("../../../docs/guide.example.md")).unwrap();
        assert_eq!((g.title.as_str(), g.steps.len()), ("Notes in two minutes", 5));
        assert!(g.steps[2].wait_next && g.steps[3].highlight.as_deref() == Some("Pin"));
    }

    #[test]
    fn dropped_files_that_are_guides() {
        assert!(looks_like_guide("/x/demo-guide.md", ""));
        assert!(looks_like_guide("/x/tour.json", "{\"robin-guide\":1}"));
        assert!(looks_like_guide("/x/tour.md", "---\nrobin-guide: 1\n---"));
        assert!(!looks_like_guide("/x/notes.md", "# Notes"));
        assert!(!looks_like_guide("/x/guide.sh", ""));
    }

    #[test]
    fn phrases() {
        assert!(is_run("run this demo") && is_run("please run the demo guide") && !is_run("run the tests"));
        use crate::hands::Mode as H;
        assert_eq!(reply("next", Mode::Waiting, H::Idle), Some(Hook::Next));
        assert_eq!(reply("go on", Mode::Waiting, H::Idle), Some(Hook::Next));
        assert_eq!(reply("go on", Mode::Running, H::Paused), None, "a paused task resumes on go on");
        assert_eq!(reply("stop", Mode::Running, H::Waiting), Some(Hook::Stop), "stop ends the demo");
        assert_eq!(reply("skip", Mode::Running, H::Running), Some(Hook::Skip));
        assert_eq!(reply("back", Mode::Waiting, H::Idle), Some(Hook::Back));
        // No demo: "next" is answered, nothing else is taken, and a task's own words win.
        assert_eq!(reply("next", Mode::Idle, H::Idle), Some(Hook::Next));
        assert_eq!(reply("next", Mode::Idle, H::Running), None);
        assert_eq!(reply("stop", Mode::Idle, H::Idle), None);
        assert_eq!(reply("go on", Mode::Idle, H::Idle), None);
        assert_eq!(reply("next week we ship", Mode::Waiting, H::Idle), None);
    }

    /// Runs the guide's steps through task ends, returning everything that came out.
    fn start(md: &str) -> (Guides, Vec<Out>) {
        let mut gd = Guides::new();
        gd.load(0.0, parse(md).unwrap(), false, false);
        let o = gd.on_hook(0.0, &Hook::Run, false, "h1");
        (gd, o)
    }

    #[test]
    fn steps_run_in_order_with_say_highlight_and_wait_next() {
        let (mut gd, o) = start(MD);
        // Step 1: open the app, no say: acts at once.
        assert_eq!(goal(&o).as_deref(), Some("Open the app Linear"));
        assert_eq!(gd.mode(), Mode::Running);
        // Step 2: say card, glance for the highlight, ink, a moment, then act.
        let o = gd.on_audit(1000.0, &done("h1"), "h2");
        assert_eq!(cards(&o), vec!["Billing lives under Settings."]);
        let cap = glance(&o).expect("a glance for the highlight");
        assert!(goal(&o).is_none(), "not before the highlight shows");
        let els = vec![
            Element { id: "e1".into(), role: "AXButton".into(), label: "Billing history".into(), frame: Rect { x: 5.0, y: 5.0, w: 50.0, h: 20.0 }, ..Default::default() },
            Element { id: "e2".into(), role: "AXButton".into(), label: "Billing".into(), frame: Rect { x: 10.0, y: 20.0, w: 60.0, h: 20.0 }, ..Default::default() },
        ];
        let o = gd.on_screen(1100.0, &Screen { id: cap, elements: els, ..Default::default() });
        let ink = o.iter().find_map(|x| if let Out::Send(Outgoing::Ink { marks, .. }) = x { Some(marks.clone()) } else { None }).unwrap();
        assert_eq!((ink[0].x, ink[0].y), (10.0, 20.0), "the exact label wins");
        assert!(gd.tick(1200.0, false, "h2").is_empty());
        let o = gd.tick(1100.0 + DWELL_MAX_MS, false, "h2");
        assert_eq!(goal(&o).as_deref(), Some("Open Settings > Billing"));
        // Step 3 has wait: next.
        let o = gd.on_audit(9000.0, &done("h2"), "h3");
        assert_eq!(goal(&o).as_deref(), Some("Click Upgrade"));
        let o = gd.on_audit(10_000.0, &done("h3"), "h4");
        assert!(goal(&o).is_none());
        assert_eq!(gd.mode(), Mode::Waiting);
        // "back" repeats the last talking point and does nothing else.
        let o = gd.on_hook(10_500.0, &Hook::Back, false, "h4");
        assert_eq!(cards(&o), vec!["Billing lives under Settings."]);
        assert!(goal(&o).is_none());
        let o = gd.on_hook(11_000.0, &Hook::Next, false, "h4");
        assert_eq!(goal(&o).as_deref(), Some("Close the dialog"));
        let o = gd.on_audit(12_000.0, &done("h4"), "h5");
        assert_eq!(cards(&o), vec!["Demo done: Billing tour"]);
        assert_eq!(gd.mode(), Mode::Idle);
        let run = audits(&o).into_iter().find(|a| a["event"] == "run").unwrap();
        assert_eq!((run["ended"].as_str(), run["done"].as_u64(), run["steps"].as_u64()), (Some("done"), Some(4), Some(4)));
    }

    #[test]
    fn a_failing_step_pauses_then_retry_skip_or_stop() {
        let (mut gd, _) = start("# T\n1. Click A\n2. Click B\n3. Click C\n");
        let o = gd.on_audit(1000.0, &json!({"kind": "task", "id": "h1", "ended": "failed", "why": "loop"}), "h2");
        assert_eq!(cards(&o), vec!["Step 1 failed: it kept repeating itself. Say retry, skip or stop."]);
        assert_eq!(gd.mode(), Mode::Paused);
        assert!(gd.on_audit(1100.0, &done("h1"), "h2").is_empty(), "a late record for an old task does nothing");
        assert_eq!(goal(&gd.on_hook(2000.0, &Hook::Retry, false, "h2")).as_deref(), Some("Click A"));
        gd.on_audit(3000.0, &json!({"kind": "task", "id": "h2", "ended": "stopped", "why": "denied"}), "h3");
        let o = gd.on_hook(4000.0, &Hook::Skip, false, "h3");
        assert_eq!(goal(&o).as_deref(), Some("Click B"));
        // Skip while a step runs: its task stops and the next starts.
        let o = gd.on_hook(5000.0, &Hook::Skip, false, "h4");
        assert!(o.contains(&Out::Hands(HandsHook::Skip)));
        assert_eq!(goal(&o).as_deref(), Some("Click C"));
        assert!(gd.on_audit(5100.0, &json!({"kind": "task", "id": "h3", "ended": "stopped", "why": "user"}), "h5").is_empty(), "the skipped task's end is not this step's");
        let o = gd.on_hook(6000.0, &Hook::Stop, false, "h5");
        assert!(o.contains(&Out::Hands(HandsHook::Stop)));
        assert_eq!(gd.mode(), Mode::Idle);
        let run = audits(&o).into_iter().find(|a| a["event"] == "run").unwrap();
        // Each step counts by how it last ended: step 1 failed twice and was skipped, step 2 skipped, step 3 stopped.
        assert_eq!((run["ended"].as_str(), run["failed"].as_u64(), run["skipped"].as_u64()), (Some("stopped"), Some(0), Some(2)));
        let steps: Vec<Value> = audits(&o).into_iter().filter(|a| a["kind"] == "guide_step").collect();
        assert!(steps.is_empty(), "the stopped step has no step record");
    }

    #[test]
    fn esc_twice_or_a_stopped_task_ends_the_demo() {
        let (mut gd, _) = start("# T\n1. Click A\n   wait: next\n2. Click B\n");
        gd.on_audit(1000.0, &done("h1"), "h2");
        assert_eq!(gd.mode(), Mode::Waiting);
        assert!(gd.on_user_input(2000.0, "key", Some("esc")).is_empty());
        let o = gd.on_user_input(2500.0, "key", Some("esc"));
        assert_eq!(cards(&o), vec!["Demo stopped."]);
        assert_eq!(gd.mode(), Mode::Idle);
        // Esc twice during a step: Hands stops the task (why esc), and that ends the demo.
        let (mut gd, _) = start("# T\n1. Click A\n2. Click B\n");
        assert!(gd.on_user_input(100.0, "stop", None).is_empty(), "the running task handles its own Esc");
        let o = gd.on_audit(200.0, &json!({"kind": "task", "id": "h1", "ended": "stopped", "why": "esc"}), "h2");
        assert!(goal(&o).is_none() && gd.mode() == Mode::Idle);
        assert_eq!(audits(&o).iter().find(|a| a["event"] == "run").unwrap()["ended"], "esc");
    }

    #[test]
    fn pause_waits_after_the_running_step() {
        let (mut gd, _) = start("# T\n1. Click A\n2. Click B\n");
        assert!(gd.on_hook(100.0, &Hook::Pause, false, "h2").is_empty());
        let o = gd.on_audit(1000.0, &done("h1"), "h2");
        assert!(goal(&o).is_none());
        assert_eq!(gd.mode(), Mode::Paused);
        assert_eq!(goal(&gd.on_hook(2000.0, &Hook::Next, false, "h2")).as_deref(), Some("Click B"));
    }

    #[test]
    fn next_never_replaces_the_task_the_user_asked_for_during_a_demo() {
        let (mut gd, _) = start("# T\n1. Click A\n   wait: next\n2. Click B\n");
        gd.on_audit(1000.0, &done("h1"), "h2");
        // "Robin, reply to Dana" runs while the demo waits.
        let o = gd.on_hook(2000.0, &Hook::Next, true, "h3");
        assert_eq!(cards(&o), vec!["Robin is still doing your request. Say next when it is done."]);
        assert!(!o.iter().any(|x| matches!(x, Out::Hands(_))) && gd.active());
        assert_eq!(goal(&gd.on_hook(3000.0, &Hook::Next, false, "h3")).as_deref(), Some("Click B"));
    }

    #[test]
    fn stop_also_stops_the_task_the_user_asked_for_during_a_demo() {
        let stops = |o: &[Out]| o.iter().any(|x| matches!(x, Out::Hands(HandsHook::Stop)));
        for pause in [true, false] {
            let (mut gd, _) = start("# T\n1. Click A\n   wait: next\n2. Click B\n");
            gd.on_audit(1000.0, &done("h1"), "h2");
            if pause {
                gd.on_hook(1500.0, &Hook::Pause, false, "h2");
            }
            let o = gd.on_hook(2000.0, &Hook::Stop, true, "h3");
            assert!(stops(&o) && !gd.active(), "{o:?}");
            assert_eq!(cards(&o), vec!["Demo stopped."]);
        }
        let (mut gd, _) = start("# T\n1. Click A\n   wait: next\n2. Click B\n");
        gd.on_audit(1000.0, &done("h1"), "h2");
        assert!(!stops(&gd.on_hook(2000.0, &Hook::Stop, false, "h2")), "no task runs");
    }

    #[test]
    fn a_refused_guide_says_why_and_the_one_before_does_not_run() {
        let mut gd = Guides::new();
        gd.load(0.0, parse("# Old\n1. Click A\n").unwrap(), true, true);
        let err = parse("# New\n1. Click A\n   shout: SECRET\n").unwrap_err();
        let o = gd.refuse(&err);
        assert_eq!(cards(&o), vec!["That guide was not loaded: line 3: not a step, say, highlight or wait"]);
        assert!(gd.show_queued(1.0, false).is_empty(), "the old guide's Run card is gone");
        assert!(goal(&gd.on_hook(2.0, &Hook::Run, false, "h1")).is_none());
    }

    #[test]
    fn a_drop_takes_the_file_that_parses_and_refuses_only_a_demo_guide() {
        let good = "# Tour\n1. Click A\n";
        let bad = "# House style\n1. Be brief\nUse short words.\n";
        let drop = |gd: &mut Guides, files: &[(&str, &str)]| gd.dropped(&files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect::<Vec<_>>());
        let mut gd = Guides::new();
        let g = drop(&mut gd, &[("/x/style-guide.md", bad), ("/x/tour-guide.md", good)]).unwrap().unwrap();
        assert_eq!(g.title, "Tour");
        gd.load(0.0, g, false, false);
        // Another kind of guide is left alone.
        assert!(drop(&mut gd, &[("/x/brand-guide.md", bad)]).is_none());
        assert!(drop(&mut gd, &[("/x/notes.md", bad)]).is_none());
        // The same file or title edited into a mistake, a marked one, one named demo, one too large.
        let marked = format!("---\nrobin-guide: 1\n---\n{bad}");
        let large = format!("---\nrobin-guide: 1\n---\n{}", "x".repeat(MAX_BYTES));
        for (p, t) in [("/x/tour-guide.md", bad), ("/y/a-guide.md", "# Tour\n1. Click A\nx\n"), ("/x/t.md", &marked), ("/x/demo-guide.md", bad), ("/x/t.md", &large)] {
            assert!(matches!(drop(&mut gd, &[(p, t)]), Some(Err(_))), "{p}");
        }
    }

    #[test]
    fn run_needs_a_guide_and_a_dropped_guide_is_offered() {
        let mut gd = Guides::new();
        assert_eq!(cards(&gd.on_hook(0.0, &Hook::Run, false, "h1")), vec!["No demo guide yet. Drop one on Robin or run robin-guide."]);
        let o = gd.load(0.0, parse("# Tour\n1. Click A\n").unwrap(), true, false);
        let id = o.iter().find_map(|x| if let Out::Send(Outgoing::AmbientCard { id, text, keys: false, .. }) = x { assert_eq!(text, "Run demo: Tour?"); Some(id.clone()) } else { None }).unwrap();
        assert!(gd.owns(&id) && gd.showing());
        // Never answered (the app went away): after its time it no longer holds other cards back.
        gd.tick(OFFER_TTL_MS as f64 + OFFER_GRACE_MS, false, "h1");
        assert!(!gd.showing());
        let id = run_card(&gd.load(1.0, parse("# Tour\n1. Click A\n").unwrap(), true, false)).unwrap();
        assert_eq!(goal(&gd.on_choice(10.0, &id, true, false, "h1")).as_deref(), Some("Click A"));
    }

    fn run_card(o: &[Out]) -> Option<String> {
        o.iter().find_map(|x| if let Out::Send(Outgoing::AmbientCard { id, text, .. }) = x { text.starts_with("Run demo: ").then(|| id.clone()) } else { None })
    }

    #[test]
    fn a_socket_guide_only_asks_and_its_steps_run_as_a_guide() {
        let mut gd = Guides::new();
        // `run` asks with the Run card; nothing starts.
        let (ans, o) = gd.from_socket(0.0, "# Tour\n1. Click A\n", true, false);
        assert_eq!(ans["type"], "guide_ok");
        let id = run_card(&o).expect("the Run card");
        assert!(goal(&o).is_none() && gd.mode() == Mode::Idle, "never starts by itself");
        // Only on the user's yes, and its step is not the user's own words.
        let o = gd.on_choice(10.0, &id, true, false, "h1");
        assert!(o.iter().any(|x| matches!(x, Out::Hands(HandsHook::Start { trust: crate::hands::Trust::Guide, .. }))));
        // `load` only loads.
        let mut gd = Guides::new();
        let (ans, o) = gd.from_socket(0.0, "# Tour\n1. Click A\n", false, false);
        assert_eq!(ans["type"], "guide_ok");
        assert!(run_card(&o).is_none() && goal(&o).is_none());
        assert_eq!(gd.from_socket(0.0, "not a guide", true, false).0["type"], "guide_error");
    }

    #[test]
    fn a_run_while_a_task_is_up_waits_until_robin_is_idle() {
        let mut gd = Guides::new();
        gd.load(0.0, parse("# Tour\n1. Click A\n").unwrap(), false, false);
        // "Robin, run this demo" while a task or its approval is up: nothing starts, the Run card waits.
        let o = gd.on_hook(100.0, &Hook::Run, true, "h2");
        assert!(o.is_empty(), "the task is not replaced");
        assert!(gd.show_queued(200.0, true).is_empty(), "still busy");
        let id = run_card(&gd.show_queued(300.0, false)).expect("the Run card once idle");
        // A yes while busy again: the card comes back later, the task stays.
        assert!(goal(&gd.on_choice(400.0, &id, true, true, "h3")).is_none());
        let id = run_card(&gd.show_queued(500.0, false)).unwrap();
        assert_eq!(goal(&gd.on_choice(600.0, &id, true, false, "h3")).as_deref(), Some("Click A"));
        // From the socket while busy: queued, and dropped after 30 minutes unshown.
        let mut gd = Guides::new();
        let (_, o) = gd.from_socket(0.0, "# Tour\n1. Click A\n", true, true);
        assert!(run_card(&o).is_none());
        assert!(gd.show_queued(WAIT_MAX_MS + 1.0, false).is_empty());
    }

    fn dismissed(o: &[Out]) -> Vec<String> {
        o.iter().filter_map(|x| if let Out::Send(Outgoing::DismissChoice { id }) = x { Some(id.clone()) } else { None }).collect()
    }

    #[test]
    fn a_yes_runs_only_the_guide_the_card_offered() {
        let mut gd = Guides::new();
        let id = run_card(&gd.load(0.0, parse("# Alpha\n1. Click A\n").unwrap(), true, false)).unwrap();
        // Guide B replaces the latest while the card is up.
        gd.load(1.0, parse("# Beta\n1. Click B\n").unwrap(), false, false);
        let o = gd.on_choice(2.0, &id, true, false, "h1");
        assert!(goal(&o).is_none() && gd.mode() == Mode::Idle, "B must not start on A's card");
        let id2 = run_card(&gd.show_queued(3.0, false)).expect("a fresh card for B");
        assert!(gd.show_queued(3.0, true).is_empty());
        assert_eq!(goal(&gd.on_choice(4.0, &id2, true, false, "h1")).as_deref(), Some("Click B"));
    }

    #[test]
    fn a_queued_run_is_dropped_when_its_guide_is_replaced() {
        let mut gd = Guides::new();
        gd.load(0.0, parse("# Alpha\n1. Click A\n").unwrap(), false, false);
        assert!(gd.on_hook(1.0, &Hook::Run, true, "h1").is_empty());
        gd.load(2.0, parse("# Beta\n1. Click B\n").unwrap(), false, false);
        assert!(gd.show_queued(3.0, true).is_empty(), "no card over a busy Robin");
        let o = gd.show_queued(3.0, false);
        assert!(run_card(&o).is_none(), "B was not asked for");
        assert_eq!(cards(&o), vec!["The demo changed; say run the demo to start Beta"]);
        assert!(gd.show_queued(4.0, false).is_empty(), "said once");
    }

    #[test]
    fn a_users_own_task_during_the_dwell_pauses_the_demo() {
        let (mut gd, _) = start("# T\n1. Click A\n2. Click B\n   say: Talking point.\n");
        gd.on_audit(1000.0, &done("h1"), "h2");
        let o = gd.tick(1000.0 + DWELL_MAX_MS, true, "h2");
        assert!(goal(&o).is_none(), "the step must not replace the user's task");
        assert_eq!(cards(&o), vec!["Demo paused while Robin does your request. Say next to go on."]);
        assert_eq!(gd.mode(), Mode::Paused);
        gd.on_hook(9000.0, &Hook::Next, false, "h3");
        assert_eq!(goal(&gd.tick(9000.0 + DWELL_MAX_MS, false, "h3")).as_deref(), Some("Click B"));
    }

    #[test]
    fn a_users_task_replacing_a_step_pauses_it_without_failing() {
        let (mut gd, _) = start("# T\n1. Click A\n2. Click B\n");
        let o = gd.on_audit(1000.0, &json!({"kind": "task", "id": "h1", "ended": "stopped", "why": "replaced"}), "h2");
        assert_eq!(cards(&o), vec!["Demo paused while Robin does your request. Say next to go on."]);
        assert_eq!(gd.mode(), Mode::Paused);
        assert!(audits(&o).iter().all(|a| a["kind"] != "guide_step"), "not counted as a failed step");
        assert_eq!(goal(&gd.on_hook(2000.0, &Hook::Next, false, "h3")).as_deref(), Some("Click A"));
    }

    #[test]
    fn a_queued_run_card_waits_for_the_result_card() {
        let mut gd = Guides::new();
        gd.load(0.0, parse("# Tour\n1. Click A\n").unwrap(), true, true);
        // A result card with a 10 s time shows at t=100.
        gd.hold(100.0, 10_000);
        assert_eq!(gd.next_deadline(), Some(10_100.0));
        assert!(gd.show_queued(5_000.0, false).is_empty(), "the result card is still up");
        assert!(run_card(&gd.show_queued(10_100.0, false)).is_some());
    }

    #[test]
    fn starting_a_run_dismisses_the_visible_offer() {
        let mut gd = Guides::new();
        let id = run_card(&gd.load(0.0, parse("# Tour\n1. Click A\n").unwrap(), true, false)).unwrap();
        let o = gd.on_hook(1.0, &Hook::Run, false, "h1");
        assert_eq!(dismissed(&o), vec![id.clone()]);
        assert!(goal(&o).is_some() && !gd.showing());
        assert!(gd.on_choice(2.0, &id, true, false, "h2").is_empty(), "the stale card cannot restart the demo");
    }

    #[test]
    fn eval_mode_and_next_without_a_demo() {
        let mut gd = Guides::new();
        gd.set_eval(true);
        assert_eq!(gd.from_socket(0.0, "# Tour\n1. Click A\n", true, false).0["type"], "guide_error");
        assert!(run_card(&gd.load(0.0, parse("# Tour\n1. Click A\n").unwrap(), true, false)).is_none(), "no card for a dropped guide");
        assert!(gd.show_queued(1.0, false).is_empty());
        let mut gd = Guides::new();
        assert_eq!(cards(&gd.on_hook(0.0, &Hook::Next, false, "h1")), vec!["No demo is running."]);
    }

    #[test]
    fn a_send_inside_a_guide_step_still_needs_the_ok() {
        use crate::hands::{Hands, Mode as H};
        let (_, o) = start("# T\n1. Press Send in Mail\n");
        let hook = o.into_iter().find_map(|x| if let Out::Hands(h) = x { Some(h) } else { None }).unwrap();
        let mut h = Hands::new(crate::apps::AppIndex::from_entries(vec![]));
        let o = h.on_hook(0.0, &hook);
        let cap = o.iter().find_map(|x| if let Out::Send(Outgoing::CaptureScreen { id, ax: true }) = x { Some(id.clone()) } else { None }).unwrap();
        let send = Element { id: "e1".into(), role: "AXButton".into(), label: "Send".into(), frame: Rect { x: 110.0, y: 10.0, w: 60.0, h: 20.0 }, enabled: true, ..Default::default() };
        let sc = Screen {
            id: cap, image_b64: Some("QUJD".into()), width: 1280.0, height: 800.0, display: Some(Rect { x: 100.0, y: 0.0, w: 640.0, h: 400.0 }),
            scale: 2.0, front_app: Some("Mail".into()), elements: vec![send], snapshot: Some("s1".into()), window_title: Some("New Message".into()), ..Default::default()
        };
        h.on_screen(50.0, &sc);
        let job = h.take_jobs().pop().unwrap();
        let o = h.on_model_done(100.0, &job.id, job.attempt, Ok(r#"{"say":"Sending","action":{"kind":"press","el":"e1"},"done":false}"#.into()));
        assert_eq!(h.mode(), H::Waiting, "pressing Send waits for the OK");
        assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::ChoiceCard { .. }))));
        assert!(!o.iter().any(|x| matches!(x, Out::Send(Outgoing::Act { .. }))));
    }

    #[test]
    fn nothing_content_bearing_in_the_audit() {
        let md = "---\napp: SECRETAPP\nurl: https://secret.example.com\n---\n# SECRET TITLE\n1. SECRET STEP\n   say: SECRET SAY\n   highlight: SECRET HL\n2. SECRET TWO\n";
        let mut gd = Guides::new();
        let mut all = gd.load(0.0, parse(md).unwrap(), true, false);
        all.extend(gd.on_hook(0.0, &Hook::Run, false, "h1"));
        all.extend(gd.on_audit(1.0, &done("h1"), "h2"));
        all.extend(gd.on_audit(2.0, &done("h2"), "h3"));
        all.extend(gd.tick(3.0 + GLANCE_WAIT_MS + DWELL_MAX_MS, false, "h3"));
        all.extend(gd.tick(4.0 + GLANCE_WAIT_MS + DWELL_MAX_MS, false, "h3"));
        all.extend(gd.on_audit(20_000.0, &json!({"kind": "task", "id": "h3", "ended": "failed", "why": "gave_up"}), "h4"));
        all.extend(gd.on_hook(21_000.0, &Hook::Stop, false, "h4"));
        let a = audits(&all);
        assert!(a.iter().any(|x| x["kind"] == "guide_step") && a.iter().any(|x| x["event"] == "run"));
        let dump = serde_json::to_string(&a).unwrap().to_lowercase();
        assert!(!dump.contains("secret"), "{dump}");
    }
}
