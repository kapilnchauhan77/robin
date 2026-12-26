//! Heavy jobs (docs/JOBS.md): work that takes minutes runs in the background while Robin stays usable. A code map
//! for an explain tour, a research question or a hand-off to ChatGPT or Claude. Robin says that it started a job and
//! about how long it takes, tells how it goes when asked and on its own (half way, when it runs late, when it is
//! done), and then goes on with what the job was for.
//!
//! Pure state machine like teach.rs: time comes in, output goes out ([`JOut`]). The daemon runs the jobs (agents.rs
//! `run`, in their own process groups), kills them on cancel and writes the history file this module asks for.
//!
//! Records and logs carry kinds, ids, durations and outcomes, never a label, a question, a path or an answer.
use crate::apps::normalize;
use crate::ipc::Outgoing;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Jobs at once.
pub const MAX_JOBS: usize = 2;
/// Jobs that wait for a place. One more is refused.
pub const MAX_WAITING: usize = 4;
/// A request for the dot that Codex answers may wait this long for a place.
const QUEUE_WAIT_MS: f64 = 900_000.0;
/// Finished durations kept per kind and size (the ETA is their median).
const HISTORY_KEEP: usize = 10;
/// A late job gets a new ETA, and a card, at most this often (until the daemon's time limit ends it).
const LATE_EVERY_MS: f64 = 180_000.0;
const CARD_TTL_MS: u64 = 8000;
const STATUS_TTL_MS: u64 = 15_000;
/// How often a map waiting for its card looks whether the screen is free.
const READY_RETRY_MS: f64 = 1000.0;
/// The project is found and the job starts well within this after the short answer.
const ANSWER_KEEP_MS: f64 = 30_000.0;
/// The "Start now?" and the cancel cards wait this long for a click.
const ASK_TTL_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Codex reads a repository and returns its map (codemap.rs).
    Codemap,
    /// A question with no agent named ("research …", a task Hands gave up on, a heavy request).
    Research,
    /// "Ask ChatGPT …", "ask Claude …".
    Handoff,
    /// Codex reads one document in ~/Robin/docs and returns its map (codemap.rs `doc_prompt`).
    Docmap,
    /// "What does the RCM guide say about …": Codex answers from one document.
    Docask,
    /// "Tell the robin agent to …": a message to a Claude or Codex session.
    Message,
    /// Codex changes code in a copy of a project, after a card with the folder and the task was clicked.
    Write,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Codemap => "codemap",
            Kind::Research => "research",
            Kind::Handoff => "handoff",
            Kind::Docmap => "docmap",
            Kind::Docask => "docask",
            Kind::Message => "message",
            Kind::Write => "write",
        }
    }
    /// A kind a model may name for a heavy request. Never `Message` or `Write`: those jobs can edit files and need their card.
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "codemap" => Some(Kind::Codemap),
            "research" => Some(Kind::Research),
            "handoff" => Some(Kind::Handoff),
            "docmap" => Some(Kind::Docmap),
            "docask" => Some(Kind::Docask),
            _ => None,
        }
    }

    /// The job only reads: a code or document map, a question on a document, research or a hand-off in a read-only
    /// sandbox (Codex) or plan mode (Claude). A heavy request of such a kind starts without asking.
    pub fn read_only(self) -> bool {
        match self {
            Kind::Codemap | Kind::Docmap | Kind::Docask | Kind::Research | Kind::Handoff => true,
            Kind::Message | Kind::Write => false,
        }
    }
}

/// What happens when a job is done.
#[derive(Debug, Clone, PartialEq)]
pub enum Then {
    /// Start the explain tour of this repository (its map is in the cache now). `name`: the repo as the card says it.
    /// `doc`: a document's file name in `root` (~/Robin/docs) for a document tour.
    Tour { root: PathBuf, name: String, doc: Option<String> },
    /// A hand-off: agents.rs shows the answer on its own card.
    Agents,
}

/// What "Do it here" on a heavy offer goes back to.
#[derive(Debug, Clone, PartialEq)]
pub enum Here {
    /// Run the task in Hands after all, with no heavy offer this time.
    Hands { goal: String },
    /// Show Look's answer `id`.
    Look { id: String, say: String },
}

/// Voice: "Robin, how's the job going?", "Robin, cancel the job" (wake word needed, the engine checks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    Status,
    Cancel,
    /// "Robin, stop" cleared the screen while a job runs: say that the job goes on.
    Stopped,
}

const STATUS: &[&str] = &[
    "hows the job going", "how is the job going", "hows the job", "how is the job", "hows my job going", "how is my job going", "job status",
    "status", "whats the status", "whats the status of the job", "what are you working on", "what are you doing", "is the job done",
    "is the job finished", "how long will the job take", "how much longer", "hows it going with the job", "how are the jobs going",
    "any news on the job", "what jobs are running", "status of the job", "how long will it take", "are you done",
];
const CANCEL: &[&str] = &[
    "cancel the job", "cancel job", "stop the job", "kill the job", "cancel the jobs", "stop the jobs", "cancel my job", "abort the job",
    "cancel that job", "stop that job", "stop the research", "cancel the research",
];

/// A jobs phrase. `cmd`: normalised words after the wake word.
pub fn hook(cmd: &str) -> Option<Hook> {
    let c = normalize(cmd);
    let c = c.trim().strip_prefix("please ").unwrap_or(c.trim()).trim_end_matches(" please").trim();
    if STATUS.contains(&c) {
        return Some(Hook::Status);
    }
    CANCEL.contains(&c).then_some(Hook::Cancel)
}

/// A dismissal that may have meant the job ("Robin, stop"), not a thank-you. `cmd`: normalised words.
pub fn stop_word(cmd: &str) -> bool {
    let c = cmd.trim().strip_prefix("please ").unwrap_or(cmd.trim()).trim_end_matches(" please").trim();
    matches!(c, "stop" | "stop it" | "stop that" | "cancel" | "cancel it" | "cancel that")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Failed,
    Cancelled,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Done => "done",
            State::Failed => "failed",
            State::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub kind: Kind,
    /// Short, shown on cards and spoken; never logged.
    pub label: String,
    pub started: f64,
    pub eta_ms: f64,
    /// Events the job reported so far (Codex `--json` lines).
    pub steps: u32,
    pub state: State,
    size: u8,
    then: Then,
    /// One codemap per repository: the repository's key.
    key: Option<String>,
    half_told: bool,
    late: u32,
    /// The request for the user's dot that Codex answers instead (its reference, dot.rs).
    dot: Option<String>,
    /// A half-way (false) or late (true) card that waits for the screen, and when to look again.
    news: Option<(bool, f64)>,
}

