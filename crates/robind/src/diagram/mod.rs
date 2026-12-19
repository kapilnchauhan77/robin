//! P0: talk, and a diagram grows on a board the user can see.
//!
//! Off until "Robin, start a diagram". Then every utterance without the wake word goes, as text, to one warm
//! `claude -p` session (the user's subscription), which answers with graph ops (graph.rs). Each op is applied the
//! moment its line is complete and the graph is pushed to the board page (board.rs), which lays it out and draws it
//! with Excalidraw and acknowledges each drawn revision. The text goes only to the model session: the audit log gets
//! word counts and timings. Every change is saved to ~/Robin/boards/<date-time>.excalidraw.
pub mod board;
pub mod graph;
pub mod session;
pub mod trigger;

use crate::apps::normalize;
use crate::attention::find_wake;
use crate::audit;
use crate::engine::Out;
use crate::ipc::{Outgoing, PresenceState, Transcript};
use board::{Board, BoardEvent};
use graph::{parse_line, Graph, Op};
use serde_json::{json, Value};
use session::{Event, LineBuf, Problem, Session};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
pub use trigger::DiagramCmd;

/// Drawing ends after this long without speech.
pub const IDLE_END_MS: f64 = 10.0 * 60.0 * 1000.0;
const SAVE_DEBOUNCE_MS: f64 = 1000.0;
const TURN_TIMEOUT_MS: f64 = 20_000.0;
const WARM_TIMEOUT_MS: f64 = 45_000.0;
/// How long a finished turn's audit record waits for the page to report the drawing.
const DRAWN_WAIT_MS: f64 = 4000.0;
const SAVED_LABEL_MS: f64 = 2500.0;
/// No page connected this long after the board was opened: say where it is.
const PAGE_WAIT_MS: f64 = 5000.0;
/// A session answers this many turns, then a fresh one (seeded with the graph) takes over.
pub const ROTATE_TURNS: u32 = 12;
/// The next session starts warming this many turns in, so it is ready by ROTATE_TURNS.
pub const PREWARM_TURNS: u32 = 10;
const MAX_FAILURES: u32 = 3;
const RECENT_PIECES: usize = 4;

pub const DRAWING_LABEL: &str = "Drawing…";

/// ROBIN_DIAGRAM_DEBUG=1 prints what is heard and sent to stderr. For tests only: the text is never logged otherwise.
fn debug_text() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ROBIN_DIAGRAM_DEBUG").is_ok_and(|v| v == "1"))
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

pub enum DgIn {
    Cmd(DiagramCmd),
    /// Every transcript message. `robin`: the engine acted on this utterance (a normal Robin command).
    Transcript { t: Transcript, robin: bool },
    Shutdown,
}

pub struct Config {
    pub claude: Option<PathBuf>,
    pub model: String,
    pub boards_dir: PathBuf,
    pub assets: Option<PathBuf>,
    /// Print the board URL instead of opening it in the default browser (tests).
    pub no_open: bool,
}

impl Config {
    pub fn from_env() -> Config {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        Config {
            claude: session::find_claude(),
            model: std::env::var("ROBIN_DIAGRAM_MODEL").unwrap_or_else(|_| "haiku".into()),
            boards_dir: std::env::var_os("ROBIN_BOARDS_DIR").map(PathBuf::from).unwrap_or_else(|| home.join("Robin/boards")),
            assets: board::find_assets(),
            no_open: std::env::var("ROBIN_BOARD_NO_OPEN").is_ok_and(|v| v == "1"),
        }
    }
}

pub struct Handle {
    pub tx: UnboundedSender<DgIn>,
    /// True while drawing: the presence mark stays on "Drawing…" instead of going idle.
    pub active: Arc<AtomicBool>,
    pub task: JoinHandle<()>,
}

pub fn spawn(cfg: Config, out: UnboundedSender<Out>) -> Handle {
    let (tx, rx) = mpsc::unbounded_channel();
    let active = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(run(cfg, rx, out, active.clone()));
    Handle { tx, active, task }
}

// ---------------------------------------------------------------------------------------------------------------
// What was heard -> pieces of text for the model
//
// Ears sends the final text about 0.4 s after the speaker stops. Sending earlier, at the pause, saves about 0.15 s
// but splits an utterance into two model turns, and the second waits for the first: measured on talk.wav, that
// was slower. ROBIN_DIAGRAM_PIECES picks how text goes to the model:
// - final (default): the whole utterance once, when its final text comes (or after 1.5 s of quiet without one).
// - continue: at each pause, the words not sent yet (at least 4), then the rest at the end, as "…rest". If the
//   recogniser rewrote a word already sent (a cut-off "S" becoming "S3"), the piece starts at that word.
// - complete: one early piece at the first pause, then the whole sentence again as "Complete: …".

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    pub speech_end: Option<f64>,
    pub words: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PieceMode {
    Continue,
    Complete,
    /// Nothing at the pause: the whole utterance when its final text comes.
    #[default]
    Final,
}

impl PieceMode {
    pub fn from_env() -> PieceMode {
        match std::env::var("ROBIN_DIAGRAM_PIECES").as_deref() {
            Ok("complete") => PieceMode::Complete,
            Ok("continue") => PieceMode::Continue,
            _ => PieceMode::Final,
        }
    }
}

/// Text at a pause goes once it stood unchanged this long...
pub const COMMIT_STABLE_MS: f64 = 100.0;
/// ...and the speaker has been quiet this long.
pub const COMMIT_QUIET_MS: f64 = 250.0;
/// Fewer new words than this wait for the final text.
pub const MIN_EARLY_WORDS: usize = 4;
/// Without a final, the text so far is sent after this much quiet.
pub const COMMIT_LATE_MS: f64 = 1500.0;

#[derive(Debug)]
struct Heard {
    id: i64,
    text: String,
    last_change: f64,
    speech_end: Option<f64>,
    /// The text already sent, if any.
    sent: Option<String>,
    robin: bool,
    closed: bool,
}

/// Turns transcript messages into pieces. Utterances for Robin (wake word, or a command the engine ran) are never
/// sent.
#[derive(Debug, Default)]
pub struct Tracker {
    pub mode: PieceMode,
    cur: Option<Heard>,
    max_id: Option<i64>,
}

fn norm_words(s: &str) -> Vec<String> {
    normalize(s).split_whitespace().map(str::to_string).collect()
}

fn norm_token(s: &str) -> String {
    normalize(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Fillers that carry nothing to draw. A piece made only of these is not sent: it would hold up the next turn.
const FILLER: &[&str] = &[
    "yeah", "yes", "yep", "no", "nope", "ok", "okay", "right", "sure", "so", "and", "um", "uh", "hmm", "mhm", "cool", "great",
    "exactly", "thanks", "thank", "you", "alright", "well", "oh", "ah", "true", "nice", "anyway", "good",
];

pub fn is_filler(text: &str) -> bool {
    let w = norm_words(text.trim_start_matches("Complete: ").trim_start_matches('…'));
    w.len() <= 3 && w.iter().all(|x| FILLER.contains(&x.as_str()))
}

/// The words of `text` not yet covered by `sent`, as a continuation ("…rest"). Compared word by word, ignoring case
/// and punctuation: if the recogniser rewrote a word already sent, the piece starts at that word.
pub fn continuation(sent: Option<&str>, text: &str) -> Option<String> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    let Some(sent) = sent else {
        return (!toks.is_empty()).then(|| toks.join(" "));
    };
    let old: Vec<String> = sent.split_whitespace().map(norm_token).collect();
    let new: Vec<String> = toks.iter().map(|t| norm_token(t)).collect();
    let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    if same >= new.len() {
        return None;
    }
    Some(format!("…{}", toks[same..].join(" ")))
}

/// The piece for the end of an utterance in `complete` mode. `early`: the early piece already sent, if any.
pub fn final_piece(early: Option<&str>, text: &str) -> Option<String> {
    let t = norm_words(text);
    if t.is_empty() {
        return None;
    }
    match early {
        None => Some(text.trim().to_string()),
        // Nothing beyond what was sent (or the recogniser took words back).
        Some(e) if norm_words(e).starts_with(&t) => None,
        Some(_) => Some(format!("Complete: {}", text.trim())),
    }
}

impl Tracker {
    pub fn new(mode: PieceMode) -> Tracker {
        Tracker { mode, ..Default::default() }
    }

    fn piece(h: &Heard, text: String) -> Option<Piece> {
        if is_filler(&text) {
            return None;
        }
        Some(Piece { words: text.split_whitespace().count(), text, speech_end: h.speech_end })
    }

    /// Words heard and not sent yet.
    fn unsent(mode: PieceMode, h: &Heard) -> usize {
        if mode == PieceMode::Final {
            return 0;
        }
        let n = norm_words(&h.text).len();
        match (mode, &h.sent) {
            (_, None) => n,
            (PieceMode::Continue, Some(s)) => n.saturating_sub(norm_words(s).len()),
            // One early piece only: the rest waits for the end of the utterance.
            (PieceMode::Complete, Some(_)) => 0,
            (PieceMode::Final, _) => unreachable!(),
        }
    }

    fn finish(mode: PieceMode, h: &mut Heard) -> Option<Piece> {
        h.closed = true;
        if h.robin {
            return None;
        }
        let text = match mode {
            PieceMode::Continue | PieceMode::Final => continuation(h.sent.as_deref(), &h.text)?,
            PieceMode::Complete => final_piece(h.sent.as_deref(), &h.text)?,
        };
        Self::piece(h, text)
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript, robin: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        if self.max_id.is_some_and(|m| t.utterance < m) {
            return out;
        }
        self.max_id = Some(t.utterance);
        if self.cur.as_ref().map(|h| h.id) != Some(t.utterance) {
            if let Some(h) = self.cur.as_mut() {
                if !h.closed {
                    out.extend(Self::finish(self.mode, h));
                }
            }
            self.cur = Some(Heard { id: t.utterance, text: String::new(), last_change: now, speech_end: None, sent: None, robin: false, closed: false });
        }
        let h = self.cur.as_mut().unwrap();
        if h.closed {
            return out;
        }
        h.robin |= robin || find_wake(&t.text).is_some();
        if t.text != h.text {
            h.text = t.text.clone();
            h.last_change = now;
            h.speech_end = t.t_speech_end;
        } else if h.speech_end.is_none() {
            h.speech_end = t.t_speech_end;
        }
        if t.is_final {
            h.speech_end = h.speech_end.or(t.t_speech_end);
            out.extend(Self::finish(self.mode, h));
        }
        out
    }

    /// When the current text may be sent.
    pub fn deadline(&self) -> Option<f64> {
        let h = self.cur.as_ref()?;
        if h.closed || h.robin {
            return None;
        }
        let se = h.speech_end?;
        if Self::unsent(self.mode, h) >= MIN_EARLY_WORDS {
            Some((h.last_change + COMMIT_STABLE_MS).max(se + COMMIT_QUIET_MS))
        } else {
            // The rest goes with the final text, or after a long quiet without one.
            Some(se + COMMIT_LATE_MS)
        }
    }

    pub fn tick(&mut self, now: f64) -> Vec<Piece> {
        let Some(d) = self.deadline() else { return Vec::new() };
        if now + 0.5 < d {
            return Vec::new();
        }
        let mode = self.mode;
        let h = self.cur.as_mut().unwrap();
        if Self::unsent(mode, h) >= MIN_EARLY_WORDS {
            let text = match mode {
                PieceMode::Continue | PieceMode::Final => continuation(h.sent.as_deref(), &h.text),
                PieceMode::Complete => Some(h.text.trim().to_string()),
            };
            h.sent = Some(h.text.clone());
            return text.and_then(|t| Self::piece(h, t)).into_iter().collect();
        }
        // Long quiet and no final: the recogniser missed the end. Send what there is and close the utterance.
        Self::finish(mode, h).into_iter().collect()
    }
}
// ---------------------------------------------------------------------------------------------------------------
// Sessions and turns

/// Turn 1 of a session is the warm-up. A new session is wanted after ROTATE_TURNS turns, or sooner when replies
/// got slow: the last two first-token times are both well above the session's early ones.
pub fn is_slow(first_token_ms: &[f64]) -> bool {
    if first_token_ms.len() < 5 {
        return false;
    }
    let mut early: Vec<f64> = first_token_ms[..3].to_vec();
    early.sort_by(f64::total_cmp);
    let base = early[1];
    first_token_ms[first_token_ms.len() - 2..].iter().all(|&x| x > base * 1.5 + 250.0)
}

pub fn wants_new_session(turns: u32, first_token_ms: &[f64]) -> bool {
    turns >= ROTATE_TURNS || is_slow(first_token_ms)
}

pub fn should_prewarm(turns: u32, first_token_ms: &[f64]) -> bool {
    turns >= PREWARM_TURNS || is_slow(first_token_ms)
}

const WARM: &str = r#"(Nobody has spoken yet. Reply {"skip":true}.)"#;
/// A real turn sent before a session is used, so the first turn someone waits for is not its slowest. Its ops are
/// thrown away.
const WARM_TURN: &str = "(Warm-up, not part of the talk: draw this one sentence. These ops are thrown away and never shown, so do not reuse these ids later.)\nHeard: The demo client sends a request to the demo server.";

/// The first message of a replacement session: the diagram so far and the last few things said.
pub fn seed_message(graph: &Graph, recent: &[String]) -> String {
    let talk = if recent.is_empty() { "(none)".to_string() } else { recent.join(" / ") };
    format!(
        "You are taking over a diagram that is already on the board. Keep using these ids.\nDiagram so far: {}\nLast things said: {}\nReply {{\"skip\":true}} now.",
        graph.to_model_json(),
        talk
    )
}

/// The user message for one turn. `graph_note`: the diagram, when it changed since this session was seeded.
pub fn turn_message(pieces: &[Piece], graph_note: Option<&Graph>, user_notes: &[String]) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(g) = graph_note {
        lines.push(format!("(Diagram now: {})", g.to_model_json()));
    }
    for n in user_notes {
        lines.push(format!("({n})"));
    }
    let mut heard: Vec<&str> = Vec::new();
    for p in pieces {
        if let Some(r) = p.text.strip_prefix("Complete: ") {
            if !heard.is_empty() {
                lines.push(format!("Heard: {}", heard.join(" ")));
                heard.clear();
            }
            lines.push(format!("Complete: {r}"));
        } else {
            heard.push(&p.text);
        }
    }
    if !heard.is_empty() {
        lines.push(format!("Heard: {}", heard.join(" ")));
    }
    lines.join("\n")
}