impl Job {
    /// From 0 to 1 by time against the ETA (never 1 before it is done).
    pub fn progress(&self, now: f64) -> f64 {
        ((now - self.started) / self.eta_ms.max(1.0)).clamp(0.0, 0.95)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JOut {
    Send(Outgoing),
    Audit(Value),
    /// Kill the run of job `id` (its whole process group).
    Kill { id: String },
    /// A job is done: run what it was for.
    Continue(Then),
    /// "Start job" on a heavy offer: `kind` research or codemap, `goal` the user's words.
    StartHeavy { goal: String, kind: Kind },
    /// "Do it here" on a heavy offer.
    DoHere(Here),
    /// The map a "ready" card offered will not be used (Later, expired, replaced): the daemon forgets it.
    Discard(Then),
    /// What became of a request for the user's dot that Codex got ([`Jobs::for_dot`]).
    Dot { reference: String, end: DotJob },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotJob {
    /// No job started for it.
    Refused,
    Started,
    Answered,
    Failed,
    Cancelled,
}

/// A request for the dot on its way to Codex: its job has not started yet.
struct ForDot {
    reference: String,
    words: String,
    /// No job by then: none will come.
    until: f64,
}

/// A size bucket for the ETA history: by files for a code map, by lines for a document, one bucket for the rest.
pub fn size_bucket(kind: Kind, files: u32) -> u8 {
    match (kind, files) {
        (Kind::Codemap, 0..=99) => 0,
        (Kind::Codemap, 100..=499) => 1,
        (Kind::Codemap, 500..=1999) => 2,
        (Kind::Codemap, _) => 3,
        (Kind::Docmap | Kind::Docask, 0..=299) => 0,
        (Kind::Docmap | Kind::Docask, 300..=999) => 1,
        (Kind::Docmap | Kind::Docask, _) => 2,
        _ => 0,
    }
}

/// The ETA with no history: a code map takes 90 s plus 15 s per 100 files, at most 10 minutes; a document map 60 s
/// plus 10 s per 100 lines, at most 5 minutes; a question on a document 40 s plus 3 s per 100 lines, at most 2.
pub fn default_eta_ms(kind: Kind, files: u32) -> f64 {
    match kind {
        Kind::Codemap => (90_000.0 + 15_000.0 * (files as f64 / 100.0)).min(600_000.0),
        Kind::Research => 180_000.0,
        Kind::Handoff | Kind::Message => 120_000.0,
        Kind::Write => 600_000.0,
        Kind::Docmap => (60_000.0 + 10_000.0 * (files as f64 / 100.0)).min(300_000.0),
        Kind::Docask => (40_000.0 + 3_000.0 * (files as f64 / 100.0)).min(120_000.0),
    }
}

/// "About 3 min", rounded up, at least 1.
pub fn minutes(ms: f64) -> u64 {
    ((ms.max(0.0) / 60_000.0).ceil() as u64).max(1)
}

/// What is left of a job: "about 2 min left", or past its ETA "running 7 min, past my estimate".
fn left_text(elapsed: f64, left: f64) -> String {
    if left > 0.0 {
        format!("about {} min left", minutes(left))
    } else {
        format!("running {} min, past my estimate", ((elapsed / 60_000.0).floor() as u64).max(1))
    }
}

fn clock(ms: f64) -> String {
    let s = (ms.max(0.0) / 1000.0).round() as u64;
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

/// Text for speech: never the word "Robin" (the app's voice is Robin): "Robin's" is "my", after a preposition "me",
/// otherwise "I".
pub fn speech_text(s: &str) -> String {
    const PREP: &[&str] = &["to", "for", "with", "at", "from", "by", "about", "of", "ask", "tell", "let"];
    let mut out: Vec<String> = vec![];
    // The word before was a "Robin" that became "I": its verb agrees ("Robin reads" is "I read").
    let mut subject = false;
    for w in s.split_whitespace() {
        if std::mem::take(&mut subject) {
            out.push(inner_robin(&first_person(w)));
            continue;
        }
        // "robin-daemon", "robin_repo": the name inside a joined word is "my" ("the robin-app" is "my app").
        let robin = |p: &str| matches!(p.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()), "robin" | "robins");
        if w.contains(['-', '_']) && w.split(['-', '_']).any(robin) {
            if out.last().is_some_and(|p| p.eq_ignore_ascii_case("the")) {
                out.pop();
            }
            let parts: Vec<String> = w
                .split(['-', '_'])
                .filter(|p| !p.is_empty())
                .map(|p| {
                    if !robin(p) {
                        return inner_robin(p);
                    }
                    let start = p.find(|c: char| c.is_alphanumeric()).unwrap_or(0);
                    let end = p.rfind(|c: char| c.is_alphanumeric()).map_or(p.len(), |i| i + 1);
                    format!("{}my{}", &p[..start], &p[end..])
                })
                .collect();
            out.push(parts.join(" "));
            continue;
        }
        let lower = w.to_lowercase();
        let core = lower.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}');
        let (lead, trail) = {
            let start = w.find(|c: char| c.is_alphanumeric()).unwrap_or(0);
            let end = w.rfind(|c: char| c.is_alphanumeric()).map(|i| i + w[i..].chars().next().map_or(1, char::len_utf8)).unwrap_or(w.len());
            (&w[..start], &w[end.min(w.len())..])
        };
        // A path ("~/code/robin", "/robin/"): no grammar, the name is "my".
        if lead.contains(['/', '~', '@', '\\']) || trail.contains(['/', '\\']) {
            out.push(inner_robin(w));
            continue;
        }
        let prev = out.last().map(|p| p.to_lowercase().trim_matches(|c: char| !c.is_alphanumeric()).to_string()).unwrap_or_default();
        // "the robin code" is "my code".
        if core == "robin" && prev == "the" {
            out.pop();
            out.push(format!("{lead}my{trail}"));
            continue;
        }
        let rep = match core {
            "robin's" | "robin\u{2019}s" | "robins" => Some("my"),
            "robin" if PREP.contains(&prev.as_str()) || prev.ends_with("ing") => Some("me"),
            "robin" => Some("I"),
            _ => None,
        };
        match rep {
            Some(r) => {
                let trail = trail.trim_start_matches(['\'', '\u{2019}', 's']);
                subject = r == "I" && trail.is_empty();
                out.push(format!("{lead}{r}{trail}"));
            }
            None => out.push(inner_robin(w)),
        }
    }
    out.join(" ")
}

/// Every "robin" or "robins" inside a word that is not part of a longer name ("robin.app", "~/code/robin/Sources",
/// "Robin2"; not "robind") becomes "my", in any case.
fn inner_robin(w: &str) -> String {
    let lower = w.to_ascii_lowercase();
    let mut out = String::with_capacity(w.len());
    let mut i = 0;
    while i < w.len() {
        if lower[i..].starts_with("robin") && w[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()) {
            let mut j = i + 5;
            if lower[j..].starts_with('s') && lower[j + 1..].chars().next().is_none_or(|c| !c.is_alphanumeric()) {
                j += 1;
            }
            j += lower[j..].chars().take_while(char::is_ascii_digit).count();
            if lower[j..].chars().next().is_none_or(|c| !c.is_alphanumeric()) {
                out.push_str("my");
                i = j;
                continue;
            }
        }
        let c = w[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// A third-person verb after "I": "reads" is "read", "watches" "watch", "tries" "try", "is" "am", "has" "have".
fn first_person(w: &str) -> String {
    let end = w.find(|c: char| !c.is_alphabetic()).unwrap_or(w.len());
    let (word, rest) = w.split_at(end);
    let lower = word.to_lowercase();
    let base = match lower.as_str() {
        "is" => "am".to_string(),
        "has" => "have".into(),
        "does" => "do".into(),
        "goes" => "go".into(),
        "was" | "this" | "always" | "also" | "just" | "thus" => lower.clone(),
        l if l.len() > 4 && l.ends_with("ies") => format!("{}y", &l[..l.len() - 3]),
        l if ["ches", "shes", "sses", "xes", "zes"].iter().any(|e| l.ends_with(e)) => l[..l.len() - 2].to_string(),
        l if l.len() > 2 && l.ends_with('s') && !l.ends_with("ss") && !l.ends_with("us") => l[..l.len() - 1].to_string(),
        _ => lower.clone(),
    };
    if base == lower {
        return w.to_string();
    }
    format!("{base}{rest}")
}

/// The ETA history file: `[{"kind","size","ms"}]`, durations only.
pub fn history_path(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Robin/jobs.json")
}

pub struct Jobs {
    jobs: Vec<Job>,
    history: Vec<(Kind, u8, f64)>,
    path: Option<PathBuf>,
    eval: bool,
    voice: bool,
    next: u64,
    /// A map made while the user was busy: its tour, and when to look again whether its card can show.
    pending: Option<(Then, f64)>,
    /// Look's short answer to the question whose job is about to start, and when it came: the job's plain start card
    /// takes that answer's place, so it repeats it.
    answer: Option<(String, String, f64)>,
    /// "The code map is ready. Start now?": its card and what to run.
    ready: Option<(String, Then)>,
    /// The cancel card: its id and the jobs it offers, in option order.
    cancel: Option<(String, Vec<String>)>,
    /// A heavy offer: its card, the goal, the kind of job and what "Do it here" means.
    offer: Option<(String, String, Kind, Here)>,
    /// A lesson or tour runs: its voice owns the speech queue, so job news is on cards only.
    lesson: bool,
    /// Nothing is on screen that a choice card would replace ([`Screen`]): the start card can have its Cancel button.
    screen_free: bool,
    for_dot: Vec<ForDot>,
    /// The next job to start is for this one of them.
    claimed: Option<String>,
    /// Jobs that found both places taken, in the order they came.
    waiting: Vec<Waiting>,
}

/// A job that waits for a place: the daemon holds its run, this holds its name.
struct Waiting {
    id: String,
    kind: Kind,
    label: String,
}

/// What robind last put on screen, so a job's start card does not replace it: a choice card (in the app a new one
/// replaces it and clears the ink) until it is answered, dismissed or expires, and an answer card or ink until its
/// time runs out or `clear_ink`.
#[derive(Debug, Default, Clone)]
pub struct Screen {
    choice: Option<(String, f64)>,
    shown_until: f64,
    /// The newest whole answer.
    answer: Option<String>,
}

impl Screen {
    pub fn sent(&mut self, now: f64, m: &Outgoing) {
        if let Outgoing::AnswerCard { id, error: false, .. } = m {
            self.answer = Some(id.clone());
        }
        match m {
            Outgoing::ChoiceCard { id, ttl_ms, .. } | Outgoing::LessonCard { id, ttl_ms, .. } | Outgoing::AmbientCard { id, ttl_ms, .. } => {
                self.choice = Some((id.clone(), now + *ttl_ms as f64));
                self.shown_until = 0.0;
            }
            // An answer that is still arriving: the next piece, or its card, comes within the second.
            Outgoing::CardText { .. } => self.shown_until = self.shown_until.max(now + 1000.0),
            Outgoing::Card { ttl_ms, .. } | Outgoing::AnswerCard { ttl_ms, .. } | Outgoing::Ink { ttl_ms, .. } => self.shown_until = self.shown_until.max(now + *ttl_ms as f64),
            Outgoing::ClearInk => self.shown_until = 0.0,
            Outgoing::DismissChoice { id } => self.answered(id),
            _ => {}
        }
    }

    /// `id` is the newest whole answer.
    pub fn newest_answer(&self, id: &str) -> bool {
        self.answer.as_deref() == Some(id)
    }

    /// The app answered choice card `id` (or it was dismissed): it is gone.
    pub fn answered(&mut self, id: &str) {
        if self.choice.as_ref().is_some_and(|c| c.0 == id) {
            self.choice = None;
        }
    }

    /// The choice card on screen that still waits for an answer.
    pub fn waiting(&self, now: f64) -> Option<&str> {
        self.choice.as_ref().filter(|c| c.1 > now).map(|c| c.0.as_str())
    }

    pub fn free(&self, now: f64) -> bool {
        self.waiting(now).is_none() && !self.reading(now)
    }

    /// An answer, another card without buttons or ink is up.
    pub fn reading(&self, now: f64) -> bool {
        now < self.shown_until
    }

    /// When what is on screen now is over at the latest, for what waits until then.
    pub fn frees_at(&self, now: f64) -> Option<f64> {
        (!self.free(now)).then(|| self.choice.as_ref().map_or(0.0, |c| c.1).max(self.shown_until))
    }
}

impl Jobs {
    /// `path`: the history file (None in tests): read now, written after each finished job.
    pub fn new(path: Option<PathBuf>) -> Jobs {
        let history = path.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse_history(&t)).unwrap_or_default();
        Jobs { jobs: vec![], history, path, eval: false, voice: true, next: 0, pending: None, answer: None, ready: None, cancel: None, offer: None, lesson: false, screen_free: true, for_dot: vec![], claimed: None, waiting: vec![] }
    }

    /// An eval run: no jobs, no speech.
    pub fn set_eval(&mut self, on: bool) {
        self.eval = on;
    }

    /// `voice: off` in `~/Robin/teach.md`: cards only.
    pub fn set_voice(&mut self, on: bool) {
        self.voice = on;
    }

    /// A card the user asked for is on screen and unanswered: one of the jobs' cards or one of `others` ("Forget X?",
    /// "Which project?", a failed model's, the dot's). No unasked card replaces it. Read from the screen, as an id kept
    /// for a card that the app never answered would hold every unasked card back.
    pub fn asked_card_up<const N: usize>(&self, screen: &Screen, now: f64, others: [Option<&str>; N]) -> bool {
        screen.waiting(now).is_some_and(|id| self.owns(id) || others.contains(&Some(id)))
    }

    /// No job starts for the last heavy question after all.
    pub fn drop_answer(&mut self) {
        self.answer = None;
    }

    /// Whether the start card may be a choice card with a Cancel button, and a waiting map's card may show (set by the
    /// caller before `start` and `tick`): not while
    /// a lesson, a task or a demo runs or something is on screen ([`Screen`]).
    pub fn set_screen_free(&mut self, free: bool) {
        self.screen_free = free;
    }

    /// A lesson or tour runs (set by the caller): nothing is said aloud, cards only.
    pub fn set_lesson(&mut self, on: bool) {
        self.lesson = on;
    }

    pub fn owns(&self, id: &str) -> bool {
        [self.ready.as_ref().map(|r| &r.0), self.cancel.as_ref().map(|c| &c.0), self.offer.as_ref().map(|o| &o.0)].into_iter().flatten().any(|c| c == id)
    }

    pub fn running(&self) -> usize {
        self.jobs.len()
    }

    /// Room for one more job.
    pub fn room(&self) -> bool {
        !self.eval && self.jobs.len() < MAX_JOBS
    }

    /// A job that finds no room may wait for it.
    pub fn can_wait(&self) -> bool {
        !self.eval && self.waiting.len() < MAX_WAITING
    }

    /// Jobs that wait for a place.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Job `id` found both places taken: it waits, and says so. Its run starts when [`Jobs::next_waiting`] hands it out.
    pub fn wait(&mut self, now: f64, id: &str, kind: Kind, label: &str) -> Vec<JOut> {
        let label: String = label.chars().take(60).collect();
        self.waiting.push(Waiting { id: id.into(), kind, label: label.clone() });
        vec![
            JOut::Send(Outgoing::Card { text: format!("Both job places are busy. I\u{2019}ll start {label} when one is free."), ttl_ms: CARD_TTL_MS, error: false }),
            JOut::Audit(json!({"t": now, "kind": "jobs", "event": "queued", "job": id, "job_kind": kind.as_str(), "waiting": self.waiting.len()})),
        ]
    }

    /// The job that has waited longest, when there is room for it. Called after every job ended or was cancelled.
    pub fn next_waiting(&mut self) -> Option<String> {
        (self.room() && !self.waiting.is_empty()).then(|| self.waiting.remove(0).id)
    }

    pub fn get(&self, id: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// The ETA for a new job: the median of the last finished ones of that kind and size, else the default.
    pub fn eta(&self, kind: Kind, files: u32) -> f64 {
        let size = size_bucket(kind, files);
        let mut ms: Vec<f64> = self.history.iter().filter(|(k, s, _)| *k == kind && *s == size).map(|h| h.2).collect();
        if ms.is_empty() {
            return default_eta_ms(kind, files);
        }
        ms.sort_by(f64::total_cmp);
        ms[ms.len() / 2]
    }

    /// Why a job of `kind` (for repository `key`) cannot start now, as a card. None: it can.
    pub fn refuse(&self, kind: Kind, key: Option<&str>) -> Option<String> {
        if self.eval {
            return Some("Jobs are off during an eval run.".into());
        }
        if matches!(kind, Kind::Codemap | Kind::Docmap) && key.is_some() && self.jobs.iter().any(|j| j.kind == kind && j.key.as_deref() == key) {
            let what = if kind == Kind::Docmap { "document" } else { "code" };
            return Some(format!("I\u{2019}m already reading that {what}. Say \u{201c}Robin, how\u{2019}s the job going?\u{201d}"));
        }
        (self.jobs.len() >= MAX_JOBS).then(|| format!("I\u{2019}m already running {MAX_JOBS} jobs. Say \u{201c}Robin, how\u{2019}s the job going?\u{201d} or wait for one to finish."))
    }

    fn speak(&mut self, out: &mut Vec<JOut>, text: &str) {
        self.speak_as(out, None, text);
    }

    fn speak_as(&mut self, out: &mut Vec<JOut>, id: Option<String>, text: &str) {
        if self.voice && !self.eval && !self.lesson {
            self.next += 1;
            let id = id.unwrap_or_else(|| format!("jb.s{}", self.next));
            out.push(JOut::Send(Outgoing::Speak { id, text: speech_text(text) }));
        }
    }

    /// Starts tracking job `id` (its run is started by the daemon). `files`: the repository's file count for a code
    /// map (sets the size and the default ETA). Says so aloud and on a card with a Cancel button.
    #[allow(clippy::too_many_arguments)]
    pub fn start(&mut self, now: f64, id: &str, kind: Kind, label: &str, files: u32, then: Then, key: Option<String>) -> Vec<JOut> {
        let mut out = vec![];
        let answer = self.answer.take().filter(|a| now - a.2 < ANSWER_KEEP_MS);
        // With the answer's id: Esc on that answer ends this too.
        let speech = answer.as_ref().map(|a| format!("jb.{}", a.0));
        let dot = self.claimed.take();
        if let Some(why) = self.refuse(kind, key.as_deref()) {
            if let Some(reference) = dot {
                // Its own card says that nothing ran.
                out.push(JOut::Dot { reference, end: DotJob::Refused });
            } else if !self.eval {
                out.push(JOut::Send(Outgoing::Card { text: why, ttl_ms: CARD_TTL_MS, error: true }));
            }
            return out;
        }
        let eta = self.eta(kind, files);
        let label: String = label.chars().take(60).collect();
        self.jobs.push(Job { id: id.into(), kind, label: label.clone(), started: now, eta_ms: eta, steps: 0, state: State::Running, size: size_bucket(kind, files), then, key, half_told: false, late: 0, dot: dot.clone(), news: None });
        let lead = if !kind.read_only() { "I\u{2019}ve started a job" } else { "This needs a deeper look, so I\u{2019}ve started a job" };
        let text = match dot {
            // The dot could have sent or booked something. The user hears that this cannot.
            Some(reference) => {
                out.push(JOut::Dot { reference, end: DotJob::Started });
                format!("Codex is looking into this. It can read and answer. It can\u{2019}t send or book anything. About {} min.", minutes(eta))
            }
            None => format!("{lead}: {label}. About {} min.", minutes(eta)),
        };
        if self.screen_free {
            self.next += 1;
            let cid = format!("jb.c{}", self.next);
            if let Some((old, _)) = self.cancel.replace((cid.clone(), vec![id.to_string()])) {
                out.push(JOut::Send(Outgoing::DismissChoice { id: old }));
            }
            // Click only: a key meant for another app never cancels a job.
            out.push(JOut::Send(Outgoing::LessonCard { id: cid, text: text.clone(), yes: "Cancel job".into(), no: "OK".into(), ttl_ms: STATUS_TTL_MS, keys: false, input: false, options: vec![] }));
        } else {
            // A choice card would replace the card or answer on screen: a plain card instead.
            let card = format!("{text} Say \u{201c}Robin, cancel the job\u{201d} to stop it.");
            out.push(JOut::Send(match answer {
                Some((id, say, _)) => {
                    let text = format!("{say}\n\n{card}");
                    Outgoing::AnswerCard { id, ttl_ms: crate::look::card_ttl(&text), text, error: false }
                }
                None => Outgoing::Card { text: card, ttl_ms: CARD_TTL_MS, error: false },
            }));
        }
        self.speak_as(&mut out, speech, &text);
        out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": "start", "job": id, "job_kind": kind.as_str(), "eta_ms": eta.round(), "running": self.jobs.len()})));
        out
    }

    /// Codex answers a request for the user's dot, read only. What becomes of it comes as [`JOut::Dot`].
    pub fn for_dot(&mut self, now: f64, reference: &str, words: &str) -> Vec<JOut> {
        if !self.room() && !self.can_wait() {
            return vec![JOut::Dot { reference: reference.into(), end: DotJob::Refused }];
        }
        // With both places taken its job waits for one, and so does this claim.
        let wait = if self.room() { ANSWER_KEEP_MS } else { QUEUE_WAIT_MS };
        self.for_dot.push(ForDot { reference: reference.into(), words: words.into(), until: now + wait });
        vec![JOut::StartHeavy { goal: words.into(), kind: Kind::Research }]
    }

    /// A run with `prompt` is about to start: is it the one for the dot?
    pub fn claim(&mut self, prompt: Option<&str>) {
        self.claimed = self.for_dot.iter().position(|d| Some(d.words.as_str()) == prompt).map(|i| self.for_dot.remove(i).reference);
    }

    /// The job reported `steps` events so far.
    pub fn progress(&mut self, id: &str, steps: u32) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.steps = j.steps.max(steps);
        }
    }

    /// Job `id` ended. `busy`: the user started something else meanwhile (a lesson, a task, a demo), so a tour waits
    /// for a click instead of starting, on a card that `tick` shows once nothing else is going on. `why`: a short reason on failure (shown, never logged).
    pub fn finish(&mut self, now: f64, id: &str, ok: bool, why: Option<&str>, busy: bool) -> Vec<JOut> {
        let mut out = vec![];
        let Some(i) = self.jobs.iter().position(|j| j.id == id) else { return out };
        let mut j = self.jobs.remove(i);
        j.state = if ok { State::Done } else { State::Failed };
        let ms = (now - j.started).max(0.0);
        out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": j.state.as_str(), "job": id, "job_kind": j.kind.as_str(), "ms": ms.round(), "eta_ms": j.eta_ms.round(), "ok": ok, "steps": j.steps})));
        if let Some(reference) = j.dot.take() {
            out.push(JOut::Dot { reference, end: if ok { DotJob::Answered } else { DotJob::Failed } });
        }
        if ok {
            self.history.push((j.kind, j.size, ms));
            let same: Vec<usize> = self.history.iter().enumerate().filter(|(_, h)| h.0 == j.kind && h.1 == j.size).map(|(i, _)| i).collect();
            if same.len() > HISTORY_KEEP {
                self.history.remove(same[0]);
            }
            self.save();
        }
        // A cancel card for jobs that all ended has nothing left to cancel.
        if let Some((cid, _)) = self.cancel.take_if(|(_, ids)| !self.jobs.iter().any(|j| ids.contains(&j.id)) && !self.waiting.iter().any(|w| ids.contains(&w.id))) {
            out.push(JOut::Send(Outgoing::DismissChoice { id: cid }));
        }
        match (ok, j.then) {
            (true, then @ Then::Tour { .. }) if busy => {
                // A map made again for the same code is the one to keep.
                if let Some((old, _)) = self.pending.replace((then.clone(), now + READY_RETRY_MS)).filter(|old| old.0 != then) {
                    out.push(JOut::Discard(old));
                }
            }
            (true, then @ Then::Tour { .. }) => out.push(JOut::Continue(then)),
            // A hand-off's answer comes on agents.rs's own card.
            (_, Then::Agents) => {}
            (false, Then::Tour { .. }) => {
                let text = format!("The job {} did not work: {}.", j.label, why.unwrap_or("it stopped"));
                out.push(JOut::Send(Outgoing::Card { text: text.clone(), ttl_ms: CARD_TTL_MS, error: true }));
                self.speak(&mut out, &format!("The job {} did not work.", j.label));
            }
        }
        out
    }

    /// Half way through the ETA a short card says it still runs; past the ETA, a new ETA of at least 3 min, again
    /// each time it runs late, until the daemon's time limit ends the job. `busy`: a lesson or task owns the screen,
    /// so the card is skipped (the news is still there when asked). While something else is on screen it waits, one card
    /// at a time.
    pub fn tick(&mut self, now: f64, busy: bool) -> Vec<JOut> {
        let mut out = vec![];
        let mut say = vec![];
        while let Some(i) = self.for_dot.iter().position(|d| now + 0.5 >= d.until) {
            out.push(JOut::Dot { reference: self.for_dot.remove(i).reference, end: DotJob::Refused });
        }
        let mut free = self.screen_free;
        for j in self.jobs.iter_mut() {
            let elapsed = now - j.started;
            if elapsed >= j.eta_ms {
                j.late += 1;
                j.half_told = true;
                let left = (j.eta_ms * 0.5).max(LATE_EVERY_MS);
                j.eta_ms = elapsed + left;
                out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": "late", "job": j.id, "job_kind": j.kind.as_str(), "ms": elapsed.round(), "eta_ms": j.eta_ms.round(), "late": j.late})));
                j.news = (!busy).then_some((true, now));
            } else if !j.half_told && elapsed >= j.eta_ms / 2.0 {
                j.half_told = true;
                j.news = (!busy).then_some((false, now));
            }
            let Some((late, at)) = &mut j.news else { continue };
            if busy || !free {
                *at = now + READY_RETRY_MS;
                continue;
            }
            let left = j.eta_ms - elapsed;
            let text = if *late {
                format!("{}: taking longer than expected, now about {} min.", capital(&j.label), minutes(left))
            } else {
                format!("Still working on {}: {}.", j.label, left_text(elapsed, left))
            };
            if *late {
                say.push(text.clone());
            }
            out.push(JOut::Send(Outgoing::Card { text, ttl_ms: CARD_TTL_MS, error: false }));
            j.news = None;
            free = false;
        }
        for s in say {
            self.speak(&mut out, &s);
        }
        // A card would end a task that waits for an OK and take a lesson's question away: it waits for a free screen.
        if busy || !self.screen_free || out.iter().any(|o| matches!(o, JOut::Send(_))) {
            if let Some(p) = self.pending.as_mut().filter(|p| now >= p.1) {
                p.1 = now + READY_RETRY_MS;
            }
        } else if let Some((then, _)) = self.pending.take() {
            self.ready_card(then, &mut out);
        }
        out
    }

    fn ready_card(&mut self, then: Then, out: &mut Vec<JOut>) {
        let Then::Tour { name, doc, .. } = &then else { return };
        self.next += 1;
        let cid = format!("jb.r{}", self.next);
        let text = if doc.is_some() { format!("The map of {name} is ready. Start now?") } else { format!("The code map of {name} is ready. Start now?") };
        if let Some((old, before)) = self.ready.replace((cid.clone(), then.clone())) {
            out.push(JOut::Send(Outgoing::DismissChoice { id: old }));
            if before != then {
                out.push(JOut::Discard(before));
            }
        }
        out.push(JOut::Send(Outgoing::AmbientCard { id: cid, text, yes: "Start".into(), no: "Later".into(), ttl_ms: ASK_TTL_MS, keys: false }));
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.jobs
            .iter()
            .map(|j| if !j.half_told { j.started + j.eta_ms / 2.0 } else { j.started + j.eta_ms })
            .chain(self.jobs.iter().filter_map(|j| j.news.map(|n| n.1)))
            .chain(self.pending.as_ref().map(|p| p.1))
            .chain(self.for_dot.iter().map(|d| d.until))
            .reduce(f64::min)
    }

    pub fn status_text(&self, now: f64) -> String {
        if self.jobs.is_empty() && self.waiting.is_empty() {
            return "No jobs are running.".into();
        }
        let waiting: Vec<String> = self.waiting.iter().map(|w| format!("\u{2022} {} \u{b7} waiting for a free place", capital(&w.label))).collect();
        let mut lines = vec![if self.jobs.len() == 1 { "Working on one job:".to_string() } else { format!("Working on {} jobs:", self.jobs.len()) }];
        for j in &self.jobs {
            let elapsed = now - j.started;
            let left = j.eta_ms - elapsed;
            let steps = if j.steps > 0 { format!(" \u{b7} {} steps", j.steps) } else { String::new() };
            lines.push(format!("\u{2022} {} \u{b7} {} so far \u{b7} {}{steps}", capital(&j.label), clock(elapsed), left_text(elapsed, left)));
        }
        lines.extend(waiting);
        lines.join("\n")
    }

    pub fn on_hook(&mut self, now: f64, h: &Hook) -> Vec<JOut> {
        let mut out = vec![];
        if self.eval {
            return out;
        }
        match h {
            Hook::Status => {
                let text = self.status_text(now);
                out.push(JOut::Send(Outgoing::Card { text: text.clone(), ttl_ms: STATUS_TTL_MS, error: false }));
                if let Some(j) = self.jobs.first().cloned() {
                    let more = if self.jobs.len() > 1 { format!(" and {} more", self.jobs.len() - 1) } else { String::new() };
                    self.speak(&mut out, &format!("{}{more}: {}.", capital(&j.label), left_text(now - j.started, j.eta_ms - (now - j.started))));
                }
                out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": "status", "running": self.jobs.len()})));
            }
            Hook::Cancel => {
                if self.jobs.is_empty() && self.waiting.is_empty() {
                    out.push(JOut::Send(Outgoing::Card { text: "No job is running.".into(), ttl_ms: 5000, error: false }));
                    return out;
                }
                self.next += 1;
                let cid = format!("jb.c{}", self.next);
                // The jobs that run, then those that wait: a card has room for 4 buttons.
                let all: Vec<(String, String)> = self.jobs.iter().map(|j| (j.id.clone(), j.label.clone())).chain(self.waiting.iter().map(|w| (w.id.clone(), w.label.clone()))).take(4).collect();
                let ids: Vec<String> = all.iter().map(|a| a.0.clone()).collect();
                // Click only: a key meant for another app never cancels a job.
                let m = if all.len() == 1 {
                    Outgoing::LessonCard { id: cid.clone(), text: format!("Cancel the job: {}?", all[0].1), yes: "Cancel job".into(), no: "Keep".into(), ttl_ms: ASK_TTL_MS, keys: false, input: false, options: vec![] }
                } else {
                    // Two labels can start the same: numbered buttons, the full labels in the text.
                    let options = (1..=all.len()).map(|n| format!("Job {n}")).collect();
                    let list: String = all.iter().enumerate().map(|(i, j)| format!("\nJob {}: {}", i + 1, j.1)).collect();
                    Outgoing::LessonCard { id: cid.clone(), text: format!("Which job should I cancel?{list}"), yes: String::new(), no: "Keep".into(), ttl_ms: ASK_TTL_MS, keys: false, input: false, options }
                };
                if let Some((old, _)) = self.cancel.replace((cid, ids)) {
                    out.push(JOut::Send(Outgoing::DismissChoice { id: old }));
                }
                out.push(JOut::Send(m));
            }
            Hook::Stopped => {
                if !self.jobs.is_empty() {
                    let text = "A job is still running. Say \u{201c}Robin, cancel the job\u{201d} to stop it.";
                    out.push(JOut::Send(Outgoing::Card { text: text.into(), ttl_ms: 5000, error: false }));
                }
            }
        }
        out
    }

    /// A heavy request (Hands or Look). A read-only kind starts at once (docs/JOBS.md): its start card says so, with a
    /// Cancel button. A kind that could write is offered on a click-only card first.
    pub fn heavy(&mut self, now: f64, goal: &str, kind: Kind, why: &str, here: Here) -> Vec<JOut> {
        if self.eval {
            return vec![];
        }
        if !kind.read_only() {
            return self.offer(now, goal, kind, why, here);
        }
        self.answer = match here {
            Here::Look { id, say } if !say.is_empty() => Some((id, say, now)),
            _ => None,
        };
        vec![JOut::StartHeavy { goal: goal.to_string(), kind }, JOut::Audit(json!({"t": now, "kind": "jobs", "event": "auto_start", "job_kind": kind.as_str()}))]
    }

    /// Offers a heavy job on a click-only card.
    fn offer(&mut self, now: f64, goal: &str, kind: Kind, why: &str, here: Here) -> Vec<JOut> {
        let mut out = vec![];
        if self.eval {
            return out;
        }
        self.next += 1;
        let cid = format!("jb.o{}", self.next);
        let why = why.trim().trim_end_matches('.');
        let text = if why.is_empty() {
            "This needs a deeper look than I can give on screen. Start a background job?".to_string()
        } else {
            format!("This needs a deeper look ({}). Start a background job?", why.chars().take(120).collect::<String>())
        };
        if let Some((old, ..)) = self.offer.replace((cid.clone(), goal.to_string(), kind, here)) {
            out.push(JOut::Send(Outgoing::DismissChoice { id: old }));
        }
        out.push(JOut::Send(Outgoing::LessonCard { id: cid, text, yes: String::new(), no: "Cancel".into(), ttl_ms: ASK_TTL_MS, keys: false, input: false, options: vec!["Start job".into(), "Do it here".into()] }));
        out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": "offer", "job_kind": kind.as_str()})));
        out
    }

    pub fn on_choice(&mut self, now: f64, id: &str, ok: bool, option: Option<usize>) -> Vec<JOut> {
        let mut out = vec![];
        if self.ready.as_ref().is_some_and(|r| r.0 == id) {
            let (_, then) = self.ready.take().unwrap();
            out.push(if ok { JOut::Continue(then) } else { JOut::Discard(then) });
            return out;
        }
        if self.offer.as_ref().is_some_and(|o| o.0 == id) {
            let (_, goal, kind, here) = self.offer.take().unwrap();
            match option.filter(|_| ok) {
                Some(0) => out.push(JOut::StartHeavy { goal, kind }),
                Some(1) => out.push(JOut::DoHere(here)),
                _ => {}
            }
            out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": "offer_answer", "option": option.filter(|_| ok)})));
            return out;
        }
        if self.cancel.as_ref().is_some_and(|c| c.0 == id) {
            let (_, ids) = self.cancel.take().unwrap();
            let pick = match (ok, option, ids.len()) {
                (true, None, 1) => ids.first().cloned(),
                (true, Some(i), _) => ids.get(i).cloned(),
                _ => None,
            };
            let Some(pick) = pick else { return out };
            // One that has not started: it only leaves the line. Nothing ran, so nothing is left to undo.
            if let Some(w) = self.waiting.iter().position(|w| w.id == pick).map(|i| self.waiting.remove(i)) {
                out.push(JOut::Kill { id: w.id.clone() });
                out.push(JOut::Send(Outgoing::Card { text: format!("Cancelled the job: {}.", w.label), ttl_ms: 5000, error: false }));
                out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": State::Cancelled.as_str(), "job": w.id, "job_kind": w.kind.as_str(), "ms": 0, "eta_ms": 0, "ok": false})));
                return out;
            }
            let Some(i) = self.jobs.iter().position(|j| j.id == pick) else {
                out.push(JOut::Send(Outgoing::Card { text: "That job already finished.".into(), ttl_ms: 5000, error: false }));
                return out;
            };
            let j = self.jobs.remove(i);
            out.push(JOut::Kill { id: j.id.clone() });
            out.extend(j.dot.map(|reference| JOut::Dot { reference, end: DotJob::Cancelled }));
            out.push(JOut::Send(Outgoing::Card { text: format!("Cancelled the job: {}.", j.label), ttl_ms: 5000, error: false }));
            out.push(JOut::Audit(json!({"t": now, "kind": "jobs", "event": State::Cancelled.as_str(), "job": j.id, "job_kind": j.kind.as_str(), "ms": (now - j.started).max(0.0).round(), "eta_ms": j.eta_ms.round(), "ok": false})));
        }
        out
    }

    /// The daemon is going away: every run is killed with it.
    pub fn ids(&self) -> Vec<String> {
        self.jobs.iter().map(|j| j.id.clone()).collect()
    }

    fn save(&self) {
        let Some(p) = &self.path else { return };
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let v: Vec<Value> = self.history.iter().map(|(k, s, ms)| json!({"kind": k.as_str(), "size": s, "ms": ms.round()})).collect();
        let Some(dir) = p.parent() else { return };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let tmp = p.with_extension("json.tmp");
        let ok = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| std::io::Write::write_all(&mut f, Value::Array(v).to_string().as_bytes()))
            .and_then(|_| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)))
            .and_then(|_| std::fs::rename(&tmp, p));
        if ok.is_err() {
            eprintln!("robind: jobs history not saved");
        }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn parse_history(text: &str) -> Vec<(Kind, u8, f64)> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(text) else { return vec![] };
    a.iter()
        .filter_map(|v| {
            let k = v["kind"].as_str()?;
            let k = [Kind::Message, Kind::Write].into_iter().find(|m| m.as_str() == k).or_else(|| Kind::parse(k))?;
            let s = v["size"].as_u64().filter(|s| *s <= 3)? as u8;
            let ms = v["ms"].as_f64().filter(|m| m.is_finite() && *m > 0.0 && *m < 86_400_000.0)?;
            Some((k, s, ms))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(o: &[JOut]) -> Vec<String> {
        o.iter()
            .filter_map(|x| match x {
                JOut::Send(Outgoing::Card { text, .. } | Outgoing::AnswerCard { text, .. } | Outgoing::AmbientCard { text, .. } | Outgoing::LessonCard { text, .. }) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn spoken(o: &[JOut]) -> Vec<String> {
        o.iter().filter_map(|x| if let JOut::Send(Outgoing::Speak { text, .. }) = x { Some(text.clone()) } else { None }).collect()
    }

    fn card_id(o: &[JOut]) -> String {
        o.iter()
            .find_map(|x| match x {
                JOut::Send(Outgoing::AmbientCard { id, .. } | Outgoing::LessonCard { id, .. }) => Some(id.clone()),
                _ => None,
            })
            .expect("a card")
    }

    fn tour() -> Then {
        Then::Tour { root: "/r/robin".into(), name: "robin".into(), doc: None }
    }

    #[test]
    fn a_message_job_says_what_it_is_keeps_its_eta_and_is_never_a_models_choice() {
        let mut j = Jobs::new(None);
        let o = j.start(0.0, "m1", Kind::Message, "messaging Claude", 0, Then::Agents, None);
        assert_eq!(cards(&o), ["I\u{2019}ve started a job: messaging Claude. About 2 min."]);
        assert_eq!(parse_history(r#"[{"kind":"message","size":0,"ms":5000}]"#), vec![(Kind::Message, 0, 5000.0)]);
        // A heavy request names its kind with `parse`: a job that can edit files is not one of them.
        assert_eq!(Kind::parse("message"), None);
    }

    #[test]
    fn phrases() {
        assert_eq!(hook("hows the job going"), Some(Hook::Status));
        assert_eq!(hook("what are you working on"), Some(Hook::Status));
        assert_eq!(hook("status"), Some(Hook::Status));
        assert_eq!(hook("cancel the job"), Some(Hook::Cancel));
        assert_eq!(hook("please stop the job"), Some(Hook::Cancel));
        assert_eq!(hook("cancel"), None);
        assert_eq!(hook("how long will it take"), Some(Hook::Status));
        assert_eq!(hook("stop the research"), Some(Hook::Cancel));
        assert_eq!(hook("whats the weather"), None);
    }

    #[test]
    fn eta_defaults_then_learns_the_median_by_kind_and_size() {
        let mut j = Jobs::new(None);
        assert_eq!(j.eta(Kind::Codemap, 0), 90_000.0);
        assert_eq!(j.eta(Kind::Codemap, 400), 150_000.0);
        assert_eq!(j.eta(Kind::Codemap, 100_000), 600_000.0, "capped at 10 min");
        for (i, ms) in [100_000.0, 300_000.0, 200_000.0].iter().enumerate() {
            let id = format!("cm{i}");
            j.start(0.0, &id, Kind::Codemap, "reading the robin code", 400, Then::Agents, None);
            j.finish(*ms, &id, true, None, false);
        }
        assert_eq!(j.eta(Kind::Codemap, 450), 200_000.0, "median of the same bucket");
        assert_eq!(j.eta(Kind::Codemap, 50), 90_000.0 + 7_500.0, "another bucket keeps the default");
        assert_eq!(j.eta(Kind::Handoff, 0), 120_000.0);
        // A failed job teaches nothing.
        j.start(0.0, "x", Kind::Handoff, "asking ChatGPT", 0, Then::Agents, None);
        j.finish(10.0, "x", false, Some("no"), false);
        assert_eq!(j.eta(Kind::Handoff, 0), 120_000.0);
    }

    #[test]
    fn document_jobs_have_their_own_eta_ready_card_and_one_map_per_document() {
        let mut j = Jobs::new(None);
        assert_eq!(j.eta(Kind::Docmap, 0), 60_000.0);
        assert_eq!(j.eta(Kind::Docmap, 600), 120_000.0, "60 s plus 10 s per 100 lines");
        assert_eq!(j.eta(Kind::Docmap, 100_000), 300_000.0, "capped at 5 min");
        assert_eq!(j.eta(Kind::Docask, 600), 58_000.0);
        assert_eq!(j.eta(Kind::Docask, 100_000), 120_000.0, "capped at 2 min");
        assert_eq!((size_bucket(Kind::Docmap, 250), size_bucket(Kind::Docmap, 600), size_bucket(Kind::Docask, 5000)), (0, 1, 2));
        assert_eq!(Kind::parse(Kind::Docmap.as_str()), Some(Kind::Docmap));
        assert_eq!(Kind::parse(Kind::Docask.as_str()), Some(Kind::Docask));
        let doc = Then::Tour { root: "/h/Robin/docs".into(), name: "alfredx rcm handover".into(), doc: Some("alfredx-rcm-handover.txt".into()) };
        let o = j.start(0.0, "dm1", Kind::Docmap, "reading alfredx rcm handover", 400, doc.clone(), Some("/h/Robin/docs/alfredx-rcm-handover.txt".into()));
        assert_eq!(cards(&o), vec!["This needs a deeper look, so I\u{2019}ve started a job: reading alfredx rcm handover. About 2 min."]);
        let o = j.start(1.0, "dm2", Kind::Docmap, "reading alfredx rcm handover", 400, doc.clone(), Some("/h/Robin/docs/alfredx-rcm-handover.txt".into()));
        assert_eq!(cards(&o), vec!["I\u{2019}m already reading that document. Say \u{201c}Robin, how\u{2019}s the job going?\u{201d}"]);
        j.finish(10.0, "dm1", true, None, true);
        let o = j.tick(11.0, false);
        assert_eq!(cards(&o), vec!["The map of alfredx rcm handover is ready. Start now?"]);
        assert_eq!(j.on_choice(20.0, &card_id(&o), true, None), vec![JOut::Continue(doc)]);
    }

    #[test]
    fn history_persists_durations_only_in_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = history_path(d.path());
        let mut j = Jobs::new(Some(p.clone()));
        j.start(0.0, "cm1", Kind::Codemap, "reading the secret-project code", 10, tour(), Some("k".into()));
        j.finish(80_000.0, "cm1", true, None, false);
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!([{"kind": "codemap", "size": 0, "ms": 80000.0}]));
        assert!(!text.contains("secret") && !text.contains("/r/robin"));
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Jobs::new(Some(p)).eta(Kind::Codemap, 10), 80_000.0, "read back at start");
    }

    #[test]
    fn start_says_so_on_a_card_and_aloud_with_the_eta() {
        let mut j = Jobs::new(None);
        let o = j.start(0.0, "cm1", Kind::Codemap, "reading Robin's code", 400, tour(), Some("k".into()));
        assert_eq!(cards(&o), vec!["This needs a deeper look, so I\u{2019}ve started a job: reading Robin's code. About 3 min."]);
        assert_eq!(spoken(&o), vec!["This needs a deeper look, so I\u{2019}ve started a job: reading my code. About 3 min."]);
        let rec = o.iter().find_map(|x| if let JOut::Audit(v) = x { Some(v.clone()) } else { None }).unwrap();
        assert_eq!((rec["kind"].as_str(), rec["event"].as_str(), rec["job_kind"].as_str()), (Some("jobs"), Some("start"), Some("codemap")));
        assert!(!rec.to_string().contains("reading"), "no label in records");
        j.set_voice(false);
        assert!(spoken(&j.start(0.0, "h1", Kind::Handoff, "asking ChatGPT", 0, Then::Agents, None)).is_empty(), "voice: off");
    }

    #[test]
    fn at_most_two_jobs_and_one_codemap_per_repo() {
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 10, tour(), Some("robin".into()));
        let o = j.start(1.0, "cm2", Kind::Codemap, "reading robin", 10, tour(), Some("robin".into()));
        assert!(cards(&o)[0].starts_with("I\u{2019}m already reading that code"), "{o:?}");
        assert_eq!(j.running(), 1);
        j.start(2.0, "cm3", Kind::Codemap, "reading notchling", 10, tour(), Some("notchling".into()));
        assert!(!j.room());
        let o = j.start(3.0, "h1", Kind::Handoff, "asking ChatGPT", 0, Then::Agents, None);
        assert!(cards(&o)[0].contains("already running 2 jobs"));
        assert_eq!(j.running(), 2);
    }

    #[test]
    fn proactive_updates_at_half_time_late_and_done() {
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        assert_eq!(j.next_deadline(), Some(45_000.0));
        assert!(j.tick(44_000.0, false).is_empty());
        let o = j.tick(45_000.0, false);
        assert_eq!(cards(&o), vec!["Still working on reading robin: about 1 min left."]);
        assert!(j.tick(60_000.0, false).is_empty(), "once");
        assert_eq!(j.next_deadline(), Some(90_000.0));
        let o = j.tick(90_000.0, false);
        assert_eq!(cards(&o), vec!["Reading robin: taking longer than expected, now about 3 min."]);
        assert_eq!(spoken(&o).len(), 1);
        assert_eq!(j.get("cm1").unwrap().eta_ms, 270_000.0);
        // A lesson owns the screen: no card, but the ETA still moves.
        let o = j.tick(270_000.0, true);
        assert!(cards(&o).is_empty() && j.get("cm1").unwrap().eta_ms > 270_000.0);
        // Done with nothing else going on: the tour starts.
        let o = j.finish(280_000.0, "cm1", true, None, false);
        assert!(o.contains(&JOut::Continue(tour())));
        let rec = o.iter().find_map(|x| if let JOut::Audit(v) = x { Some(v.clone()) } else { None }).unwrap();
        assert_eq!((rec["event"].as_str(), rec["ms"].as_f64(), rec["ok"].as_bool()), (Some("done"), Some(280_000.0), Some(true)));
        assert_eq!(j.next_deadline(), None);
    }

    #[test]
    fn an_update_waits_for_the_screen_and_comes_once_with_the_time_left_then() {
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        j.set_screen_free(false);
        assert!(cards(&j.tick(45_000.0, false)).is_empty(), "an answer is up");
        assert_eq!(j.next_deadline(), Some(45_000.0 + READY_RETRY_MS));
        j.set_screen_free(true);
        assert_eq!(cards(&j.tick(50_000.0, false)), vec!["Still working on reading robin: about 1 min left."]);
        assert!(j.tick(51_000.0, false).is_empty(), "once");
        // Half-way and late both pass under one long answer: only the late one is news, and is said with its card.
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        j.set_screen_free(false);
        assert!(cards(&j.tick(45_000.0, false)).is_empty());
        let o = j.tick(90_000.0, false);
        assert!(cards(&o).is_empty() && spoken(&o).is_empty(), "{o:?}");
        assert_eq!(j.get("cm1").unwrap().eta_ms, 270_000.0, "the estimate moves at once");
        j.set_screen_free(true);
        let o = j.tick(160_000.0, false);
        assert_eq!((cards(&o), spoken(&o).len()), (vec!["Reading robin: taking longer than expected, now about 2 min.".to_string()], 1));
        assert!(j.tick(161_000.0, false).is_empty());
    }

    #[test]
    fn two_updates_do_not_take_each_others_place() {
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        j.start(0.0, "cm2", Kind::Codemap, "reading notchling", 0, tour(), None);
        let o = j.tick(45_000.0, false);
        assert_eq!(cards(&o), vec!["Still working on reading robin: about 1 min left."]);
        assert_eq!(cards(&j.tick(46_000.0, false)), vec!["Still working on reading notchling: about 1 min left."]);
    }

    #[test]
    fn the_screen_says_when_it_is_free_again() {
        let mut s = Screen::default();
        assert_eq!((s.free(0.0), s.frees_at(0.0)), (true, None));
        s.sent(0.0, &Outgoing::AnswerCard { id: "l1".into(), text: "x".into(), ttl_ms: 8000, error: false });
        let at = s.frees_at(10.0).expect("an answer is up");
        assert!(at >= 8000.0 && !s.free(at - 1.0) && s.free(at) && s.frees_at(at).is_none());
    }

    #[test]
    fn a_map_ready_while_busy_asks_before_the_tour() {
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        // A task waits for an OK or a lesson for an answer: a card now would take its place.
        let o = j.finish(10.0, "cm1", true, None, true);
        assert!(cards(&o).is_empty() && !o.iter().any(|x| matches!(x, JOut::Continue(_))), "{o:?}");
        assert_eq!(j.next_deadline(), Some(1010.0));
        assert!(j.tick(1010.0, true).is_empty());
        assert_eq!(j.next_deadline(), Some(2010.0), "it looks again");
        // The task is over and its last card is still up.
        j.set_screen_free(false);
        assert!(j.tick(2010.0, false).is_empty());
        j.set_screen_free(true);
        let o = j.tick(3010.0, false);
        assert_eq!(cards(&o), vec!["The code map of robin is ready. Start now?"]);
        assert_eq!(j.next_deadline(), None);
        let id = card_id(&o);
        assert!(j.owns(&id));
        assert_eq!(j.on_choice(20.0, &id, true, None), vec![JOut::Continue(tour())]);
        // "Later" (or the card's time running out) runs nothing and lets the map go.
        j.start(30.0, "cm2", Kind::Codemap, "reading robin", 0, tour(), None);
        j.finish(40.0, "cm2", true, None, true);
        let o = j.tick(41.0, false);
        assert_eq!(j.on_choice(50.0, &card_id(&o), false, None), vec![JOut::Discard(tour())]);
        // A failed map says so.
        j.start(60.0, "cm3", Kind::Codemap, "reading robin", 0, tour(), None);
        let o = j.finish(70.0, "cm3", false, Some("the map was not usable"), false);
        assert_eq!(cards(&o), vec!["The job reading robin did not work: the map was not usable."]);
    }

    #[test]
    fn status_lists_elapsed_and_eta_and_cancel_asks_by_click() {
        let mut j = Jobs::new(None);
        assert_eq!(cards(&j.on_hook(0.0, &Hook::Status)), vec!["No jobs are running."]);
        j.start(0.0, "cm1", Kind::Codemap, "reading the robin code", 0, tour(), None);
        j.progress("cm1", 12);
        let o = j.on_hook(30_000.0, &Hook::Status);
        assert_eq!(cards(&o), vec!["Working on one job:\n\u{2022} Reading the robin code \u{b7} 30 s so far \u{b7} about 1 min left \u{b7} 12 steps"]);
        assert_eq!(spoken(&o), vec!["Reading my code: about 1 min left."]);
        let o = j.on_hook(31_000.0, &Hook::Cancel);
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { keys: false, yes, .. }) if yes == "Cancel job")));
        let id = card_id(&o);
        assert!(j.on_choice(32_000.0, &id, false, None).is_empty(), "Keep");
        assert_eq!(j.running(), 1);
        let o = j.on_hook(33_000.0, &Hook::Cancel);
        let o = j.on_choice(34_000.0, &card_id(&o), true, None);
        assert!(o.contains(&JOut::Kill { id: "cm1".into() }));
        assert_eq!(j.running(), 0);
        // Two jobs: pick one.
        j.start(0.0, "a", Kind::Research, "researching vector stores for search", 0, Then::Agents, None);
        j.start(0.0, "b", Kind::Research, "researching vector stores for images", 0, Then::Agents, None);
        let o = j.on_hook(1.0, &Hook::Cancel);
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { options, .. }) if options == &["Job 1", "Job 2"])));
        assert_eq!(cards(&o), vec!["Which job should I cancel?\nJob 1: researching vector stores for search\nJob 2: researching vector stores for images"]);
        let o = j.on_choice(2.0, &card_id(&o), true, Some(1));
        assert!(o.contains(&JOut::Kill { id: "b".into() }));
        assert_eq!(j.ids(), vec!["a".to_string()]);
    }

    #[test]
    fn a_cancel_card_goes_with_its_job_and_a_late_pick_says_so() {
        let dismissed = |o: &[JOut]| o.iter().any(|x| matches!(x, JOut::Send(Outgoing::DismissChoice { .. })));
        let mut j = Jobs::new(None);
        j.start(0.0, "a", Kind::Handoff, "asking ChatGPT", 0, Then::Agents, None);
        let id = card_id(&j.on_hook(1.0, &Hook::Cancel));
        assert!(j.finish(2.0, "a", true, None, false).contains(&JOut::Send(Outgoing::DismissChoice { id: id.clone() })));
        assert!(!j.owns(&id));
        // Of two jobs one ends while the card is up: the other can still be picked, the ended one says so.
        for id in ["b", "c"] {
            j.start(3.0, id, Kind::Handoff, "asking ChatGPT", 0, Then::Agents, None);
        }
        let id = card_id(&j.on_hook(4.0, &Hook::Cancel));
        assert!(!dismissed(&j.finish(5.0, "b", true, None, false)));
        let o = j.on_choice(6.0, &id, true, Some(0));
        assert_eq!(cards(&o), vec!["That job already finished."]);
        assert_eq!(j.ids(), vec!["c".to_string()], "the other job goes on");
    }

    #[test]
    fn a_second_ready_card_takes_the_first_ones_place() {
        let notch = Then::Tour { root: "/r/notchling".into(), name: "notchling".into(), doc: None };
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), Some("robin".into()));
        j.start(0.0, "cm2", Kind::Codemap, "reading notchling", 0, notch.clone(), Some("notchling".into()));
        j.finish(10.0, "cm1", true, None, true);
        let first = card_id(&j.tick(11.0, false));
        j.finish(20.0, "cm2", true, None, true);
        let o = j.tick(21.0, false);
        assert!(o.contains(&JOut::Send(Outgoing::DismissChoice { id: first.clone() })), "{o:?}");
        assert!(o.contains(&JOut::Discard(tour())));
        assert!(!j.owns(&first));
        assert_eq!(j.on_choice(30.0, &card_id(&o), true, None), vec![JOut::Continue(notch.clone())]);
        // Two maps ready while busy: the newer one asks, the older one is let go.
        j.start(40.0, "cm3", Kind::Codemap, "reading robin", 0, tour(), Some("robin".into()));
        j.start(40.0, "cm4", Kind::Codemap, "reading notchling", 0, notch.clone(), Some("notchling".into()));
        j.finish(50.0, "cm3", true, None, true);
        assert!(j.finish(60.0, "cm4", true, None, true).contains(&JOut::Discard(tour())));
        assert_eq!(cards(&j.tick(61.0, false)), vec!["The code map of notchling is ready. Start now?"]);
    }

    #[test]
    fn a_card_the_user_asked_for_counts_until_it_is_answered_or_expires() {
        let ask = |id: &str| Outgoing::LessonCard { id: id.into(), text: "?".into(), yes: String::new(), no: "Cancel".into(), ttl_ms: 1000, keys: false, input: false, options: vec![] };
        let mut j = Jobs::new(None);
        j.start(0.0, "cm1", Kind::Codemap, "reading robin", 0, tour(), None);
        let offer = card_id(&j.offer(0.0, "g", Kind::Research, "", Here::Look { id: "l1".into(), say: "x".into() }));
        j.start(0.0, "cm2", Kind::Codemap, "reading robin", 0, tour(), None);
        j.finish(1.0, "cm2", true, None, true);
        let ready = card_id(&j.tick(2.0, false));
        let cancel = card_id(&j.on_hook(3.0, &Hook::Cancel));
        let others = [Some("cf1"), Some("ex.c1")];
        for id in ["cf1", "ex.c1", &cancel, &offer, &ready] {
            let mut s = Screen::default();
            s.sent(0.0, &ask(id));
            assert!(j.asked_card_up(&s, 10.0, others), "{id}");
            assert!(!j.asked_card_up(&s, 1000.0, others), "{id} expired");
            s.answered(id);
            assert!(!j.asked_card_up(&s, 10.0, others), "{id} answered");
        }
        let mut s = Screen::default();
        s.sent(0.0, &ask("am1"));
        assert!(!j.asked_card_up(&s, 10.0, others), "an unasked card is not one of these");
    }

    #[test]
    fn a_job_started_by_an_answer_keeps_the_answer_on_its_card() {
        let look = || Here::Look { id: "l1".into(), say: "It is a Rust daemon.".into() };
        let mut j = Jobs::new(None);
        j.set_screen_free(false);
        j.heavy(0.0, "what does this do", Kind::Research, "", look());
        let o = j.start(500.0, "r1", Kind::Research, "researching it", 0, Then::Agents, None);
        assert!(cards(&o)[0].starts_with("It is a Rust daemon.\n\nThis needs a deeper look"), "{o:?}");
        assert!(!spoken(&o)[0].contains("daemon"), "Look says it itself");
        // Esc on the answer ends the card and the speech with its id.
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::AnswerCard { id, .. }) if id == "l1")), "{o:?}");
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::Speak { id, .. }) if id == "jb.l1")), "{o:?}");
        // Never on another job's card.
        let o = j.start(600.0, "r2", Kind::Research, "researching more", 0, Then::Agents, None);
        assert!(!cards(&o)[0].contains("daemon"), "{o:?}");
        let mut j = Jobs::new(None);
        j.set_screen_free(false);
        j.heavy(0.0, "what does this do", Kind::Codemap, "", look());
        j.drop_answer();
        let o = j.start(500.0, "r3", Kind::Research, "researching more", 0, Then::Agents, None);
        assert!(!cards(&o)[0].contains("daemon"), "{o:?}");
    }

    #[test]
    fn a_late_job_keeps_its_eta_current_every_3_min_and_says_when_it_is_past_it() {
        let mut j = Jobs::new(None);
        j.start(0.0, "r1", Kind::Research, "researching vector stores", 0, Then::Agents, None);
        j.tick(90_000.0, false);
        // Asked between updates, past the ETA: never "about 1 min left".
        let o = j.on_hook(181_000.0, &Hook::Status);
        assert!(cards(&o)[0].ends_with("3 min 1 s so far \u{b7} running 3 min, past my estimate"), "{o:?}");
        assert_eq!(spoken(&o), vec!["Researching vector stores: running 3 min, past my estimate."]);
        let mut late_at = vec![];
        let mut t = 180_000.0;
        while t < 1_500_000.0 {
            if !cards(&j.tick(t, false)).is_empty() {
                late_at.push(t);
            }
            t += 10_000.0;
        }
        assert!(late_at.len() >= 5, "it goes on past 3 late cards: {late_at:?}");
        assert!(late_at.windows(2).all(|w| w[1] - w[0] >= 180_000.0), "{late_at:?}");
        assert!(j.next_deadline().is_some());
    }

    #[test]
    fn a_read_only_heavy_request_starts_at_once_with_a_cancel_button() {
        let mut j = Jobs::new(None);
        for k in [Kind::Codemap, Kind::Research, Kind::Handoff, Kind::Docmap, Kind::Docask] {
            assert!(k.read_only());
        }
        let o = j.heavy(0.0, "explain how notchling works", Kind::Codemap, "reads a whole repository", Here::Hands { goal: "g".into() });
        assert_eq!(o[0], JOut::StartHeavy { goal: "explain how notchling works".into(), kind: Kind::Codemap });
        assert!(cards(&o).is_empty(), "no offer card");
        // The job's start card says it started and has the Cancel button.
        let o = j.start(1.0, "cm1", Kind::Codemap, "reading the notchling code", 0, tour(), None);
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { yes, keys: false, text, .. }) if yes == "Cancel job" && text.contains("started a job"))));
        assert_eq!(spoken(&o).len(), 1);
        let o = j.on_choice(2.0, &card_id(&o), true, None);
        assert!(o.contains(&JOut::Kill { id: "cm1".into() }));
    }

    #[test]
    fn a_job_starting_over_a_card_or_an_answer_does_not_replace_it() {
        let q = |id: &str| Outgoing::LessonCard { id: id.into(), text: "Why a socket?".into(), yes: String::new(), no: "Stop".into(), ttl_ms: 600_000, keys: false, input: true, options: vec![] };
        let mut s = Screen::default();
        assert!(s.free(0.0));
        // A tour's question card: not free until answered.
        s.sent(0.0, &q("l1.q1"));
        assert!(!s.free(1000.0));
        s.answered("l1.q1");
        assert!(s.free(1000.0));
        // A Look answer: its card and ink until they expire.
        s.sent(2000.0, &Outgoing::Card { text: "It is the Export button.".into(), ttl_ms: 8000, error: false });
        assert!(!s.free(9000.0) && s.free(10_000.0));
        // An answer still arriving, then its card.
        s.sent(10_100.0, &Outgoing::CardText { id: "l1".into(), text: "It is".into() });
        assert!(!s.free(10_200.0));
        s.sent(10_200.0, &Outgoing::AnswerCard { id: "l1".into(), text: "It is here.".into(), ttl_ms: 8000, error: false });
        assert!(!s.free(18_000.0) && s.free(18_200.0));
        // A Hands approval: until dismissed.
        s.sent(11_000.0, &Outgoing::ChoiceCard { id: "h1".into(), text: "Press Send?".into(), yes: "Send".into(), no: "Cancel".into(), ttl_ms: 60_000, options: vec![], click_only: false });
        assert!(!s.free(12_000.0));
        s.sent(13_000.0, &Outgoing::DismissChoice { id: "h1".into() });
        assert!(s.free(13_000.0));
        let mut j = Jobs::new(None);
        j.set_screen_free(false);
        let o = j.start(0.0, "d1", Kind::Docask, "reading rcm for your question", 0, Then::Agents, None);
        assert!(!o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { .. } | Outgoing::ChoiceCard { .. } | Outgoing::DismissChoice { .. }))), "{o:?}");
        assert!(cards(&o)[0].ends_with("Say \u{201c}Robin, cancel the job\u{201d} to stop it."));
        j.set_screen_free(true);
        let o = j.start(1.0, "d2", Kind::Docask, "reading rcm again", 0, Then::Agents, None);
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { yes, .. }) if yes == "Cancel job")));
    }

    #[test]
    fn no_job_speech_while_a_lesson_or_tour_runs() {
        let mut j = Jobs::new(None);
        j.set_lesson(true);
        let o = j.start(0.0, "r1", Kind::Research, "researching vector stores", 0, Then::Agents, None);
        assert_eq!((cards(&o).len(), spoken(&o).len()), (1, 0));
        assert!(spoken(&j.tick(180_000.0, false)).is_empty());
        assert!(spoken(&j.on_hook(181_000.0, &Hook::Status)).is_empty());
        j.set_lesson(false);
        assert_eq!(spoken(&j.on_hook(182_000.0, &Hook::Status)).len(), 1);
    }

    #[test]
    fn heavy_offer_starts_the_job_or_goes_back() {
        let mut j = Jobs::new(None);
        let o = j.offer(0.0, "compare all the vector databases", Kind::Research, "it needs many pages", Here::Hands { goal: "compare".into() });
        assert_eq!(cards(&o), vec!["This needs a deeper look (it needs many pages). Start a background job?"]);
        assert!(o.iter().any(|x| matches!(x, JOut::Send(Outgoing::LessonCard { keys: false, options, no, .. }) if options == &["Start job", "Do it here"] && no == "Cancel")));
        let id = card_id(&o);
        assert_eq!(j.on_choice(1.0, &id, true, Some(0))[0], JOut::StartHeavy { goal: "compare all the vector databases".into(), kind: Kind::Research });
        let o = j.offer(2.0, "g", Kind::Research, "", Here::Look { id: "l1".into(), say: "It is X.".into() });
        assert_eq!(j.on_choice(3.0, &card_id(&o), true, Some(1))[0], JOut::DoHere(Here::Look { id: "l1".into(), say: "It is X.".into() }));
        let o = j.offer(4.0, "g", Kind::Research, "", Here::Look { id: "l1".into(), say: "x".into() });
        assert!(!j.on_choice(5.0, &card_id(&o), false, None).iter().any(|x| matches!(x, JOut::StartHeavy { .. } | JOut::DoHere(_))));
    }

    #[test]
    fn speech_never_says_robin() {
        assert_eq!(speech_text("Robin opened the file for Robin."), "I opened the file for me.");
        assert_eq!(speech_text("This is Robin's engine."), "This is my engine.");
        assert_eq!(speech_text("robin reads it"), "I read it");
        assert_eq!(speech_text("Reading the robin code: about 1 min left."), "Reading my code: about 1 min left.");
        assert_eq!(speech_text("Robin reads the screen, then Robin watches it and Robin is done."), "I read the screen, then I watch it and I am done.");
        assert_eq!(speech_text("Robin tries, Robin has a plan."), "I try, I have a plan.");
        assert!(!speech_text("Ask Robin, then ROBIN answers").to_lowercase().contains("robin"));
        assert_eq!(speech_text("Reading the robin-daemon code in robin_repo."), "Reading my daemon code in my repo.");
        assert_eq!(speech_text("See (Robin-App), then ROBIN_HOME."), "See (my App), then my HOME.");
        assert_eq!(speech_text("the robind binary"), "the robind binary");
        assert_eq!(speech_text("Open robin.app in ~/code/robin/Sources."), "Open my.app in ~/code/my/Sources.");
        assert_eq!(speech_text("Robin2 and\nRobin reads it"), "my and I read it");
        // Any shape of the name in a path or a word, anywhere in a sentence: never said.
        let shapes = [
            "robin", "Robin", "ROBIN", "robins", "Robin's", "robin.app", "Robin.app/Contents", "~/robin", "~/Desktop/open/robin/native",
            "/Users/k/robin/", "robin/Sources", "./robin", "Robin2", "robin3.rs", "robin-daemon", "ROBIN_HOME", "x_robin_y", "(robin)",
            "\"robin\"", "robin:", "robin,", "@robin", "robin@host", "robin.", "C:\\robin\\bin", "a/b/robins/c",
        ];
        for s in shapes {
            for line in [s.to_string(), format!("Open {s} now."), format!("the {s} code"), format!("Ask {s}"), format!("line\n{s} reads")] {
                let said = speech_text(&line);
                assert!(!said.to_lowercase().contains("robin"), "{line:?} -> {said:?}");
            }
        }
    }

    #[test]
    fn eval_mode_runs_no_jobs() {
        let mut j = Jobs::new(None);
        j.set_eval(true);
        assert!(cards(&j.start(0.0, "cm1", Kind::Codemap, "x", 0, tour(), None)).is_empty());
        assert_eq!(j.running(), 0);
        assert!(j.on_hook(0.0, &Hook::Status).is_empty());
        assert!(j.offer(0.0, "g", Kind::Research, "", Here::Look { id: "l1".into(), say: "x".into() }).is_empty());
    }

    #[test]
    fn a_request_for_the_dot_goes_to_codex_and_says_what_codex_cannot_do() {
        let end = |o: &[JOut]| o.iter().filter_map(|o| if let JOut::Dot { reference, end } = o { Some((reference.clone(), *end)) } else { None }).collect::<Vec<_>>();
        let mut j = Jobs::new(None);
        assert_eq!(j.for_dot(0.0, "R-7K2Q", "book a table"), [JOut::StartHeavy { goal: "book a table".into(), kind: Kind::Research }]);
        // Another question starts first.
        j.claim(Some("why is the sky blue"));
        assert!(end(&j.start(0.0, "a", Kind::Research, "asking Codex", 0, Then::Agents, None)).is_empty());
        j.claim(Some("book a table"));
        let o = j.start(0.0, "b", Kind::Research, "asking Codex", 0, Then::Agents, None);
        assert_eq!(end(&o), [("R-7K2Q".into(), DotJob::Started)]);
        assert!(cards(&o)[0].contains("It can read and answer. It can\u{2019}t send or book anything."), "{o:?}");
        assert!(end(&j.finish(1.0, "a", true, None, false)).is_empty());
        assert_eq!(end(&j.finish(1.0, "b", true, None, false)), [("R-7K2Q".into(), DotJob::Answered)]);

        for (id, last) in [("c", DotJob::Failed), ("d", DotJob::Cancelled)] {
            j.for_dot(2.0, id, "book a table");
            j.claim(Some("book a table"));
            let o = j.start(2.0, id, Kind::Research, "asking Codex", 0, Then::Agents, None);
            let cid = o.iter().find_map(|o| if let JOut::Send(Outgoing::LessonCard { id, .. }) = o { Some(id.clone()) } else { None }).unwrap();
            let o = if last == DotJob::Failed { j.finish(3.0, id, false, None, false) } else { j.on_choice(3.0, &cid, true, None) };
            assert_eq!(end(&o), [(id.to_string(), last)]);
        }

        // No run came of it, or there is no room: the request is told, so that it does not wait for ever.
        j.for_dot(10.0, "R-2222", "book a table");
        assert_eq!(j.next_deadline(), Some(10.0 + ANSWER_KEEP_MS));
        assert!(end(&j.tick(29_000.0, false)).is_empty());
        assert_eq!(end(&j.tick(10.0 + ANSWER_KEEP_MS, false)), [("R-2222".into(), DotJob::Refused)]);
        for id in ["e", "f"] {
            j.start(40_000.0, id, Kind::Research, "asking Codex", 0, Then::Agents, None);
        }
        // Both places are taken: it waits for one, for 15 minutes, and is told then if none came free.
        assert_eq!(j.for_dot(40_000.0, "R-3333", "book a table"), [JOut::StartHeavy { goal: "book a table".into(), kind: Kind::Research }]);
        assert!(end(&j.tick(40_000.0 + ANSWER_KEEP_MS + 1.0, false)).is_empty(), "still waiting after the time a free place keeps it");
        assert_eq!(end(&j.tick(40_000.0 + QUEUE_WAIT_MS, false)), [("R-3333".into(), DotJob::Refused)]);
        // The line is full: now it is refused at once.
        for n in 0..MAX_WAITING {
            j.wait(41_000.0, &format!("w{n}"), Kind::Research, "asking Codex");
        }
        assert_eq!(j.for_dot(42_000.0, "R-4444", "book a table"), [JOut::Dot { reference: "R-4444".into(), end: DotJob::Refused }]);
    }

    #[test]
    fn a_third_job_waits_in_order_and_starts_when_a_place_is_free() {
        let mut j = Jobs::new(None);
        j.start(0.0, "a", Kind::Research, "asking ChatGPT", 0, Then::Agents, None);
        j.start(0.0, "b", Kind::Message, "messaging Codex", 0, Then::Agents, None);
        assert!(!j.room() && j.can_wait() && j.next_waiting().is_none());
        let o = j.wait(1.0, "c", Kind::Handoff, "asking Claude about the build");
        assert_eq!(cards(&o), ["Both job places are busy. I\u{2019}ll start asking Claude about the build when one is free."]);
        assert!(o.iter().any(|x| matches!(x, JOut::Audit(v) if v["event"] == "queued" && v["job_kind"] == "handoff" && v.get("label").is_none())), "ids and kinds only: {o:?}");
        j.wait(2.0, "d", Kind::Write, "changing billing in a copy");
        assert_eq!(j.waiting(), 2);
        assert!(j.status_text(3.0).contains("Asking Claude about the build \u{b7} waiting for a free place") && j.status_text(3.0).contains("Working on 2 jobs"));
        // No place yet: nobody starts. One place: the one that waited longest, once.
        assert_eq!(j.next_waiting(), None);
        j.finish(10.0, "a", true, None, false);
        assert_eq!(j.next_waiting().as_deref(), Some("c"));
        // The daemon starts the returned job synchronously before asking for the next one.
        j.start(11.0, "c", Kind::Handoff, "asking Claude about the build", 0, Then::Agents, None);
        assert_eq!(j.next_waiting(), None, "c is running and d must still wait");
        j.finish(12.0, "b", true, None, false);
        assert_eq!(j.next_waiting().as_deref(), Some("d"));
        assert_eq!(j.waiting(), 0);
        // At most 4 wait.
        let mut k = Jobs::new(None);
        for id in ["a", "b"] {
            k.start(0.0, id, Kind::Research, "asking ChatGPT", 0, Then::Agents, None);
        }
        for n in 0..MAX_WAITING {
            assert!(k.can_wait(), "{n}");
            k.wait(1.0, &format!("w{n}"), Kind::Research, "asking ChatGPT");
        }
        assert!(!k.can_wait());
    }

    #[test]
    fn a_waiting_job_is_cancelled_by_the_same_words_and_never_runs() {
        let mut j = Jobs::new(None);
        j.start(0.0, "a", Kind::Research, "asking ChatGPT", 0, Then::Agents, None);
        j.start(0.0, "b", Kind::Research, "asking Codex", 0, Then::Agents, None);
        j.wait(1.0, "c", Kind::Handoff, "asking Claude");
        let o = j.on_hook(2.0, &Hook::Cancel);
        let cid = card_id(&o);
        let text = o.iter().find_map(|x| if let JOut::Send(Outgoing::LessonCard { text, options, .. }) = x { Some((text.clone(), options.clone())) } else { None }).unwrap();
        assert!(text.0.contains("Job 3: asking Claude") && text.1.len() == 3, "{text:?}");
        let o = j.on_choice(3.0, &cid, true, Some(2));
        assert!(o.iter().any(|x| matches!(x, JOut::Kill { id } if id == "c")) && cards(&o) == ["Cancelled the job: asking Claude."], "{o:?}");
        assert_eq!(j.waiting(), 0);
        j.finish(4.0, "a", true, None, false);
        assert_eq!(j.next_waiting(), None, "it never starts");
        // Only a waiting job: the words still find it.
        let mut w = Jobs::new(None);
        w.wait(0.0, "x", Kind::Write, "changing billing in a copy");
        assert!(w.status_text(1.0).contains("waiting for a free place"));
        assert!(!cards(&w.on_hook(1.0, &Hook::Cancel)).iter().any(|c| c == "No job is running."));
        // An eval run queues nothing.
        let mut e = Jobs::new(None);
        e.set_eval(true);
        assert!(!e.can_wait());
    }

    #[test]
    fn a_write_job_is_not_a_models_choice_has_its_own_eta_and_history() {
        assert_eq!(Kind::parse("write"), None, "a job that edits files needs its card");
        assert!(!Kind::Write.read_only());
        let mut j = Jobs::new(None);
        assert_eq!(j.eta(Kind::Write, 0), 600_000.0);
        assert_eq!(parse_history(r#"[{"kind":"write","size":0,"ms":7000},{"kind":"nonsense","size":0,"ms":1}]"#), vec![(Kind::Write, 0, 7000.0)]);
        let o = j.start(0.0, "w1", Kind::Write, "changing billing in a copy", 0, Then::Agents, None);
        assert_eq!(cards(&o), ["I\u{2019}ve started a job: changing billing in a copy. About 10 min."]);
    }
}