struct Slot {
    s: Session,
    ready: bool,
    init_ok: bool,
    started: f64,
    turns: u32,
    first_token_ms: Vec<f64>,
    seed_rev: u64,
    /// Warm-up turns still to run before the session takes real turns.
    warm_left: u8,
    /// The first message, sent once `initialize` reported the user's subscription.
    first: Option<String>,
}

#[derive(Debug)]
struct Turn {
    sid: u64,
    n: u32,
    sent: f64,
    speech_end: Option<f64>,
    pieces: Vec<Piece>,
    first_token: Option<f64>,
    first_op: Option<f64>,
    first_rev: Option<u64>,
    ops: u32,
    changed: u32,
    bad_lines: u32,
    done: Option<f64>,
    drawn: Option<f64>,
    failed: Option<&'static str>,
}

fn ms(a: Option<f64>, b: Option<f64>) -> Value {
    audit::diff(a, b)
}

impl Turn {
    fn record(&self, now: f64) -> Value {
        json!({
            "t": now, "kind": "diagram_turn", "session": self.sid, "turn": self.n, "speech_end": self.speech_end,
            "pieces": self.pieces.len(), "words": self.pieces.iter().map(|p| p.words).sum::<usize>(),
            "ops": self.ops, "changed": self.changed, "skipped": self.failed.is_none() && self.changed == 0,
            "bad_lines": self.bad_lines, "error": self.failed,
            "ms": {
                "speech_end_to_sent": ms(self.speech_end, Some(self.sent)),
                "speech_end_to_first_token": ms(self.speech_end, self.first_token),
                "speech_end_to_first_op": ms(self.speech_end, self.first_op),
                "speech_end_to_drawn": ms(self.speech_end, self.drawn),
                "sent_to_first_token": ms(Some(self.sent), self.first_token),
            }
        })
    }
}

struct Active {
    started: f64,
    graph: Graph,
    tracker: Tracker,
    queue: Vec<Piece>,
    cur: Option<Slot>,
    next: Option<Slot>,
    turn: Option<Turn>,
    drawing: Vec<Turn>,
    last_speech: f64,
    recent: VecDeque<String>,
    /// What the user changed on the board since the last turn, for the model.
    notes: Vec<String>,
    lines: LineBuf,
    /// The board page, and when to check that one is open.
    url: String,
    page_check_at: Option<f64>,
    failures: u32,
    turns: u32,
    skipped: u32,
    sessions: u32,
}

/// Keeps the board file current. Outlives a drawing: edits made on the page after "stop drawing" are saved too.
/// The file is built and written on its own thread, in order, so a big scene never stalls the controller.
#[derive(Default)]
struct Saver {
    file: Option<PathBuf>,
    scene: Option<Arc<str>>,
    graph: Value,
    due: Option<f64>,
}

type SaveJob = (PathBuf, Option<Arc<str>>, Value);

impl Saver {
    fn mark(&mut self, now: f64) {
        if self.file.is_some() && self.due.is_none() {
            self.due = Some(now + SAVE_DEBOUNCE_MS);
        }
    }

    fn write(&mut self, to: &std::sync::mpsc::Sender<SaveJob>) {
        self.due = None;
        if let Some(file) = &self.file {
            let _ = to.send((file.clone(), self.scene.clone(), self.graph.clone()));
        }
    }
}

fn save_doc(file: &std::path::Path, scene: Option<&str>, graph: Value) {
    let mut doc: Value = scene.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| {
        json!({"type": "excalidraw", "version": 2, "source": "robin", "elements": [], "appState": {"viewBackgroundColor": "#ffffff"}, "files": {}})
    });
    if let Some(o) = doc.as_object_mut() {
        o.insert("robin".into(), json!({ "graph": graph }));
    }
    if let Err(e) = write_private(file, doc.to_string().as_bytes()) {
        eprintln!("robind: board save failed: {e}");
    }
}

/// Write then rename: a crash leaves the old file or the new one, never half of one.
fn write_private(file: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = file.with_extension("excalidraw.tmp");
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data)?;
    drop(f);
    std::fs::rename(&tmp, file)
}

/// A new board file in `dir` (which must exist): the date and time, with -2, -3... if that name is taken.
fn new_board_file(dir: &std::path::Path, taken: Option<&std::path::Path>) -> PathBuf {
    let base = stamp();
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{base}.excalidraw") } else { format!("{base}-{n}.excalidraw") }))
        .find(|p| !p.exists() && Some(p.as_path()) != taken)
        .unwrap()
}

/// Local date and time for file names: 2026-12-19-143205.
fn stamp() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    // SAFETY: localtime_r writes into the struct we pass; both pointers are valid for the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02}-{:02}{:02}{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

struct Ctl {
    cfg: Config,
    out: UnboundedSender<Out>,
    active: Arc<AtomicBool>,
    sess_tx: UnboundedSender<(u64, Event)>,
    board_tx: mpsc::Sender<BoardEvent>,
    board: Option<Board>,
    st: Option<Active>,
    save: Saver,
    saver: std::sync::mpsc::Sender<SaveJob>,
    opened_tx: UnboundedSender<(String, bool)>,
    next_sid: u64,
    idle_at: Option<f64>,
    cwd: PathBuf,
}

async fn run(cfg: Config, mut rx: UnboundedReceiver<DgIn>, out: UnboundedSender<Out>, active: Arc<AtomicBool>) {
    let (sess_tx, mut sess_rx) = mpsc::unbounded_channel();
    let (board_tx, mut board_rx) = mpsc::channel(board::EVENTS_QUEUE);
    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel();
    let (saver, jobs) = std::sync::mpsc::channel::<SaveJob>();
    let writer = std::thread::spawn(move || {
        for (file, scene, graph) in jobs {
            save_doc(&file, scene.as_deref(), graph);
        }
    });
    let cwd = std::env::temp_dir().join("robin-diagram");
    let mut c = Ctl {
        cfg,
        out,
        active,
        sess_tx,
        board_tx,
        board: None,
        st: None,
        save: Saver::default(),
        saver,
        opened_tx,
        next_sid: 0,
        idle_at: None,
        cwd,
    };
    loop {
        let sleep = c.deadline().map(|d| Duration::from_secs_f64(((d - now_ms()).max(0.0)) / 1000.0)).unwrap_or(Duration::from_secs(3600));
        tokio::select! {
            m = rx.recv() => match m {
                Some(DgIn::Cmd(DiagramCmd::Start)) => c.start().await,
                Some(DgIn::Cmd(DiagramCmd::Stop)) => c.stop("asked", None),
                Some(DgIn::Transcript { t, robin }) => c.on_transcript(&t, robin).await,
                Some(DgIn::Shutdown) | None => {
                    c.stop("shutdown", None);
                    if c.save.due.is_some() { c.save.write(&c.saver); }
                    break;
                }
            },
            Some((sid, ev)) = sess_rx.recv() => c.on_session(sid, ev).await,
            Some(ev) = board_rx.recv() => c.on_board(ev),
            Some((url, ok)) = opened_rx.recv() => c.on_opened(&url, ok),
            _ = tokio::time::sleep(sleep) => c.tick().await,
        }
    }
    // Let the last save finish.
    drop(c);
    let _ = tokio::task::spawn_blocking(move || writer.join()).await;
}

impl Ctl {
    fn send(&self, o: Out) {
        let _ = self.out.send(o);
    }
    fn presence(&self, state: PresenceState, label: Option<&str>) {
        self.send(Out::Send(Outgoing::Presence { state, label: label.map(str::to_string) }));
    }
    fn audit(&self, v: Value) {
        self.send(Out::Audit(v));
    }

    fn deadline(&self) -> Option<f64> {
        let mut d: Option<f64> = None;
        let mut min = |x: Option<f64>| {
            if let Some(x) = x {
                d = Some(d.map_or(x, |c: f64| c.min(x)));
            }
        };
        min(self.save.due);
        min(self.idle_at);
        if let Some(st) = &self.st {
            min(st.page_check_at);
            min(st.tracker.deadline());
            min(Some(st.last_speech + IDLE_END_MS));
            min(st.turn.as_ref().map(|t| t.sent + TURN_TIMEOUT_MS));
            for t in &st.drawing {
                min(t.done.map(|d| d + DRAWN_WAIT_MS));
            }
            for s in [&st.cur, &st.next].into_iter().flatten() {
                if !s.ready {
                    min(Some(s.started + WARM_TIMEOUT_MS));
                }
            }
        }
        d
    }

    async fn spawn_session(&mut self, first: &str, seed_rev: u64) -> Option<Slot> {
        let claude = self.cfg.claude.clone()?;
        self.next_sid += 1;
        let _ = std::fs::create_dir_all(&self.cwd);
        match Session::spawn(self.next_sid, &claude, &self.cfg.model, &self.cwd, self.sess_tx.clone()) {
            Ok(s) => {
                let mut slot = Slot {
                    s,
                    ready: false,
                    init_ok: false,
                    started: now_ms(),
                    turns: 0,
                    first_token_ms: Vec::new(),
                    seed_rev,
                    warm_left: 1,
                    first: Some(first.to_string()),
                };
                // Nothing billed until `initialize` says which account the CLI would use.
                if let Err(e) = slot.s.initialize().await {
                    eprintln!("robind: diagram session write failed: {e}");
                    slot.s.kill();
                    return None;
                }
                if let Some(st) = self.st.as_mut() {
                    st.sessions += 1;
                }
                Some(slot)
            }
            Err(e) => {
                eprintln!("robind: could not start claude: {e}");
                None
            }
        }
    }

    async fn start(&mut self) {
        let now = now_ms();
        if let Some(st) = self.st.as_mut() {
            // Already drawing. If the page was closed, open it again.
            let url = st.url.clone();
            let closed = self.board.as_ref().is_some_and(|b| b.page_count() == 0);
            if closed {
                st.page_check_at = Some(now + PAGE_WAIT_MS);
            }
            self.presence(PresenceState::Listening, None);
            self.presence(PresenceState::Done, Some(DRAWING_LABEL));
            if closed {
                self.open_board(&url);
            }
            return;
        }
        if self.cfg.claude.is_none() {
            self.fail_start("claude_cli_missing", "Claude CLI not found");
            return;
        }
        let Some(assets) = self.cfg.assets.clone() else {
            self.fail_start("board_files_missing", "Board files missing");
            return;
        };
        if self.board.is_none() {
            match Board::start(assets, self.board_tx.clone()).await {
                Ok(b) => self.board = Some(b),
                Err(e) => {
                    eprintln!("robind: board server failed: {e}");
                    self.fail_start("board_server", "Board failed to start");
                    return;
                }
            }
        }
        let dir = match std::fs::create_dir_all(&self.cfg.boards_dir).and_then(|_| std::fs::canonicalize(&self.cfg.boards_dir)) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("robind: boards folder {}: {e}", self.cfg.boards_dir.display());
                self.fail_start("boards_dir", "Cannot save boards");
                return;
            }
        };
        let url = self.board.as_ref().unwrap().reset();
        if self.save.due.is_some() {
            self.save.write(&self.saver);
        }
        let file = new_board_file(&dir, self.save.file.as_deref());
        self.save = Saver { file: Some(file), ..Default::default() };
        self.st = Some(Active {
            started: now,
            graph: Graph::default(),
            tracker: Tracker::new(PieceMode::from_env()),
            queue: Vec::new(),
            cur: None,
            next: None,
            turn: None,
            drawing: Vec::new(),
            last_speech: now,
            recent: VecDeque::new(),
            notes: Vec::new(),
            lines: LineBuf::default(),
            url: url.clone(),
            page_check_at: Some(now + PAGE_WAIT_MS),
            failures: 0,
            turns: 0,
            skipped: 0,
            sessions: 0,
        });
        let slot = self.spawn_session(WARM, 0).await;
        if slot.is_none() {
            self.st = None;
            self.fail_start("claude_start", "Claude did not start");
            return;
        }
        self.st.as_mut().unwrap().cur = slot;
        self.active.store(true, Ordering::SeqCst);
        self.idle_at = None;
        self.push_graph();
        if let Some(b) = &self.board {
            b.broadcast(json!({"type": "status", "text": "Drawing"}).to_string(), false);
        }
        self.open_board(&url);
        self.presence(PresenceState::Drawing, Some(DRAWING_LABEL));
        self.audit(json!({"t": now, "kind": "diagram_start"}));
        self.save.mark(now);
    }

    /// Opens the board in the default browser. robind opens it itself: the app only opens https links.
    fn open_board(&self, url: &str) {
        if self.cfg.no_open {
            eprintln!("robind: board {url}");
            return;
        }
        let (url, tx) = (url.to_string(), self.opened_tx.clone());
        tokio::spawn(async move {
            let ok = tokio::process::Command::new("/usr/bin/open")
                .arg(&url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await
                .is_ok_and(|s| s.success());
            let _ = tx.send((url, ok));
        });
    }

    fn on_opened(&mut self, url: &str, ok: bool) {
        let Some(st) = self.st.as_mut() else { return };
        if url != st.url || ok {
            return;
        }
        eprintln!("robind: could not open the board");
        st.page_check_at = None;
        self.audit(json!({"t": now_ms(), "kind": "diagram_error", "error": "board_open"}));
        self.presence(PresenceState::Error, Some(&format!("Open the board: {url}")));
    }

    fn fail_start(&mut self, code: &str, label: &str) {
        let now = now_ms();
        self.audit(json!({"t": now, "kind": "diagram_error", "error": code}));
        self.presence(PresenceState::Error, Some(label));
        self.idle_at = Some(now + SAVED_LABEL_MS);
    }

    /// Ends the drawing: sessions stop, the board is saved, the pill says so.
    fn stop(&mut self, reason: &str, error: Option<&str>) {
        let Some(mut st) = self.st.take() else { return };
        let now = now_ms();
        self.active.store(false, Ordering::SeqCst);
        if let Some(mut t) = st.turn.take() {
            t.failed = Some("stopped");
            st.drawing.push(t);
        }
        for t in st.drawing.drain(..) {
            self.audit(t.record(now));
        }
        for s in [st.cur.take(), st.next.take()].into_iter().flatten() {
            s.s.kill();
        }
        self.save.graph = st.graph.to_json();
        self.save.write(&self.saver);
        if let Some(b) = &self.board {
            b.broadcast(json!({"type": "status", "text": "Saved"}).to_string(), false);
        }
        self.audit(json!({
            "t": now, "kind": "diagram_end", "reason": reason, "error": error,
            "turns": st.turns, "skipped": st.skipped, "sessions": st.sessions,
            "nodes": st.graph.nodes.len(), "edges": st.graph.edges.len(), "groups": st.graph.groups.len(),
            "ms_total": audit::diff(Some(st.started), Some(now)),
        }));
        match error {
            Some(e) => self.presence(PresenceState::Error, Some(e)),
            None => self.presence(PresenceState::Done, Some("Diagram saved")),
        }
        self.idle_at = Some(now + SAVED_LABEL_MS);
    }

    fn push_graph(&mut self) {
        let Some(st) = &self.st else { return };
        self.save.graph = st.graph.to_json();
        if let Some(b) = &self.board {
            b.broadcast(json!({"type": "graph", "rev": st.graph.rev, "graph": self.save.graph}).to_string(), true);
        }
    }

    async fn on_transcript(&mut self, t: &Transcript, robin: bool) {
        let now = now_ms();
        let Some(st) = self.st.as_mut() else { return };
        if !t.text.trim().is_empty() {
            st.last_speech = now;
        }
        if debug_text() {
            eprintln!("robind: [debug] heard u{} final={} quiet={:?} {:?}", t.utterance, t.is_final, t.t_speech_end.map(|x| (now - x).round()), t.text);
        }
        let pieces = st.tracker.on_transcript(now, t, robin);
        self.enqueue(pieces).await;
    }

    async fn enqueue(&mut self, pieces: Vec<Piece>) {
        let Some(st) = self.st.as_mut() else { return };
        for p in pieces {
            st.recent.push_back(p.text.clone());
            while st.recent.len() > RECENT_PIECES {
                st.recent.pop_front();
            }
            st.queue.push(p);
        }
        self.send_next().await;
    }

    /// Sends the queued pieces as one turn when no turn is running and a session is ready.
    async fn send_next(&mut self) {
        let Some(st) = self.st.as_mut() else { return };
        if st.turn.is_some() || st.queue.is_empty() {
            return;
        }
        // Swap to the pre-warmed session between turns.
        let swap = st.next.as_ref().is_some_and(|n| n.ready)
            && st.cur.as_ref().is_none_or(|c| !c.ready || wants_new_session(c.turns, &c.first_token_ms));
        if swap {
            if let Some(old) = st.cur.take() {
                old.s.kill();
            }
            st.cur = st.next.take();
        }
        let Some(cur) = st.cur.as_mut() else { return };
        if !cur.ready {
            return;
        }
        let pieces = std::mem::take(&mut st.queue);
        let note = (st.graph.rev != cur.seed_rev).then_some(&st.graph);
        let notes = std::mem::take(&mut st.notes);
        let text = turn_message(&pieces, note, &notes);
        if debug_text() {
            eprintln!("robind: [debug] send {:?}", text.chars().take(300).collect::<String>());
        }
        cur.seed_rev = st.graph.rev;
        let now = now_ms();
        cur.turns += 1;
        st.turns += 1;
        st.lines = LineBuf::default();
        st.turn = Some(Turn {
            sid: cur.s.id,
            n: cur.turns,
            sent: now,
            speech_end: pieces.first().and_then(|p| p.speech_end),
            pieces,
            first_token: None,
            first_op: None,
            first_rev: None,
            ops: 0,
            changed: 0,
            bad_lines: 0,
            done: None,
            drawn: None,
            failed: None,
        });
        if let Err(e) = cur.s.send(&text).await {
            eprintln!("robind: diagram session write failed: {e}");
            Box::pin(self.session_failed(now, "write")).await;
        }
    }

    async fn on_session(&mut self, sid: u64, ev: Event) {
        let now = now_ms();
        let Some(st) = self.st.as_mut() else { return };
        let is_cur = st.cur.as_ref().is_some_and(|s| s.s.id == sid);
        let is_next = st.next.as_ref().is_some_and(|s| s.s.id == sid);
        if !is_cur && !is_next {
            return;
        }
        let slot = if is_cur { st.cur.as_mut().unwrap() } else { st.next.as_mut().unwrap() };
        match ev {
            Event::Init { api_key_source } => {
                if api_key_source != "none" {
                    // Refuse to run on an API key: drawing must use the user's subscription.
                    eprintln!("robind: claude reports apiKeySource={api_key_source}; refusing");
                    self.stop("api_key", Some("Claude must use your subscription"));
                    return;
                }
                slot.init_ok = true;
            }
            Event::Delta(text) => {
                if !slot.ready || !is_cur {
                    return;
                }
                let Some(turn) = st.turn.as_mut() else { return };
                if turn.sid != sid {
                    return;
                }
                if turn.first_token.is_none() {
                    turn.first_token = Some(now);
                }
                if debug_text() {
                    eprint!("{text}");
                }
                let lines = st.lines.push(&text);
                for l in lines {
                    self.on_line(now, &l);
                }
            }
            Event::ApiError(_) => {}
            Event::Account(a) => match a.check() {
                Ok(()) => {
                    if let Some(first) = slot.first.take() {
                        if let Err(e) = slot.s.send(&first).await {
                            eprintln!("robind: diagram session write failed: {e}");
                        }
                    }
                }
                Err(p) => {
                    eprintln!("robind: claude account not usable ({}): refusing", if p.is_some() { "signed out" } else { "API key or other provider" });
                    match p {
                        Some(p) => self.stop("sign_in", Some(p.label())),
                        None => self.stop("api_key", Some("Claude must use your subscription")),
                    }
                }
            },
            Event::Result { is_error, problem } => {
                if let Some(p) = problem {
                    // Logged out or over the limit: no retry fixes it, the user has to.
                    eprintln!("robind: claude error: {p:?}");
                    self.stop(if p == Problem::SignIn { "sign_in" } else { "limit" }, Some(p.label()));
                    return;
                }
                if !slot.ready {
                    if !slot.init_ok {
                        self.stop("no_init", Some("Claude did not start"));
                        return;
                    }
                    if is_error {
                        eprintln!("robind: diagram session {sid} failed its warm-up");
                        if is_next {
                            if let Some(n) = st.next.take() {
                                n.s.kill();
                            }
                        } else {
                            self.session_failed(now, "warm_error").await;
                        }
                        return;
                    }
                    if slot.warm_left > 0 {
                        slot.warm_left -= 1;
                        if let Err(e) = slot.s.send(WARM_TURN).await {
                            eprintln!("robind: diagram session write failed: {e}");
                        }
                        return;
                    }
                    slot.ready = true;
                    eprintln!("robind: diagram session {sid} ready in {:.0} ms", now - slot.started);
                    self.send_next().await;
                    return;
                }
                if !is_cur {
                    return;
                }
                if is_error {
                    // Retried on a fresh session; failures count up until a clean turn.
                    self.session_failed(now, "model_error").await;
                    return;
                }
                if let Some(last) = st.lines.finish() {
                    self.on_line(now, &last);
                }
                let st = self.st.as_mut().unwrap();
                let Some(mut turn) = st.turn.take() else { return };
                turn.done = Some(now);
                let cur = st.cur.as_mut().unwrap();
                // The session knows its own ops: only changes made elsewhere need a "Diagram now" note.
                cur.seed_rev = st.graph.rev;
                if let Some(ft) = turn.first_token {
                    cur.first_token_ms.push(ft - turn.sent);
                }
                if turn.changed == 0 {
                    st.skipped += u32::from(turn.failed.is_none());
                }
                st.failures = 0;
                st.drawing.push(turn);
                let prewarm = st.next.is_none() && should_prewarm(cur.turns, &cur.first_token_ms);
                if prewarm {
                    let recent: Vec<String> = st.recent.iter().cloned().collect();
                    let seed = seed_message(&st.graph, &recent);
                    let rev = st.graph.rev;
                    let slot = self.spawn_session(&seed, rev).await;
                    if let Some(st) = self.st.as_mut() {
                        st.next = slot;
                    }
                }
                self.flush_turns(now);
                self.send_next().await;
            }
            Event::Exited => {
                if is_next {
                    st.next = None;
                    return;
                }
                self.session_failed(now, "exited").await;
            }
        }
    }

    /// The current session died or hung: its turn is retried once on a fresh session seeded with the graph.
    async fn session_failed(&mut self, now: f64, why: &'static str) {
        let Some(st) = self.st.as_mut() else { return };
        if let Some(old) = st.cur.take() {
            old.s.kill();
        }
        st.failures += 1;
        if let Some(mut t) = st.turn.take() {
            t.failed = Some(why);
            t.done = Some(now);
            let mut retry = t.pieces.clone();
            retry.append(&mut st.queue);
            st.queue = retry;
            st.drawing.push(t);
        }
        if st.failures >= MAX_FAILURES {
            self.stop("failed", Some("Drawing stopped: Claude failed"));
            return;
        }
        if st.next.is_some() {
            st.cur = st.next.take();
        } else {
            let recent: Vec<String> = st.recent.iter().cloned().collect();
            let seed = seed_message(&st.graph, &recent);
            let rev = st.graph.rev;
            let slot = self.spawn_session(&seed, rev).await;
            if slot.is_none() {
                self.stop("claude_start", Some("Claude did not start"));
                return;
            }
            if let Some(st) = self.st.as_mut() {
                st.cur = slot;
            }
        }
        self.flush_turns(now);
        self.send_next().await;
    }

    fn on_line(&mut self, now: f64, line: &str) {
        let Some(st) = self.st.as_mut() else { return };
        let Some(turn) = st.turn.as_mut() else { return };
        let op = match parse_line(line) {
            None => return,
            Some(Err(_)) => {
                turn.bad_lines += 1;
                return;
            }
            Some(Ok(op)) => op,
        };
        if op == Op::Skip {
            return;
        }
        turn.ops += 1;
        match st.graph.apply(&op) {
            Ok(true) => {
                turn.changed += 1;
                if turn.first_op.is_none() {
                    turn.first_op = Some(now);
                    turn.first_rev = Some(st.graph.rev);
                }
                self.push_graph();
                self.save.mark(now);
            }
            Ok(false) => {}
            Err(_) => turn.bad_lines += 1,
        }
    }

    fn on_board(&mut self, ev: BoardEvent) {
        let now = now_ms();
        match ev {
            BoardEvent::Drawn { rev, t } => {
                if let Some(st) = self.st.as_mut() {
                    for turn in st.drawing.iter_mut().chain(st.turn.as_mut()) {
                        if turn.drawn.is_none() && turn.first_rev.is_some_and(|r| r <= rev) {
                            turn.drawn = Some(t);
                        }
                    }
                }
                self.flush_turns(now);
            }
            BoardEvent::Scene(s) => {
                self.save.scene = Some(s.into());
                self.save.mark(now);
            }
            BoardEvent::Edit(e) => {
                let Some(st) = self.st.as_mut() else { return };
                let rev = st.graph.rev;
                if let Some(note) = st.graph.user_edit(&e) {
                    st.notes.push(note);
                }
                if st.graph.rev != rev {
                    // The board redraws around the change; the model's view of the graph is only updated by notes.
                    if let Some(c) = st.cur.as_mut() {
                        if c.seed_rev == rev {
                            c.seed_rev = st.graph.rev;
                        }
                    }
                    self.push_graph();
                    self.save.mark(now);
                }
            }
        }
    }

    /// Writes the audit records of finished turns once drawn (or after DRAWN_WAIT_MS).
    fn flush_turns(&mut self, now: f64) {
        let Some(st) = self.st.as_mut() else { return };
        let (ready, keep): (Vec<Turn>, Vec<Turn>) = std::mem::take(&mut st.drawing).into_iter().partition(|t| {
            t.first_rev.is_none() || t.drawn.is_some() || t.done.is_some_and(|d| now + 0.5 >= d + DRAWN_WAIT_MS)
        });
        st.drawing = keep;
        for t in ready {
            eprintln!(
                "robind: diagram turn s{}#{} ops={} changed={} first_op={} drawn={}",
                t.sid,
                t.n,
                t.ops,
                t.changed,
                ms(t.speech_end, t.first_op),
                ms(t.speech_end, t.drawn)
            );
            self.audit(t.record(now));
        }
    }

    async fn tick(&mut self) {
        let now = now_ms();
        if self.save.due.is_some_and(|d| now + 0.5 >= d) {
            self.save.write(&self.saver);
        }
        if self.idle_at.is_some_and(|t| now + 0.5 >= t) {
            self.idle_at = None;
            if self.st.is_none() {
                self.presence(PresenceState::Idle, None);
            }
        }
        let Some(st) = self.st.as_mut() else { return };
        if now >= st.last_speech + IDLE_END_MS {
            self.stop("idle", None);
            return;
        }
        if st.page_check_at.is_some_and(|t| now + 0.5 >= t) {
            st.page_check_at = None;
            if self.board.as_ref().is_some_and(|b| b.page_count() == 0) {
                let url = st.url.clone();
                eprintln!("robind: no board page connected");
                self.audit(json!({"t": now, "kind": "diagram_error", "error": "no_page"}));
                self.presence(PresenceState::Error, Some(&format!("Open the board: {url}")));
            }
        }
        let Some(st) = self.st.as_mut() else { return };
        let pieces = st.tracker.tick(now);
        if !pieces.is_empty() {
            self.enqueue(pieces).await;
        }
        let Some(st) = self.st.as_mut() else { return };
        if st.turn.as_ref().is_some_and(|t| now >= t.sent + TURN_TIMEOUT_MS) {
            self.session_failed(now, "timeout").await;
            return;
        }
        let warm_stuck = |s: &Option<Slot>| s.as_ref().is_some_and(|s| !s.ready && now >= s.started + WARM_TIMEOUT_MS);
        if warm_stuck(&st.next) {
            if let Some(n) = st.next.take() {
                n.s.kill();
            }
        }
        if warm_stuck(&st.cur) {
            self.session_failed(now, "warm_timeout").await;
            return;
        }
        self.flush_turns(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(u: i64, text: &str, fin: bool, se: Option<f64>) -> Transcript {
        Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: 0.0 }
    }

    #[test]
    fn board_files_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("robin-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = new_board_file(&dir, None);
        std::fs::write(&a, "x").unwrap();
        let b = new_board_file(&dir, None);
        assert_ne!(a, b);
        // a name already picked but not yet written is taken too
        assert_ne!(new_board_file(&dir, Some(&b)), b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn final_pieces() {
        assert_eq!(final_piece(None, "We have an API."), Some("We have an API.".into()));
        assert_eq!(final_piece(Some("We have an API"), "We have an API."), None);
        assert_eq!(final_piece(Some("We have an API and a"), "We have an API"), None);
        assert_eq!(final_piece(Some("stores files in an S"), "stores files in an S3 bucket."), Some("Complete: stores files in an S3 bucket.".into()));
        assert_eq!(final_piece(Some("the mobile laptop talks"), "The mobile app talks."), Some("Complete: The mobile app talks.".into()));
        assert_eq!(final_piece(None, "  "), None);
    }

    #[test]
    fn fillers() {
        assert!(is_filler("Yeah."));
        assert!(is_filler("Okay, sure."));
        assert!(is_filler("Thank you."));
        assert!(!is_filler("Yeah, add a cache."));
        assert!(!is_filler("A cache."));
    }

    #[test]
    fn continuations() {
        assert_eq!(continuation(None, "We have an API."), Some("We have an API.".into()));
        assert_eq!(continuation(Some("We have an API"), "We have an API."), None);
        assert_eq!(continuation(Some("We have an API and a"), "We have an API"), None);
        assert_eq!(continuation(Some("We have an API"), "We have an API and a database."), Some("…and a database.".into()));
        // the cut-off word was rewritten: the piece starts there
        assert_eq!(continuation(Some("stores files in an S"), "stores files in an S3 bucket."), Some("…S3 bucket.".into()));
        assert_eq!(continuation(Some("the mobile laptop talks"), "The mobile app talks to the API."), Some("…app talks to the API.".into()));
        assert_eq!(continuation(None, "  "), None);
    }

    #[test]
    fn continue_mode_sends_only_new_words() {
        let mut k = Tracker::new(PieceMode::Continue);
        k.on_transcript(0.0, &tr(1, "The web app calls the", false, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(COMMIT_QUIET_MS));
        assert_eq!(k.tick(COMMIT_QUIET_MS)[0].text, "The web app calls the");
        // the speaker goes on after a pause: the new words go at the next pause
        k.on_transcript(1000.0, &tr(1, "The web app calls the API and the API writes to", false, None), false);
        assert_eq!(k.deadline(), None); // talking
        k.on_transcript(1500.0, &tr(1, "The web app calls the API and the API writes to", false, Some(1400.0)), false);
        assert_eq!(k.deadline(), Some(1650.0));
        assert_eq!(k.tick(1650.0)[0].text, "…API and the API writes to");
        // a short tail waits for the final, which sends only that tail
        k.on_transcript(2000.0, &tr(1, "The web app calls the API and the API writes to Postgres", false, Some(1900.0)), false);
        assert_eq!(k.deadline(), Some(1900.0 + COMMIT_LATE_MS));
        let p = k.on_transcript(2600.0, &tr(1, "The web app calls the API, and the API writes to Postgres.", true, Some(1900.0)), false);
        assert_eq!(p[0].text, "…Postgres.");
        assert_eq!(p[0].speech_end, Some(1900.0));
    }

    #[test]
    fn final_mode_sends_once_per_utterance() {
        let mut k = Tracker::new(PieceMode::Final);
        k.on_transcript(0.0, &tr(1, "The web app calls the API", false, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(COMMIT_LATE_MS));
        assert!(k.tick(COMMIT_QUIET_MS).is_empty());
        let p = k.on_transcript(400.0, &tr(1, "The web app calls the API.", true, Some(0.0)), false);
        assert_eq!(p[0].text, "The web app calls the API.");
        assert_eq!(k.deadline(), None);
    }

    #[test]
    fn early_piece_at_the_pause_then_complete_sentence() {
        let mut k = Tracker::new(PieceMode::Complete);
        assert!(k.on_transcript(0.0, &tr(1, "The web app", false, None), false).is_empty());
        assert_eq!(k.deadline(), None); // still talking
        assert!(k.on_transcript(100.0, &tr(1, "The web app calls the", false, None), false).is_empty());
        // quiet since 150: sendable at max(250+100, 150+250) = 400
        assert!(k.on_transcript(250.0, &tr(1, "The web app calls the", false, Some(150.0)), false).is_empty());
        assert_eq!(k.deadline(), Some(400.0));
        assert!(k.tick(399.0).is_empty());
        let p = k.tick(400.0);
        assert_eq!(p, vec![Piece { text: "The web app calls the".into(), speech_end: Some(150.0), words: 5 }]);
        // only one early piece: later partials wait for the final
        k.on_transcript(600.0, &tr(1, "The web app calls the API", false, Some(150.0)), false);
        assert_eq!(k.deadline(), Some(150.0 + COMMIT_LATE_MS));
        let p = k.on_transcript(900.0, &tr(1, "The web app calls the API over HTTPS.", true, Some(150.0)), false);
        assert_eq!(p[0].text, "Complete: The web app calls the API over HTTPS.");
        // later messages of a closed utterance do nothing
        assert!(k.on_transcript(950.0, &tr(1, "zzz", true, None), false).is_empty());
        assert_eq!(k.deadline(), None);
    }

    #[test]
    fn short_or_unchanged() {
        let mut k = Tracker::new(PieceMode::Continue);
        k.on_transcript(0.0, &tr(1, "Add a Redis cache there.", false, Some(0.0)), false);
        assert_eq!(k.tick(1000.0).len(), 1);
        assert!(k.on_transcript(1100.0, &tr(1, "Add a Redis cache there.", true, Some(0.0)), false).is_empty());
        // a short utterance waits for the final text
        let mut k = Tracker::default();
        k.on_transcript(0.0, &tr(1, "Add a cache.", false, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(COMMIT_LATE_MS));
        assert_eq!(k.on_transcript(800.0, &tr(1, "Add a cache.", true, Some(0.0)), false)[0].text, "Add a cache.");
        // no final at all: sent after the late deadline, once
        let mut k = Tracker::default();
        k.on_transcript(0.0, &tr(1, "Add a cache.", false, Some(0.0)), false);
        assert_eq!(k.tick(COMMIT_LATE_MS).len(), 1);
        assert!(k.tick(COMMIT_LATE_MS * 3.0).is_empty());
        assert!(k.on_transcript(5000.0, &tr(1, "Add a cache.", true, Some(0.0)), false).is_empty());
    }

    #[test]
    fn robin_utterances_never_go_to_the_model() {
        let mut k = Tracker::default();
        k.on_transcript(0.0, &tr(1, "Robin, open Calculator", false, Some(0.0)), false);
        assert_eq!(k.deadline(), None);
        assert!(k.tick(5000.0).is_empty());
        assert!(k.on_transcript(5000.0, &tr(1, "Robin, open Calculator.", true, Some(0.0)), false).is_empty());
        // follow-up command the engine ran (no wake word): flagged by the caller
        assert!(k.on_transcript(6000.0, &tr(2, "Open Notes.", true, Some(5900.0)), true).is_empty());
        // fillers are dropped
        assert!(k.on_transcript(7000.0, &tr(3, "Yeah.", true, Some(6900.0)), false).is_empty());
        // stale utterance ids are ignored
        assert!(k.on_transcript(8000.0, &tr(2, "Late words about the API.", true, None), false).is_empty());
    }

    #[test]
    fn new_utterance_flushes_an_unfinished_one() {
        let mut k = Tracker::default();
        k.on_transcript(0.0, &tr(1, "The queue feeds the workers", false, None), false);
        let p = k.on_transcript(10.0, &tr(2, "and", false, None), false);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text, "The queue feeds the workers");
    }

    #[test]
    fn rotation() {
        assert!(!wants_new_session(11, &[500.0; 11]));
        assert!(wants_new_session(12, &[500.0; 12]));
        assert!(!should_prewarm(9, &[500.0; 9]));
        assert!(should_prewarm(10, &[500.0; 10]));
        // replies got slow: last two well above the early ones
        assert!(is_slow(&[500.0, 520.0, 480.0, 600.0, 1100.0, 1200.0]));
        assert!(!is_slow(&[500.0, 520.0, 480.0, 1200.0, 600.0]));
        assert!(!is_slow(&[500.0, 1200.0, 1300.0]));
        assert!(wants_new_session(5, &[500.0, 520.0, 480.0, 1100.0, 1200.0]));
    }

    #[test]
    fn messages() {
        let mut g = Graph::default();
        g.apply(&Op::Node { id: "api".into(), label: Some("API".into()), kind: None, group: None }).unwrap();
        let s = seed_message(&g, &["we have an API".into()]);
        assert!(s.contains(r#""id":"api""#));
        assert!(s.contains("we have an API"));
        assert!(s.ends_with(r#"Reply {"skip":true} now."#));
        let p = |t: &str| Piece { text: t.into(), speech_end: None, words: 1 };
        assert_eq!(turn_message(&[p("a b"), p("c")], None, &[]), "Heard: a b c");
        assert_eq!(turn_message(&[p("a b"), p("…c")], None, &[]), "Heard: a b …c");
        assert_eq!(turn_message(&[p("a"), p("Complete: x y"), p("c")], None, &[]), "Heard: a\nComplete: x y\nHeard: c");
        assert!(turn_message(&[p("a")], Some(&g), &[]).starts_with("(Diagram now: {"));
        assert_eq!(turn_message(&[p("a")], None, &["The user renamed api to \"Gateway\" on the board.".into()]), "(The user renamed api to \"Gateway\" on the board.)\nHeard: a");
    }

    #[test]
    fn engine_hands_diagram_commands_over() {
        use crate::apps::{AppEntry, AppIndex};
        use crate::engine::Engine;
        let mut e = Engine::new(AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            // an app whose name starts like the trigger must not be opened by it
            AppEntry::new("/Applications/Drawing Board.app".into(), None),
        ]));
        let mut all = e.on_transcript(0.0, &tr(1, "Robin, start drawing", false, Some(0.0)));
        all.extend(e.tick(1000.0));
        assert!(!all.iter().any(|o| matches!(o, Out::Send(Outgoing::Action { .. }) | Out::Diagram(_))), "{all:?}");
        let o = e.on_transcript(1100.0, &tr(1, "Robin, start drawing.", true, Some(0.0)));
        assert!(o.contains(&Out::Diagram(DiagramCmd::Start)));
        assert!(!o.iter().any(|o| matches!(o, Out::Send(Outgoing::Action { .. }))));
        assert!(!o.iter().any(|o| matches!(o, Out::Audit(v) if v["kind"] == "ignored")));
        assert!(e.acted_on(1));
        // talk without the wake word is not a command and not acted on
        let o = e.on_transcript(2000.0, &tr(2, "The web app calls the API.", true, Some(1900.0)));
        assert!(!o.iter().any(|o| matches!(o, Out::Diagram(_))));
        assert!(!e.acted_on(2));
        // normal commands still work while drawing
        let o = e.on_transcript(3000.0, &tr(3, "Robin, open Calculator.", true, Some(2900.0)));
        assert!(o.iter().any(|o| matches!(o, Out::Send(Outgoing::Action { .. }))));
        assert!(e.acted_on(3));
        let o = e.on_transcript(20_000.0, &tr(4, "Robin, stop drawing.", true, Some(19_900.0)));
        assert!(o.contains(&Out::Diagram(DiagramCmd::Stop)));
    }

    #[test]
    fn stamp_shape() {
        let s = stamp();
        assert_eq!(s.len(), 17);
        assert_eq!(&s[4..5], "-");
    }
}
