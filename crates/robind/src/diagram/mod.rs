//! P0: talk, and a diagram grows on a board the user can see.
//!
//! Off until "Robin, start a diagram". Then every utterance without the wake word goes, as text, to one warm
//! `claude -p` session (the user's subscription), which answers with graph ops (graph.rs). Each op is applied the
//! moment its line is complete and the graph is pushed to the board page (board.rs), which lays it out and draws it
//! with Excalidraw and acknowledges each drawn revision. The text goes only to the model session: the audit log gets
//! word counts and timings. Every change is saved to ~/Robin/boards/<date-time>.excalidraw.
pub mod board;
pub mod graph;
mod align;
pub mod phrase;
pub mod point;
pub mod session;
pub mod split;
pub mod trigger;

use crate::apps::normalize;
use crate::attention::{about_person, find_wake, split_wake, talk_before_name, FOLLOW_MS};
use crate::audit;
use crate::brain::Step;
use crate::engine::Out;
use crate::ipc::{Outgoing, PresenceState, Transcript};
use crate::settings::AiStatus;
use board::{Board, BoardEvent};
use point::Names;
use graph::{parse_line, parse_op, Graph, Op};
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
/// A board file that could not be written is tried again after this long.
const SAVE_RETRY_MS: f64 = 10_000.0;
/// No page connected this long after the board was opened: say so.
const PAGE_WAIT_MS: f64 = 5000.0;
/// The same when the page went away while Robin draws. A page that reloads is back sooner.
const PAGE_GONE_MS: f64 = 3000.0;
/// The end of a drawing waits this long for the page to send what it shows.
const PAGE_SAVE_MS: f64 = 1500.0;
const NO_PAGE_LABEL: &str = "No board page. Say “start a diagram”";
/// The same for a lesson's board, which "start a diagram" would close.
const NO_LESSON_PAGE_LABEL: &str = "The board page did not open";
/// "Stop drawing" lets the turn in flight and what is queued finish, for at most this long.
pub const STOP_FINISH_MS: f64 = 5000.0;
pub const STOPPED_LABEL: &str = "Drawing stopped";
/// The page did not send the last changes, so the file does not have them.
const SAVED_PART_LABEL: &str = "Saved without the last changes";
/// A session answers this many turns, then a fresh one (seeded with the graph) takes over.
pub const ROTATE_TURNS: u32 = 12;
/// The next session starts warming this many turns in, so it is ready by ROTATE_TURNS.
pub const PREWARM_TURNS: u32 = 10;
const MAX_FAILURES: u32 = 3;
/// After a drawing session fails (its AI died, hung or refused), new sessions use the other AI for this long, where the
/// role has one.
const CODEX_OFF_MS: f64 = 60_000.0;
/// How often the spare session is looked at while nobody draws: one on an app-server that was replaced keeps the old
/// process alive.
const SPARE_CHECK_MS: f64 = 60_000.0;
/// A spare whose warm-up turn failed is made again after this long: each one is billed.
const SPARE_RETRY_MS: f64 = 600_000.0;
/// One that failed before its turn cost nothing: again after this long, then twice as long each time, up to
/// SPARE_RETRY_MS.
const SPARE_AGAIN_MS: f64 = 5000.0;
/// An older spare is replaced: each one costs a short model turn, also when nobody draws.
const SPARE_MAX_AGE_MS: f64 = 4.0 * 3_600_000.0;
/// A spare still warming up after this long may be stuck. A start opens its own session then.
const SPARE_WARM_MS: f64 = 6000.0;
/// Without Claude, a new drawing waits this long for a Codex that is still starting, and tries it again this often.
const CODEX_WAIT_MS: f64 = 20_000.0;
const CODEX_AGAIN_MS: f64 = 1000.0;
const RECENT_PIECES: usize = 4;

pub const DRAWING_LABEL: &str = "Drawing… (say “stop drawing” to end)";
/// While Codex, the only AI that can draw, starts again.
const WAITING_LABEL: &str = "Waiting for Codex…";
/// The resting label once three turns in a row drew nothing on an empty board: the user should know it listens.
pub const HINT_LABEL: &str = "Say what to draw, or “stop drawing”";
/// How long "Drew 3 shapes" / "Nothing to draw yet" stays before the resting label comes back.
const TURN_LABEL_MS: f64 = 2500.0;
/// Turns that drew nothing on an empty board before the hint shows.
const HINT_AFTER_TURNS: u32 = 3;

/// ROBIN_DIAGRAM_DEBUG=1 prints what is heard and sent to stderr. For tests only: the text is never logged otherwise.
fn debug_text() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("ROBIN_DIAGRAM_DEBUG").is_ok_and(|v| v == "1"))
}

/// Small edits of the graph need no more than low effort, unless the user asked for it.
fn effort(s: &Step) -> &str {
    if s.effort.is_empty() { "low" } else { &s.effort }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

pub enum DgIn {
    Cmd(DiagramCmd),
    /// Every transcript message. `robin`: the engine acted on this utterance (a normal Robin command). `goes_on`: it is
    /// the start of a long order, and what comes next may belong to it (`split::Part`).
    Transcript { t: Transcript, robin: bool, goes_on: bool },
    /// Said to Robin while drawing, not a command: the model does exactly this ("add a box called Payments").
    Request { text: String, speech_end: Option<f64> },
    /// The app heard the speaker start talking again. `held_the`: an order is held back and stops on "the" now
    /// (`Splitter::held_the`).
    Voice { t: f64, held_the: Option<String> },
    /// Ops a lesson drew (teach.rs), in the model's op format, applied as they are on the lesson board: a board of its
    /// own that is never saved and never in drawing mode. Started by the first ops. Refused while the user draws.
    LessonOps(Vec<Value>),
    /// The lesson ended: its board closes. A drawing of the user's is left alone.
    LessonEnd,
    /// A message for the lesson board page (teach.rs tours): a callout (C1) or the code panel (C2). Kept for pages
    /// that connect later. Dropped when no lesson board is up.
    LessonMsg(Value),
    /// Another model draws from the next drawing on, or an AI was installed since robind started. A drawing that is
    /// running keeps the session it has.
    Models(Models),
    /// The app connected or went away: its utterance numbers start again. What was heard so far goes to the model.
    Reset,
    Shutdown,
}

/// Who draws.
#[derive(Clone, Default)]
pub struct Models {
    /// The models of the drawing, first to last (`providers::chain`).
    pub steps: Vec<Step>,
    pub claude: Option<PathBuf>,
    /// The warm Codex app-server.
    pub codex: Option<crate::codex::Codex>,
}

pub struct Config {
    pub ai: Models,
    /// Keep one warm session ready for the next drawing while Codex draws (`ROBIN_DIAGRAM_SPARE`, on unless it is 0).
    pub spare: bool,
    pub boards_dir: PathBuf,
    pub assets: Option<PathBuf>,
    /// Print the board URL instead of opening it in the default browser (tests).
    pub no_open: bool,
}

impl Config {
    pub fn from_env(ai: Models) -> Config {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        Config {
            ai,
            spare: !std::env::var("ROBIN_DIAGRAM_SPARE").is_ok_and(|v| v == "0"),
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
    /// The label the mark rests on while drawing ("Drawing…", or the hint).
    pub label: Arc<std::sync::Mutex<String>>,
    /// The names on the board, so a request naming one goes to the drawing.
    pub names: Arc<std::sync::Mutex<Names>>,
    pub task: JoinHandle<()>,
}

impl Handle {
    pub fn resting_label(&self) -> String {
        self.label.lock().map(|l| l.clone()).unwrap_or_else(|_| DRAWING_LABEL.to_string())
    }
    pub fn board_names(&self) -> Names {
        self.names.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

pub fn spawn(cfg: Config, out: UnboundedSender<Out>) -> Handle {
    let (tx, rx) = mpsc::unbounded_channel();
    let active = Arc::new(AtomicBool::new(false));
    let label = Arc::new(std::sync::Mutex::new(DRAWING_LABEL.to_string()));
    let names = Arc::new(std::sync::Mutex::new(Names::default()));
    let task = tokio::spawn(run(cfg, rx, out, active.clone(), label.clone(), names.clone()));
    Handle { tx, active, label, names, task }
}

// ---------------------------------------------------------------------------------------------------------------
// What was heard -> pieces of text for the model
//
// The app closes an utterance after 350 ms of quiet, so people who pause mid-sentence ("the buddy does the, um, /
// the codebase walkthrough / in the first week") arrive as several short utterances. Sent one by one, each was too
// small to draw and the model skipped them all. Instead, finished utterances collect in a buffer that goes to the
// model at a natural boundary:
// - 900 ms of quiet after speech (BOUNDARY_QUIET_MS), or
// - a finished sentence (ends with . ? ! and not with "and", "the", ...) and 500 ms of quiet, or
// - 25 words or more (BOUNDARY_WORDS), at once.
// Speech that starts again before the boundary (a `voice` message from the app, or new words) holds the buffer
// until that utterance ends, so "and" + "then the API" go together. An utterance can also go on for minutes (the app
// keeps it open over short pauses): its text is taken in parts, after a pause (COMMIT_LATE_MS), at a finished
// sentence, or every LONG_WORDS words (`long_words`: fewer while the model has nothing to do), and what comes later is
// the next part. Requests to Robin ("Robin, add a box called Payments") go at once, after whatever was said before them.

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    /// When the speaker stopped, for the last words of this piece.
    pub speech_end: Option<f64>,
    pub words: usize,
    /// Said to Robin directly: the model must do exactly this.
    pub request: bool,
    /// Talk with Robin's name in it: a part of it may be meant for Robin. The model tells.
    pub maybe: bool,
    /// The drawing was blank when it went to the model, and nothing went before it: "draw our bakery" names the picture.
    pub opens: bool,
    /// The model may end the drawing over this: it can be for Robin, and speaks of an end (`phrase::asks_end`).
    pub may_end: bool,
    /// Not for the model: a removal whose last word never came. The person is asked for the name.
    pub no_name: bool,
    /// What the model has to know about it first: AGAIN, WHOLE or GOES_ON.
    pub note: Option<&'static str>,
}

impl Piece {
    fn new(text: String, speech_end: Option<f64>, request: bool) -> Piece {
        let maybe = !request && norm_words(&text).iter().any(|w| phrase::is_name(w));
        let may_end = (request || maybe) && phrase::asks_end(&text, maybe);
        Piece { words: text.split_whitespace().count(), text, speech_end, request, maybe, opens: false, may_end, no_name: false, note: None }
    }

    /// Said after an end was asked for, it may be a wish to go on: the model tells. A mere goodbye is none.
    fn takes_end_back(&self) -> bool {
        (self.request || self.maybe) && !phrase::closes(&normalize(&self.text))
    }
}

/// An order to Robin that may not be over.
#[derive(Debug)]
struct Unfinished {
    piece: Piece,
    /// When the speaker stopped, and the utterance it came from.
    end: f64,
    utterance: Option<i64>,
    /// It is whole as it is, unless "them" was "the …" (`Tracker::guessed`).
    guessed: bool,
    /// Its last word is missing for certain ("remove the …"): the model gets it only with a few words that may be that one.
    cut: bool,
    /// How long it waits for its last words.
    wait: f64,
}

/// At the end of an order that a pause cut: what goes to the model after it may begin with its last words.
const CUT_SHORT: &str = " …";

/// Quiet after speech that ends a piece.
pub const BOUNDARY_QUIET_MS: f64 = 900.0;
/// Quiet after a finished sentence that ends a piece.
pub const SENTENCE_QUIET_MS: f64 = 500.0;
/// Quiet that ends a piece that is plainly unfinished: under 4 words ("and Sunday"), or ending on "and", "the", "we".
pub const OPEN_QUIET_MS: f64 = 1600.0;
/// A piece shorter than this waits for more (OPEN_QUIET_MS).
pub const SHORT_WORDS: usize = 4;
/// A piece this long goes at once.
pub const BOUNDARY_WORDS: usize = 25;
/// The speaker started again but no words came of it (a cough, a door): send after this long anyway.
pub const VOICE_HOLD_MS: f64 = 1500.0;
/// Never hold a piece longer than this after its first words ended, however the talk goes on.
pub const MAX_HOLD_MS: f64 = 6000.0;
/// Without a final, an utterance's text counts as finished after this much quiet.
pub const COMMIT_LATE_MS: f64 = 1500.0;
/// An utterance still being spoken with this many words not sent yet is sent in part.
pub const LONG_WORDS: usize = 30;
/// The same while no turn runs: nothing is gained by waiting, and at 30 words the speaker sees nothing for 11 s.
pub const LONG_WORDS_FREE: usize = 20;
/// How many words of `rest` make a stretch that goes. Words that begin as an order wait longer: without the name, two
/// pieces of it are talk, and the model does not do what they ask. The engine counts with the same limit.
pub fn long_words(rest: &str, turn_runs: bool) -> usize {
    if turn_runs || crate::engine::begins_as_order(&normalize(rest)) { LONG_WORDS } else { LONG_WORDS_FREE }
}
/// The newest words of an utterance still being spoken stay back: the recogniser may still change them.
const HOLD_BACK_WORDS: usize = 5;
/// A finished sentence this long is sent while the speaker goes on.
const SENTENCE_WORDS: usize = 8;
/// So many words after Robin's name, and before it, go to the model in one piece: they may be a request.
const NAME_WORDS: usize = 15;
const BEFORE_NAME: usize = 8;
/// In a sentence nothing ends, an order may be this many words long, and the name anywhere in it. What went to the model
/// before the name was known goes again with it, and what went since the name goes again with what follows.
const ORDER_SPAN: usize = 60;
/// An order that stops on "the" waits this long for its last words.
const UNFINISHED_MS: f64 = 2500.0;

#[derive(Debug)]
struct Heard {
    id: i64,
    text: String,
    speech_end: Option<f64>,
    robin: bool,
    closed: bool,
    /// The words of this utterance taken so far, normalised. The last `waits` of them are still in the buffer, and the
    /// first `marked` went as words that may hold a request, or will: the model may have done what they ask.
    taken: Vec<String>,
    waits: usize,
    marked: usize,
    /// Words taken from the last utterance that its final did not have: they may come again at the start of this one.
    again: Vec<String>,
    /// How many words its text had when it last stopped on "the" or "a".
    article: Option<usize>,
    /// The order it goes on from, when that was cut because nothing ended it.
    follows: String,
}

impl Heard {
    /// How many of its words are talk, and not said to Robin.
    fn talk_words(&self) -> usize {
        let all = self.text.split_whitespace().count();
        match before_robin(&self.text) {
            _ if !self.robin => all,
            Some(pre) => pre.split_whitespace().count(),
            None => self.taken.len().min(all),
        }
    }
}

/// How many words of an unfinished text can go now: up to its last finished sentence, or a stretch of `long` words
/// without one.
pub fn settled_words(rest: &str, long: usize) -> Option<usize> {
    let w: Vec<&str> = rest.split_whitespace().collect();
    let mut limit = w.len().checked_sub(HOLD_BACK_WORDS)?;
    // What is said to or about Robin is not cut in two while it is being said.
    if let Some(i) = w[..limit].iter().rposition(|x| phrase::is_name(&normalize(x))) {
        if limit < i + NAME_WORDS && !w[i..limit].iter().any(|x| ends_sentence(x)) {
            limit = i.saturating_sub(BEFORE_NAME);
        }
    }
    if let Some(n) = (SENTENCE_WORDS..=limit).rev().find(|&n| ends_sentence(w[n - 1])) {
        return Some(n);
    }
    // No sentence end: stop on a word that can end a phrase, when one is near.
    (w.len() >= long && limit >= SENTENCE_WORDS).then(|| (limit - HOLD_BACK_WORDS..=limit).rev().find(|&n| !ends_open(w[n - 1])).unwrap_or(limit))
}

/// Turns transcript messages into pieces. Utterances for Robin (wake word, or a command the engine ran) are never
/// sent as talk.
#[derive(Debug, Default)]
pub struct Tracker {
    cur: Option<Heard>,
    max_id: Option<i64>,
    /// Finished utterances not sent yet.
    buf: Vec<String>,
    /// When the speaker stopped after the last of them, and after the first.
    buf_end: Option<f64>,
    buf_first_end: Option<f64>,
    /// How many of its words the model has already, and what it is told about them.
    buf_again: usize,
    buf_note: Option<&'static str>,
    /// The speaker started talking again at this time (from the app's `voice` message).
    voice: Option<f64>,
    /// Words of finished talk, and words of talk handed on. The audit shows both, so lost talk is seen.
    pub heard_words: usize,
    pub sent_words: usize,
    /// Words said to Robin.
    pub robin_words: usize,
    /// Words taken that the last final did not have, and when it came.
    left: Option<(Vec<String>, f64)>,
    /// An order whose last words may still come.
    unfinished: Option<Unfinished>,
    /// The words of the last order, when it was cut because it was long and nothing ended it, and when that was.
    long_order: Option<(String, f64)>,
    /// "Robin." was all that was said: until then the next words are for Robin.
    called: Option<f64>,
    /// The app heard a voice at this time, and no words of it came yet.
    spoke: Option<f64>,
    /// An order that was held back stopped on "the" at this time: the words before it.
    held_the: Option<(f64, String)>,
    /// The model answers a turn now: long talk waits for more words (LONG_WORDS).
    pub turn_runs: bool,
    /// The labels on the board.
    pub shapes: Vec<String>,
}

fn norm_words(s: &str) -> Vec<String> {
    normalize(s).split_whitespace().map(str::to_string).collect()
}

/// Fillers that carry nothing to draw. An utterance made only of these is not sent on its own.
const FILLER: &[&str] = &[
    "yeah", "yes", "yep", "no", "nope", "ok", "okay", "right", "sure", "so", "and", "um", "uh", "hmm", "hum", "mhm", "mm",
    "cool", "great", "exactly", "thanks", "thank", "you", "alright", "well", "oh", "ah", "true", "nice", "anyway",
    "good", "point", "hmm", "mm-hmm", "uh-huh", "works", "that", "sounds", "agreed", "fine",
];

pub fn is_filler(text: &str) -> bool {
    let w = norm_words(text);
    w.len() <= 4 && w.iter().all(|x| FILLER.contains(&x.as_str()))
}

/// Words a sentence does not end on: a pause after them is mid-sentence, whatever the punctuation says.
const OPEN_ENDS: &[&str] = &[
    "and", "or", "but", "so", "then", "the", "a", "an", "to", "of", "for", "with", "from", "in", "on", "at", "into",
    "because", "that", "which", "if", "when", "um", "uh", "our", "my", "their", "is", "are", "goes", "through", "by",
];
/// Subjects waiting for their verb: "then we", "and they".
const OPEN_SUBJECTS: &[&str] = &["we", "i", "they", "you", "he", "she"];

/// The text stops on a word that cannot end a sentence ("… and then we").
fn ends_open(text: &str) -> bool {
    norm_words(text).last().is_some_and(|w| OPEN_ENDS.contains(&w.as_str()) || OPEN_SUBJECTS.contains(&w.as_str()))
}

/// The words of the order itself, without what is said before it ("okay so please also").
fn order_words(order: &str) -> Vec<String> {
    let mut w = norm_words(order);
    loop {
        let n = w.len();
        while w.len() > 1 && phrase::is_um(&w[0]) {
            w.remove(0);
        }
        w.drain(..phrase::leads(&w));
        if w.len() == n {
            return w;
        }
    }
}

/// The words of an order to Robin stop where more has to come: "connect Payments to", "add a", "draw".
fn order_open(order: &str) -> bool {
    const PAIRS: &[&str] = &["connect", "link", "attach", "swap", "rename"];
    /// "Connect them", "link both": nothing is missing.
    const ALL: &[&str] = &["them", "everything", "both", "all", "two", "these", "those", "to", "with", "and", "from", "as", "into"];
    const JOINTS: &[&str] = &[
        "and", "or", "the", "a", "an", "to", "of", "with", "from", "between", "into", "our", "my", "their", "called", "named", "as", "saying", "titled", "labelled", "labeled",
    ];
    const BESIDE: &[&str] = &["before", "after", "behind", "beside", "near", "under", "above", "below", "around"];
    // "Plan a", "team a": the letter is a name.
    const LETTERED: &[&str] = &["plan", "option", "team", "group", "phase", "step", "version", "part", "zone", "type", "service", "server", "box", "node", "stage", "level", "system", "side", "point"];
    if phrase::closes(order) {
        return false;
    }
    let words = order_words(order);
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let (Some(first), Some(last)) = (w.first(), w.last()) else { return false };
    let before = w.len().checked_sub(2).map_or("", |i| w[i]);
    // "The one I asked for", "the box we talked about", "zoom in", "put it on", "turn the highlight on" are whole.
    let of_someone = w.iter().any(|x| matches!(*x, "i" | "we" | "you" | "they"));
    let switched = matches!(*first, "turn" | "switch" | "leave" | "keep") && matches!(*last, "on" | "in");
    let place = matches!(*last, "for" | "in" | "on" | "at" | "by") && !of_someone && !switched && !matches!(before, "zoom" | "it" | "them" | "that");
    let beside = BESIDE.contains(last) && !of_someone && !matches!(before, "as" | "like" | "was" | "were");
    // "Connect b to a".
    let letter = *last == "a" && (LETTERED.contains(&before) || w[..w.len() - 1].iter().any(|x| x.len() == 1 && x.chars().all(char::is_alphabetic) && !matches!(*x, "a" | "i")));
    // "A message broker in between" is whole.
    let joint = JOINTS.contains(last) && !letter && !(*last == "between" && before == "in") && !(of_someone && matches!(*last, "to" | "with" | "of" | "from"));
    let bare = w.len() == 1 && crate::engine::draw_verb_first(first) && !matches!(*first, "undo" | "redo" | "clear" | "reset");
    let pair = PAIRS.contains(first) && !w.iter().any(|x| ALL.contains(x) || *first == "swap" && *x == "for");
    joint || place || beside || bare || pair
}

/// The order removes "them", which may be a misheard "the" whose last word is missing.
fn removes_them(order: &str) -> bool {
    removes_up_to(order, &["them"])
}

/// The order removes "the": the last word is missing.
fn removes_the(order: &str) -> bool {
    order_open(order) && removes_up_to(order, &["the", "a", "an"])
}

/// The order is a removal that ends on one of `ends`.
fn removes_up_to(order: &str, ends: &[&str]) -> bool {
    let w = order_words(order);
    // "Add a queue and remove them": the last part counts.
    let last = w.iter().rposition(|x| matches!(x.as_str(), "and" | "then")).map_or(0, |i| i + 1);
    w.last().is_some_and(|x| ends.contains(&x.as_str())) && [0, last].iter().any(|&i| removed(&w[i..].join(" ")).is_some())
}

/// What an order to remove names, however it says "remove". `None`: it is another order.
fn removed(order: &str) -> Option<Vec<String>> {
    const VERBS: &[&str] = &[
        "remove", "delete", "erase", "drop", "scrap", "cut", "clear", "ditch", "kill", "get rid of", "take out", "take away", "take off", "throw out", "cross out", "we dont need",
        "i dont need", "dont need",
    ];
    let c = order_words(order).join(" ");
    VERBS.iter().find_map(|v| c.strip_prefix(v)?.strip_prefix(' ')).map(norm_words)
}

/// `text` is the removal `cut` ("remove the") with its name: "remove payments".
fn gives_name(text: &str, cut: &str) -> bool {
    let (Some(new), Some(mut old)) = (removed(text), removed(cut)) else { return false };
    old.pop();
    new.len() > old.len() && new.starts_with(&old)
}

/// "Remove the gateway too": one more order, besides the one before it.
fn one_more(order: &str) -> bool {
    let w = norm_words(order);
    w.iter().any(|x| matches!(x.as_str(), "too" | "also")) || w.windows(2).any(|x| x[0] == "as" && x[1] == "well")
}

/// The order ends on "them", which may be "the" and a pause: the recogniser makes one of the other. Always possible for
/// a removal, where a wrong guess costs most, and else when it had "the" there first (`the`). "Undo that" goes at once:
/// said again because nothing happened, it would take back two changes.
fn guessed(order: &str, the: bool) -> bool {
    const REFERS: &[&str] = &["them", "that", "this", "these", "those", "it"];
    removes_them(order) || the && !adds_up(order) && order.split_whitespace().last().is_some_and(|w| REFERS.contains(&normalize(w).as_str()))
}

/// "Remove them" that was heard as "remove the" first: the word that was said, so that nothing is taken for "them".
fn with_the(order: &str) -> String {
    let t = order.trim_end();
    format!("{}the", &t[..t.rfind(char::is_whitespace).map_or(0, |i| i + 1)])
}

/// An order that ends on "remove the": where what it asks for before that ends (0: nothing), and where the removal
/// begins. "Remove the line between payments and the" is one removal: "remove the line between payments" is another one.
fn split_removal(w: &[&str]) -> (usize, usize) {
    let joint = |x: &&str| matches!(normalize(x).as_str(), "and" | "then");
    let at = w.iter().rposition(joint).map_or(0, |i| i + 1);
    if at == 0 || removed(&w[at..].join(" ")).is_none() {
        return (0, 0);
    }
    let end = w[..at].iter().rposition(|x| !joint(x)).map_or(0, |n| n + 1);
    // "Now then", "okay and" ask for nothing.
    let asks = order_words(&format!("{} x", w[..end].join(" "))).len() > 1;
    (if asks { end } else { 0 }, at)
}

/// A removal whose last word never came: what else the order asks for ("add a queue and" …), and a piece that is not for
/// the model.
fn without_name(p: Piece) -> Vec<Piece> {
    let w: Vec<&str> = p.text.split_whitespace().collect();
    let (end, at) = split_removal(&w);
    let rest = (end > 0).then(|| Piece::new(w[..end].join(" "), p.speech_end, true));
    let text = w[at..].join(" ");
    rest.into_iter().chain([Piece { text, no_name: true, ..p }]).collect()
}

/// The same for talk that ends on such an order ("The gateway is slow, Robin, remove the …"): the talk goes without it.
fn talk_without_name(p: Piece) -> Vec<Piece> {
    let w: Vec<&str> = p.text.trim_end_matches(CUT_SHORT).split_whitespace().collect();
    let name = w.iter().rposition(|x| phrase::is_name(&normalize(x)));
    let Some(i) = name.filter(|_| p.text.ends_with(CUT_SHORT)) else { return vec![p] };
    let (end, at) = split_removal(&w[i + 1..]);
    let talk = w[..if end > 0 { i + 1 + end } else { i }].join(" ");
    let text = w[i + 1 + at..].join(" ");
    let talk = (!is_filler(&talk)).then(|| Piece::new(talk, p.speech_end, false));
    talk.into_iter().chain([Piece { text, no_name: true, ..p }]).collect()
}

/// What was said after an order is a few words that may end it ("cache", "the old payments box."), no sentence.
fn is_fragment(text: &str) -> bool {
    let first = first_part(text);
    (1..=4).contains(&norm_words(first).len()) && !is_filler(first)
}

/// Up to the first mark: "Cache" of "Cache, and the ledger is slow."
fn first_part(text: &str) -> &str {
    text.split_inclusive(['.', ',', ';', ':', '?', '!']).next().unwrap_or("")
}

/// The order ends where any word can be the label: "connect Payments to Orders with" … "yes".
fn wants_label(order: &str) -> bool {
    norm_words(order).last().is_some_and(|w| matches!(w.as_str(), "with" | "called" | "named" | "titled" | "labelled" | "labeled" | "as" | "saying" | "to"))
}

/// `text` says the order `held` again, or all of it now: "remove that" and "please remove that", "add a" and "add a
/// cache". "Them" and "the" are the same here, as the recogniser makes one of the other. Not where "them" was held and
/// more comes now: "remove the gateway" is another order than "remove them".
fn says_again(text: &str, held: &str) -> bool {
    let (new, old) = (order_words(text), order_words(held));
    let them = (new.len() > old.len() && old.last().is_some_and(|w| w == "them")).then(|| old.len() - 1);
    let article = |w: &str| matches!(w, "the" | "them");
    new.len() >= old.len() && old.iter().zip(&new).enumerate().all(|(i, (a, b))| a == b || them != Some(i) && article(a) && article(b))
}

/// Carried out twice, the order does more, or takes itself back: "undo that", "add another box", "swap the two".
fn adds_up(order: &str) -> bool {
    takes_back(order) || norm_words(order).iter().any(|w| matches!(w.as_str(), "another" | "again" | "more" | "back"))
}

/// Carried out twice, the order reverses a change, and the board does not show whether it was done: "undo that", "swap
/// the two", "take that back". Not "bring payments back", nor talk with "back" in it.
fn takes_back(order: &str) -> bool {
    let w = norm_words(order);
    let swap = w.iter().position(|w| matches!(w.as_str(), "swap" | "switch")).is_some_and(|i| !order_open(&w[i..].join(" ")));
    // Where an order can begin: at the start, after Robin's name, and as the second one.
    let mut starts = std::iter::once(0).chain(w.iter().enumerate().filter(|(_, x)| phrase::is_name(x) || matches!(x.as_str(), "and" | "then")).map(|(i, _)| i + 1));
    let back = starts.any(|i| {
        let o = order_words(&w[i..].join(" "));
        o.first().is_some_and(|v| matches!(v.as_str(), "take" | "go" | "roll" | "step" | "change" | "turn")) && o.iter().any(|x| x == "back")
    });
    swap || back || w.iter().any(|w| matches!(w.as_str(), "undo" | "redo"))
}

/// The same for an order that the model may have carried out already and would get again: also "add a second box", "put two
/// boxes there" and "reverse the arrow". Not "add a box for the new people": the box it adds is one with a name.
fn more_twice(order: &str) -> bool {
    const ADDS: &[&str] = &["add", "put", "draw", "insert", "create", "make", "place", "give", "need", "want"];
    const COUNTED: &[&str] = &[
        "new", "second", "third", "fourth", "fifth", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "few", "several", "couple", "pair", "extra",
        "additional", "other", "copy",
    ];
    let w = norm_words(order);
    let thing = |x: &&String| !phrase::takes(x) || matches!(x.as_str(), "a" | "an" | "and" | "or" | "also" | "just");
    let counted = |x: &String| COUNTED.contains(&x.as_str()) || x.parse::<u32>().is_ok();
    let adds = |i: usize| ADDS.contains(&w[i].as_str()) && w[i + 1..].iter().take(6).take_while(thing).any(counted);
    let turns = w.iter().any(|x| matches!(x.as_str(), "reverse" | "flip" | "invert" | "duplicate" | "double")) || ["turn", "around"].iter().all(|x| w.iter().any(|y| y == x));
    adds_up(order) || turns || (0..w.len()).any(adds)
}

/// The text ends a sentence: . ? or ! after a word that can end one.
pub fn ends_sentence(text: &str) -> bool {
    let t = text.trim_end();
    if !t.ends_with(['.', '?', '!']) {
        return false;
    }
    norm_words(t).last().is_some_and(|w| !OPEN_ENDS.contains(&w.as_str()))
}

/// The text ends with nothing but Robin's name: the order comes next.
fn calls_robin(text: &str) -> bool {
    let last = text.trim().trim_end_matches(['.', '!', '?', ',']).rsplit(['.', '!', '?']).next().unwrap_or("");
    let w = norm_words(last);
    w.split_last().is_some_and(|(n, before)| phrase::is_name(n) && before.iter().all(|x| phrase::is_um(x) || matches!(x.as_str(), "hey" | "hi" | "ok" | "okay" | "so" | "and" | "now" | "oh")))
}

/// The talk before the words said to Robin.
fn before_robin(text: &str) -> Option<String> {
    split_wake(text).map(|(pre, _)| pre).or_else(|| talk_before_name(text))
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    fn buf_words(&self) -> usize {
        self.buf.iter().map(|t| t.split_whitespace().count()).sum()
    }

    /// The unfinished order. `more`: what was said next, which goes right after it.
    fn finish_order(&mut self, more: Option<&str>) -> Vec<Piece> {
        let Some(mut u) = self.unfinished.take() else { return Vec::new() };
        if u.cut && !more.is_some_and(|m| self.is_last_word(m)) {
            return without_name(u.piece);
        }
        if more.is_some_and(|m| !u.guessed || is_fragment(m)) {
            u.piece.text.push_str(CUT_SHORT);
        }
        vec![u.piece]
    }

    /// `more` can be the name that "remove the" misses. "Add a queue" is the next order, "switch" and a shape called
    /// "Label Printer" are names.
    fn is_last_word(&self, more: &str) -> bool {
        let first = normalize(first_part(more));
        let alone = !first.contains(' ') && !matches!(first.as_str(), "undo" | "redo");
        is_fragment(more) && (alone || !crate::engine::draw_verb_first(&first) || point::on_board(&first, &self.shapes))
    }

    /// What was heard, now.
    fn flush(&mut self) -> Vec<Piece> {
        let talk = self.flush_talk();
        self.finish_order(talk.as_ref().map(|t| t.text.as_str())).into_iter().chain(talk.into_iter().flat_map(talk_without_name)).collect()
    }

    /// The buffer as one piece, emptied.
    fn flush_talk(&mut self) -> Option<Piece> {
        if self.buf.is_empty() {
            return None;
        }
        let text = std::mem::take(&mut self.buf).join(" ");
        let words = text.split_whitespace().count();
        let speech_end = self.buf_end.take();
        self.buf_first_end = None;
        self.voice = None;
        if let Some(h) = self.cur.as_mut() {
            h.waits = 0;
        }
        self.sent_words += words - std::mem::take(&mut self.buf_again);
        let mut piece = Piece::new(text, speech_end, false);
        piece.note = self.buf_note.take();
        if piece.note.is_some() {
            piece.maybe = true;
            piece.may_end = phrase::asks_end(&piece.text, true);
        }
        Some(piece)
    }

    /// The current utterance ended: the rest of its text joins the buffer.
    fn close_cur(&mut self, now: f64) {
        if self.cur.as_ref().is_none_or(|h| h.closed) {
            return;
        }
        self.take(now, None);
        let h = self.cur.as_mut().unwrap();
        h.closed = true;
        let all = h.text.split_whitespace().count();
        let talk = h.talk_words();
        self.called = (h.robin && calls_robin(&h.text)).then_some(now + FOLLOW_MS);
        self.heard_words += talk;
        self.robin_words += all - talk;
        self.left = Some((align::left_over(&h.taken, &h.text), now)).filter(|l| !l.0.is_empty());
    }

    /// The order that just closed was cut because it was long and nothing ended it: what is said next may belong to it.
    pub fn order_goes_on(&mut self, now: f64) {
        let order = self.cur.as_ref().filter(|h| h.closed && h.robin && !ends_sentence(&h.text));
        self.long_order = order.map(|h| (h.text.split_whitespace().skip(h.talk_words()).collect::<Vec<_>>().join(" "), now));
    }

    /// The part of the current utterance not taken yet joins the buffer: its first `words` words, or all of it.
    fn take(&mut self, now: f64, words: Option<usize>) {
        let article = self.had_article();
        let Some(h) = self.cur.as_mut() else { return };
        // Said to Robin: only the talk before the wake word is talk ("The API writes to Postgres. Robin, add that.").
        let all = if h.robin { before_robin(&h.text).unwrap_or_default() } else { h.text.trim().to_string() };
        let from = align::after(&all, &h.taken);
        let rest = all[from..].trim();
        let text = match words {
            Some(n) => rest.split_whitespace().take(n).collect::<Vec<_>>().join(" "),
            None => rest.to_string(),
        };
        if text.is_empty() {
            return;
        }
        let head: Vec<&str> = all[..from].split_whitespace().collect();
        h.taken = head.iter().copied().chain(text.split_whitespace()).map(normalize).collect();
        h.again.clear();
        // What went already of the sentence it goes on with. The words that still wait go in the same line as these.
        let whole = head.iter().rposition(|w| ends_sentence(w)).map_or(0, |i| i + 1);
        let open = head.get(whole..head.len().saturating_sub(h.waits)).unwrap_or(&[]);
        let name = |w: &[&str]| w.iter().rposition(|x| phrase::is_name(&normalize(x)));
        let since: Option<Vec<&str>> = match name(open) {
            Some(i) => Some(open[i..].to_vec()),
            None if whole == 0 && !h.follows.is_empty() => Some(h.follows.split_whitespace().chain(open.iter().copied()).collect()),
            None => None,
        };
        // "Robin from support …" is a person. "Robin and …" may be one, or the order goes on. Named again, it is a call.
        let person = name(open).is_some_and(|i| open.get(i + 1) != Some(&"and") && name(&open[..i]).is_none()) && about_person(&open.join(" "));
        let goes_on = since.as_ref().is_some_and(|w| w.len() < ORDER_SPAN) && !person;
        let first: Vec<&str> = text.split_inclusive(['.', '?', '!']).next().unwrap_or("").split_whitespace().collect();
        // An earlier name that is a person, or far back, does not hold what was said since: that comes with this name.
        let again = !goes_on && self.buf_again == 0 && !open.is_empty() && name(&first).is_some();
        let marked = h.marked.saturating_sub(whole).min(open.len());
        let (had, note) = match since {
            _ if again => {
                let far = open.len().saturating_sub(ORDER_SPAN);
                // From the "and" after words that must not run twice. "And a second box" would be one of them.
                let joint = |i: usize| i == far || matches!(open[i], "and" | "so" | "then");
                match (far..marked).find(|&i| joint(i) && !more_twice(&format!("add {}", open[i..marked].join(" ")))) {
                    Some(i) => (open[i..].to_vec(), Some(WHOLE)),
                    None if marked < open.len() => (open[marked.max(far)..].to_vec(), Some(AGAIN)),
                    None => (Vec::new(), Some(GOES_ON)),
                }
            }
            // An order cut in two is not carried out in halves. "Undo that" may have been, and twice it takes back two changes.
            Some(w) if goes_on && self.buf.is_empty() && !more_twice(&w.join(" ")) => (w, Some(WHOLE)),
            _ if goes_on => (Vec::new(), self.buf_note.or(Some(GOES_ON))),
            _ => (Vec::new(), self.buf_note),
        };
        // A filler alone is dropped. After other words it stays: "and" joins the sentence it continues.
        let label = self.unfinished.as_ref().is_some_and(|u| !u.guessed && wants_label(&u.piece.text)) && !norm_words(&text).iter().all(|w| phrase::is_um(w) || matches!(w.as_str(), "so" | "and" | "well"));
        if is_filler(&text) && self.buf.is_empty() && !label {
            self.sent_words += text.split_whitespace().count();
            return;
        }
        let end = h.speech_end.unwrap_or(now);
        // An order inside talk ("The gateway is slow, Robin, remove the" … ) is marked as cut too (`talk_without_name`).
        let w: Vec<&str> = text.split_whitespace().collect();
        let order = w.iter().rposition(|x| phrase::is_name(&normalize(x))).map(|i| normalize(&w[i + 1..].join(" ")));
        let cut = words.is_none() && order.is_some_and(|o| article && removes_them(&o) || removes_the(&o));
        h.waits += w.len();
        if note.is_some() || name(&w).is_some() {
            h.marked = h.taken.len();
        }
        let text = if cut { with_the(&text) + CUT_SHORT } else { text };
        self.buf_again += had.len();
        self.buf_note = note;
        self.buf.push(text);
        if !had.is_empty() {
            self.buf[0] = format!("{} {}", had.join(" "), self.buf[0]);
        }
        self.buf_end = Some(end);
        self.buf_first_end.get_or_insert(end);
        // Words heard after the voice started: that voice is accounted for.
        self.voice = None;
    }

    /// The words of an utterance still being spoken that were not taken yet.
    fn open_text(&self) -> &str {
        match &self.cur {
            Some(h) if !h.closed && !h.robin => h.text[align::after(&h.text, &h.taken)..].trim(),
            _ => "",
        }
    }

    /// An utterance is still being spoken (words came that are not taken yet, no final).
    fn talking(&self) -> bool {
        !self.open_text().is_empty()
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript, robin: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        if self.max_id.is_some_and(|m| t.utterance < m) {
            return out;
        }
        self.max_id = Some(t.utterance);
        if self.cur.as_ref().map(|h| h.id) != Some(t.utterance) {
            self.close_cur(now);
            let again = self.left.take().filter(|l| now - l.1 <= split::AGAIN_MS).map(|l| l.0).unwrap_or_default();
            let follows = self.long_order.take().filter(|o| now - o.1 <= split::AGAIN_MS).map(|o| o.0).unwrap_or_default();
            self.cur = Some(Heard { id: t.utterance, text: String::new(), speech_end: None, robin: false, closed: false, taken: Vec::new(), waits: 0, marked: 0, again, article: None, follows });
        }
        let h = self.cur.as_mut().unwrap();
        if h.closed {
            return out;
        }
        let words = norm_words(&t.text);
        if !words.is_empty() {
            self.spoke = None;
        }
        if words.last().is_some_and(|w| matches!(w.as_str(), "the" | "a" | "an")) {
            h.article = Some(words.len());
        }
        if !h.again.is_empty() {
            let is = align::again(&t.text, &h.again, t.is_final);
            h.taken = if is == align::Again::No { Vec::new() } else { h.again.clone() };
            if is == align::Again::All {
                h.again.clear();
            }
        }
        let was_robin = h.robin;
        // Follows the latest text: "Robin" alone, then "Robin said the API is slow", is talk. `robin` (the engine's
        // view) stays true once the engine acted on the utterance.
        h.robin = robin || find_wake(&t.text).is_some() && !about_person(&t.text);
        if h.robin && !was_robin {
            // Said to Robin: what was said before goes first, so a request comes after the talk it refers to.
            h.text = t.text.clone();
            h.speech_end = t.t_speech_end;
            // An unfinished order waits for the words before the name ("Orders. Robin, add a queue").
            if !self.buf.is_empty() {
                out.extend(self.flush());
            }
            if t.is_final {
                self.close_cur(now);
            }
            return out;
        }
        let h = self.cur.as_mut().unwrap();
        if t.text != h.text {
            h.text = t.text.clone();
            h.speech_end = t.t_speech_end;
        } else if h.speech_end.is_none() {
            h.speech_end = t.t_speech_end;
        }
        if t.is_final {
            h.speech_end = h.speech_end.or(t.t_speech_end);
            self.close_cur(now);
            if self.buf_words() >= BOUNDARY_WORDS {
                out.extend(self.flush());
            }
        } else if let Some(n) = settled_words(self.open_text(), long_words(self.open_text(), self.turn_runs)) {
            // Someone explaining does not stop for the drawing: what is settled goes while they talk.
            self.take(now, Some(n));
            out.extend(self.flush());
        }
        if self.unfinished.is_some() && !self.buf.is_empty() {
            out.extend(self.flush());
        }
        out
    }

    /// The app connected again (or went away): utterance ids start over. The open utterance counts as finished and
    /// everything heard goes now.
    pub fn reset(&mut self, now: f64) -> Vec<Piece> {
        self.close_cur(now);
        self.cur = None;
        self.max_id = None;
        self.left = None;
        self.voice = None;
        self.held_the = None;
        self.flush()
    }

    /// The user is on the way to say something that may speak against an end the model asked for: anything to Robin that is
    /// not over ("Robin, great …"), or talk that takes the end back. Nothing is taken: the utterance goes on.
    fn against_end(&self, now: f64) -> bool {
        let to_robin = self.cur.as_ref().is_some_and(|h| !h.closed && h.robin);
        let talk = self.buf.iter().map(String::as_str).chain([self.open_text()]).collect::<Vec<_>>().join(" ");
        to_robin || self.unfinished.is_some() || self.call_ends(now).is_some() || Piece::new(talk, None, false).takes_end_back()
    }

    /// Until when somebody who called Robin, or whose voice was just heard, may still say something. `None`: nobody.
    fn call_ends(&self, now: f64) -> Option<f64> {
        self.called.into_iter().chain(self.spoke.map(|t| t + VOICE_HOLD_MS)).filter(|&t| t > now).reduce(f64::max)
    }

    /// Everything heard, now (drawing is stopping).
    pub fn drain(&mut self, now: f64) -> Vec<Piece> {
        self.close_cur(now);
        self.flush()
    }

    /// The app heard the speaker start again at `t`.
    pub fn on_voice(&mut self, t: f64) {
        self.spoke = Some(t);
        if self.buf_end.or(self.unfinished.as_ref().map(|u| u.end)).is_some_and(|e| t > e) {
            self.voice = Some(t);
        }
    }

    /// An order that this tracker does not see yet stops on "the" after the words `before`.
    pub fn on_held_the(&mut self, t: f64, before: String) {
        self.held_the = Some((t, before));
    }

    /// A request to Robin: whatever was said before it, then the request. Without a `speech_end` it does not wait for more.
    pub fn request(&mut self, text: &str, speech_end: Option<f64>) -> Vec<Piece> {
        // The request may have the words before it in it: they go once.
        let held = self.buf.last().is_some_and(|b| text.starts_with(&normalize(b)));
        if held {
            self.buf.pop();
            (self.buf_again, self.buf_note) = (0, None);
            if let Some(h) = self.cur.as_mut() {
                h.waits = 0;
            }
        }
        // Nothing happened yet, so it was said once more: it runs once.
        let besides = |held: &str| one_more(text) && !one_more(held);
        self.unfinished.take_if(|u| says_again(text, &u.piece.text) && !(u.cut && besides(&u.piece.text)));
        let talk = self.flush_talk();
        // "Label printer" after "remove the" orders nothing by itself, though it begins like an order.
        let name = talk.is_none() && self.unfinished.as_ref().is_some_and(|u| u.cut) && crate::engine::draw_verb_first(&normalize(text)) && self.is_last_word(text);
        let mut out = self.finish_order(Some(talk.as_ref().map_or(text, |t| &t.text)));
        out.extend(talk.into_iter().flat_map(talk_without_name));
        // The name comes with it: nobody is asked for it.
        out.retain(|p| !p.no_name || !gives_name(text, &p.text) || besides(&p.text));
        let text = text.trim();
        self.called = None;
        if name {
            self.held_the = None;
            out.push(Piece::new(text.to_string(), speech_end, false));
            return out;
        }
        // Its first words went while it was said, marked as maybe a request ("The gateway is slow, Robin, undo that. We
        // …"): twice, "undo that" takes back two changes. Only the rest goes, as the talk it continues. It may be the end
        // of a second order.
        if let Some((rest, order)) = self.after_sent(text).filter(|_| !held) {
            if !rest.is_empty() {
                let piece = Piece::new(rest, speech_end, order);
                out.push(Piece { maybe: !order, ..piece });
            }
            return out;
        }
        if !text.is_empty() {
            let mut piece = Piece::new(text.to_string(), speech_end, true);
            // "Thanks for the diagram" orders nothing and does not keep a drawing open. "Thanks, a courier brings the
            // parcel" explains something: the model tells.
            piece.maybe = crate::look::thanks_and_talk(text).is_some();
            piece.request = !piece.maybe;
            let open = order_open(text);
            let the = self.stopped_on_the(text, speech_end);
            self.held_the = None;
            let guessed = !open && piece.request && guessed(text, the);
            match speech_end.filter(|_| open || guessed) {
                Some(end) => {
                    self.voice = None;
                    let cut = piece.request && (guessed && the && removes_them(text) || removes_the(text));
                    // It has or had "the" at its end: the word after that is likely to come, and nothing is deleted before.
                    let wait = if cut { MAX_HOLD_MS } else { UNFINISHED_MS };
                    if cut {
                        piece.text = with_the(text);
                    }
                    self.unfinished = Some(Unfinished { piece, end, utterance: self.cur.as_ref().map(|h| h.id), guessed, cut, wait });
                }
                None => out.push(piece),
            }
        }
        out
    }

    /// `order` had "the" or "a" where its last word is now, also while it was held back.
    fn stopped_on_the(&self, order: &str, end: Option<f64>) -> bool {
        let w = norm_words(order);
        self.had_article() || self.held_the.as_ref().zip(end).is_some_and(|((t, before), end)| {
            (t - end).abs() < MAX_HOLD_MS && w.len() > 1 && before.ends_with(&w[..w.len() - 1].join(" "))
        })
    }

    /// The last word of what is being said was "the" or "a" before.
    fn had_article(&self) -> bool {
        self.cur.as_ref().is_some_and(|h| h.article == Some(norm_words(&h.text).len()))
    }

    /// What follows the words of the request `text` that were handed on as talk already, and whether that is an order by
    /// itself. None: none of them were, or the speaker paused inside the order ("Robin, remove the" … "cache"), which the
    /// model needs in one piece.
    fn after_sent(&self, text: &str) -> Option<(String, bool)> {
        let h = self.cur.as_ref()?;
        let all = normalize(&h.text);
        let before = all.strip_suffix(text).filter(|_| !text.is_empty())?;
        // The recogniser may have changed a word of it since.
        if h.taken.is_empty() || !align::found(&h.text, &h.taken) {
            return None;
        }
        let (had, rest) = h.text.split_at(align::after(&h.text, &h.taken));
        if norm_words(had).len() <= before.split_whitespace().count() {
            return None;
        }
        let rest = rest.trim();
        let order: Vec<&str> = had.split_whitespace().filter(|w| !normalize(w).is_empty()).skip(before.split_whitespace().count()).collect();
        if rest.is_empty() || order.iter().any(|w| w.ends_with(['.', '!', '?'])) {
            return Some((rest.to_string(), false));
        }
        let said = norm_words(&order.join(" "));
        if !adds_up(&said.join(" ")) {
            return None;
        }
        // "Undo that and add a" … "cache": only the second order is still open.
        let last = said.iter().rposition(|w| matches!(w.as_str(), "and" | "then")).map(|i| said[i + 1..].join(" "));
        match last.filter(|l| !adds_up(l) && crate::engine::draw_verb_first(l) && order_open(l)) {
            Some(open) => Some((format!("{open} {rest}"), true)),
            None => Some((rest.to_string(), false)),
        }
    }

    /// How long the buffer waits after the speaker stopped: shorter after a finished sentence.
    fn quiet_needed(&self) -> f64 {
        // Short first: some voices get a period at every pause ("Full login."), which ends nothing.
        if self.buf_words() < SHORT_WORDS || self.buf.last().is_some_and(|t| ends_open(t)) {
            OPEN_QUIET_MS
        } else if self.buf.last().is_some_and(|t| ends_sentence(t)) {
            SENTENCE_QUIET_MS
        } else {
            BOUNDARY_QUIET_MS
        }
    }

    /// When the text of an utterance without a final is taken: after a pause, and later inside an order to Robin
    /// ("the gateway is slow, Robin, connect Payments to" … "Orders").
    fn late(&self) -> Option<f64> {
        let end = self.cur.as_ref().filter(|_| self.talking())?.speech_end?;
        let w: Vec<&str> = self.open_text().split_whitespace().collect();
        let order = w.iter().rposition(|x| phrase::is_name(&normalize(x))).map(|i| &w[i + 1..]);
        // "Undo" is whole once the utterance is over. While it goes on, "the last change" may follow.
        let open = order.is_some_and(|o| !o.iter().any(|x| ends_sentence(x)) && ({
            let o = normalize(&o.join(" "));
            order_open(&o) || guessed(&o, self.had_article())
        } || matches!(o, [w] if crate::engine::draw_verb_first(&normalize(w)))));
        Some(end + if open { MAX_HOLD_MS } else { COMMIT_LATE_MS })
    }

    /// When an unfinished order goes as it is. `None`: there is none, or its rest may be on the way.
    fn order_due(&self) -> Option<f64> {
        let u = self.unfinished.as_ref()?;
        let cap = u.end + MAX_HOLD_MS;
        let to_robin = self.cur.as_ref().is_some_and(|h| h.robin && !h.closed && Some(h.id) != u.utterance);
        let due = u.end + u.wait;
        Some(if self.talking() || to_robin { cap } else { self.voice.map_or(due, |v| (v + VOICE_HOLD_MS).max(due)).min(cap) })
    }

    /// When the buffer may be sent (or an unfinished utterance closed).
    pub fn deadline(&self) -> Option<f64> {
        let late = self.late().into_iter().chain(self.order_due()).reduce(f64::min);
        let Some(end) = self.buf_end else { return late };
        let cap = self.buf_first_end.unwrap_or(end) + MAX_HOLD_MS;
        let d = if self.talking() {
            cap
        } else if let Some(v) = self.voice {
            (v + VOICE_HOLD_MS).min(cap)
        } else {
            (end + self.quiet_needed()).min(cap)
        };
        Some(late.map_or(d, |l| l.min(d)))
    }

    pub fn tick(&mut self, now: f64) -> Vec<Piece> {
        let due = |t: f64| now + 0.5 >= t;
        // Quiet for long without a final: a pause, or the recogniser missed the end. Take the text so far. The
        // utterance stays open: more words of it may come.
        if self.late().is_some_and(due) {
            self.take(now, None);
        }
        let mut out = Vec::new();
        if self.unfinished.is_some() && (!self.buf.is_empty() || self.order_due().is_some_and(due)) {
            // With the words heard so far of what is being said.
            if self.order_due().is_some_and(due) {
                self.take(now, None);
            }
            out.extend(self.flush());
        }
        let Some(end) = self.buf_end else { return out };
        let capped = due(self.buf_first_end.unwrap_or(end) + MAX_HOLD_MS);
        let ready = match self.voice {
            _ if self.talking() => false,
            Some(v) => due(v + VOICE_HOLD_MS),
            None => due(end + self.quiet_needed()),
        };
        if capped || ready {
            out.extend(self.flush());
        }
        out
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

/// A real turn sent before a session is used, so the first turn someone waits for is not its slowest. Its ops are
/// thrown away. It is the first message of a new drawing's session, and the second one after a seed.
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

/// Before what was said to Robin while the model ended the drawing.
pub const END_WAITS: &str = r#"You ended the drawing, and this was said to you meanwhile. Reply {"end":true} again if it only closes the conversation, speaks of what people do next, or is talk that asks nothing of you. If it asks for something outside the drawing, reply {"elsewhere":true} and then {"end":true}. If it asks for more on the drawing, or to go on, do that: the drawing goes on."#;
/// So long nothing may speak against an end that waits before the drawing ends.
const END_CLEAR_MS: f64 = 800.0;

/// The answer to words said to Robin that ask for something else ("email the summary to the team").
const NOT_FOR_DRAWING: &str = "That is not for the drawing. Say “stop drawing” first, then ask again.";

/// The answer to "remove the …" when the name never came: nothing is guessed.
const REMOVE_WHAT: &str = "Remove what? Say “Robin, remove” and the name.";
/// The same when the drawing is ending, where no order is taken any more.
const NOT_REMOVED: &str = "I missed what to remove, so it is still there.";

/// The answer to an order that may have been carried out when its session broke. Not "say it again": a second undo would
/// take back one more change.
const MAY_NOT_BE_DONE: &str = "That may not be done. Check the board, then ask again if you need to.";

/// The card when Codex kept missing its start and there is no Claude.
const CODEX_LATE: &str = "Codex did not start in time. Say “Robin, start a diagram” to try again.";

/// Before talk that may hold a request. The system prompt says what to do with it.
pub const MAYBE: &str = "Heard, may hold a request to you: ";

/// Before a line whose first words went as talk, because the name came after them.
const AGAIN: &str = "The next line begins with words you got as talk before. Now they may be for you: do what they ask. Draw only what is new in them.";
/// Before a line that says a sentence with the name in it again from the name on, now that there is more of it.
const WHOLE: &str = "The next line begins with words you got before, with your name in them, and goes on from there. Do what it asks of you as a whole, but nothing you did already. Draw only what is new in it.";
/// The same without the words from before, because they hold an order that must not run twice.
const GOES_ON: &str = "The next line goes on from the last words with your name in them. Together they may ask something of you: do that now, but nothing you did already.";

/// The user message for one turn. `graph_note`: the diagram, when it changed since this session was seeded.
/// Talk goes as "Heard: …", requests to Robin as "Request: …", in the order they came. Talk with Robin's name in it is
/// marked, as a part of it may be a request.
pub fn turn_message(pieces: &[Piece], graph_note: Option<&Graph>, user_notes: &[String]) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(g) = graph_note {
        lines.push(format!("(Diagram now: {})", g.to_model_json()));
    }
    for n in user_notes {
        lines.push(format!("({n})"));
    }
    let mut heard: Vec<&str> = Vec::new();
    let mut talk = |heard: &mut Vec<&str>, next: Option<String>| {
        if !heard.is_empty() {
            lines.push(format!("Heard: {}", std::mem::take(heard).join(" ")));
        }
        lines.extend(next);
    };
    for p in pieces {
        if let Some(n) = p.note {
            talk(&mut heard, Some(format!("({n})")));
        }
        if p.request {
            talk(&mut heard, Some(format!("Request: {}", p.text)));
        } else if p.maybe {
            talk(&mut heard, Some(format!("{MAYBE}{}", p.text)));
        } else {
            heard.push(&p.text);
        }
    }
    talk(&mut heard, None);
    lines.join("\n")
}

struct Slot {
    s: Session,
    /// The model it was started with.
    step: Step,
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

impl Slot {
    /// `first`: WARM_TURN, or a seed, which the warm-up turn follows.
    fn new(s: Session, step: Step, first: &str, seed_rev: u64) -> Slot {
        Slot {
            s,
            step,
            ready: false,
            init_ok: false,
            started: now_ms(),
            turns: 0,
            first_token_ms: Vec::new(),
            seed_rev,
            warm_left: u8::from(first != WARM_TURN),
            first: Some(first.to_string()),
        }
    }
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
    /// Shapes it put on the board: the number the mark shows.
    shapes: i64,
    bad_lines: u32,
    done: Option<f64>,
    drawn: Option<f64>,
    failed: Option<&'static str>,
    /// The board was cleared while it ran: the rest of its ops belong to what is gone.
    cleared: bool,
    /// The user pointed at something after these words: its highlights are out of date.
    no_mark: bool,
    /// The model says that the drawing is over.
    end: bool,
    /// The model said a part of it is for something other than the drawing.
    elsewhere: bool,
    /// The model sent another name for something the user named by hand, which nobody asked for.
    kept_name: bool,
}

fn ms(a: Option<f64>, b: Option<f64>) -> Value {
    audit::diff(a, b)
}

impl Turn {
    /// The model may end the drawing: its words ask for that, and nothing was asked for after them.
    fn may_end(&self) -> bool {
        let last = |f: fn(&Piece) -> bool| self.pieces.iter().rposition(f);
        last(|p| p.may_end).is_some_and(|e| last(Piece::takes_end_back).is_none_or(|r| r <= e))
    }

    fn record(&self, now: f64) -> Value {
        json!({
            "t": now, "kind": "diagram_turn", "session": self.sid, "turn": self.n, "speech_end": self.speech_end,
            "pieces": self.pieces.len(), "requests": self.pieces.iter().filter(|p| p.request).count(), "words": self.pieces.iter().map(|p| p.words).sum::<usize>(),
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
    /// No next session is made before then: the last one could not run.
    next_from: f64,
    turn: Option<Turn>,
    drawing: Vec<Turn>,
    last_speech: f64,
    recent: VecDeque<String>,
    /// What went to the model since the next session was made.
    missed: VecDeque<String>,
    /// What the user changed on the board since the last turn, for the model.
    notes: Vec<String>,
    lines: LineBuf,
    /// The board page, and when to check that one is open.
    url: String,
    page_check_at: Option<f64>,
    /// The mark says no page opened, until one draws.
    no_page: bool,
    failures: u32,
    /// There is no session until then: Codex refuses new ones, and no other AI can draw.
    retry_at: Option<f64>,
    turns: u32,
    skipped: u32,
    sessions: u32,
    /// "Drew 3 shapes" is up until then; the resting label comes back after.
    status_until: Option<f64>,
    /// "Stop drawing" was said: the turn in flight and the queue finish, until this time at most.
    stopping: Option<f64>,
    /// A lesson's board (teach.rs): no model session, no talk, not saved, not drawing mode.
    lesson: bool,
    /// The text the ring on the board was last placed from.
    pointed_text: String,
    /// Orders to point answered without the model.
    pointed: u32,
    /// How many of the queued pieces were said before the last order to point.
    before_point: usize,
    /// The model ended the drawing while somebody spoke to Robin: it ends after all, unless that asks for more.
    end_waits: bool,
    /// Since when nothing speaks against that end.
    end_clear: Option<f64>,
    /// Claude may not be used: signed out, or not on the user's subscription.
    no_claude: bool,
    /// When to try Codex again, which is still starting.
    codex_at: Option<f64>,
}

impl Active {
    /// Neither what waits for the model nor what is being said may speak against the end of the drawing.
    fn nothing_against_end(&self, now: f64) -> bool {
        !self.queue.iter().any(Piece::takes_end_back) && !self.tracker.against_end(now)
    }

    /// An end that waits, or no longer.
    fn wait_with_end(&mut self, waits: bool) {
        self.end_waits = waits;
        self.end_clear = None;
    }

    /// The user wants to draw: no answer to what was said before ends it.
    fn keep_drawing(&mut self) {
        for p in self.queue.iter_mut().chain(self.turn.iter_mut().flat_map(|t| &mut t.pieces)) {
            p.may_end = false;
        }
        self.wait_with_end(false);
    }

    /// The next session takes over. What was said since it was made is new to it.
    fn swap_session(&mut self) {
        self.cur = self.next.take();
        if !self.missed.is_empty() {
            let said = std::mem::take(&mut self.missed).into_iter().collect::<Vec<_>>().join(" / ");
            self.notes.push(format!("Said before this and drawn already: {said}"));
        }
    }

    fn new(now: f64, url: String, lesson: bool) -> Active {
        Active {
            started: now,
            graph: Graph::default(),
            tracker: Tracker::new(),
            status_until: None,
            queue: Vec::new(),
            cur: None,
            next: None,
            next_from: 0.0,
            turn: None,
            drawing: Vec::new(),
            last_speech: now,
            recent: VecDeque::new(),
            notes: Vec::new(),
            pointed_text: String::new(),
            pointed: 0,
            before_point: 0,
            end_waits: false,
            end_clear: None,
            no_claude: false,
            codex_at: None,
            missed: VecDeque::new(),
            lines: LineBuf::default(),
            url,
            page_check_at: Some(now + PAGE_WAIT_MS),
            no_page: false,
            failures: 0,
            retry_at: None,
            turns: 0,
            skipped: 0,
            sessions: 0,
            stopping: None,
            lesson,
        }
    }
}

/// Keeps the board file current. Outlives a drawing: edits made on the page after "stop drawing" are saved too.
/// The file is built and written on its own thread, in order, so a big scene never stalls the controller.
#[derive(Default)]
struct Saver {
    file: Option<PathBuf>,
    scene: Option<Arc<str>>,
    graph: Value,
    due: Option<f64>,
    /// The revision of the last change that is not the user's, and the one the page's last scene shows.
    need: u64,
    has: u64,
    /// The user was told that this file could not be written, or not with everything in it.
    told: bool,
}

/// A page was asked for what it shows: the board is written when that is here, or at `until`.
struct Closing {
    until: f64,
    /// The save that ends a drawing.
    last: bool,
}

struct SaveJob {
    file: PathBuf,
    scene: Option<Arc<str>>,
    graph: Value,
    /// The save that ends a drawing: the mark says "Diagram saved" once it is written.
    last: bool,
    /// The scene does not show the last changes.
    missing: bool,
}

/// What became of a save job.
struct Saved {
    file: PathBuf,
    last: bool,
    missing: bool,
    ok: bool,
}

impl SaveJob {
    fn run(self) -> Saved {
        let ok = save_doc(&self.file, self.scene.as_deref(), self.graph);
        Saved { file: self.file, last: self.last, missing: self.missing, ok }
    }
}

impl Saver {
    fn mark(&mut self, now: f64) {
        if self.file.is_some() && self.due.is_none() {
            self.due = Some(now + SAVE_DEBOUNCE_MS);
        }
    }

    fn write(&mut self, to: &std::sync::mpsc::Sender<SaveJob>, last: bool) {
        self.due = None;
        if let Some(file) = &self.file {
            let _ = to.send(SaveJob { file: file.clone(), scene: self.scene.clone(), graph: self.graph.clone(), last, missing: self.need > self.has });
        }
    }
}

/// False when the file could not be written.
fn save_doc(file: &std::path::Path, scene: Option<&str>, graph: Value) -> bool {
    let mut doc: Value = scene.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| {
        json!({"type": "excalidraw", "version": 2, "source": "robin", "elements": [], "appState": {"viewBackgroundColor": "#ffffff"}, "files": {}})
    });
    if let Some(o) = doc.as_object_mut() {
        o.insert("robin".into(), json!({ "graph": graph }));
    }
    let r = write_private(file, doc.to_string().as_bytes());
    if let Err(e) = &r {
        eprintln!("robind: board save failed: {e}");
    }
    r.is_ok()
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
    label: Arc<std::sync::Mutex<String>>,
    names: Arc<std::sync::Mutex<Names>>,
    sess_tx: UnboundedSender<(u64, Event)>,
    board_tx: mpsc::Sender<BoardEvent>,
    board: Option<Board>,
    st: Option<Active>,
    /// The graph of the last drawing while its board is still up: what the user changes there is kept and saved.
    after: Option<Graph>,
    closing: Option<Closing>,
    save: Saver,
    saver: std::sync::mpsc::Sender<SaveJob>,
    opened_tx: UnboundedSender<(String, bool)>,
    next_sid: u64,
    idle_at: Option<f64>,
    cwd: PathBuf,
    codex_off_until: f64,
    claude_off_until: f64,
    /// A new drawing asked for while the last one finishes, and everything after it: taken once that is saved.
    waiting: Vec<DgIn>,
    /// One warm Codex session for the next drawing. Nobody waits for it: when it fails it is only thrown away.
    spare: Option<Slot>,
    /// When to look at the spare again: to make one, or to replace one.
    spare_at: Option<f64>,
    /// How many spares in a row failed before their turn.
    spare_fails: u32,
}

async fn run(
    cfg: Config,
    mut rx: UnboundedReceiver<DgIn>,
    out: UnboundedSender<Out>,
    active: Arc<AtomicBool>,
    label: Arc<std::sync::Mutex<String>>,
    names: Arc<std::sync::Mutex<Names>>,
) {
    let (sess_tx, mut sess_rx) = mpsc::unbounded_channel();
    let (board_tx, mut board_rx) = mpsc::channel(board::EVENTS_QUEUE);
    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel();
    let (saver, jobs) = std::sync::mpsc::channel::<SaveJob>();
    let (saved_tx, mut saved_rx) = mpsc::unbounded_channel();
    let writer = std::thread::spawn(move || {
        for job in jobs {
            let _ = saved_tx.send(job.run());
        }
    });
    let cwd = std::env::temp_dir().join("robin-diagram");
    let mut c = Ctl {
        cfg,
        out,
        active,
        label,
        names,
        sess_tx,
        board_tx,
        board: None,
        st: None,
        after: None,
        closing: None,
        save: Saver::default(),
        saver,
        opened_tx,
        next_sid: 0,
        idle_at: None,
        cwd,
        codex_off_until: 0.0,
        claude_off_until: 0.0,
        waiting: Vec::new(),
        spare: None,
        spare_at: None,
        spare_fails: 0,
    };
    // Its thread waits for the app-server, which is starting now too.
    if c.wants_spare() {
        c.make_spare(now_ms());
    }
    loop {
        let sleep = c.deadline().map(|d| Duration::from_secs_f64(((d - now_ms()).max(0.0)) / 1000.0)).unwrap_or(Duration::from_secs(3600));
        tokio::select! {
            m = rx.recv() => match m {
                Some(DgIn::Shutdown) | None => {
                    c.quit(&mut board_rx).await;
                    break;
                }
                Some(m) => c.take(m).await,
            },
            Some((sid, ev)) = sess_rx.recv() => c.on_session(sid, ev).await,
            Some(ev) = board_rx.recv() => c.on_board(ev),
            Some((url, ok)) = opened_rx.recv() => c.on_opened(&url, ok),
            Some(s) = saved_rx.recv() => c.on_saved(s),
            _ = tokio::time::sleep(sleep) => c.tick().await,
        }
        c.go_on().await;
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
        min(self.closing.as_ref().map(|w| w.until));
        min(self.idle_at);
        if self.nobody_draws() {
            min(self.spare_at);
        }
        if let Some(st) = &self.st {
            min(st.page_check_at);
            min(st.status_until);
            min(st.codex_at);
            min(st.tracker.deadline());
            if st.end_waits && st.turn.is_none() && st.stopping.is_none() {
                let now = now_ms();
                if st.nothing_against_end(now) {
                    min(Some(st.end_clear.map_or(0.0, |t| t + END_CLEAR_MS)));
                }
                min(st.tracker.call_ends(now));
            }
            if !st.lesson {
                min(Some(st.last_speech + IDLE_END_MS));
            }
            min(st.stopping);
            min(st.retry_at);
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

    /// The model a session that starts now asks: the first one whose AI works. When none does, one that is there.
    fn step(&self, now: f64) -> Option<Step> {
        let there = |s: &&Step| self.there(s);
        let works = |s: &&Step| if s.backend == "codex" { self.codex_works(now) } else { now >= self.claude_off_until };
        let mut steps = self.cfg.ai.steps.iter().filter(there);
        let last = steps.clone().last();
        steps.find(works).or(last).cloned()
    }

    /// The AI of this step is on this Mac, and this drawing did not meet a Claude it may not use.
    fn there(&self, s: &Step) -> bool {
        match s.backend.as_str() {
            "codex" => self.cfg.ai.codex.is_some(),
            "claude" => self.cfg.ai.claude.is_some() && !self.st.as_ref().is_some_and(|st| st.no_claude),
            _ => false,
        }
    }

    /// The drawing may use this AI: a model of the role is on it, and it is there.
    fn may_use(&self, ai: &str) -> bool {
        self.cfg.ai.steps.iter().any(|s| s.backend == ai && self.there(s))
    }

    /// The AI of a session failed: it is left alone for a while. True when the other one takes over.
    fn take_over(&mut self, codex: bool, now: f64) -> bool {
        let other = if codex { "claude" } else { "codex" };
        let yes = self.cfg.ai.steps.iter().any(|s| s.backend == other && self.there(s)) && (codex || self.codex_works(now));
        if codex {
            self.codex_off_until = now + CODEX_OFF_MS;
        } else if yes {
            self.claude_off_until = now + CODEX_OFF_MS;
        }
        yes
    }

    /// No other AI of the chain can take over from Codex.
    fn codex_alone(&self) -> bool {
        let mut after = self.cfg.ai.steps.iter().skip_while(|s| s.backend != "codex");
        !after.any(|s| s.backend != "codex" && self.there(s))
    }

    /// Why Codex, when it is the AI to ask now, opens no session, and for how many ms.
    fn codex_wait(&self, now: f64) -> Option<(String, f64)> {
        self.step(now).filter(|s| s.backend == "codex")?;
        let codex = self.cfg.ai.codex.as_ref()?;
        Some((codex.fault()?, codex.retry_in()?.as_secs_f64() * 1000.0))
    }

    /// The AI to name when no session starts.
    fn ai_name(&self) -> &'static str {
        if self.cfg.ai.steps.iter().any(|s| s.backend == "claude") { "Claude" } else { "Codex" }
    }

    async fn spawn_session(&mut self, first: &str, seed_rev: u64) -> Option<Slot> {
        self.next_sid += 1;
        let step = self.step(now_ms())?;
        let spawned = if let Some(c) = self.cfg.ai.codex.clone().filter(|_| step.backend == "codex") {
            if self.claude().is_none() && c.fault().as_deref() == Some("codex_limit") {
                // It takes nothing until the limit is over, and nobody else can draw.
                return None;
            }
            // Asked also after it failed, when no other AI can draw: the user may have signed in since.
            let s = Session::spawn_codex(self.next_sid, c, &step.model, effort(&step), self.sess_tx.clone());
            s.set_alone(self.codex_alone());
            Ok(s)
        } else {
            let claude = self.claude()?;
            let _ = std::fs::create_dir_all(&self.cwd);
            Session::spawn(self.next_sid, &claude, &step.model, effort(&step), &self.cwd, self.sess_tx.clone())
        };
        match spawned {
            Ok(s) => {
                let mut slot = Slot::new(s, step, first, seed_rev);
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

    /// No drawing of the user's is up. A lesson's board has no model session.
    fn nobody_draws(&self) -> bool {
        self.st.as_ref().is_none_or(|st| st.lesson)
    }

    /// The model of the spare: the drawing's first one, when that is Codex. A Claude process is not kept.
    fn spare_step(&self) -> Option<&Step> {
        self.cfg.ai.steps.first().filter(|s| s.backend == "codex" && self.cfg.spare && self.there(s))
    }

    fn wants_spare(&self) -> bool {
        self.spare_step().is_some()
    }

    /// Another model draws. Only a change of the model the spare is on costs the spare, and a new one is warmed at once.
    fn set_models(&mut self, ai: Models, now: f64) {
        let old = self.spare_step().cloned();
        let other = self.cfg.ai.steps != ai.steps;
        if other {
            // The user chose again: every AI gets another try.
            (self.codex_off_until, self.claude_off_until) = (0.0, 0.0);
        }
        self.cfg.ai = ai;
        let step = self.step(now);
        if let Some(st) = self.st.as_mut().filter(|_| other) {
            // The session that draws stays. The one after it is on the new model, and so is one that waited for the old.
            if let Some(n) = st.next.take_if(|n| Some(&n.step) != step.as_ref()) {
                n.s.kill();
            }
            st.next_from = 0.0;
            st.retry_at = st.retry_at.map(|_| now);
        }
        let alone = self.codex_alone();
        let drawing = self.st.iter().flat_map(|st| [&st.cur, &st.next]).flatten();
        for s in self.spare.iter().chain(drawing) {
            s.s.set_alone(alone);
        }
        let on = |s: &Slot| self.cfg.ai.codex.as_ref().is_some_and(|c| s.s.is_on(c));
        if self.spare_step() == old.as_ref() && self.spare.as_ref().is_none_or(on) {
            return;
        }
        self.drop_spare();
        (self.spare_at, self.spare_fails) = (None, 0);
        if self.wants_spare() {
            if self.nobody_draws() {
                self.make_spare(now);
            } else {
                // `check_spare` makes it when the drawing is over.
                self.spare_at = Some(now);
            }
        }
    }

    /// Warms a session on Codex for the next drawing.
    fn make_spare(&mut self, now: f64) {
        self.spare_at = None;
        let Some((codex, step)) = self.cfg.ai.codex.clone().zip(self.spare_step().cloned()) else { return };
        self.next_sid += 1;
        let s = Session::spawn_codex(self.next_sid, codex, &step.model, effort(&step), self.sess_tx.clone());
        s.set_unasked(true);
        s.set_alone(self.codex_alone());
        self.spare = Some(Slot::new(s, step, WARM_TURN, 0));
        self.spare_at = Some(now + SPARE_CHECK_MS);
    }

    fn drop_spare(&mut self) {
        if let Some(s) = self.spare.take() {
            s.s.kill();
        }
    }

    fn codex_works(&self, now: f64) -> bool {
        self.cfg.ai.codex.as_ref().is_some_and(|c| c.is_up()) && now >= self.codex_off_until
    }

    /// The drawing may use Codex, and it runs or a start may still bring it up: nothing says that the user has to do
    /// something first. After it failed it is left alone for a while, unless no other AI can draw.
    fn codex_may_start(&self, now: f64) -> bool {
        let refuses = |c: &crate::codex::Codex| c.fault().is_some_and(|e| crate::codex::needs_sign_in(&e) || e == "codex_limit");
        let off = now < self.codex_off_until && self.claude().is_some();
        !off && self.may_use("codex") && self.cfg.ai.codex.as_ref().is_some_and(|c| !refuses(c))
    }

    fn is_new(&self, now: f64) -> bool {
        self.st.as_ref().is_some_and(|st| now < st.started + CODEX_WAIT_MS)
    }

    /// The drawing is new and can still wait for a Codex that is starting.
    fn codex_comes(&self, now: f64) -> bool {
        self.is_new(now) && self.codex_may_start(now)
    }

    /// The Claude CLI, when a model of the drawing is on it. None after this drawing met one it may not use.
    fn claude(&self) -> Option<PathBuf> {
        self.cfg.ai.claude.clone().filter(|_| self.may_use("claude"))
    }

    /// Neither Codex nor Claude serves the new drawing: what the mark says, and a card with what to do about it.
    fn no_model(&self) -> &'static str {
        let codex = self.cfg.ai.codex.as_ref().filter(|_| self.may_use("codex") && self.claude().is_none());
        let Some(codex) = codex else { return "Claude did not start" };
        let text = match codex.fault().as_deref() {
            None | Some("codex_timeout" | "codex_down" | "codex_error") => CODEX_LATE,
            Some(e) => crate::look::model_down(e).unwrap_or(crate::look::ERR_NO_CLAUDE),
        };
        self.send(Out::Send(Outgoing::Card { text: text.into(), ttl_ms: crate::look::card_ttl(text), error: true }));
        if codex.fault().as_deref() == Some("codex_limit") { Problem::Limit.label(true) } else { "Codex did not start" }
    }

    /// A drawing that starts now can use the spare.
    fn spare_good(&self, now: f64) -> bool {
        let (Some(s), Some(codex)) = (&self.spare, &self.cfg.ai.codex) else { return false };
        self.codex_works(now) && s.s.is_on(codex) && now - s.started < if s.ready { SPARE_MAX_AGE_MS } else { SPARE_WARM_MS }
    }

    /// While nobody draws: a spare is there, and it is a good one.
    fn check_spare(&mut self, now: f64) {
        self.spare_at = self.wants_spare().then_some(now + SPARE_CHECK_MS);
        if self.spare_good(now) {
            return;
        }
        let stuck = self.spare.as_ref().filter(|s| !s.ready).map(|s| s.first.is_none());
        self.drop_spare();
        if let Some(billed) = stuck {
            self.spare_failed(now, billed);
        } else if now >= self.codex_off_until && self.codex_may_start(now) {
            self.make_spare(now);
        }
    }

    /// When the next spare is made. `billed`: its warm-up turn went out. Before that, a busy Mac made the app-server or
    /// the thread miss its start: the next try comes soon, and starts the app-server when that is what failed.
    fn spare_failed(&mut self, now: f64, billed: bool) {
        let wait = if billed {
            SPARE_RETRY_MS
        } else {
            self.spare_fails += 1;
            (SPARE_AGAIN_MS * f64::from(1u32 << (self.spare_fails - 1).min(16))).min(SPARE_RETRY_MS)
        };
        self.spare_at = Some(now + wait);
    }

    /// The spare for a drawing that starts now. One that is no good is thrown away.
    fn take_spare(&mut self, now: f64) -> Option<Slot> {
        // Its app-server is starting: without Claude nothing is faster.
        let opening = self.spare.as_ref().is_some_and(|s| s.first.is_some()) && self.claude().is_none() && self.codex_comes(now);
        if !opening && !self.spare_good(now) {
            self.drop_spare();
            return None;
        }
        let s = self.spare.take()?;
        s.s.set_unasked(false);
        eprintln!("robind: diagram session {} was a spare, ready={} age={:.0} s", s.s.id, s.ready, (now - s.started) / 1000.0);
        Some(s)
    }

    /// The spare warms up. It passes the same checks as a session somebody waits for, but a problem is not shown: the
    /// next start meets it again and says so.
    async fn on_spare(&mut self, now: f64, ev: Event) {
        let Some(slot) = self.spare.as_mut() else { return };
        // Only a thread that never opened ends before the first message.
        let billed = slot.first.is_none() || ev != Event::Exited;
        let ok = match ev {
            Event::Account(a) => match slot.first.take() {
                Some(first) if a.check().is_ok() => slot.s.send(&first).await.is_ok(),
                _ => false,
            },
            Event::Init { api_key_source } => {
                slot.init_ok = api_key_source == "none";
                slot.init_ok
            }
            Event::Delta(_) | Event::ApiError(_) => true,
            Event::Result { is_error, .. } => {
                slot.ready = slot.init_ok && !is_error;
                slot.ready
            }
            Event::Exited => false,
        };
        if !ok {
            eprintln!("robind: spare diagram session failed billed={billed}");
            self.drop_spare();
            self.spare_failed(now, billed);
        } else if slot.ready {
            eprintln!("robind: spare diagram session {} ready in {:.0} ms", slot.s.id, now - slot.started);
            self.spare_fails = 0;
        }
    }

    /// The last drawing still finishes, or its board is about to be saved.
    fn ending(&self) -> bool {
        self.closing.is_some() || self.st.as_ref().is_some_and(|st| st.stopping.is_some())
    }

    /// A message for the drawing. A new drawing waits until the last one is saved, and so does all that comes after it.
    async fn take(&mut self, m: DgIn) {
        let opens = matches!(m, DgIn::Cmd(DiagramCmd::Start { .. })) || self.st.is_none() && matches!(m, DgIn::LessonOps(_) | DgIn::LessonMsg(_));
        // A new board closes the page of the last one, which may show changes that are not saved yet.
        if self.ending() && (opens || !self.waiting.is_empty()) || opens && self.st.is_none() && self.ask_page(now_ms(), false) {
            // The last drawing still gets what was said before its "stop drawing".
            self.waiting.push(m);
            return;
        }
        self.handle(m).await;
    }

    async fn handle(&mut self, m: DgIn) {
        match m {
            DgIn::Cmd(DiagramCmd::Start { topic }) => self.start(topic).await,
            DgIn::Cmd(DiagramCmd::Stop) => self.ask_stop().await,
            DgIn::Cmd(DiagramCmd::Clear) => self.clear_board(),
            DgIn::Reset => self.reset().await,
            DgIn::Transcript { t, robin, goes_on } => {
                self.on_transcript(&t, robin).await;
                if let Some(st) = self.st.as_mut().filter(|_| goes_on) {
                    st.tracker.order_goes_on(now_ms());
                }
            }
            DgIn::Request { text, speech_end } => self.on_request(&text, speech_end).await,
            DgIn::Voice { t, held_the } => {
                if let Some(st) = self.st.as_mut() {
                    st.tracker.on_voice(t);
                    if let Some(before) = held_the {
                        st.tracker.on_held_the(t, before);
                    }
                }
            }
            DgIn::LessonOps(ops) => self.lesson_ops(&ops).await,
            DgIn::LessonEnd => self.end_lesson(),
            DgIn::LessonMsg(m) => self.lesson_msg(&m).await,
            DgIn::Models(ai) => self.set_models(ai, now_ms()),
            DgIn::Shutdown => self.stop("shutdown", None),
        }
        // Somebody speaks up: the quiet before a waiting end begins again after that.
        if let Some(st) = self.st.as_mut().filter(|st| st.end_clear.is_some() && !st.nothing_against_end(now_ms())) {
            st.end_clear = None;
        }
    }

    /// The last drawing has finished: what waited for that is taken, in order.
    async fn go_on(&mut self) {
        if self.waiting.is_empty() || self.ending() {
            return;
        }
        let mut waited = std::mem::take(&mut self.waiting).into_iter();
        // The first one opens the new board. The page of the old one was asked already.
        if let Some(m) = waited.next() {
            self.handle(m).await;
        }
        for m in waited {
            self.take(m).await;
        }
    }

    /// What to draw, from "Robin, start a diagram of our onboarding flow": a request the model obeys first.
    fn topic_request(topic: &str) -> String {
        format!("start a diagram of {topic}. Make that the title.")
    }

    async fn start(&mut self, topic: Option<String>) {
        let now = now_ms();
        // The user's own drawing takes the board from a lesson.
        self.end_lesson();
        if let Some(st) = self.st.as_mut() {
            if let Some(t) = &topic {
                let pieces = st.tracker.request(&Self::topic_request(t), None);
                self.enqueue(pieces).await;
            }
            let Some(st) = self.st.as_mut() else { return };
            st.keep_drawing();
            // Already drawing. If the page was closed, open it again.
            let url = st.url.clone();
            let closed = self.board.as_ref().is_some_and(|b| b.page_count() == 0);
            if closed {
                st.page_check_at = Some(now + PAGE_WAIT_MS);
                st.no_page = false;
            }
            self.presence(PresenceState::Listening, None);
            let label = self.resting_label();
            self.presence(PresenceState::Drawing, Some(&label));
            if closed {
                self.open_board(&url);
            }
            // Talk that waited with the end.
            self.send_next().await;
            return;
        }
        if !self.cfg.ai.steps.iter().any(|s| self.there(s)) {
            let (why, label) = match self.ai_name() {
                "Claude" => ("claude_cli_missing", "Claude CLI not found"),
                _ => ("codex_cli_missing", "Codex CLI not found"),
            };
            self.fail_start(why, label);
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
                eprintln!("robind: boards folder failed kind={:?}", e.kind());
                self.fail_start("boards_dir", "Cannot save boards");
                return;
            }
        };
        let url = self.board.as_ref().unwrap().reset();
        if self.save.due.is_some() {
            self.save.write(&self.saver, false);
        }
        let file = new_board_file(&dir, self.save.file.as_deref());
        self.save = Saver { file: Some(file), ..Default::default() };
        self.after = None;
        self.st = Some(Active::new(now, url.clone(), false));
        let slot = match self.take_spare(now) {
            Some(s) => {
                self.st.as_mut().unwrap().sessions += 1;
                Some(s)
            }
            None => self.spawn_session(WARM_TURN, 0).await,
        };
        if slot.is_none() {
            let label = self.no_model();
            self.st = None;
            self.fail_start("claude_start", label);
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
        self.set_resting(DRAWING_LABEL);
        self.presence(PresenceState::Drawing, Some(DRAWING_LABEL));
        self.audit(json!({"t": now, "kind": "diagram_start", "topic": topic.is_some()}));
        self.save.mark(now);
        if let Some(t) = topic {
            let pieces = self.st.as_mut().map(|st| st.tracker.request(&Self::topic_request(&t), None)).unwrap_or_default();
            self.enqueue(pieces).await;
        }
    }

    /// The label the mark rests on while drawing. The hint shows once a few turns drew nothing on an empty board.
    fn resting_label(&self) -> String {
        match &self.st {
            Some(st) if st.no_page => NO_PAGE_LABEL.to_string(),
            Some(st) if st.turns >= HINT_AFTER_TURNS && st.graph.nodes.is_empty() => HINT_LABEL.to_string(),
            _ => DRAWING_LABEL.to_string(),
        }
    }

    fn set_resting(&self, label: &str) {
        if let Ok(mut l) = self.label.lock() {
            *l = label.to_string();
        }
    }

    /// After a turn: what it did, for a moment, then the resting label. `kept_name`: a name the user gave by hand stayed.
    fn turn_label(&mut self, now: f64, shapes: i64, kept_name: bool) {
        let resting = self.resting_label();
        self.set_resting(&resting);
        let Some(st) = self.st.as_mut() else { return };
        // Nobody sees what is drawn: the mark goes on saying that.
        if st.stopping.is_some() || st.no_page {
            return;
        }
        let text = match shapes {
            0 if st.graph.nodes.is_empty() => "Nothing to draw yet".to_string(),
            0 if kept_name => "Kept the name you typed".to_string(),
            0 => "Nothing new to draw".to_string(),
            1 => "Drew 1 shape".to_string(),
            n => format!("Drew {n} shapes"),
        };
        st.status_until = Some(now + TURN_LABEL_MS);
        self.presence(PresenceState::Drawing, Some(&text));
    }

    async fn on_request(&mut self, text: &str, speech_end: Option<f64>) {
        let stopped = self.st.as_ref().is_none_or(|st| st.stopping.is_some() || st.lesson);
        if stopped {
            // The drawing ended (or is ending) before the request came: say so instead of leaving "Drawing that…".
            if self.st.is_none() {
                self.active.store(false, Ordering::SeqCst);
            }
            self.presence(PresenceState::Error, Some(STOPPED_LABEL));
            if self.st.is_none() {
                self.idle_at = Some(now_ms() + SAVED_LABEL_MS);
            }
            return;
        }
        let Some(st) = self.st.as_mut() else { return };
        if debug_text() {
            eprintln!("robind: [debug] request {text:?}");
        }
        st.last_speech = now_ms();
        if let Some(ids) = point::asked(text, &Names::of(&st.graph)) {
            let ids = ids.into_iter().map(|i| st.graph.nodes[i].id.clone()).collect();
            self.point_at(ids, speech_end);
            self.send_next().await;
            return;
        }
        // The app knows no end of speech when the room is loud: it ended by now.
        let pieces = st.tracker.request(text, speech_end.or(Some(st.last_speech)));
        self.enqueue(pieces).await;
    }

    /// "Robin, point at the gateway": the shapes are on the board, so they light up now, without a model turn.
    fn point_at(&mut self, ids: Vec<String>, speech_end: Option<f64>) {
        let now = now_ms();
        let Some(st) = self.st.as_mut() else { return };
        st.keep_drawing();
        st.tracker.called = None;
        st.pointed += 1;
        st.before_point = st.queue.len();
        if let Some(t) = st.turn.as_mut() {
            t.no_mark = true;
        }
        st.notes.push(format!("Highlighted now, as asked: {}", ids.join(", ")));
        let first = ids[0].clone();
        if st.graph.apply(&graph::Op::Highlight { ids }).unwrap_or(false) {
            self.changed(now);
        }
        self.ring(&first, true);
        eprintln!("robind: diagram pointed ms={}", audit::diff(speech_end, Some(now)));
        let label = self.resting_label();
        self.presence(PresenceState::Drawing, Some(&label));
    }

    /// The ring around one shape. The page takes it off by itself. `show`: bring the shape into view.
    fn ring(&self, node: &str, show: bool) {
        if let Some(b) = &self.board {
            b.broadcast(json!({"type": "point", "node": node, "show": show}).to_string(), false);
        }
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
        self.say_no_page();
    }

    fn say_no_page(&mut self) {
        let Some(st) = self.st.as_mut() else { return };
        st.no_page = !st.lesson;
        let label = if st.lesson { NO_LESSON_PAGE_LABEL } else { NO_PAGE_LABEL };
        self.presence(PresenceState::Error, Some(label));
    }

    fn fail_start(&mut self, code: &str, label: &str) {
        let now = now_ms();
        // robind marks drawing on as soon as it asks for it, so requests are not refused meanwhile.
        self.active.store(false, Ordering::SeqCst);
        self.audit(json!({"t": now, "kind": "diagram_error", "error": code}));
        self.presence(PresenceState::Error, Some(label));
        self.idle_at = Some(now + SAVED_LABEL_MS);
    }

    /// "Robin, stop drawing": what was said before it is still drawn. The turn in flight and the queue finish (at most
    /// STOP_FINISH_MS), then the drawing ends.
    async fn ask_stop(&mut self) {
        let now = now_ms();
        if self.st.as_ref().is_some_and(|st| st.lesson) {
            self.end_lesson();
            self.presence(PresenceState::Idle, None);
            return;
        }
        let Some(st) = self.st.as_mut() else { return };
        if st.stopping.is_some() {
            return;
        }
        let pieces = st.tracker.drain(now);
        st.stopping = Some(now + STOP_FINISH_MS);
        self.enqueue_pieces(pieces);
        self.send_next().await;
        self.presence(PresenceState::Drawing, Some("Finishing\u{2026}"));
        self.finish_stop_if_done();
    }

    /// Stopping and nothing left to draw: end it.
    fn finish_stop_if_done(&mut self) {
        let Some(st) = self.st.as_ref() else { return };
        if st.stopping.is_some() && st.turn.is_none() && st.queue.is_empty() {
            self.stop("asked", None);
        }
    }

    /// The app connected again or went away.
    async fn reset(&mut self) {
        let Some(st) = self.st.as_mut() else { return };
        let pieces = st.tracker.reset(now_ms());
        self.enqueue(pieces).await;
    }

    /// "Robin, clear the board": everything goes. The model is told, so it does not draw it again.
    fn clear_board(&mut self) {
        let now = now_ms();
        let Some(st) = self.st.as_mut() else { return };
        if st.stopping.is_some() {
            return;
        }
        // What was said before goes too: talk not sent yet, and the rest of the turn in flight.
        st.tracker.drain(now);
        st.queue.clear();
        st.before_point = 0;
        st.wait_with_end(false);
        st.recent.clear();
        st.missed.clear();
        if let Some(t) = st.turn.as_mut() {
            t.cleared = true;
        }
        st.graph.clear();
        st.notes.push("The user cleared the board: it is empty now. Start again from what is said next.".into());
        if let Some(c) = st.cur.as_mut() {
            c.seed_rev = st.graph.rev;
        }
        self.changed(now);
        if let Some(st) = self.st.as_mut() {
            st.status_until = Some(now + TURN_LABEL_MS);
        }
        self.presence(PresenceState::Drawing, Some("Board cleared"));
    }

    /// Ends the drawing: sessions stop, the board is saved, the pill says so (on_saved, once it is written).
    fn stop(&mut self, reason: &str, error: Option<&str>) {
        if self.st.as_ref().is_some_and(|st| st.lesson) {
            return self.end_lesson();
        }
        let Some(mut st) = self.st.take() else { return };
        let now = now_ms();
        // A new drawing that waits for this one counts as drawing: the talk now is for it, not commands.
        self.active.store(!self.waiting.is_empty(), Ordering::SeqCst);
        self.set_resting(DRAWING_LABEL);
        if let Ok(mut l) = self.names.lock() {
            *l = Names::default();
        }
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
        if !self.ask_page(now, error.is_none()) {
            self.save.write(&self.saver, error.is_none());
        }
        self.audit(json!({
            "t": now, "kind": "diagram_end", "reason": reason, "error": error,
            "turns": st.turns, "skipped": st.skipped, "sessions": st.sessions,
            "nodes": st.graph.nodes.len(), "edges": st.graph.edges.len(), "groups": st.graph.groups.len(),
            "heard_words": st.tracker.heard_words, "sent_words": st.tracker.sent_words, "robin_words": st.tracker.robin_words, "pointed": st.pointed,
            "ms_total": audit::diff(Some(st.started), Some(now)),
        }));
        if let Some(e) = error {
            self.presence(PresenceState::Error, Some(e));
        }
        self.idle_at = Some(now + SAVED_LABEL_MS);
        self.spare_at = Some(now);
        self.after = Some(st.graph);
    }

    /// Asks the page for what it shows now. The board is written when that is here (`close`). False: nothing to wait for.
    fn ask_page(&mut self, now: f64, last: bool) -> bool {
        let Some(b) = self.board.as_ref().filter(|b| self.save.file.is_some() && b.page_count() > 0) else { return false };
        b.broadcast(json!({"type": "save"}).to_string(), false);
        self.closing = Some(Closing { until: now + PAGE_SAVE_MS, last });
        true
    }

    /// robind quits: the drawing ends, and the file gets what the page shows.
    async fn quit(&mut self, pages: &mut mpsc::Receiver<BoardEvent>) {
        self.stop("shutdown", None);
        self.drop_spare();
        if self.closing.is_none() && !self.ask_page(now_ms(), false) && self.save.due.is_some() {
            self.save.write(&self.saver, false);
        }
        while let Some(left) = self.closing.as_ref().map(|w| (w.until - now_ms()).max(0.0)) {
            match tokio::time::timeout(Duration::from_secs_f64(left / 1000.0), pages.recv()).await {
                Ok(Some(ev)) => self.on_board(ev),
                _ => self.close(),
            }
        }
    }

    /// The page sent what it shows, or took too long.
    fn close(&mut self) {
        if let Some(w) = self.closing.take() {
            self.save.write(&self.saver, w.last);
        }
    }

    /// The writer thread finished a save. A failed one is tried again while its board is the current one.
    fn on_saved(&mut self, s: Saved) {
        let now = now_ms();
        let current = self.save.file.as_ref() == Some(&s.file);
        if current && !s.ok {
            self.save.due.get_or_insert(now + SAVE_RETRY_MS);
        }
        if self.st.is_some() {
            // The next drawing has the mark.
            if s.last && (!s.ok || s.missing) {
                let text = if s.ok { "The last diagram was saved without its last changes." } else { "Could not save the last diagram." };
                self.send(Out::Send(Outgoing::Card { text: text.into(), ttl_ms: crate::look::card_ttl(text), error: true }));
            }
            return;
        }
        if let Some(b) = self.board.as_ref().filter(|_| current && !(s.ok && s.missing)) {
            b.broadcast(json!({"type": "status", "text": if s.ok { "Saved" } else { "Not saved" }}).to_string(), false);
        }
        if s.ok && s.missing {
            if !s.last {
                return;
            }
            self.save.told |= current;
            self.presence(PresenceState::Error, Some(SAVED_PART_LABEL));
        } else if s.ok {
            // Said too when an earlier try failed and the user was told.
            let told = current && std::mem::take(&mut self.save.told);
            if !s.last && !told {
                return;
            }
            self.presence(PresenceState::Done, Some("Diagram saved"));
        } else {
            if current && std::mem::replace(&mut self.save.told, true) {
                return;
            }
            self.presence(PresenceState::Error, Some("Could not save the diagram"));
        }
        self.idle_at = Some(now + SAVED_LABEL_MS);
    }

    fn push_graph(&mut self) {
        if let Some(st) = &mut self.st {
            let names = Names::of(&st.graph);
            st.tracker.shapes.clone_from(&names.shapes);
            if let Ok(mut l) = self.names.lock() {
                *l = names;
            }
        }
        let Some(graph) = self.st.as_ref().map(|st| &st.graph).or(self.after.as_ref()) else { return };
        self.save.graph = graph.to_json();
        if let Some(b) = &self.board {
            b.broadcast(json!({"type": "graph", "rev": graph.rev, "graph": self.save.graph}).to_string(), true);
        }
    }

    /// Robin changed the drawing: the page shows it, and its scene is saved. Without a page neither happens.
    fn changed(&mut self, now: f64) {
        self.push_graph();
        self.save.mark(now);
        let Some(st) = self.st.as_mut() else { return };
        self.save.need = st.graph.rev;
        if !st.no_page && self.board.as_ref().is_some_and(|b| b.page_count() == 0) {
            st.page_check_at.get_or_insert(now + PAGE_GONE_MS);
        }
    }

    async fn on_transcript(&mut self, t: &Transcript, robin: bool) {
        let now = now_ms();
        let Some(st) = self.st.as_mut() else { return };
        if st.stopping.is_some() || st.lesson {
            return;
        }
        if !t.text.trim().is_empty() {
            st.last_speech = now;
        }
        if debug_text() {
            eprintln!("robind: [debug] heard u{} final={} robin={robin} quiet={:?} {:?}", t.utterance, t.is_final, t.t_speech_end.map(|x| (now - x).round()), t.text);
        }
        st.tracker.turn_runs = st.turn.is_some();
        let pieces = st.tracker.on_transcript(now, t, robin);
        // The ring follows what is being explained, on every partial text: no model turn could keep up.
        if !robin && st.pointed_text != t.text {
            st.pointed_text.clone_from(&t.text);
            if let Some(id) = point::talked_about(&t.text, &Names::of(&st.graph)) {
                let id = st.graph.nodes[id].id.clone();
                self.ring(&id, false);
            }
        }
        self.enqueue(pieces).await;
    }

    /// A card about an order that the model does not get. "Drawing that…" goes with it, as no turn may follow.
    fn tell(&self, text: &str) {
        self.send(Out::Send(Outgoing::Card { text: text.into(), ttl_ms: 4000, error: false }));
        self.presence(PresenceState::Drawing, Some(&self.resting_label()));
    }

    async fn enqueue(&mut self, pieces: Vec<Piece>) {
        self.enqueue_pieces(pieces);
        self.send_next().await;
    }

    fn enqueue_pieces(&mut self, pieces: Vec<Piece>) {
        for p in pieces {
            let Some(st) = self.st.as_mut() else { return };
            if p.no_name {
                let text = if st.stopping.is_some() {
                    NOT_REMOVED
                } else {
                    // The answer changes the drawing: it does not end before.
                    st.keep_drawing();
                    REMOVE_WHAT
                };
                self.tell(text);
                continue;
            }
            st.recent.push_back(p.text.clone());
            while st.recent.len() > RECENT_PIECES {
                st.recent.pop_front();
            }
            st.queue.push(p);
        }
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
            st.swap_session();
        }
        // Nothing in it speaks against the end that waits: it is for the room, and `tick` ends the drawing.
        if st.end_waits && st.stopping.is_none() && !st.queue.iter().any(Piece::takes_end_back) {
            return;
        }
        let Some(cur) = st.cur.as_mut() else { return };
        if !cur.ready {
            return;
        }
        // Words that may end the drawing go without the requests after them: the model draws nothing said after an end.
        let end = st.queue.iter().position(|p| p.may_end).filter(|&e| st.queue[e + 1..].iter().any(Piece::takes_end_back));
        let later = st.queue.split_off(end.map_or(st.queue.len(), |e| e + 1));
        let mut pieces = std::mem::replace(&mut st.queue, later);
        let old = st.before_point.min(pieces.len());
        st.before_point -= old;
        let no_mark = old > 0 && !pieces[old..].iter().any(|p| p.request || p.maybe);
        // A box somebody asks for is shown now if the drawing holds it back. The model hears of it in the note.
        if let Some(p) = pieces.first_mut() {
            p.opens |= st.graph.is_blank();
        }
        let had = st.graph.shapes();
        let orders = pieces.iter().filter(|p| (p.request || p.maybe) && phrase::box_order(&p.text, p.opens) == phrase::BoxOrder::Yes);
        let shown = st.graph.begin_turn(orders.map(|p| p.text.as_str()));
        let shapes = st.graph.shapes() as i64 - had as i64;
        let note = (st.graph.rev != cur.seed_rev).then_some(&st.graph);
        let mut notes = std::mem::take(&mut st.notes);
        if st.next.is_some() {
            st.missed.extend(pieces.iter().map(|p| p.text.clone()));
            st.missed.drain(..st.missed.len().saturating_sub(RECENT_PIECES));
        }
        if st.end_waits {
            notes.push(END_WAITS.into());
        }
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
            first_op: shown.then_some(now),
            first_rev: shown.then_some(st.graph.rev),
            ops: 0,
            changed: u32::from(shown),
            shapes,
            bad_lines: 0,
            done: None,
            drawn: None,
            failed: None,
            cleared: false,
            no_mark,
            end: false,
            elsewhere: false,
            kept_name: false,
        });
        if shown {
            self.changed(now);
        }
        let Some(cur) = self.st.as_mut().and_then(|st| st.cur.as_mut()) else { return };
        if let Err(e) = cur.s.send(&text).await {
            eprintln!("robind: diagram session write failed: {e}");
            Box::pin(self.session_failed(now, "write")).await;
        }
    }

    async fn on_session(&mut self, sid: u64, ev: Event) {
        let now = now_ms();
        if self.spare.as_ref().is_some_and(|s| s.s.id == sid) {
            return self.on_spare(now, ev).await;
        }
        let no_claude = self.claude().is_none();
        let Some(st) = self.st.as_mut() else { return };
        let is_cur = st.cur.as_ref().is_some_and(|s| s.s.id == sid);
        let is_next = st.next.as_ref().is_some_and(|s| s.s.id == sid);
        if !is_cur && !is_next {
            return;
        }
        let slot = if is_cur { st.cur.as_mut().unwrap() } else { st.next.as_mut().unwrap() };
        let codex = slot.s.is_codex();
        match ev {
            Event::Init { api_key_source } => {
                if api_key_source != "none" {
                    // Refuse to run on an API key: drawing must use the user's subscription.
                    eprintln!("robind: claude reports apiKeySource={api_key_source}; refusing");
                    if is_next {
                        return self.next_failed(now);
                    }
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
                Err(_) if is_next => self.next_failed(now),
                // Codex is up or still starting: the drawing goes there, and Claude is not asked again.
                Err(_) if is_cur && !codex && self.codex_comes(now) => {
                    let st = self.st.as_mut().unwrap();
                    if let Some(old) = st.cur.take() {
                        old.s.kill();
                    }
                    (st.no_claude, st.codex_at) = (true, Some(now));
                }
                Err(Some(_)) if !codex && self.take_over(false, now) => {
                    self.session_failed(now, "sign_in").await;
                }
                Err(p) => {
                    eprintln!("robind: claude account not usable ({}): refusing", if p.is_some() { "signed out" } else { "API key or other provider" });
                    match p {
                        Some(p) => self.stop("sign_in", Some(p.label(false))),
                        None => self.stop("api_key", Some("Claude must use your subscription")),
                    }
                }
            },
            Event::Result { is_error, problem } => {
                if let Some(p) = problem {
                    // Logged out or over the limit: no retry fixes it, the user has to.
                    eprintln!("robind: {} error: {p:?}", if codex { "codex" } else { "claude" });
                    let why = if p == Problem::SignIn { "sign_in" } else { "limit" };
                    if self.take_over(codex, now) {
                        // The other AI may still work.
                        if let Some(n) = self.st.as_mut().and_then(|st| st.next.take_if(|n| n.s.is_codex() == codex)) {
                            n.s.kill();
                        }
                        if is_cur {
                            self.session_failed(now, why).await;
                        }
                        return;
                    }
                    if is_next {
                        return self.next_failed(now);
                    }
                    self.stop(why, Some(p.label(codex)));
                    return;
                }
                if !slot.ready {
                    if !slot.init_ok {
                        if is_next {
                            return self.next_failed(now);
                        }
                        self.stop("no_init", Some("Claude did not start"));
                        return;
                    }
                    if is_error {
                        eprintln!("robind: diagram session {sid} failed its warm-up");
                        if is_next {
                            self.next_failed(now);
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
                let (changed, cleared, kept_name) = (turn.changed, turn.cleared, turn.kept_name);
                let shapes = if changed == 0 { 0 } else { turn.shapes.max(1) };
                // Asked again whether it still holds: the user may have said more since.
                // An end that a request stopped holds again when that request was not for the drawing, and nothing else was said to
                // Robin ("wait, not yet. And email it to Dana").
                let only_elsewhere = turn.elsewhere && turn.pieces.iter().filter(|p| p.takes_end_back() && !p.may_end).count() <= 1;
                let asked = turn.end && turn.may_end() || st.end_waits && (turn.end || only_elsewhere && changed == 0);
                let asked = asked && !cleared && st.stopping.is_none();
                let end = asked && st.nothing_against_end(now);
                st.wait_with_end(asked && !end);
                if turn.elsewhere {
                    // Nothing runs from here. Once the drawing is over the same words start a task.
                    let text = if end || st.stopping.is_some() { crate::engine::SAY_AGAIN } else { NOT_FOR_DRAWING };
                    let _ = self.out.send(Out::Send(Outgoing::Card { text: text.into(), ttl_ms: 4000, error: false }));
                }
                st.drawing.push(turn);
                // Refused, it changes nothing: whoever speaks now is heard to the end.
                if end {
                    // As after "stop drawing": what was said before it is drawn, and what came after is for the room.
                    st.tracker.drain(now);
                    self.stop("asked", None);
                    return;
                }
                if !cleared {
                    self.turn_label(now, shapes, kept_name);
                }
                let st = self.st.as_mut().unwrap();
                let cur = st.cur.as_mut().unwrap();
                let prewarm = st.stopping.is_none() && st.next.is_none() && now >= st.next_from && should_prewarm(cur.turns, &cur.first_token_ms);
                if prewarm {
                    let recent: Vec<String> = st.recent.iter().cloned().collect();
                    let seed = seed_message(&st.graph, &recent);
                    let rev = st.graph.rev;
                    let slot = self.spawn_session(&seed, rev).await;
                    if let Some(st) = self.st.as_mut() {
                        st.next = slot;
                        st.missed.clear();
                    }
                }
                self.flush_turns(now);
                self.send_next().await;
                self.finish_stop_if_done();
            }
            Event::Exited => {
                // Codex, the only AI that can draw, is not up yet and nothing was sent: the talk waits for the next try.
                if is_cur && codex && slot.first.is_some() && st.turns == 0 && no_claude {
                    if self.codex_comes(now) {
                        let st = self.st.as_mut().unwrap();
                        st.cur = None;
                        st.codex_at = Some(now + CODEX_AGAIN_MS);
                    } else {
                        let label = self.no_model();
                        self.stop("claude_start", Some(label));
                    }
                    return;
                }
                if is_next {
                    st.next = None;
                }
                let switched = self.take_over(codex, now);
                if is_next {
                    if !switched {
                        self.next_failed(now);
                    }
                    return;
                }
                self.session_failed(now, "exited").await;
            }
        }
    }

    /// The next session cannot run, and no other AI takes over: the drawing goes on with the one it has. When that one ends
    /// too, the new session says what is wrong.
    fn next_failed(&mut self, now: f64) {
        let Some(st) = self.st.as_mut() else { return };
        if let Some(n) = st.next.take() {
            n.s.kill();
        }
        st.next_from = now + CODEX_OFF_MS;
    }

    /// The current session died or hung: its turn is retried once on a fresh session seeded with the graph. An order that
    /// takes a change back is not, once the turn changed something: the person is told.
    async fn session_failed(&mut self, now: f64, why: &'static str) {
        let Some(st) = self.st.as_mut() else { return };
        let mut on = "Claude";
        if let Some(old) = st.cur.take() {
            on = if old.s.is_codex() { "Codex" } else { on };
            old.s.kill();
        }
        st.failures += 1;
        let mut dropped = false;
        if let Some(mut t) = st.turn.take() {
            t.failed = Some(why);
            t.done = Some(now);
            let mut retry = if t.cleared { Vec::new() } else { t.pieces.clone() };
            // They are not behind the next session: it gets them now.
            st.missed.truncate(st.missed.len().saturating_sub(t.pieces.len()));
            if t.changed > 0 && !t.cleared {
                // "Undo that" may be carried out: twice, it takes back two changes.
                retry.retain(|p| !((p.request || p.maybe) && takes_back(&p.text)));
                dropped = retry.len() < t.pieces.len();
                if !retry.is_empty() {
                    st.notes.push("The board may show a part of what follows already: do not draw or do that part again".into());
                }
            }
            if t.no_mark || st.before_point > 0 {
                st.before_point += retry.len();
            }
            retry.append(&mut st.queue);
            st.queue = retry;
            st.drawing.push(t);
        }
        if st.failures >= MAX_FAILURES {
            self.stop("failed", Some(&format!("Drawing stopped: {on} failed")));
            return;
        }
        if st.stopping.is_some() {
            // No retry while stopping: end it with what was drawn.
            self.stop("asked", None);
            return;
        }
        if st.next.is_some() {
            st.swap_session();
        } else if !self.new_session(now).await {
            return;
        }
        if dropped {
            self.tell(MAY_NOT_BE_DONE);
        }
        self.flush_turns(now);
        self.send_next().await;
    }

    /// A session that knows the board, for a drawing that has none. While Codex refuses new ones and no other AI can draw,
    /// it is made later: a refusal is no failure of the drawing. False: the drawing ended.
    async fn new_session(&mut self, now: f64) -> bool {
        if let Some((why, wait)) = self.codex_wait(now) {
            // Only the user can fix these, and the pause after them is long.
            let problem = match AiStatus::of_error(&why) {
                AiStatus::Limit => Some(("limit", Problem::Limit)),
                AiStatus::SignedOut | AiStatus::ApiKey | AiStatus::OutOfSync => Some(("sign_in", Problem::SignIn)),
                _ => None,
            };
            if let Some((why, p)) = problem {
                self.stop(why, Some(p.label(true)));
                return false;
            }
            eprintln!("robind: diagram waits {wait:.0} ms for codex ({why})");
            if let Some(st) = self.st.as_mut() {
                st.retry_at = Some(now + wait);
            }
            self.presence(PresenceState::Drawing, Some(WAITING_LABEL));
            return true;
        }
        let Some(st) = self.st.as_ref() else { return false };
        let recent: Vec<String> = st.recent.iter().cloned().collect();
        let (seed, rev) = (seed_message(&st.graph, &recent), st.graph.rev);
        let slot = self.spawn_session(&seed, rev).await;
        if slot.is_none() {
            let label = self.no_model();
            self.stop("claude_start", Some(label));
            return false;
        }
        if let Some(st) = self.st.as_mut() {
            st.cur = slot;
        }
        true
    }

    /// A lesson's board ops. The first ones open the lesson board. A drawing of the user's is never changed: then the
    /// ops are dropped (teach.rs is told by the daemon, which sees drawing mode on).
    async fn lesson_ops(&mut self, ops: &[Value]) {
        if self.st.is_none() && !self.start_lesson().await {
            return;
        }
        let changed = self.apply_lesson_ops(ops);
        eprintln!("robind: diagram lesson ops={} changed={changed:?}", ops.len());
    }

    /// A tour's callout or code panel. The code panel opens the lesson board when it is not up yet; a callout or a
    /// close needs one.
    async fn lesson_msg(&mut self, m: &Value) {
        let opens = m.get("type").and_then(Value::as_str) == Some("code") && !m.get("path").is_some_and(Value::is_null);
        if self.st.is_none() && !(opens && self.start_lesson().await) {
            return;
        }
        if !self.st.as_ref().is_some_and(|st| st.lesson) {
            return;
        }
        if let Some(b) = &self.board {
            b.broadcast_sticky(m);
        }
    }

    /// Applies ops to the lesson board and updates the page. Nothing is saved. None: no lesson board is up.
    fn apply_lesson_ops(&mut self, ops: &[Value]) -> Option<usize> {
        let st = self.st.as_mut().filter(|st| st.lesson)?;
        let changed = ops.iter().filter_map(|v| parse_op(v).ok()).filter(|op| st.graph.apply(op).unwrap_or(false)).count();
        if changed > 0 {
            self.push_graph();
        }
        Some(changed)
    }

    /// Opens the board page for a lesson: no model session, no file.
    async fn start_lesson(&mut self) -> bool {
        let Some(assets) = self.cfg.assets.clone() else { return false };
        if self.board.is_none() {
            match Board::start(assets, self.board_tx.clone()).await {
                Ok(b) => self.board = Some(b),
                Err(e) => {
                    eprintln!("robind: board server failed: {e}");
                    return false;
                }
            }
        }
        let url = self.board.as_ref().unwrap().reset();
        // The last drawing's pending save goes first; then nothing the lesson board shows is written.
        if self.save.due.is_some() {
            self.save.write(&self.saver, false);
        }
        self.save = Saver::default();
        self.after = None;
        self.st = Some(Active::new(now_ms(), url.clone(), true));
        self.open_board(&url);
        true
    }

    /// Closes the lesson board, if that is what is up. Nothing is saved and no drawing ends.
    fn end_lesson(&mut self) {
        if !self.st.as_ref().is_some_and(|st| st.lesson) {
            return;
        }
        self.st = None;
        if let Ok(mut l) = self.names.lock() {
            *l = Names::default();
        }
        if let Some(b) = &self.board {
            b.clear_sticky();
            b.broadcast(json!({"type": "status", "text": "Lesson ended"}).to_string(), false);
        }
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
        if op == Op::Elsewhere {
            // Clearing the board does not answer what was not for the board.
            turn.elsewhere |= turn.pieces.iter().any(|p| p.request || p.maybe);
        }
        if op == Op::Skip || turn.cleared {
            return;
        }
        turn.ops += 1;
        if op == Op::End {
            turn.end |= turn.may_end() || st.end_waits;
            return;
        }
        if op == Op::Elsewhere {
            return;
        }
        if turn.no_mark && matches!(op, Op::Highlight { .. }) {
            return;
        }
        // "Heard, may hold a request": only for what it names.
        let named = |p: &Piece| match &op {
            Op::Node { label: Some(l), .. } => p.maybe && !l.trim().is_empty() && norm_words(l).iter().all(|w| norm_words(&p.text).contains(w)),
            _ => false,
        };
        let asks = turn.pieces.iter().filter(|p| p.request || named(p)).map(|p| p.text.as_str());
        if asks.clone().next().is_some() {
            st.graph.allow(&op);
            if let Some(note) = st.graph.allow_said(&op, asks) {
                turn.kept_name = true;
                if !st.notes.contains(&note) {
                    st.notes.push(note);
                }
            }
        }
        let had = st.graph.shapes() as i64;
        let to_robin = || turn.pieces.iter().filter(|p| p.request || p.maybe);
        let applied = match to_robin().next() {
            Some(_) => st.graph.apply_asked(&op, |label| to_robin().any(|p| phrase::asks_for(&p.text, p.opens, p.request, label))),
            None => st.graph.apply(&op),
        };
        match applied {
            Ok(true) => {
                turn.changed += 1;
                // An arrow can bring its box along, and the title can take one away that this turn drew.
                let more = st.graph.shapes() as i64 - had;
                turn.shapes += if matches!(op, Op::Title { .. }) { 1 + more } else { more.max(1) };
                if turn.first_op.is_none() {
                    turn.first_op = Some(now);
                    turn.first_rev = Some(st.graph.rev);
                }
                self.changed(now);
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
                if self.st.as_mut().is_some_and(|st| std::mem::take(&mut st.no_page) && st.stopping.is_none()) {
                    let label = self.resting_label();
                    self.presence(PresenceState::Drawing, Some(&label));
                }
            }
            BoardEvent::OpenInEditor { path, line } => {
                // Only from the lesson board: teach.rs checks it is the file its panel shows.
                if self.st.as_ref().is_some_and(|st| st.lesson) {
                    let _ = self.out.send(Out::Teach(crate::teach::Hook::OpenInEditor { path, line }));
                }
            }
            BoardEvent::Scene { data, rev, asked, token } => {
                // A scene of the last board that was still on its way.
                if self.board.as_ref().is_some_and(|b| !b.is_current(&token)) {
                    return;
                }
                self.save.scene = Some(data.into());
                self.save.has = rev;
                self.save.mark(now);
                if asked && rev >= self.save.need {
                    self.close();
                }
            }
            BoardEvent::Edit(e) => {
                let Some(graph) = self.st.as_mut().map(|st| &mut st.graph).or(self.after.as_mut()) else { return };
                let rev = graph.rev;
                let note = graph.user_edit(&e);
                let new = graph.rev;
                if let Some(st) = self.st.as_mut() {
                    st.notes.extend(note);
                    // The board redraws around the change; the model's view of the graph is only updated by notes.
                    if let Some(c) = st.cur.as_mut().filter(|c| c.seed_rev == rev) {
                        c.seed_rev = new;
                    }
                }
                if new != rev {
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
        if self.closing.as_ref().is_some_and(|w| now + 0.5 >= w.until) {
            self.close();
        }
        if self.save.due.is_some_and(|d| now + 0.5 >= d) {
            self.save.write(&self.saver, false);
        }
        if self.idle_at.is_some_and(|t| now + 0.5 >= t) {
            self.idle_at = None;
            if self.st.is_none() {
                self.presence(PresenceState::Idle, None);
            }
        }
        if self.nobody_draws() && self.spare_at.is_some_and(|t| now + 0.5 >= t) {
            self.check_spare(now);
        }
        if self.st.as_mut().is_some_and(|st| st.codex_at.take_if(|t| now + 0.5 >= *t).is_some()) {
            let slot = self.spawn_session(WARM_TURN, 0).await;
            if slot.is_none() {
                let label = self.no_model();
                self.stop("claude_start", Some(label));
                return;
            }
            self.st.as_mut().unwrap().cur = slot;
        }
        let Some(st) = self.st.as_mut() else { return };
        if !st.lesson && now >= st.last_speech + IDLE_END_MS {
            self.stop("idle", None);
            return;
        }
        if st.stopping.is_some_and(|t| now + 0.5 >= t) {
            self.stop("asked", None);
            return;
        }
        if st.end_waits && st.turn.is_none() && st.stopping.is_none() && st.nothing_against_end(now) {
            if now + 0.5 >= *st.end_clear.get_or_insert(now) + END_CLEAR_MS {
                st.tracker.drain(now);
                self.stop("asked", None);
                return;
            }
        } else {
            st.end_clear = None;
        }
        if st.status_until.is_some_and(|t| now + 0.5 >= t) {
            st.status_until = None;
            if st.stopping.is_none() {
                let label = self.resting_label();
                self.presence(PresenceState::Drawing, Some(&label));
            }
        }
        let Some(st) = self.st.as_mut() else { return };
        if st.page_check_at.is_some_and(|t| now + 0.5 >= t) {
            st.page_check_at = None;
            if self.board.as_ref().is_some_and(|b| b.page_count() == 0) {
                eprintln!("robind: no board page connected");
                self.audit(json!({"t": now, "kind": "diagram_error", "error": "no_page"}));
                self.say_no_page();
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
        if st.retry_at.is_some_and(|t| now + 0.5 >= t) {
            st.retry_at = None;
            if st.stopping.is_none() {
                let label = self.resting_label();
                self.presence(PresenceState::Drawing, Some(&label));
            }
            if !self.new_session(now).await {
                return;
            }
        }
        let Some(st) = self.st.as_mut() else { return };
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
        Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: 0.0, speaking: false, lang: None }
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
    fn fillers_and_sentence_ends() {
        assert!(is_filler("Yeah."));
        assert!(is_filler("Okay, sure."));
        assert!(is_filler("Thank you."));
        assert!(is_filler("Good point."));
        assert!(!is_filler("Yeah, add a cache."));
        assert!(!is_filler("A cache."));
        assert!(ends_sentence("The API writes to Postgres."));
        assert!(ends_sentence("Is that the buddy?"));
        assert!(!ends_sentence("right and."));
        assert!(!ends_sentence("then they pick a starter ticket from the"));
        assert!(!ends_sentence("they meet their manager"));
    }

    fn texts(p: &[Piece]) -> Vec<&str> {
        p.iter().map(|p| p.text.as_str()).collect()
    }

    #[test]
    fn fragments_of_one_sentence_go_together() {
        let mut k = Tracker::new();
        assert!(k.on_transcript(1400.0, &tr(1, "let's map out how onboarding works", true, Some(1000.0)), false).is_empty());
        assert_eq!(k.deadline(), Some(1000.0 + BOUNDARY_QUIET_MS));
        // the speaker goes on after 600 ms: the app says so before any words are recognised
        k.on_voice(1600.0);
        assert_eq!(k.deadline(), Some(1600.0 + VOICE_HOLD_MS));
        assert!(k.tick(1900.0).is_empty());
        // words come: wait for that utterance to end
        assert!(k.on_transcript(1950.0, &tr(2, "for a new", false, None), false).is_empty());
        assert!(k.tick(3100.0).is_empty());
        assert!(k.on_transcript(3000.0, &tr(2, "for a new engineer", true, Some(2600.0)), false).is_empty());
        assert_eq!(k.deadline(), Some(2600.0 + BOUNDARY_QUIET_MS));
        assert!(k.tick(3499.0).is_empty());
        let p = k.tick(3500.0);
        assert_eq!(texts(&p), vec!["let's map out how onboarding works for a new engineer"]);
        assert_eq!(p[0].speech_end, Some(2600.0));
        assert_eq!(p[0].words, 10);
        assert!(!p[0].request);
        assert_eq!(k.deadline(), None);
    }

    #[test]
    fn a_tail_word_joins_its_sentence() {
        // "and" as its own utterance, then "then the API"
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "The web app calls", true, Some(0.0)), false);
        k.on_transcript(700.0, &tr(2, "and", true, Some(600.0)), false);
        k.on_transcript(1300.0, &tr(3, "then the API", true, Some(1200.0)), false);
        assert!(k.tick(2000.0).is_empty());
        assert_eq!(texts(&k.tick(2100.0)), vec!["The web app calls and then the API"]);
    }

    #[test]
    fn a_finished_sentence_goes_sooner() {
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "The API writes orders to Postgres.", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(SENTENCE_QUIET_MS));
        assert_eq!(k.tick(SENTENCE_QUIET_MS).len(), 1);
        // a period after "and" is the recogniser's, not the speaker's
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "Right, and.", true, Some(0.0)), false);
        assert!(k.tick(SENTENCE_QUIET_MS).is_empty() || is_filler("Right, and."));
        k.on_transcript(400.0, &tr(2, "the worker reads from the.", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(OPEN_QUIET_MS));
    }

    #[test]
    fn plainly_unfinished_talk_waits_longer() {
        // "and Sunday", a 1 s pause, "we rent kayaks on the lake": one piece
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "and Sunday", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(OPEN_QUIET_MS));
        assert!(k.tick(1000.0).is_empty());
        k.on_transcript(2400.0, &tr(2, "we rent kayaks on the lake", true, Some(2000.0)), false);
        assert_eq!(texts(&k.tick(2000.0 + BOUNDARY_QUIET_MS)), vec!["and Sunday we rent kayaks on the lake"]);
        // "then we" waits too, though it is 4+ words with what came before
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "and stop at the farm stand then we", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(OPEN_QUIET_MS));
        // nor does a short piece with a period the recogniser put at a pause
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "Full login.", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(OPEN_QUIET_MS));
        // a whole clause does not
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "we leave Friday evening", true, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(BOUNDARY_QUIET_MS));
        assert!(ends_sentence("We did it."));
    }

    #[test]
    fn long_talk_goes_at_25_words_and_never_waits_forever() {
        let mut k = Tracker::new();
        let long = "one two three four five six seven eight nine ten eleven twelve thirteen";
        assert!(k.on_transcript(100.0, &tr(1, long, true, Some(0.0)), false).is_empty());
        let p = k.on_transcript(900.0, &tr(2, long, true, Some(800.0)), false);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].words, 26);
        // someone talks on and on in one utterance: what was finished goes after MAX_HOLD_MS
        let mut k = Tracker::new();
        k.on_transcript(100.0, &tr(1, "the queue feeds the workers", true, Some(0.0)), false);
        k.on_transcript(300.0, &tr(2, "and the workers", false, None), false);
        assert_eq!(k.deadline(), Some(MAX_HOLD_MS));
        assert!(k.tick(MAX_HOLD_MS - 1.0).is_empty());
        assert_eq!(texts(&k.tick(MAX_HOLD_MS)), vec!["the queue feeds the workers"]);
        // a voice with no words after it does not hold the piece for long
        let mut k = Tracker::new();
        k.on_transcript(100.0, &tr(1, "the queue feeds the workers", true, Some(0.0)), false);
        k.on_voice(500.0);
        assert!(k.tick(1900.0).is_empty());
        assert_eq!(k.tick(500.0 + VOICE_HOLD_MS).len(), 1);
    }

    #[test]
    fn no_final_closes_after_a_long_quiet() {
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, "Add a Redis cache.", false, Some(0.0)), false);
        assert_eq!(k.deadline(), Some(COMMIT_LATE_MS));
        assert!(k.tick(COMMIT_LATE_MS - 1.0).is_empty());
        assert_eq!(texts(&k.tick(COMMIT_LATE_MS)), vec!["Add a Redis cache."]);
        assert!(k.tick(COMMIT_LATE_MS * 3.0).is_empty());
        assert!(k.on_transcript(5000.0, &tr(1, "Add a Redis cache.", true, Some(0.0)), false).is_empty());
    }

    /// `n` numbered words: "w1 w2 ...".
    fn run_of(from: usize, to: usize) -> String {
        (from..=to).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn talk_after_a_pause_in_one_utterance_is_not_lost() {
        // The meeting of 22 Dec: 27 words, a pause longer than COMMIT_LATE_MS, then the same utterance grew to 73.
        let mut k = Tracker { turn_runs: true, ..Tracker::new() };
        k.on_transcript(0.0, &tr(1, &run_of(1, 27), false, Some(0.0)), false);
        let mut got = k.tick(COMMIT_LATE_MS);
        assert_eq!(texts(&got), vec![run_of(1, 27)]);
        assert_eq!(k.deadline(), None, "nothing left to wait for");
        assert!(k.on_transcript(1600.0, &tr(1, &run_of(1, 27), false, None), false).is_empty());
        got.extend(k.on_transcript(2000.0, &tr(1, &run_of(1, 40), false, None), false));
        got.extend(k.on_transcript(9000.0, &tr(1, &run_of(1, 73), true, Some(8800.0)), false));
        got.extend(k.tick(20_000.0));
        assert_eq!(texts(&got).join(" "), run_of(1, 73));
        assert_eq!((k.heard_words, k.sent_words), (73, 73));
    }

    #[test]
    fn a_revised_text_repeats_nothing_and_loses_nothing() {
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, "the web app calls the a p i gateway", false, Some(0.0)), false);
        assert_eq!(texts(&k.tick(1500.0)), vec!["the web app calls the a p i gateway"]);
        // two words fewer, and punctuation
        k.on_transcript(4000.0, &tr(1, "The web app calls the API gateway, and it writes to Postgres.", true, Some(3500.0)), false);
        assert_eq!(texts(&k.tick(4400.0)), vec!["and it writes to Postgres."]);
        // a final with nothing new sends nothing
        k.on_transcript(5000.0, &tr(2, "orders go to the queue", false, Some(5000.0)), false);
        assert_eq!(k.tick(6500.0).len(), 1);
        assert!(k.on_transcript(7000.0, &tr(2, "Orders go to the queue.", true, Some(5000.0)), false).is_empty());
        assert!(k.tick(20_000.0).is_empty());
    }

    #[test]
    fn long_talk_is_sent_while_it_goes_on() {
        // 20 words without a full stop are enough while the model waits, 30 while it answers a turn
        for (turn_runs, long) in [(false, 20), (true, 30)] {
            let mut k = Tracker { turn_runs, ..Tracker::new() };
            assert!(k.on_transcript(0.0, &tr(1, &run_of(1, long - 1), false, None), false).is_empty());
            let p = k.on_transcript(100.0, &tr(1, &run_of(1, long), false, None), false);
            assert_eq!(texts(&p), vec![run_of(1, long - 5)]);
        }
        // a finished sentence goes as soon as the speaker is well into the next
        let mut k = Tracker::new();
        let s = "The web app sends every order to the API.";
        assert!(k.on_transcript(0.0, &tr(1, &format!("{s} Then the API checks"), false, None), false).is_empty());
        let p = k.on_transcript(100.0, &tr(1, &format!("{s} Then the API checks the"), false, None), false);
        assert_eq!(texts(&p), vec![s]);
        let mut p = k.on_transcript(3000.0, &tr(1, &format!("{s} Then the API checks the stock."), true, Some(2900.0)), false);
        p.extend(k.tick(3400.0));
        assert_eq!(texts(&p), vec!["Then the API checks the stock."]);
    }

    #[test]
    fn every_word_of_long_talk_without_a_full_stop_is_sent_once() {
        // Word by word, as the recogniser reports it. Turns start and end meanwhile, every 7 words.
        for last in [19, 20, 21, 39, 75, 140] {
            let mut k = Tracker::new();
            let mut got = Vec::new();
            for n in 1..=last {
                k.turn_runs = n / 7 % 2 == 1;
                got.extend(k.on_transcript(n as f64 * 350.0, &tr(1, &run_of(1, n), false, None), false));
            }
            let end = last as f64 * 350.0;
            got.extend(k.on_transcript(end + 300.0, &tr(1, &run_of(1, last), true, Some(end)), false));
            got.extend(k.tick(end + 20_000.0));
            assert_eq!(texts(&got).join(" "), run_of(1, last));
            assert_eq!((k.heard_words, k.sent_words), (last, last));
        }
    }

    #[test]
    fn a_request_in_an_utterance_sent_in_part_repeats_no_talk() {
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, "The API writes to the orders database.", false, Some(0.0)), false);
        assert_eq!(k.tick(1500.0).len(), 1);
        k.on_transcript(3000.0, &tr(1, "The API writes to the orders database. Robin, highlight the API.", true, Some(2900.0)), true);
        assert!(k.tick(20_000.0).is_empty());
    }

    #[test]
    fn robin_utterances_never_go_as_talk_and_requests_come_after_the_talk() {
        let mut k = Tracker::new();
        k.on_transcript(400.0, &tr(1, "the API calls Stripe", true, Some(0.0)), false);
        // a wake word: what was said before goes now, the utterance itself never
        let p = k.on_transcript(600.0, &tr(2, "Robin, add a box", false, None), false);
        assert_eq!(texts(&p), vec!["the API calls Stripe"]);
        assert!(k.on_transcript(900.0, &tr(2, "Robin, add a box called Payments.", true, Some(800.0)), false).is_empty());
        assert!(k.tick(10_000.0).is_empty());
        let p = k.request("add a box called payments", Some(800.0));
        assert_eq!(p, vec![Piece::new("add a box called payments".into(), Some(800.0), true)]);
        // a command the engine ran (no wake word, follow-up window): flagged by the caller
        assert!(k.on_transcript(6000.0, &tr(3, "Open Notes.", true, Some(5900.0)), true).is_empty());
        assert!(k.tick(20_000.0).is_empty());
        // fillers are dropped
        assert!(k.on_transcript(7000.0, &tr(4, "Yeah.", true, Some(6900.0)), false).is_empty());
        assert_eq!(k.deadline(), None);
        // stale utterance ids are ignored
        assert!(k.on_transcript(8000.0, &tr(2, "Late words about the API.", true, None), false).is_empty());
        assert_eq!(k.deadline(), None);
        // talk then a request with the talk still waiting: talk first
        k.on_transcript(9000.0, &tr(5, "the gateway sends uploads to storage", true, Some(8900.0)), false);
        let p = k.request("connect payments to orders", None);
        assert_eq!(texts(&p), vec!["the gateway sends uploads to storage", "connect payments to orders"]);
        assert!(p[1].request && !p[0].request);
    }

    #[test]
    fn talk_about_robin_is_talk_after_a_bare_robin_partial() {
        let mut k = Tracker::new();
        // the engine calls the bare "Robin" addressed, and the whole sentence not
        assert!(k.on_transcript(0.0, &tr(1, "Robin", false, None), true).is_empty());
        assert!(k.on_transcript(500.0, &tr(1, "Robin said the API is slow.", true, Some(400.0)), false).is_empty());
        assert_eq!(texts(&k.tick(400.0 + SENTENCE_QUIET_MS)), vec!["Robin said the API is slow."]);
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
        let p = |t: &str| Piece::new(t.into(), None, false);
        let r = |t: &str| Piece::new(t.into(), None, true);
        assert_eq!(turn_message(&[p("a b"), p("c")], None, &[]), "Heard: a b c");
        assert_eq!(turn_message(&[p("a"), r("add a box called x"), p("c")], None, &[]), "Heard: a\nRequest: add a box called x\nHeard: c");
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
        assert!(o.contains(&Out::Diagram(DiagramCmd::Start { topic: None })));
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

    /// Automatic: Codex, then Claude.
    fn usual(claude: Option<PathBuf>, codex: Option<crate::codex::Codex>) -> Models {
        Models { steps: vec![Step::new("codex", "", ""), Step::new("claude", "haiku", "")], claude, codex }
    }

    fn ctl() -> Ctl {
        ctl_out().0
    }

    fn ctl_out() -> (Ctl, UnboundedReceiver<Out>) {
        let (out, seen) = mpsc::unbounded_channel();
        let (sess_tx, _) = mpsc::unbounded_channel();
        let (board_tx, _) = mpsc::channel(4);
        let (opened_tx, _) = mpsc::unbounded_channel();
        let (saver, _) = std::sync::mpsc::channel::<SaveJob>();
        let cfg = Config { ai: usual(None, None), spare: true, boards_dir: std::env::temp_dir(), assets: None, no_open: true };
        let c = Ctl {
            cfg, out, active: Arc::new(AtomicBool::new(false)), label: Arc::new(std::sync::Mutex::new(String::new())),
            names: Arc::new(std::sync::Mutex::new(Names::default())), sess_tx, board_tx, board: None, st: None, after: None, closing: None, save: Saver::default(), saver,
            opened_tx, next_sid: 0, idle_at: None, cwd: std::env::temp_dir(), codex_off_until: 0.0, claude_off_until: 0.0, waiting: Vec::new(),
            spare: None, spare_at: None, spare_fails: 0,
        };
        (c, seen)
    }

    /// A controller on a scripted Codex, its session events, and the folder its boards go to.
    async fn codex_ctl(f: &crate::codex::fake::Fake) -> (Ctl, UnboundedReceiver<Out>, UnboundedReceiver<(u64, Event)>, PathBuf) {
        let c = cold_codex_ctl(f);
        drop(c.0.cfg.ai.codex.as_ref().unwrap().thread("", "s", "low").await.unwrap());
        c
    }

    /// The same, and its app-server is not started yet.
    fn cold_codex_ctl(f: &crate::codex::fake::Fake) -> (Ctl, UnboundedReceiver<Out>, UnboundedReceiver<(u64, Event)>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("robin-spare-{}", board::random_token()));
        let codex = crate::codex::Codex::with_backoff(f.launch(), dir.clone(), "m", "low", Duration::from_millis(40));
        let (mut c, seen) = ctl_out();
        let (sess_tx, events) = mpsc::unbounded_channel();
        c.sess_tx = sess_tx;
        c.cfg = Config { ai: usual(None, Some(codex)), boards_dir: dir.clone(), assets: Some(dir.clone()), ..c.cfg };
        (c, seen, events, dir)
    }

    /// Runs the session events until `done`.
    async fn until(c: &mut Ctl, events: &mut UnboundedReceiver<(u64, Event)>, done: impl Fn(&Ctl) -> bool) {
        while !done(c) {
            let (sid, ev) = tokio::time::timeout(Duration::from_secs(30), events.recv()).await.expect("no more events").unwrap();
            c.on_session(sid, ev).await;
        }
    }

    fn turns_run(f: &crate::codex::fake::Fake) -> usize {
        f.methods().iter().filter(|m| *m == "turn/start").count()
    }

    #[tokio::test]
    async fn a_drawing_starts_on_the_spare_and_leaves_a_new_one() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, mut seen, mut events, dir) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        assert_eq!(turns_run(&f), 1);
        assert!(marks(&mut seen).is_empty(), "nobody asked for it, nothing is shown");
        let sid = c.spare.as_ref().unwrap().s.id;
        c.start(Some("the checkout flow".into())).await;
        let st = c.st.as_ref().unwrap();
        assert_eq!(st.turn.as_ref().map(|t| t.sid), Some(sid), "what was asked goes at once");
        assert_eq!(st.sessions, 1);
        assert!(c.spare.is_none());
        c.tick().await;
        assert!(c.spare.is_none(), "not while someone draws");
        c.stop("asked", None);
        c.tick().await;
        let next = c.spare.as_ref().expect("one for the next drawing").s.id;
        c.spare_at = Some(0.0);
        c.tick().await;
        assert_eq!(c.spare.as_ref().unwrap().s.id, next, "a good one stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_ai_installed_since_robind_started_draws() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, dir) = codex_ctl(&f).await;
        c.cfg.ai.codex = None;
        c.start(Some("the checkout flow".into())).await;
        assert!(c.st.is_none(), "there is no AI to draw with");
        // Robin starts it for this drawing: its app-server is not up yet.
        let codex = crate::codex::Codex::with_backoff(f.launch(), dir.clone(), "m", "low", Duration::from_millis(40));
        c.take(DgIn::Models(usual(None, Some(codex)))).await;
        c.start(Some("the checkout flow".into())).await;
        until(&mut c, &mut events, |c| c.st.as_ref().unwrap().turn.is_some()).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_spare_that_still_warms_up_serves_the_drawing_that_starts() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, dir) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        let sid = c.spare.as_ref().unwrap().s.id;
        c.start(Some("the checkout flow".into())).await;
        assert!(c.st.as_ref().unwrap().turn.is_none());
        until(&mut c, &mut events, |c| c.st.as_ref().unwrap().turn.is_some()).await;
        assert_eq!(c.st.as_ref().unwrap().turn.as_ref().unwrap().sid, sid);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_spare_that_is_no_good_never_serves_a_drawing() {
        let f = crate::codex::fake::Fake::new();
        for why in ["old", "stuck", "recycled", "codex off"] {
            let (mut c, _seen, mut events, dir) = codex_ctl(&f).await;
            c.make_spare(now_ms());
            until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
            let spare = c.spare.as_mut().unwrap();
            let sid = spare.s.id;
            match why {
                "old" => spare.started -= SPARE_MAX_AGE_MS,
                "stuck" => (spare.ready, spare.started) = (false, spare.started - SPARE_WARM_MS),
                "recycled" => {
                    let codex = c.cfg.ai.codex.clone().unwrap();
                    for _ in 0..crate::codex::RECYCLE_AFTER {
                        drop(codex.thread("", "s", "low").await.unwrap());
                    }
                    assert_eq!(codex.launches(), 2);
                }
                _ => {
                    c.codex_off_until = now_ms() + CODEX_OFF_MS;
                    c.cfg.ai.claude = Some("/usr/bin/true".into());
                }
            }
            c.start(None).await;
            let cur = c.st.as_ref().unwrap().cur.as_ref().expect(why);
            assert!(cur.s.id != sid && !cur.ready, "{why}");
            assert!(c.spare.is_none(), "{why}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_spare_on_a_replaced_app_server_is_replaced_too() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, _) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        let sid = c.spare.as_ref().unwrap().s.id;
        let codex = c.cfg.ai.codex.clone().unwrap();
        for _ in 0..crate::codex::RECYCLE_AFTER {
            drop(codex.thread("", "s", "low").await.unwrap());
        }
        c.spare_at = Some(0.0);
        c.tick().await;
        assert_ne!(c.spare.as_ref().unwrap().s.id, sid);
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        assert!(c.spare.as_ref().unwrap().s.is_on(&codex));
        // Codex goes away: the next spare starts it.
        codex.stop();
        c.spare_at = Some(0.0);
        c.tick().await;
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        assert!(c.spare.as_ref().unwrap().s.is_on(&codex));
    }

    #[tokio::test]
    async fn a_spare_that_missed_its_start_is_tried_again_soon_with_growing_pauses() {
        let f = crate::codex::fake::Fake::new();
        // The app-server misses its start and nobody asks Codex anything.
        f.fail_launches.store(3, Ordering::SeqCst);
        let (mut c, mut seen, mut events, _) = cold_codex_ctl(&f);
        c.make_spare(now_ms());
        for wait in [5000.0, 10_000.0, 20_000.0] {
            until(&mut c, &mut events, |c| c.spare.is_none()).await;
            let next = c.spare_at.unwrap() - now_ms();
            assert!((wait - 1000.0..=wait).contains(&next), "{next} instead of {wait}");
            c.spare_at = Some(0.0);
            c.tick().await;
        }
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        assert_eq!(turns_run(&f), 1);
        // The app-server is up and the thread misses its start: the pauses begin again.
        c.drop_spare();
        c.make_spare(now_ms());
        let sid = c.spare.as_ref().unwrap().s.id;
        c.on_session(sid, Event::Exited).await;
        assert!(c.spare_at.unwrap() <= now_ms() + 5000.0);
        assert!(marks(&mut seen).is_empty());
    }

    #[tokio::test]
    async fn an_app_server_that_failed_for_the_spare_starts_at_once_for_a_question() {
        let f = crate::codex::fake::Fake::new();
        f.fail_launches.store(1, Ordering::SeqCst);
        let (mut c, _seen, mut events, dir) = cold_codex_ctl(&f);
        // A failed start that somebody waited for rules out the next ones for this long.
        let codex = crate::codex::Codex::with_backoff(f.launch(), dir, "m", "low", Duration::from_secs(60));
        c.cfg.ai.codex = Some(codex.clone());
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.is_none()).await;
        assert!(codex.thread("", "look", "low").await.is_ok());
    }

    #[tokio::test]
    async fn a_spare_that_codex_refused_for_the_sign_in_is_not_started_again() {
        let mut f = crate::codex::fake::Fake::new();
        f.account = "";
        let (mut c, _seen, mut events, _) = cold_codex_ctl(&f);
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.is_none()).await;
        for _ in 0..3 {
            c.spare_at = Some(0.0);
            c.tick().await;
            assert!(c.spare.is_none() && c.spare_at.unwrap() > now_ms());
        }
        assert_eq!(c.cfg.ai.codex.as_ref().unwrap().launches(), 1);
    }

    /// Runs the session events and the timers until `done`.
    async fn run_until(c: &mut Ctl, events: &mut UnboundedReceiver<(u64, Event)>, done: impl Fn(&Ctl) -> bool) {
        for _ in 0..1500 {
            if done(c) {
                return;
            }
            if let Ok(Some((sid, ev))) = tokio::time::timeout(Duration::from_millis(20), events.recv()).await {
                c.on_session(sid, ev).await;
            }
            c.tick().await;
        }
        panic!("it never came");
    }

    #[tokio::test]
    async fn a_drawing_that_starts_before_codex_does_waits_for_it_and_draws_what_was_said() {
        for why in ["no Claude", "no Claude, no spare", "Claude signed out"] {
            let f = crate::codex::fake::Fake::new();
            f.fail_launches.store(1, Ordering::SeqCst);
            let (mut c, mut seen, mut events, dir) = cold_codex_ctl(&f);
            if why != "no Claude, no spare" {
                c.make_spare(now_ms());
            }
            if why == "Claude signed out" {
                std::fs::create_dir_all(&dir).unwrap();
                let cli = dir.join("claude");
                std::fs::write(&cli, "#!/bin/sh\nexec /bin/cat >/dev/null\n").unwrap();
                std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
                c.cfg.ai.claude = Some(cli);
            }
            c.start(Some("the checkout flow".into())).await;
            let said = "the web app calls the api and the api writes every order into the database";
            c.on_transcript(&tr(1, said, true, Some(now_ms())), false).await;
            if why == "Claude signed out" {
                let sid = c.st.as_ref().unwrap().cur.as_ref().unwrap().s.id;
                c.on_session(sid, Event::Account(session::Account { provider: Some("firstParty".into()), ..Default::default() })).await;
            }
            run_until(&mut c, &mut events, |c| c.st.as_ref().expect(why).turns > 0 && c.st.as_ref().unwrap().queue.is_empty()).await;
            run_until(&mut c, &mut events, |_| f.seen.lock().unwrap().texts.join("\n").contains(said)).await;
            let asked = f.seen.lock().unwrap().texts.join("\n");
            for x in ["start a diagram of the checkout flow", said] {
                assert_eq!(asked.matches(x).count(), 1, "{why}: {x:?} in {asked:?}");
            }
            assert!(marks(&mut seen).iter().all(|m| m.0 != PresenceState::Error), "{why}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_drawing_picked_for_a_claude_that_is_signed_out_does_not_wait_for_codex() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, mut seen, _events, dir) = cold_codex_ctl(&f);
        c.cfg.ai.claude = Some(silent_claude(&dir));
        models_are(&mut c, &[("claude", "sonnet")]).await;
        c.start(None).await;
        let sid = c.st.as_ref().unwrap().cur.as_ref().unwrap().s.id;
        c.on_session(sid, Event::Account(session::Account { provider: Some("firstParty".into()), ..Default::default() })).await;
        assert!(c.st.is_none());
        assert!(marks(&mut seen).contains(&(PresenceState::Error, Some("Claude: sign in needed".into()))));
        assert_eq!(c.cfg.ai.codex.as_ref().unwrap().launches(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_drawing_that_waits_for_codex_starts_on_the_model_picked_meanwhile() {
        let f = crate::codex::fake::Fake::new();
        f.fail_launches.store(1, Ordering::SeqCst);
        let (mut c, mut seen, mut events, dir) = cold_codex_ctl(&f);
        // The old model's spare still waits for the app-server when the user picks another model and draws.
        c.make_spare(now_ms());
        models_are(&mut c, &[("codex", "sol")]).await;
        c.start(Some("the checkout flow".into())).await;
        run_until(&mut c, &mut events, |c| c.st.as_ref().unwrap().turns > 0).await;
        assert!(!f.models().is_empty() && f.models().iter().all(|m| m == "sol"), "{:?}", f.models());
        assert!(marks(&mut seen).iter().all(|m| m.0 != PresenceState::Error));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_drawing_that_no_model_can_serve_says_what_to_do() {
        for (account, card) in [("", crate::look::ERR_CODEX_SIGNED_OUT), ("apiKey", crate::look::ERR_NO_CLAUDE), ("hangs", CODEX_LATE)] {
            let mut f = crate::codex::fake::Fake::new();
            (f.account, f.hang_start) = (account, account == "hangs");
            let (mut c, mut seen, mut events, dir) = cold_codex_ctl(&f);
            c.cfg.spare = false;
            let codex = c.cfg.ai.codex.clone().unwrap();
            for launches in 1..=2 {
                c.start(None).await;
                if account == "hangs" {
                    // The wait is over when this start fails.
                    c.st.as_mut().unwrap().started -= CODEX_WAIT_MS;
                }
                run_until(&mut c, &mut events, |c| c.st.is_none()).await;
                assert_eq!(codex.launches(), launches, "said again, Codex is asked again");
                let shown: Vec<Outgoing> = std::iter::from_fn(|| seen.try_recv().ok()).filter_map(|o| if let Out::Send(m) = o { Some(m) } else { None }).collect();
                let cards: Vec<_> = shown.iter().filter_map(|m| if let Outgoing::Card { text, error: true, .. } = m { Some(text.as_str()) } else { None }).collect();
                assert_eq!(cards, [card]);
                assert!(shown.iter().any(|m| matches!(m, Outgoing::Presence { state: PresenceState::Error, label: Some(l) } if l == "Codex did not start")));
                // The backoff after a failed start.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_spare_that_may_not_run_is_dropped_without_a_word() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, mut seen, _events, _) = codex_ctl(&f).await;
        let key = |k: &str| session::Account { api_key_source: Some(k.into()), token_source: Some("codex".into()), subscription: Some("chatgpt".into()), provider: Some("firstParty".into()) };
        let failed = || Event::Result { is_error: true, problem: Some(Problem::Limit) };
        for ev in [Event::Account(key("ANTHROPIC_API_KEY")), Event::Init { api_key_source: "ANTHROPIC_API_KEY".into() }, failed(), Event::Exited] {
            c.make_spare(now_ms());
            let spare = c.spare.as_mut().unwrap();
            let sid = spare.s.id;
            spare.init_ok = true;
            // It ended in its turn.
            spare.first.take_if(|_| ev == Event::Exited);
            c.on_session(sid, ev).await;
            assert!(c.spare.is_none());
            assert!(c.spare_at.unwrap() > now_ms() + SPARE_CHECK_MS, "not again at once");
        }
        // It answered, but never said which account it runs on.
        c.make_spare(now_ms());
        let sid = c.spare.as_ref().unwrap().s.id;
        c.on_session(sid, Event::Result { is_error: false, problem: None }).await;
        assert!(c.spare.is_none());
        assert!(marks(&mut seen).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_spare_that_fails_leaves_codex_to_the_questions_people_ask() {
        for first in ["stall", "limit"] {
            let f = crate::codex::fake::Fake::new();
            let (mut c, _seen, mut events, _) = codex_ctl(&f).await;
            c.cfg.ai.claude = Some("/bin/cat".into());
            let codex = c.cfg.ai.codex.clone().unwrap();
            let look = codex.thread("", "look", "low").await.unwrap();
            c.make_spare(now_ms());
            c.spare.as_mut().unwrap().first = Some(first.into());
            until(&mut c, &mut events, |c| c.spare.is_none()).await;
            assert_eq!(turns_run(&f), 1);
            assert!(codex.is_up() && look.alive(), "{first}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_spare_whose_app_server_died_in_its_turn_is_not_made_again_soon() {
        let mut f = crate::codex::fake::Fake::new();
        f.die_after_turns = 1;
        let (mut c, _seen, mut events, _) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        c.spare.as_mut().unwrap().first = Some("hang".into());
        until(&mut c, &mut events, |c| c.spare.is_none()).await;
        assert!(!c.cfg.ai.codex.as_ref().unwrap().is_up());
        assert!(c.spare_at.unwrap() > now_ms() + SPARE_CHECK_MS, "each one is a billed turn");
    }

    #[tokio::test(start_paused = true)]
    async fn a_spare_that_a_drawing_took_pauses_codex_as_any_session_does() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, _) = codex_ctl(&f).await;
        c.cfg.ai.claude = Some("/bin/cat".into());
        c.make_spare(now_ms());
        c.spare.as_mut().unwrap().first = Some("stall".into());
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().first.is_none()).await;
        let _s = c.take_spare(now_ms()).unwrap();
        while events.recv().await.unwrap().1 != Event::Exited {}
        assert!(!c.cfg.ai.codex.as_ref().unwrap().is_up());
    }

    #[tokio::test]
    async fn codex_refusing_after_the_spare_is_ready_moves_the_drawing_to_claude_with_every_word() {
        // `seen_by`: a question meets the refusal before the drawing starts, or the drawing's own first turn does.
        for (refusal, seen_by) in [("limit", "question"), ("unauth", "question"), ("limit", "drawing"), ("unauth", "drawing")] {
            let why = format!("{refusal} seen by the {seen_by}");
            let f = crate::codex::fake::Fake::new();
            let (mut c, mut seen, mut events, dir) = codex_ctl(&f).await;
            // Claude: a CLI that only keeps what it is sent. The test answers for it.
            std::fs::create_dir_all(&dir).unwrap();
            let (cli, heard) = (dir.join("claude"), dir.join("heard"));
            std::fs::write(&cli, format!("#!/bin/sh\nexec /bin/cat >>'{}'\n", heard.display())).unwrap();
            std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
            c.cfg.ai.claude = Some(cli);
            let codex = c.cfg.ai.codex.clone().unwrap();
            codex.set_fallback(true);
            c.make_spare(now_ms());
            until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
            let spare = c.spare.as_ref().unwrap().s.id;
            let mut question = codex.thread("", "look", "low").await.unwrap();
            f.seen.lock().unwrap().turns_as = Some(refusal);
            if seen_by == "question" {
                assert!(question.turn(vec![json!({"type": "text", "text": "what is this"})], |_| {}).await.is_err());
            }
            c.start(Some("the checkout flow".into())).await;
            let first = "the web app calls the api and the api writes every order into the database";
            c.on_transcript(&tr(1, first, true, Some(now_ms())), false).await;
            if seen_by == "drawing" {
                assert_eq!(c.st.as_ref().unwrap().turn.as_ref().map(|t| t.sid), Some(spare), "{why}");
                until(&mut c, &mut events, |c| c.st.as_ref().unwrap().cur.as_ref().is_some_and(|s| !s.s.is_codex())).await;
            }
            // Said while Claude warms up.
            let second = "payments go through stripe and a worker sends the receipt to the customer by email";
            c.on_transcript(&tr(2, second, true, Some(now_ms())), false).await;
            let cur = c.st.as_ref().expect(&why).cur.as_ref().unwrap();
            let sid = cur.s.id;
            assert!(!cur.s.is_codex() && sid != spare && c.spare.is_none(), "{why}");
            let ok = session::Account { api_key_source: Some("none".into()), token_source: None, subscription: Some("max".into()), provider: Some("firstParty".into()) };
            c.on_session(sid, Event::Account(ok)).await;
            c.on_session(sid, Event::Init { api_key_source: "none".into() }).await;
            for _ in 0..300 {
                let st = c.st.as_ref().expect(&why);
                if !st.cur.as_ref().unwrap().ready {
                    c.on_session(sid, Event::Result { is_error: false, problem: None }).await;
                } else if st.turn.is_some() && st.queue.is_empty() {
                    break;
                } else if st.turn.is_some() {
                    c.on_session(sid, Event::Result { is_error: false, problem: None }).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    c.tick().await;
                }
            }
            // All that was sent to Claude as turns, not what a seed only repeats as context.
            let turns = |log: &str| {
                let sent = log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|m| m["type"] == "user");
                let texts = sent.map(|m| m["message"]["content"].as_str().map_or_else(|| m["message"]["content"][0]["text"].as_str().unwrap_or("").to_string(), str::to_string));
                texts.filter(|t| !t.starts_with("You are taking over")).collect::<Vec<_>>().join("\n")
            };
            let mut got = String::new();
            for _ in 0..500 {
                got = turns(&std::fs::read_to_string(&heard).unwrap_or_default());
                if got.contains(second) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            for said in ["start a diagram of the checkout flow", first, second] {
                assert_eq!(got.matches(said).count(), 1, "{why}: {said:?} in {got:?}");
            }
            assert!(marks(&mut seen).iter().all(|m| m.0 != PresenceState::Error), "{why}");
            c.stop("asked", None);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn no_spare_on_claude_or_when_it_is_turned_off() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, ..) = codex_ctl(&f).await;
        let codex = c.cfg.ai.codex.take();
        for (codex, spare) in [(None, true), (codex, false)] {
            c.cfg = Config { ai: usual(None, codex), spare, ..c.cfg };
            c.make_spare(now_ms());
            c.spare_at = Some(0.0);
            c.tick().await;
            assert!(c.spare.is_none() && c.spare_at.is_none());
        }
    }

    fn steps(names: &[(&str, &str)]) -> Vec<Step> {
        names.iter().map(|(ai, model)| Step::new(ai, model, "")).collect()
    }

    /// The change reaches the drawing as the daemon sends it.
    async fn models_are(c: &mut Ctl, names: &[(&str, &str)]) {
        let ai = Models { steps: steps(names), ..c.cfg.ai.clone() };
        c.take(DgIn::Models(ai)).await;
    }

    /// A Claude that takes every message and never answers.
    fn silent_claude(dir: &std::path::Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let cli = dir.join("claude");
        std::fs::write(&cli, "#!/bin/sh\nexec /bin/cat >/dev/null\n").unwrap();
        std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        cli
    }

    #[tokio::test]
    async fn the_next_drawing_is_on_the_picked_model_and_the_running_one_keeps_its_session() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, dir) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        let warm = c.spare.as_ref().unwrap().s.id;
        models_are(&mut c, &[("codex", ""), ("claude", "sonnet")]).await;
        assert_eq!(c.spare.as_ref().unwrap().s.id, warm, "a change behind the first model costs no warm session");
        c.start(None).await;
        models_are(&mut c, &[("codex", "sol")]).await;
        assert_eq!(c.st.as_ref().unwrap().cur.as_ref().unwrap().s.id, warm);
        assert!(!f.models().contains(&"sol".to_string()), "nothing new while someone draws: {:?}", f.models());
        c.stop("asked", None);
        c.tick().await;
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        assert_eq!(f.models().last().map(String::as_str), Some("sol"));
        let next = c.spare.as_ref().unwrap().s.id;
        c.start(None).await;
        assert_eq!(c.st.as_ref().unwrap().cur.as_ref().unwrap().s.id, next, "and it was warm");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_drawing_picked_for_claude_warms_no_codex_and_never_starts_on_it() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, dir) = codex_ctl(&f).await;
        c.make_spare(now_ms());
        until(&mut c, &mut events, |c| c.spare.as_ref().unwrap().ready).await;
        let asked = f.models().len();
        c.cfg.ai.claude = Some(silent_claude(&dir));
        models_are(&mut c, &[("claude", "sonnet")]).await;
        c.spare_at = c.spare_at.map(|_| 0.0);
        c.tick().await;
        assert!(c.spare.is_none());
        c.start(None).await;
        assert!(!c.st.as_ref().unwrap().cur.as_ref().unwrap().s.is_codex());
        assert_eq!(f.models().len(), asked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The person is told which AI is at its limit. The other one is asked only when the chain names it.
    #[tokio::test]
    async fn a_picked_drawing_model_at_its_limit_moves_to_the_other_ai_only_when_allowed() {
        let limit = || Event::Result { is_error: true, problem: Some(Problem::Limit) };
        let codex = ("codex", "sol");
        let claude = ("claude", "sonnet");
        for (chain, moves, label) in [
            (vec![codex], false, "Codex limit reached"),
            (vec![claude], false, "Claude limit reached"),
            (vec![codex, claude], true, ""),
            (vec![claude, codex], true, ""),
        ] {
            let f = crate::codex::fake::Fake::new();
            let (mut c, mut seen, _events, dir) = codex_ctl(&f).await;
            c.cfg.ai.claude = Some(silent_claude(&dir));
            c.cfg.spare = false;
            models_are(&mut c, &chain).await;
            c.start(None).await;
            let cur = c.st.as_ref().unwrap().cur.as_ref().unwrap();
            let (sid, on_codex) = (cur.s.id, cur.s.is_codex());
            assert_eq!(on_codex, chain[0].0 == "codex");
            marks(&mut seen);
            c.on_session(sid, limit()).await;
            let now_on = c.st.as_ref().map(|st| st.cur.as_ref().unwrap().s.is_codex());
            assert_eq!(now_on, moves.then_some(!on_codex), "{chain:?}");
            let told = marks(&mut seen).into_iter().find(|m| m.0 == PresenceState::Error).and_then(|m| m.1);
            assert_eq!(told.as_deref().unwrap_or(""), label, "{chain:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Runs the session events and the timers, as `run` does, until `done`.
    async fn play(c: &mut Ctl, events: &mut UnboundedReceiver<(u64, Event)>, done: impl Fn(&Ctl) -> bool) {
        let by = now_ms() + 20_000.0;
        while !done(c) {
            assert!(now_ms() < by, "it never came to this");
            let wait = c.deadline().map_or(1000.0, |d| (d - now_ms()).clamp(0.0, 1000.0));
            match tokio::time::timeout(Duration::from_secs_f64(wait / 1000.0), events.recv()).await {
                Ok(Some((sid, ev))) => c.on_session(sid, ev).await,
                _ => c.tick().await,
            }
        }
    }

    /// A drawing on a picked Codex model with Claude installed, warm, and about to be told something that Codex takes
    /// as `turns_as`.
    async fn picked_codex_draws(chain: &[(&str, &str)], turns_as: &'static str) -> (crate::codex::fake::Fake, Ctl, UnboundedReceiver<Out>, UnboundedReceiver<(u64, Event)>, PathBuf) {
        let f = crate::codex::fake::Fake::new();
        let (mut c, seen, mut events, dir) = codex_ctl(&f).await;
        c.cfg.ai.claude = Some("/bin/cat".into());
        c.cfg.spare = false;
        models_are(&mut c, chain).await;
        c.start(None).await;
        until(&mut c, &mut events, |c| c.st.as_ref().unwrap().cur.as_ref().unwrap().ready).await;
        f.seen.lock().unwrap().turns_as = Some(turns_as);
        c.on_request("draw the checkout flow", None).await;
        (f, c, seen, events, dir)
    }

    #[tokio::test]
    async fn a_drawing_on_codex_alone_goes_on_after_the_app_server_crashed() {
        let (f, mut c, mut seen, mut events, dir) = picked_codex_draws(&[("codex", "sol")], "die").await;
        play(&mut c, &mut events, |c| c.st.as_ref().is_none_or(|st| st.cur.is_none())).await;
        f.seen.lock().unwrap().turns_as = None;
        play(&mut c, &mut events, |c| c.st.as_ref().is_none_or(|st| st.failures == 0)).await;
        let marks = marks(&mut seen);
        assert!(marks.iter().all(|m| m.0 != PresenceState::Error), "{marks:?}");
        assert!(marks.iter().any(|m| m.1.as_deref() == Some(WAITING_LABEL)), "{marks:?}");
        assert!(c.st.is_some(), "still drawing");
        let said = f.seen.lock().unwrap().texts.iter().filter(|t| t.contains("draw the checkout flow")).count();
        assert_eq!(said, 3, "the request that crashed, what the new session is told of the drawing, and the request again");
        assert!(f.models().iter().skip(1).all(|m| m == "sol"), "{:?}", f.models());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex takes no new conversation for five minutes after it said so.
    #[tokio::test]
    async fn a_drawing_that_only_codex_can_draw_says_at_once_that_codex_is_at_its_limit() {
        let (f, mut c, mut seen, mut events, dir) = picked_codex_draws(&[("codex", "sol")], "limit").await;
        play(&mut c, &mut events, |c| c.st.is_none()).await;
        marks(&mut seen);
        c.start(None).await;
        play(&mut c, &mut events, |c| c.st.is_none()).await;
        assert!(marks(&mut seen).contains(&(PresenceState::Error, Some("Codex limit reached".into()))));
        assert_eq!(turns_run(&f), 2, "the warm-up and the refused turn");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A warm drawing on Codex that makes its next session after one more turn. Claude is installed and never answers.
    async fn due_for_next() -> (crate::codex::fake::Fake, Ctl, UnboundedReceiver<Out>, UnboundedReceiver<(u64, Event)>, PathBuf) {
        let f = crate::codex::fake::Fake::new();
        let (mut c, seen, mut events, dir) = codex_ctl(&f).await;
        c.cfg.ai.claude = Some(silent_claude(&dir));
        c.cfg.spare = false;
        models_are(&mut c, &[("codex", "sol")]).await;
        c.start(None).await;
        until(&mut c, &mut events, |c| c.st.as_ref().unwrap().cur.as_ref().unwrap().ready).await;
        c.st.as_mut().unwrap().cur.as_mut().unwrap().turns = PREWARM_TURNS;
        (f, c, seen, events, dir)
    }

    /// The model draws something the user asked for.
    async fn one_turn(c: &mut Ctl, events: &mut UnboundedReceiver<(u64, Event)>) {
        let turns = c.st.as_ref().unwrap().turns;
        c.on_request("draw the checkout flow", None).await;
        play(c, events, |c| c.st.as_ref().is_none_or(|st| st.turns > turns && st.turn.is_none())).await;
    }

    fn sid_of(s: &Option<Slot>) -> Option<u64> {
        s.as_ref().map(|s| s.s.id)
    }

    #[tokio::test]
    async fn a_next_session_that_cannot_run_does_not_end_a_drawing_whose_session_works() {
        let account = |key: Option<&str>| Event::Account(session::Account { api_key_source: key.map(Into::into), provider: Some("firstParty".into()), ..Default::default() });
        let failed = |p| Event::Result { is_error: true, problem: Some(p) };
        let claude: &[_] = &[("claude", "sonnet")];
        for (chain, ev) in [
            (claude, account(None)),
            (claude, account(Some("ANTHROPIC_API_KEY"))),
            (claude, Event::Init { api_key_source: "ANTHROPIC_API_KEY".into() }),
            (claude, failed(Problem::SignIn)),
            (claude, failed(Problem::Limit)),
            (claude, Event::Exited),
            (claude, Event::Result { is_error: true, problem: None }),
            (&[("codex", "sol")], failed(Problem::Limit)),
        ] {
            let why = format!("{chain:?} {ev:?}");
            let (_f, mut c, mut seen, mut events, dir) = due_for_next().await;
            models_are(&mut c, chain).await;
            one_turn(&mut c, &mut events).await;
            let st = c.st.as_ref().unwrap();
            let (cur, next) = (sid_of(&st.cur), sid_of(&st.next).expect(&why));
            assert_eq!(st.next.as_ref().unwrap().s.is_codex(), chain[0].0 == "codex", "{why}");
            c.on_session(next, ev).await;
            let st = c.st.as_ref().unwrap_or_else(|| panic!("the drawing ended: {why}"));
            assert_eq!((sid_of(&st.cur), sid_of(&st.next)), (cur, None), "{why}");
            one_turn(&mut c, &mut events).await;
            let st = c.st.as_ref().expect(&why);
            assert_eq!((sid_of(&st.cur), st.failures), (cur, 0), "it still draws: {why}");
            assert!(st.next.is_none(), "the AI that just failed is not asked again after every turn: {why}");
            assert!(marks(&mut seen).iter().all(|m| m.0 != PresenceState::Error), "{why}");
            // Another pick is tried at the next turn.
            models_are(&mut c, &[("claude", "haiku")]).await;
            one_turn(&mut c, &mut events).await;
            assert!(c.st.as_ref().unwrap().next.is_some(), "{why}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_next_session_of_the_old_model_is_not_used_after_another_one_was_picked() {
        let (sol, sonnet) = (("codex", "sol"), ("claude", "sonnet"));
        for (chain, kept) in [(vec![sonnet], false), (vec![("codex", "terra")], false), (vec![sol, sonnet], true)] {
            for warm in [false, true] {
                let why = format!("{chain:?} warm={warm}");
                let (f, mut c, _seen, mut events, dir) = due_for_next().await;
                one_turn(&mut c, &mut events).await;
                if warm {
                    play(&mut c, &mut events, |c| c.st.as_ref().unwrap().next.as_ref().unwrap().ready).await;
                }
                let st = c.st.as_ref().unwrap();
                let (cur, next) = (sid_of(&st.cur), sid_of(&st.next));
                assert!(next.is_some() && st.next.as_ref().unwrap().ready == warm, "{why}");
                models_are(&mut c, &chain).await;
                let st = c.st.as_mut().unwrap();
                assert_eq!((sid_of(&st.cur), sid_of(&st.next)), (cur, next.filter(|_| kept)), "{why}");
                if warm {
                    // Now the drawing wants another session.
                    st.cur.as_mut().unwrap().turns = ROTATE_TURNS;
                    one_turn(&mut c, &mut events).await;
                    let st = c.st.as_ref().unwrap();
                    assert_eq!(sid_of(&st.cur), if kept { next } else { cur }, "{why}");
                }
                if warm && !kept {
                    let on_codex = c.st.as_ref().unwrap().next.as_ref().expect(&why).s.is_codex();
                    assert_eq!(on_codex, chain[0].0 == "codex", "{why}");
                    if on_codex {
                        play(&mut c, &mut events, |_| f.models().last().is_some_and(|m| m == "terra")).await;
                    }
                }
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }

    #[tokio::test]
    async fn a_drawing_that_waits_for_a_crashed_codex_goes_on_at_once_with_the_model_picked_meanwhile() {
        let (_f, mut c, mut seen, mut events, dir) = picked_codex_draws(&[("codex", "sol")], "die").await;
        c.cfg.ai.claude = Some(silent_claude(&dir));
        play(&mut c, &mut events, |c| c.st.as_ref().is_none_or(|st| st.cur.is_none())).await;
        let st = c.st.as_mut().unwrap();
        assert!(st.retry_at.is_some());
        // After a few crashes the pause is as long as this.
        st.retry_at = Some(now_ms() + 60_000.0);
        assert_eq!(marks(&mut seen).last().and_then(|m| m.1.clone()).as_deref(), Some(WAITING_LABEL));
        models_are(&mut c, &[("claude", "sonnet")]).await;
        assert!(c.deadline().unwrap() <= now_ms(), "the loop wakes now");
        c.tick().await;
        let st = c.st.as_ref().unwrap();
        assert!(!st.cur.as_ref().expect("a session on the picked model").s.is_codex());
        assert_eq!(texts(&st.queue), vec!["draw the checkout flow"], "and it gets what Codex did not draw");
        let label = marks(&mut seen).pop().unwrap();
        assert!(label.0 == PresenceState::Drawing && label.1.as_deref() != Some(WAITING_LABEL), "{label:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Longer than a question waits for its first text, and shorter than a turn of the drawing may take.
    #[tokio::test(start_paused = true)]
    async fn a_slow_turn_is_given_up_early_only_when_another_ai_can_draw_instead() {
        for (chain, stays) in [(vec![("codex", "sol")], true), (vec![("codex", "sol"), ("claude", "sonnet")], false)] {
            let (_f, c, _seen, mut events, dir) = picked_codex_draws(&chain, "stall").await;
            let gave_up = tokio::time::timeout(Duration::from_secs(19), events.recv()).await;
            assert_eq!(gave_up.is_err(), stays, "{chain:?} {gave_up:?}");
            assert_eq!(c.cfg.ai.codex.as_ref().unwrap().is_up(), stays, "and no other role loses Codex: {chain:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_seeded_session_runs_the_warm_up_turn_after_its_seed() {
        let f = crate::codex::fake::Fake::new();
        let (mut c, _seen, mut events, _) = codex_ctl(&f).await;
        c.st = Some(Active::new(now_ms(), "u".into(), false));
        for (first, turns) in [(WARM_TURN, 1), ("(The diagram so far.)", 2)] {
            let before = turns_run(&f);
            let slot = c.spawn_session(first, 0).await;
            c.st.as_mut().unwrap().cur = slot;
            until(&mut c, &mut events, |c| c.st.as_ref().unwrap().cur.as_ref().unwrap().ready).await;
            assert_eq!(turns_run(&f) - before, turns);
        }
    }

    #[tokio::test]
    async fn the_spare_is_made_at_start_and_closed_at_the_end() {
        let f = crate::codex::fake::Fake::new();
        let (c, ..) = codex_ctl(&f).await;
        let count = |m: &str| f.methods().iter().filter(|x| *x == m).count();
        let wait = async |done: &dyn Fn() -> bool| {
            for _ in 0..500 {
                if done() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            false
        };
        // the thread that `codex_ctl` opened and closed
        assert!(wait(&|| count("thread/unsubscribe") == 1).await);
        let h = spawn(c.cfg, mpsc::unbounded_channel().0);
        assert!(wait(&|| count("turn/start") == 1).await);
        assert_eq!(count("thread/unsubscribe"), 1, "it stays open");
        h.tx.send(DgIn::Shutdown).unwrap();
        assert!(wait(&|| count("thread/unsubscribe") == 2).await);
    }

    #[tokio::test]
    async fn long_talk_waits_for_more_words_while_a_turn_runs() {
        let mut c = ctl();
        let mut st = Active::new(now_ms(), "u".into(), false);
        st.turn = Some(turn(vec![piece("the web app calls the api", false)]));
        c.st = Some(st);
        c.on_transcript(&tr(1, &run_of(1, 22), false, None), false).await;
        assert_eq!(c.st.as_ref().unwrap().tracker.sent_words, 0);
        c.st.as_mut().unwrap().turn = None;
        c.on_transcript(&tr(1, &run_of(1, 23), false, None), false).await;
        assert_eq!(c.st.as_ref().unwrap().tracker.sent_words, 18);
    }

    /// The marks shown since the last call: state and label.
    fn marks(seen: &mut UnboundedReceiver<Out>) -> Vec<(PresenceState, Option<String>)> {
        std::iter::from_fn(|| seen.try_recv().ok())
            .filter_map(|o| match o {
                Out::Send(Outgoing::Presence { state, label }) => Some((state, label)),
                _ => None,
            })
            .collect()
    }

    fn turn(pieces: Vec<Piece>) -> Turn {
        Turn {
            sid: 1, n: 1, sent: now_ms(), speech_end: None, pieces, first_token: None, first_op: None, first_rev: None, ops: 0, changed: 0,
            shapes: 0, bad_lines: 0, done: None, drawn: None, failed: None, cleared: false, no_mark: false, end: false, elsewhere: false, kept_name: false,
        }
    }

    fn piece(text: &str, request: bool) -> Piece {
        Piece::new(text.into(), None, request)
    }

    #[test]
    fn a_drawing_is_called_saved_only_once_its_file_is_written() {
        let dir = std::env::temp_dir().join(format!("robin-save-{}", board::random_token()));
        let (mut c, mut seen) = ctl_out();
        let (saver, jobs) = std::sync::mpsc::channel();
        c.saver = saver;
        c.st = Some(Active::new(0.0, "u".into(), false));
        c.save = Saver { file: Some(dir.join("x.excalidraw")), ..Default::default() };
        c.stop("asked", None);
        assert!(marks(&mut seen).is_empty(), "nothing is known yet");
        // The folder is not there: the write fails, the user is told once, and it is tried again.
        c.on_saved(jobs.recv().unwrap().run());
        assert_eq!(marks(&mut seen), vec![(PresenceState::Error, Some("Could not save the diagram".into()))]);
        assert!(c.save.due.is_some());
        c.save.write(&c.saver, false);
        c.on_saved(jobs.recv().unwrap().run());
        assert!(marks(&mut seen).is_empty() && c.save.due.is_some());
        std::fs::create_dir_all(&dir).unwrap();
        c.save.write(&c.saver, false);
        c.on_saved(jobs.recv().unwrap().run());
        assert_eq!(marks(&mut seen), vec![(PresenceState::Done, Some("Diagram saved".into()))]);
        assert!(c.save.due.is_none() && dir.join("x.excalidraw").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn clearing_the_board_drops_what_was_said_before_it() {
        let mut c = ctl();
        let mut st = Active::new(now_ms(), "u".into(), false);
        st.turn = Some(turn(vec![piece("the web app calls the api", false)]));
        st.tracker.on_transcript(0.0, &tr(1, "and the api calls the queue", true, Some(0.0)), false);
        c.st = Some(st);
        c.enqueue_pieces(vec![piece("the queue feeds the workers", false)]);
        c.st.as_mut().unwrap().missed.push_back("the web app calls the api".into());
        c.on_line(1.0, r#"{"node":{"id":"web"}}"#);
        c.clear_board();
        c.on_line(2.0, r#"{"node":{"id":"api"}}"#);
        let st = c.st.as_mut().unwrap();
        assert!(st.graph.nodes.is_empty() && st.queue.is_empty() && st.recent.is_empty() && st.missed.is_empty());
        assert!(st.tracker.tick(now_ms()).is_empty());
        // Its session dies: the turn is not sent again.
        c.cfg.ai.claude = Some("/usr/bin/true".into());
        c.session_failed(now_ms(), "exited").await;
        assert!(c.st.as_ref().is_none_or(|st| st.queue.is_empty()));
    }

    #[tokio::test]
    async fn an_answer_to_older_words_does_not_move_the_highlight_off_what_was_pointed_at() {
        const DB: &str = r#"{"highlight":["db"]}"#;
        let lit = |c: &Ctl| c.st.as_ref().unwrap().graph.nodes.iter().filter(|n| n.highlight).map(|n| n.id.clone()).collect::<Vec<_>>();
        // A session that takes turns: `on_line` stands in for its answer.
        let f = crate::codex::fake::Fake::new();
        let codex = crate::codex::Codex::with_backoff(f.launch(), std::env::temp_dir(), "m", "low", Duration::from_millis(40));
        let mut c = ctl();
        let mut st = Active::new(now_ms(), "u".into(), false);
        for l in ["gateway", "db"] {
            st.graph.apply(&parse_line(&format!(r#"{{"node":{{"id":"{l}","label":"{l}"}}}}"#)).unwrap().unwrap()).unwrap();
        }
        st.cur = Some(Slot {
            s: Session::spawn_codex(1, codex, "", "low", mpsc::unbounded_channel().0), step: Step::new("codex", "", ""), ready: true, init_ok: true, started: now_ms(), turns: 1,
            first_token_ms: vec![], seed_rev: 0, warm_left: 0, first: None,
        });
        st.turn = Some(turn(vec![piece("the db is slow", false)]));
        c.st = Some(st);
        c.enqueue_pieces(vec![piece("the db keeps orders", false)]);
        c.on_request("point at the gateway", None).await;
        assert_eq!(lit(&c), ["gateway"]);
        // the turn that was running, and the next one, whose words were said before the order too
        for _ in 0..2 {
            c.on_line(1.0, DB);
            assert_eq!(lit(&c), ["gateway"]);
            c.st.as_mut().unwrap().turn = None;
            c.send_next().await;
        }
        // words said after it may move the highlight again
        c.enqueue(vec![piece("mark the slow one", true)]).await;
        c.on_line(2.0, DB);
        assert_eq!(lit(&c), ["db"]);
    }

    #[test]
    fn a_shape_deleted_by_hand_comes_back_only_for_a_request() {
        let mut c = ctl();
        let mut st = Active::new(now_ms(), "u".into(), false);
        let line = r#"{"node":{"id":"payments","label":"Payments"}}"#;
        st.graph.apply(&parse_line(line).unwrap().unwrap()).unwrap();
        st.turn = Some(turn(vec![piece("payments are slow", false)]));
        c.st = Some(st);
        c.on_board(BoardEvent::Edit(graph::UserEdit::Deleted { id: "payments".into() }));
        c.on_line(1.0, line);
        assert!(!c.st.as_ref().unwrap().graph.has_node("payments"));
        c.st.as_mut().unwrap().turn = Some(turn(vec![piece("add payments", true)]));
        c.on_line(2.0, line);
        assert!(c.st.as_ref().unwrap().graph.has_node("payments"));
        // An order inside running talk ("so, Robin, bring payments back") brings back what it names, and nothing else.
        c.on_board(BoardEvent::Edit(graph::UserEdit::Deleted { id: "payments".into() }));
        c.st.as_mut().unwrap().turn = Some(turn(vec![Piece { maybe: true, ..piece("so Robin, add a cache there", false) }]));
        c.on_line(3.0, line);
        assert!(!c.st.as_ref().unwrap().graph.has_node("payments"));
        c.st.as_mut().unwrap().turn = Some(turn(vec![Piece { maybe: true, ..piece("so Robin, bring payments back", false) }]));
        c.on_line(4.0, line);
        assert!(c.st.as_ref().unwrap().graph.has_node("payments"));
    }

    #[test]
    fn a_box_renamed_by_hand_gets_the_name_robin_is_asked_to_give_it() {
        let mut c = ctl();
        c.st = Some(Active::new(now_ms(), "u".into(), false));
        for (hand, order, sent, want) in [
            ("Sign in", "rename sign in to welcome", "Welcome", "Welcome"),
            ("Sign in", "connect login to redis", "Login", "Sign in"),
            ("Sign in", "sign in should say entrance", "Entrance", "Entrance"),
        ] {
            let node = |l: &str| format!(r#"{{"node":{{"id":"login","label":"{l}"}}}}"#);
            let st = c.st.as_mut().unwrap();
            st.graph.clear();
            st.graph.apply(&parse_line(&node("Login")).unwrap().unwrap()).unwrap();
            st.turn = Some(turn(vec![piece(order, true)]));
            c.on_board(BoardEvent::Edit(graph::UserEdit::Renamed { id: "login".into(), label: hand.into() }));
            c.on_line(1.0, &node(sent));
            assert_eq!(c.st.as_ref().unwrap().graph.nodes[0].label, want, "{order}");
        }
    }

    #[tokio::test]
    async fn the_person_and_the_model_hear_that_a_name_given_by_hand_stayed() {
        let (mut c, mut seen) = asked(vec![piece("make the login page like login", true)]);
        let st = c.st.as_mut().unwrap();
        st.graph.apply(&parse_line(r#"{"node":{"id":"login","label":"Login"}}"#).unwrap().unwrap()).unwrap();
        c.on_board(BoardEvent::Edit(graph::UserEdit::Renamed { id: "login".into(), label: "Login Page".into() }));
        c.on_line(1.0, r#"{"node":{"id":"login","label":"Login"}}"#);
        c.on_session(1, Event::Result { is_error: false, problem: None }).await;
        assert_eq!(marks(&mut seen).last().and_then(|(_, t)| t.clone()).as_deref(), Some("Kept the name you typed"));
        assert!(c.st.as_ref().unwrap().notes.iter().any(|n| n.contains("\"Login Page\" by hand")));
    }

    #[tokio::test]
    async fn a_next_session_that_may_not_be_used_leaves_the_drawing_alone() {
        use super::session::Account;
        let signed_out = || Event::Result { is_error: true, problem: Some(Problem::SignIn) };
        let key = || Event::Init { api_key_source: "ANTHROPIC_API_KEY".into() };
        for ev in [Event::Account(Account::default()), key(), signed_out(), Event::Result { is_error: false, problem: None }] {
            let (mut c, mut seen) = asked(vec![piece("payments go to stripe", false)]);
            let codex = crate::codex::Codex::with_backoff(crate::codex::fake::Fake::new().launch(), std::env::temp_dir(), "m", "low", Duration::from_millis(40));
            let mut next = Slot::new(Session::spawn_codex(2, codex, "", "low", mpsc::unbounded_channel().0), Step::new("codex", "", "low"), WARM_TURN, 0);
            next.first = None;
            c.st.as_mut().unwrap().next = Some(next);
            c.on_session(2, ev).await;
            assert!(c.st.as_ref().is_some_and(|st| st.next.is_none() && st.cur.is_some() && st.turn.is_some()));
            assert!(marks(&mut seen).is_empty());
        }
    }

    #[tokio::test]
    async fn a_codex_limit_moves_the_turn_to_claude() {
        let dir = std::env::temp_dir().join(format!("robin-claude-{}", board::random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = dir.join("claude");
        std::fs::write(&cli, "#!/bin/sh\nexec /bin/cat >/dev/null\n").unwrap();
        std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let f = crate::codex::fake::Fake::new();
        let codex = crate::codex::Codex::with_backoff(f.launch(), std::env::temp_dir(), "m", "low", Duration::from_millis(40));
        let limit = || Event::Result { is_error: true, problem: Some(Problem::Limit) };
        let slot = |id| Slot {
            s: Session::spawn_codex(id, codex.clone(), "", "low", mpsc::unbounded_channel().0), step: Step::new("codex", "", ""), ready: true, init_ok: true, started: now_ms(), turns: 1,
            first_token_ms: vec![], seed_rev: 0, warm_left: 0, first: None,
        };
        let (mut c, mut seen) = ctl_out();
        c.next_sid = 1;
        c.cfg.ai.codex = Some(codex.clone());
        c.cfg.ai.claude = Some(cli);
        c.st = Some(Active::new(now_ms(), "u".into(), false));
        let st = c.st.as_mut().unwrap();
        st.cur = Some(slot(1));
        st.turn = Some(turn(vec![piece("the web app calls the api", false)]));
        c.on_session(1, limit()).await;
        let st = c.st.as_mut().expect("still drawing");
        assert!(!st.cur.as_ref().unwrap().s.is_codex());
        assert_eq!(texts(&st.queue), vec!["the web app calls the api"]);
        assert!(marks(&mut seen).is_empty());
        // With no Claude CLI the drawing ends and names Codex.
        c.cfg.ai.claude = None;
        c.st.as_mut().unwrap().cur = Some(slot(9));
        c.on_session(9, limit()).await;
        assert!(c.st.is_none());
        assert_eq!(marks(&mut seen), vec![(PresenceState::Error, Some("Codex limit reached".into()))]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stop_drawing_in_a_lesson_closes_its_board_and_rests_the_mark() {
        let (mut c, mut seen) = ctl_out();
        c.st = Some(Active::new(now_ms(), "l".into(), true));
        c.ask_stop().await;
        assert!(c.st.is_none());
        assert_eq!(marks(&mut seen), vec![(PresenceState::Idle, None)]);
    }

    /// A drawing whose session has the turn `pieces`. Its answers come as the tests send them.
    fn asked(pieces: Vec<Piece>) -> (Ctl, UnboundedReceiver<Out>) {
        let codex = crate::codex::Codex::with_backoff(crate::codex::fake::Fake::new().launch(), std::env::temp_dir(), "m", "low", Duration::from_millis(40));
        let (mut c, seen) = ctl_out();
        let mut st = Active::new(now_ms(), "u".into(), false);
        st.cur = Some(Slot {
            s: Session::spawn_codex(1, codex, "", "low", mpsc::unbounded_channel().0), step: Step::new("codex", "", ""), ready: true, init_ok: true, started: now_ms(), turns: 1,
            first_token_ms: vec![], seed_rev: 0, warm_left: 0, first: None,
        });
        st.turn = Some(turn(pieces));
        c.st = Some(st);
        (c, seen)
    }

    /// The model answers the turn with `ops`.
    async fn answer(c: &mut Ctl, sid: u64, ops: &str) {
        c.on_session(sid, Event::Delta(format!("{ops}\n"))).await;
        c.on_session(sid, Event::Result { is_error: false, problem: None }).await;
    }

    /// The opening of a talk about the checkout service: the title, and a box that only names it.
    const OPENING: [&str; 2] = [r#"{"title":"Checkout Service"}"#, r#"{"node":{"id":"checkout","label":"Checkout Service"}}"#];
    const PART: &str = r#"{"node":{"id":"stripe","label":"Stripe"}}"#;
    const ARROW: &str = r#"{"edge":{"from":"checkout","to":"stripe"}}"#;

    type Page = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    /// A page on the board at `url`.
    async fn open_page(url: &str) -> Page {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let host = url["http://".len()..].split('/').next().unwrap().to_string();
        let mut req = format!("{}ws", url.replacen("http", "ws", 1)).into_client_request().unwrap();
        req.headers_mut().insert("Origin", format!("http://{host}").parse().unwrap());
        tokio_tungstenite::client_async(req, tokio::net::TcpStream::connect(&host).await.unwrap()).await.unwrap().0
    }

    /// A drawing with a box, the url of its board, an open page, what pages send, and the jobs for its file.
    struct Drawing {
        c: Ctl,
        seen: UnboundedReceiver<Out>,
        url: String,
        page: Page,
        pages: mpsc::Receiver<BoardEvent>,
        jobs: std::sync::mpsc::Receiver<SaveJob>,
        file: PathBuf,
    }

    impl Drawing {
        async fn new() -> Drawing {
            let (mut c, seen) = asked(vec![piece("payments go to stripe", false)]);
            let (tx, pages) = mpsc::channel(8);
            let b = Board::start(std::env::temp_dir(), tx).await.unwrap();
            let url = b.reset();
            c.board = Some(b);
            let (saver, jobs) = std::sync::mpsc::channel();
            c.saver = saver;
            let file = std::env::temp_dir().join(format!("robin-page-{}.excalidraw", board::random_token()));
            c.save = Saver { file: Some(file.clone()), ..Default::default() };
            c.st.as_mut().unwrap().page_check_at = None;
            let mut d = Drawing { c, seen, page: open_page(&url).await, url, pages, jobs, file };
            assert_eq!(d.gets().await["type"], "scene");
            d.draw(PART);
            d
        }
        fn draw(&mut self, op: &str) {
            self.c.on_line(now_ms(), op);
        }
        fn rev(&self) -> u64 {
            self.c.save.need
        }
        /// The next message the page gets.
        async fn gets(&mut self) -> Value {
            use futures_util::StreamExt;
            let m = tokio::time::timeout(Duration::from_secs(5), self.page.next()).await.unwrap().unwrap().unwrap();
            serde_json::from_str(&m.into_text().unwrap()).unwrap()
        }
        /// The page sends the scene `what` of revision `rev`, and robind takes it.
        async fn sends(&mut self, rev: u64, what: &str, asked: bool) {
            use futures_util::SinkExt;
            let m = json!({"type": "scene", "rev": rev, "asked": asked, "data": json!({"elements": [{"id": what}]}).to_string()});
            self.page.send(tokio_tungstenite::tungstenite::Message::text(m.to_string())).await.unwrap();
            let ev = tokio::time::timeout(Duration::from_secs(5), self.pages.recv()).await.unwrap().unwrap();
            self.c.on_board(ev);
        }
        async fn close_page(&mut self) {
            let _ = self.page.close(None).await;
            while self.c.board.as_ref().unwrap().page_count() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        /// Writes the next file, and gives its first element and what the mark says.
        fn saves(&mut self) -> (Value, Option<String>) {
            let saved = self.jobs.try_recv().expect("nothing is written").run();
            marks(&mut self.seen);
            self.c.on_saved(saved);
            let doc: Value = serde_json::from_slice(&std::fs::read(&self.file).unwrap()).unwrap();
            let _ = std::fs::remove_file(&self.file);
            (doc["elements"][0]["id"].clone(), marks(&mut self.seen).pop().and_then(|m| m.1))
        }
    }

    #[tokio::test]
    async fn the_file_of_a_drawing_gets_its_last_shapes_before_the_next_one_opens() {
        let mut d = Drawing::new().await;
        let rev = d.rev();
        d.sends(rev, "early", false).await;
        d.draw(r#"{"node":{"id":"mail","label":"Mail"}}"#);
        d.c.stop("asked", None);
        // "Robin, start a diagram" right after that waits for the page, and so does what is said for it.
        d.c.take(DgIn::Cmd(DiagramCmd::Start { topic: None })).await;
        d.c.take(DgIn::Request { text: "add a queue".into(), speech_end: None }).await;
        d.c.go_on().await;
        assert_eq!(d.c.waiting.len(), 2);
        while d.gets().await["type"] != "save" {}
        // What was on its way already does not show the last shape.
        d.sends(rev, "early", true).await;
        d.sends(rev + 1, "early", false).await;
        assert!(d.jobs.try_recv().is_err());
        d.sends(rev + 1, "whole", true).await;
        assert_eq!(d.saves(), (json!("whole"), Some("Diagram saved".into())));
        d.c.go_on().await;
        assert!(d.c.waiting.is_empty() && !d.c.ending());
    }

    #[tokio::test]
    async fn robin_says_when_the_file_misses_the_last_changes_and_when_it_has_them_after_all() {
        let mut d = Drawing::new().await;
        d.c.stop("asked", None);
        assert!(d.jobs.try_recv().is_err());
        // The page does not answer.
        d.c.closing.as_mut().unwrap().until = 0.0;
        d.c.tick().await;
        assert_eq!(d.saves(), (Value::Null, Some(SAVED_PART_LABEL.into())));
        let rev = d.rev();
        d.sends(rev, "whole", false).await;
        d.c.save.due = Some(0.0);
        d.c.tick().await;
        assert_eq!(d.saves(), (json!("whole"), Some("Diagram saved".into())));
        // The tab was closed: there is nobody to ask.
        let mut d = Drawing::new().await;
        d.close_page().await;
        d.c.stop("asked", None);
        assert_eq!(d.saves(), (Value::Null, Some(SAVED_PART_LABEL.into())));
        // The next drawing has the mark by then: a card says it.
        let mut d = Drawing::new().await;
        d.close_page().await;
        d.c.stop("asked", None);
        d.c.st = Some(Active::new(now_ms(), "v".into(), false));
        let saved = d.jobs.try_recv().unwrap().run();
        let _ = std::fs::remove_file(&d.file);
        while d.seen.try_recv().is_ok() {}
        d.c.on_saved(saved);
        assert!(matches!(d.seen.try_recv(), Ok(Out::Send(Outgoing::Card { error: true, .. }))));
    }

    #[tokio::test]
    async fn a_board_tab_closed_while_robin_draws_is_said_until_a_page_draws_again() {
        let mut d = Drawing::new().await;
        d.close_page().await;
        marks(&mut d.seen);
        d.draw(r#"{"node":{"id":"mail","label":"Mail"}}"#);
        let at = d.c.st.as_ref().unwrap().page_check_at.expect("robind looks for the page");
        assert!(at > now_ms() + 1500.0, "a page that reloads is not gone");
        d.c.st.as_mut().unwrap().page_check_at = Some(0.0);
        d.c.tick().await;
        assert_eq!(marks(&mut d.seen), [(PresenceState::Error, Some(NO_PAGE_LABEL.into()))]);
        // The turn ends: the mark does not say "Drew 1 shape", which nobody sees.
        d.c.turn_label(now_ms(), 1, false);
        assert!(marks(&mut d.seen).is_empty());
        assert_eq!(*d.c.label.lock().unwrap(), NO_PAGE_LABEL);
        d.page = open_page(&d.url).await;
        d.c.on_board(BoardEvent::Drawn { rev: 2, t: 0.0 });
        assert_eq!(marks(&mut d.seen), [(PresenceState::Drawing, Some(DRAWING_LABEL.into()))]);
    }

    #[tokio::test]
    async fn what_the_user_changes_after_stop_drawing_is_kept_for_the_next_page_and_the_file() {
        let mut d = Drawing::new().await;
        d.c.stop("asked", None);
        d.c.closing = None;
        d.c.on_board(BoardEvent::Edit(graph::UserEdit::Moved { id: "stripe".into(), x: 40.0, y: 700.0 }));
        assert!(d.c.save.due.is_some());
        d.page = open_page(&d.url).await;
        d.gets().await;
        assert_eq!(d.gets().await["graph"]["nodes"][0]["pin"], json!([40.0, 700.0]));
        // Robin quits: the page is asked first.
        let (page, whole) = (&mut d.page, json!({"type": "scene", "rev": 9, "asked": true, "data": r#"{"elements":[{"id":"whole"}]}"#}));
        let answer = async {
            use futures_util::{SinkExt, StreamExt};
            while !page.next().await.unwrap().unwrap().to_string().contains(r#""save""#) {}
            page.send(tokio_tungstenite::tungstenite::Message::text(whole.to_string())).await.unwrap();
        };
        tokio::join!(answer, d.c.quit(&mut d.pages));
        assert_eq!(d.saves().0, json!("whole"));
    }

    #[tokio::test]
    async fn the_page_the_file_and_the_model_see_the_same_boxes() {
        use futures_util::StreamExt;
        let (mut c, _seen) = asked(vec![piece("so we are building a checkout service", false)]);
        let dir = std::env::temp_dir().join(format!("robin-title-{}", board::random_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let b = Board::start(dir.canonicalize().unwrap(), c.board_tx.clone()).await.unwrap();
        let at = b.reset();
        let mut page = open_page(&at).await;
        c.board = Some(b);
        // The scene there is comes first.
        page.next().await.unwrap().unwrap();
        let mut on_page = Vec::new();
        for (ops, want) in [(OPENING.join("\n"), vec![]), (format!("{PART}\n{ARROW}"), vec!["Checkout Service", "Stripe"])] {
            answer(&mut c, 1, &ops).await;
            while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), page.next()).await {
                on_page.push(serde_json::from_str::<Value>(&m.into_text().unwrap()).unwrap());
            }
            let labels = |g: &Value| g["nodes"].as_array().unwrap().iter().map(|n| n["label"].as_str().unwrap().to_string()).collect::<Vec<_>>();
            let last = &on_page.last().unwrap()["graph"];
            assert_eq!(labels(last), want);
            assert_eq!(&c.save.graph, last, "robin.graph in the file");
            let g = &c.st.as_ref().unwrap().graph;
            let seed = seed_message(g, &[]);
            assert!(seed.contains(r#""title":"Checkout Service""#));
            assert_eq!(seed.contains(r#""label":"Checkout Service""#), !want.is_empty(), "{seed}");
            // "Point at the checkout service" lights up what is there, and is left to the model before that.
            assert_eq!(point::asked("point at the checkout service", &c.names.lock().unwrap()).is_some(), !want.is_empty());
            c.st.as_mut().unwrap().turn = Some(turn(vec![piece("it calls Stripe", false)]));
        }
        let shown = |m: &Value| m["graph"]["nodes"].as_array().is_some_and(|n| n.iter().any(|n| n["id"] == "checkout"));
        assert_eq!(on_page.iter().map(shown).collect::<Vec<_>>(), [false, false, true], "it comes once, with its arrow");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_mark_counts_the_shapes_that_came_on_the_board() {
        async fn said(ops: &[&str]) -> Option<String> {
            let (mut c, mut seen) = asked(vec![piece("the checkout service calls Stripe", false)]);
            answer(&mut c, 1, &ops.join("\n")).await;
            marks(&mut seen).pop().unwrap().1
        }
        let [title, node] = OPENING;
        for ops in [[title, node], [node, title]] {
            assert_eq!(said(&ops).await.as_deref(), Some("Drew 1 shape"), "the title: {ops:?}");
        }
        for ops in [[title, node, PART, ARROW], [node, PART, ARROW, title], [ARROW, PART, node, title], [node, title, ARROW, PART]] {
            assert_eq!(said(&ops).await.as_deref(), Some("Drew 4 shapes"), "{ops:?}");
        }
    }

    #[tokio::test]
    async fn an_order_for_the_box_of_the_subject_shows_it_whatever_the_model_answers() {
        let boxes = |c: &Ctl| c.save.graph["nodes"].as_array().map_or(0, Vec::len);
        for (order, want) in [
            ("draw a box for the checkout service", 1), ("no draw a box for the checkout service", 1), ("add the checkout service to the diagram", 1),
            ("start a diagram of the checkout service. Make that the title.", 0),
        ] {
            let (mut c, mut seen) = asked(vec![piece("so we are building a checkout service", false)]);
            answer(&mut c, 1, &OPENING.join("\n")).await;
            assert_eq!(boxes(&c), 0);
            c.enqueue(vec![piece(order, true)]).await;
            assert_eq!(boxes(&c), want, "{order}");
            marks(&mut seen);
            answer(&mut c, 1, r#"{"skip":true}"#).await;
            assert_eq!(boxes(&c), want);
            let label = if want == 1 { "Drew 1 shape" } else { "Nothing to draw yet" };
            assert_eq!(marks(&mut seen).pop().unwrap().1.as_deref(), Some(label));
        }
    }

    #[tokio::test]
    async fn a_box_said_to_robin_in_any_words_is_on_the_board_and_an_undo_brings_it_back() {
        let [title, node] = OPENING;
        let boxes = |c: &Ctl| c.save.graph["nodes"].as_array().map_or(0, Vec::len);
        // What is said after an opening, whether it is a request, what the model answers, and how many boxes there are then.
        let asks: &[(&str, bool, &str, usize)] = &[
            ("we need the checkout service on there too", true, node, 1),
            ("add a box for it", true, node, 1),
            ("so Robin, draw a box for it", false, node, 1),
            ("Robin likes the checkout service", false, node, 0),
            ("the checkout service is for the shop", false, node, 0),
        ];
        for &(said, request, ops, want) in asks {
            let (mut c, mut seen) = asked(vec![piece("so we are building a checkout service", false)]);
            answer(&mut c, 1, title).await;
            c.enqueue(vec![piece(said, request)]).await;
            marks(&mut seen);
            answer(&mut c, 1, ops).await;
            assert_eq!(boxes(&c), want, "{said}");
            assert_eq!(marks(&mut seen).pop().unwrap().1.as_deref(), Some(if want == 1 { "Drew 1 shape" } else { "Nothing to draw yet" }), "{said}");
            if want == 0 {
                continue;
            }
            // "Remove that box", then "undo that": as a request, and in the middle of talk.
            for (undo, request) in [("undo that", true), ("hm Robin, undo that", false)] {
                for (said, request, ops, left) in [("remove that box", true, r#"{"del":"checkout"}"#, 0), (undo, request, node, 1)] {
                    c.enqueue(vec![piece(said, request)]).await;
                    answer(&mut c, 1, ops).await;
                    assert_eq!(boxes(&c), left, "{said}");
                }
            }
        }
    }

    #[tokio::test]
    async fn the_first_order_names_the_picture_unless_it_asks_for_a_box() {
        let boxes = |c: &Ctl| c.save.graph["nodes"].as_array().map_or(0, Vec::len);
        for (order, want) in [("draw our checkout service", 0), ("draw a box for the checkout service", 1)] {
            for ops in [OPENING, [OPENING[1], OPENING[0]]] {
                let (mut c, _seen) = asked(vec![]);
                c.st.as_mut().unwrap().turn = None;
                c.enqueue(vec![piece(order, true)]).await;
                answer(&mut c, 1, &ops.join("\n")).await;
                assert_eq!(boxes(&c), want, "{order} {ops:?}");
                // Said again once the title stands there, it asks for the box.
                c.enqueue(vec![piece(order, true)]).await;
                assert_eq!(boxes(&c), 1);
            }
        }
    }

    const END: &str = r#"{"end":true}"#;

    #[tokio::test]
    async fn the_model_ends_a_drawing_only_over_words_that_ask_for_it() {
        for (text, request, ends) in [
            ("i think we can wrap this up", true, true),
            ("The cron job reads the ledger. That is all for the picture, Robin, thank you.", false, true),
            ("add a box called refunds", true, false),
            ("we are not finished, go on", true, false),
            ("Robin from support reads the ledger", false, false),
            // Talk without the name is never a request, whatever it speaks of.
            ("we can stop drawing now", false, false),
        ] {
            let (mut c, _seen) = asked(vec![piece("The ledger feeds the mailer.", false), piece(text, request)]);
            answer(&mut c, 1, &format!("{}\n{END}", r#"{"node":{"id":"a","label":"Ledger"}}"#)).await;
            assert_eq!(c.st.is_none(), ends, "{text}");
            assert_eq!(c.save.graph["nodes"].as_array().map_or(0, Vec::len), 1, "{text}: what was said is drawn");
        }
    }

    #[tokio::test]
    async fn an_end_that_no_longer_holds_does_not_end_the_drawing() {
        let enough = || vec![piece("that is enough for now", true)];
        // Asked for something else since, or taken back.
        for (later, request) in [("add a box called refunds", true), ("wait Robin we have one more part", false)] {
            let (mut c, _seen) = asked(enough());
            c.st.as_mut().unwrap().queue.push(piece(later, request));
            answer(&mut c, 1, END).await;
            let st = c.st.as_ref().expect(later);
            assert!(st.turn.iter().flat_map(|t| &t.pieces).chain(&st.queue).any(|p| p.text == later), "{later} goes on to the model");
        }
        // Only talk came after it: that is for the room.
        let (mut c, _seen) = asked(enough());
        c.st.as_mut().unwrap().queue.push(piece("See you all on Monday.", false));
        answer(&mut c, 1, END).await;
        assert!(c.st.is_none());
        // "Start a diagram" while the model still thinks: the user wants to go on.
        let (mut c, _seen) = asked(enough());
        c.start(None).await;
        answer(&mut c, 1, END).await;
        assert!(c.st.is_some());
        // The answer comes from the session of a drawing that is over: the new one stays.
        let (mut c, _seen) = asked(vec![]);
        c.st.as_mut().unwrap().turn = Some(turn(enough()));
        c.on_session(7, Event::Delta(format!("{END}\n"))).await;
        c.on_session(7, Event::Result { is_error: false, problem: None }).await;
        assert!(c.st.is_some());
    }

    /// All that went to the model or waits for it.
    fn kept(c: &Ctl) -> String {
        let st = c.st.as_ref().expect("still drawing");
        st.turn.iter().flat_map(|t| &t.pieces).chain(&st.queue).map(|p| p.text.as_str()).collect::<Vec<_>>().join(" | ")
    }

    #[tokio::test]
    async fn a_refused_end_loses_nothing_of_the_utterance_being_spoken() {
        let said = "The cache is run by the platform team and the billing service reads from it every night.";
        let (mut c, _seen) = asked(vec![piece("that is enough for now", true)]);
        c.on_request("add a cache", Some(now_ms())).await;
        c.on_transcript(&tr(5, "The cache is run by", false, None), false).await;
        answer(&mut c, 1, END).await;
        assert!(!kept(&c).contains("run by"), "it is still being said");
        c.on_transcript(&tr(5, said, true, Some(now_ms())), false).await;
        let p = c.st.as_mut().unwrap().tracker.tick(now_ms() + 60_000.0);
        c.enqueue_pieces(p);
        assert_eq!(kept(&c), format!("add a cache | {said}"));
        // The words that take the end back are in the utterance that goes on.
        let (mut c, _seen) = asked(vec![piece("that is enough for now", true)]);
        c.on_transcript(&tr(5, "Oh wait Robin we have one more part", false, None), false).await;
        answer(&mut c, 1, END).await;
        let said = "Oh wait Robin we have one more part, the gateway sends every order to the billing service.";
        c.on_transcript(&tr(5, said, true, Some(now_ms())), false).await;
        let p = c.st.as_mut().expect("still drawing").tracker.tick(now_ms() + 60_000.0);
        c.enqueue_pieces(p);
        assert_eq!(kept(&c), said);
    }

    #[tokio::test]
    async fn an_end_waits_for_nobody_but_somebody_talking_to_robin() {
        for (open, ends) in [
            ("Robin, wait, add a cache before", false), ("Robin", false), ("See you all on", true), ("Robin, thats great", false), ("Robin, great now", false), ("Robin, cool can we", false),
        ] {
            let (mut c, _seen) = asked(vec![piece("that is enough for now", true)]);
            c.on_transcript(&tr(5, open, false, None), false).await;
            answer(&mut c, 1, END).await;
            assert_eq!(c.st.is_none(), ends, "{open}");
        }
    }

    /// Said to Robin while the model ends the drawing: a mere goodbye does not hold that up, and the model tells about the rest.
    #[tokio::test]
    async fn an_end_waits_for_what_is_said_to_robin_meanwhile() {
        let closing = [
            "thanks for the diagram", "that was really helpful", "thank you see you tomorrow", "many thanks for the diagram", "perfect thanks for the diagram", "thats great thank you",
            "great thanks", "cheers for the diagram", "bye", "good thanks", "never mind",
        ];
        for said in closing {
            // It is still being said when the answer comes, and nothing else follows.
            let (mut c, _seen) = asked(vec![piece("we can wrap this up", true)]);
            c.on_transcript(&tr(5, "Robin", false, None), true).await;
            answer(&mut c, 1, END).await;
            assert!(c.st.is_some(), "{said}");
            c.on_transcript(&tr(5, &format!("Robin, {said}"), true, Some(now_ms())), true).await;
            c.on_request(said, Some(now_ms())).await;
            c.tick().await;
            let st = c.st.as_mut().expect(said);
            assert!(st.turn.is_none() && st.end_clear.is_some(), "{said}: it needs no answer");
            assert!(c.deadline().is_some_and(|d| d <= now_ms() + END_CLEAR_MS), "{said}: the loop wakes up for it");
            c.st.as_mut().unwrap().end_clear = Some(now_ms() - END_CLEAR_MS);
            c.tick().await;
            assert!(c.st.is_none(), "{said}");
        }
        for said in [
            "great can we make the gateway red", "nice but can we move the cache", "thanks bring the cache back", "thanks we need a cache too", "thanks not yet", "great add a cache", "cool now the refunds",
            "thanks one last thing the bank replies", "the nice box should be red", "thanks i have another call", "never mind i was talking to dana", "looks good",
        ] {
            for (reply, ends) in [(END, true), (r#"{"node":{"id":"cache","label":"Cache"}}"#, false)] {
                let (mut c, _seen) = asked(vec![piece("we can wrap this up", true)]);
                c.on_request(said, Some(now_ms())).await;
                answer(&mut c, 1, END).await;
                let st = c.st.as_mut().expect(said);
                assert!(st.end_waits, "{said}");
                let p = std::mem::take(&mut st.queue);
                st.turn.get_or_insert_with(|| turn(p));
                assert!(kept(&c).ends_with(said), "the model gets the words");
                answer(&mut c, 1, reply).await;
                assert_eq!((c.st.is_none(), c.st.as_ref().is_some_and(|st| st.end_waits)), (ends, false), "{said}: {reply}");
            }
        }
    }

    /// "Save the order to the database" explains, "email the summary to the team" is for somebody else: the model tells.
    #[tokio::test]
    async fn words_to_robin_that_are_not_for_the_drawing_get_one_card() {
        const OTHER: &str = r#"{"elsewhere":true}"#;
        let cards = |seen: &mut UnboundedReceiver<Out>| std::iter::from_fn(|| seen.try_recv().ok()).filter(|o| matches!(o, Out::Send(Outgoing::Card { error: false, .. }))).count();
        let named = |t: &str| Piece::new(t.into(), None, false);
        for (what, want) in [(piece("email the summary to the team", true), 1), (named("so Robin, just open Slack"), 1), (piece("we email the summary to the team", false), 0)] {
            let (mut c, mut seen) = asked(vec![what.clone()]);
            answer(&mut c, 1, &format!("{OTHER}\n{OTHER}")).await;
            assert_eq!((cards(&mut seen), c.st.is_some()), (want, true), "{}", what.text);
        }
        // The turn is tried again on another session, or the board is cleared while it runs: still one card.
        let email = || vec![piece("email the summary to the team", true)];
        let (mut c, mut seen) = asked(email());
        c.on_session(1, Event::Delta(format!("{OTHER}\n"))).await;
        c.on_session(1, Event::Result { is_error: true, problem: None }).await;
        assert_eq!(cards(&mut seen), 0);
        let (mut c, mut seen) = asked(email());
        c.st.as_mut().unwrap().turn.as_mut().unwrap().cleared = true;
        answer(&mut c, 1, OTHER).await;
        assert_eq!(cards(&mut seen), 1);
    }

    /// "We can wrap this up", and while the model thinks "Robin, email the summary": that is no wish to go on drawing.
    #[tokio::test]
    async fn an_end_holds_when_what_came_after_it_was_not_for_the_drawing() {
        for (after, ends) in [(r#"{"elsewhere":true}"#, true), (r#"{"node":{"id":"cache","label":"Cache"}}"#, false), (r#"{"skip":true}"#, false)] {
            let (mut c, _seen) = asked(vec![piece("we can wrap this up", true)]);
            c.st.as_mut().unwrap().queue.push(piece("email the summary to the team", true));
            answer(&mut c, 1, END).await;
            let st = c.st.as_mut().expect("a request came after the end");
            if st.turn.is_none() {
                let ready = std::mem::take(&mut st.queue);
                st.turn = Some(turn(ready));
            }
            answer(&mut c, 1, after).await;
            assert_eq!(c.st.is_none(), ends, "{after}");
        }
    }

    #[tokio::test]
    async fn an_order_after_ending_words_goes_in_a_turn_of_its_own() {
        let (mut c, _seen) = asked(vec![]);
        let st = c.st.as_mut().unwrap();
        st.turn = None;
        st.queue = vec![piece("The shop calls the bank.", false), piece("that is enough for now", true), piece("add a cache", true)];
        st.before_point = 3;
        c.send_next().await;
        let st = c.st.as_ref().unwrap();
        assert_eq!((texts(&st.turn.as_ref().unwrap().pieces), texts(&st.queue)), (vec!["The shop calls the bank.", "that is enough for now"], vec!["add a cache"]));
        assert_eq!((st.turn.as_ref().unwrap().no_mark, st.before_point), (true, 1));
        // The model ends it. The order still waits, so the drawing goes on and the order is next.
        answer(&mut c, 1, END).await;
        assert_eq!(kept(&c), "add a cache");
        assert!(c.st.as_ref().unwrap().turn.is_some());
    }

    #[tokio::test]
    async fn an_end_counts_once_its_turn_was_answered_not_when_the_session_broke() {
        let (mut c, _seen) = asked(vec![piece("that is enough for now", true)]);
        // Something that starts, for the next session.
        c.cfg.ai.claude = Some("/bin/cat".into());
        c.on_session(1, Event::Delta(format!("{END}\n"))).await;
        c.on_session(1, Event::Exited).await;
        let st = c.st.as_ref().expect("still drawing");
        let again: Vec<&Piece> = st.queue.iter().chain(st.turn.iter().flat_map(|t| &t.pieces)).collect();
        assert!(again.iter().any(|p| p.may_end), "the request is asked again on the next session: {again:?}");
    }

    const WRAP: &str = "we can wrap this up";

    /// The end of the drawing waits: a request came after the words that asked for it, and it goes to the model.
    async fn end_waits(after: &[&str]) -> (Ctl, UnboundedReceiver<Out>) {
        let (mut c, seen) = asked(vec![piece(WRAP, true)]);
        c.st.as_mut().unwrap().queue = after.iter().map(|t| piece(t, true)).collect();
        answer(&mut c, 1, END).await;
        let st = c.st.as_mut().expect("something came after the end");
        assert!(st.end_waits);
        if st.turn.is_none() {
            let p = std::mem::take(&mut st.queue);
            st.turn = Some(turn(p));
        }
        (c, seen)
    }

    #[tokio::test]
    async fn an_order_in_the_middle_of_talk_holds_the_end_and_goes_to_the_model() {
        for said in ["One last part, Robin, we also need a box called Refunds", "The gateway is slow, Robin, connect it to the ledger", "that was it but Robin add a cache"] {
            // Still being said when the end comes, and already waiting for the model.
            let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
            c.on_transcript(&tr(5, said, false, None), false).await;
            answer(&mut c, 1, END).await;
            assert!(c.st.is_some(), "being said: {said}");
            let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
            c.st.as_mut().unwrap().queue.push(piece(said, false));
            answer(&mut c, 1, END).await;
            assert!(kept(&c).contains(said), "{said}");
        }
    }

    #[tokio::test]
    async fn a_bare_robin_holds_the_end_for_the_order_that_follows() {
        let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
        c.on_transcript(&tr(5, "Robin.", true, Some(now_ms())), true).await;
        answer(&mut c, 1, END).await;
        c.st.as_mut().expect("he waits for the order").end_clear = Some(now_ms() - END_CLEAR_MS);
        c.tick().await;
        assert!(c.st.is_some(), "the order has not come yet");
        c.on_transcript(&tr(6, "add a cache", true, Some(now_ms())), false).await;
        c.on_request("add a cache", Some(now_ms())).await;
        c.tick().await;
        assert!(kept(&c).contains("add a cache"));
        // Nothing follows: the drawing ends after all.
        let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
        c.on_transcript(&tr(5, "Robin.", true, Some(now_ms())), true).await;
        answer(&mut c, 1, END).await;
        let st = c.st.as_mut().unwrap();
        st.tracker.called = Some(now_ms() - 1.0);
        c.tick().await;
        c.st.as_mut().unwrap().end_clear = Some(now_ms() - END_CLEAR_MS);
        c.tick().await;
        assert!(c.st.is_none());
    }

    #[tokio::test]
    async fn speaking_to_robin_again_starts_the_wait_for_the_end_anew() {
        let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
        c.on_transcript(&tr(5, "Robin, great", false, None), true).await;
        answer(&mut c, 1, END).await;
        c.on_transcript(&tr(5, "Robin, great thanks", true, Some(now_ms())), true).await;
        c.on_request("great thanks", Some(now_ms())).await;
        c.tick().await;
        // The wait ran, and is all but over when he speaks again.
        let st = c.st.as_mut().expect("the wait runs");
        assert!(st.end_clear.is_some());
        st.end_clear = Some(now_ms() - END_CLEAR_MS + 100.0);
        c.on_transcript(&tr(6, "Robin, also", false, None), true).await;
        c.tick().await;
        assert!(c.st.as_ref().expect("he speaks").end_clear.is_none());
    }

    /// "Stop drawing" while an end waits and a new session warms up: nothing is due before the stop's own limit.
    #[tokio::test]
    async fn a_stop_while_an_end_waits_does_not_keep_the_loop_busy() {
        let (mut c, _seen) = end_waits(&["looks good"]).await;
        let st = c.st.as_mut().unwrap();
        st.turn = None;
        st.queue = vec![piece("The gateway sends orders to the ledger.", false)];
        st.cur.as_mut().unwrap().ready = false;
        c.take(DgIn::Cmd(DiagramCmd::Stop)).await;
        c.st.as_mut().expect("the talk still waits for the session").page_check_at = None;
        for _ in 0..3 {
            let due = c.deadline().unwrap();
            assert!(due > now_ms() + 1000.0, "it wakes up in {} ms", due - now_ms());
            c.tick().await;
        }
    }

    #[tokio::test]
    async fn pointing_at_a_shape_keeps_the_drawing() {
        let (mut c, _seen) = asked(vec![piece(WRAP, true)]);
        c.names.lock().unwrap().shapes = vec!["Ledger".into()];
        c.st.as_mut().unwrap().graph.apply(&parse_line(r#"{"node":{"id":"a","label":"Ledger"}}"#).unwrap().unwrap()).unwrap();
        c.on_request("highlight the ledger", Some(now_ms())).await;
        answer(&mut c, 1, END).await;
        c.tick().await;
        assert!(c.st.is_some_and(|st| !st.end_waits));
    }

    #[tokio::test]
    async fn start_a_diagram_while_the_end_waits_sends_the_talk_that_was_held() {
        let (mut c, _seen) = end_waits(&["looks good"]).await;
        let st = c.st.as_mut().unwrap();
        st.turn = None;
        st.queue = vec![piece("The gateway sends orders to the ledger.", false)];
        c.start(None).await;
        let st = c.st.as_ref().unwrap();
        assert!(!st.end_waits && st.queue.is_empty());
        assert_eq!(texts(&st.turn.as_ref().expect("sent at once").pieces), vec!["The gateway sends orders to the ledger."]);
    }

    #[tokio::test]
    async fn an_order_for_elsewhere_ends_nothing_when_somebody_said_not_yet() {
        const OTHER: &str = r#"{"elsewhere":true}"#;
        for (after, ends) in [(vec!["email the summary to the team"], true), (vec!["email the summary to the team", "wait we are not done yet"], false)] {
            let (mut c, _seen) = end_waits(&after).await;
            answer(&mut c, 1, OTHER).await;
            assert_eq!(c.st.is_none(), ends, "{after:?}");
        }
    }

    #[tokio::test]
    async fn a_turn_that_broke_after_it_drew_undoes_nothing_twice() {
        const TALK: (&str, bool) = ("The gateway calls the ledger.", false);
        let undo = ("undo that", true);
        // The next session: a CLI that only reads. `cat` alone refuses the options and ends.
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("claude");
        std::fs::write(&cli, "#!/bin/sh\nexec /bin/cat >/dev/null\n").unwrap();
        std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        for (said, drew, want) in [
            (vec![undo, ("add a cache", true)], true, vec!["add a cache"]),
            (vec![undo, ("add a cache", true)], false, vec!["undo that", "add a cache"]),
            (vec![undo], true, vec![]),
            (vec![TALK, ("swap the two", true)], true, vec![TALK.0]),
            (vec![TALK, ("The web app is slow, Robin, take that back.", false)], true, vec![TALK.0]),
            // The board shows whether these were done.
            (vec![TALK, ("add another box called refunds", true)], true, vec![TALK.0, "add another box called refunds"]),
            (vec![("bring payments back", true)], true, vec!["bring payments back"]),
            (vec![("Robin from support sends more of them back.", false)], true, vec!["Robin from support sends more of them back."]),
        ] {
            let (mut c, mut seen) = asked(said.iter().map(|(t, request)| piece(t, *request)).collect());
            c.cfg.ai.claude = Some(cli.clone());
            if drew {
                c.on_session(1, Event::Delta(format!("{}\n", r#"{"node":{"id":"a","label":"Ledger"}}"#))).await;
            }
            c.on_session(1, Event::Exited).await;
            assert_eq!(kept(&c), want.join(" | "), "{said:?}, drew: {drew}");
            let out: Vec<Out> = std::iter::from_fn(|| seen.try_recv().ok()).collect();
            let told = out.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text == MAY_NOT_BE_DONE));
            assert_eq!(told, want.len() < said.len(), "{said:?}, drew: {drew}");
            // What is said next goes without a note about words that do not come again.
            let note = c.st.as_ref().unwrap().notes.iter().any(|n| n.contains("a part of what follows"));
            assert_eq!(note, drew && !want.is_empty(), "{said:?}, drew: {drew}");
        }
    }

    #[test]
    fn a_session_that_takes_over_gets_what_was_said_since_it_was_made() {
        let mut st = Active::new(0.0, "u".into(), false);
        st.missed.extend(["The ledger is slow.".to_string(), "It is run by Dana.".to_string()]);
        st.swap_session();
        assert!(st.notes.iter().any(|n| n.contains("The ledger is slow. / It is run by Dana.")), "{:?}", st.notes);
        assert!(st.missed.is_empty());
        let n = st.notes.len();
        st.swap_session();
        assert_eq!(st.notes.len(), n, "nothing was said since");
    }

    #[test]
    fn whole_orders_do_not_wait_and_cut_ones_do() {
        for o in [
            "connect b to a", "rename it to plan a", "swap the cache for redis", "turn the highlight on", "add a broker in between", "theres also a message broker in between", "zoom in", "put it on",
            "remove the one i asked for", "make it as big as before", "connect them",
        ] {
            assert!(!order_open(o), "{o}");
        }
        for o in ["put the cache before", "rename orders as", "add a box saying", "move it behind", "connect payments to", "put it between", "add a", "swap the cache", "also just add a"] {
            assert!(order_open(o), "{o}");
        }
        for o in ["remove them", "also just remove them", "then get rid of them", "take out them", "add a queue and remove them", "we dont need them"] {
            assert!(removes_them(o), "{o}");
        }
        for o in ["connect them", "remove that", "highlight them", "we add them"] {
            assert!(!removes_them(o), "{o}");
        }
        assert!(adds_up("swap the two") && adds_up("undo that") && !adds_up("remove the cache"));
    }

    /// "Robin, remove them" that was heard as "remove the" first, and no name after it.
    #[tokio::test]
    async fn a_removal_whose_name_never_came_is_asked_for() {
        // What the person sees, and what went to the model, after the removal and what is said next.
        async fn after(order: &str, next: impl AsyncFnOnce(&mut Ctl)) -> (Vec<String>, Vec<(PresenceState, Option<String>)>, Vec<String>) {
            let (mut c, mut seen) = asked(vec![]);
            c.st.as_mut().unwrap().turn = None;
            let end = now_ms();
            let partial = order.strip_suffix('m').unwrap_or(order);
            c.on_transcript(&tr(5, &format!("Robin, {partial}"), false, None), true).await;
            c.on_transcript(&tr(5, &format!("Robin, {order}"), true, Some(end)), true).await;
            c.on_request(order, Some(end)).await;
            assert!(seen.try_recv().is_err(), "it waits for the name");
            next(&mut c).await;
            let (mut cards, mut marks) = (vec![], vec![]);
            while let Ok(o) = seen.try_recv() {
                match o {
                    Out::Send(Outgoing::Card { text, .. }) => cards.push(text),
                    Out::Send(Outgoing::Presence { state, label }) => marks.push((state, label)),
                    _ => {}
                }
            }
            let sent = c.st.iter().flat_map(|st| st.turn.iter().flat_map(|t| &t.pieces).chain(&st.queue)).map(|p| p.text.clone()).collect();
            (cards, marks, sent)
        }
        async fn quiet(c: &mut Ctl) {
            let p = c.st.as_mut().unwrap().tracker.tick(now_ms() + MAX_HOLD_MS);
            c.enqueue(p).await;
        }
        let resting = || vec![(PresenceState::Drawing, Some(DRAWING_LABEL.to_string()))];
        for order in ["remove them", "remove the", "also remove a"] {
            assert_eq!(after(order, quiet).await, (vec![REMOVE_WHAT.to_string()], resting(), vec![]), "{order}");
        }
        // The rest of the order is done.
        for (order, rest) in [("add a queue and then remove them", vec!["add a queue"]), ("add a queue and then remove the", vec!["add a queue"]), ("now then remove them", vec![]),
            // One removal: the part before "and" would remove another line, or more than was meant.
            ("remove the line between payments and them", vec![]), ("remove the connection between the gateway and them", vec![]), ("remove everything but payments and them", vec![])] {
            let (cards, _, sent) = after(order, quiet).await;
            assert_eq!((cards.as_slice(), sent), ([REMOVE_WHAT.to_string()].as_slice(), rest.into_iter().map(String::from).collect()), "{order}");
        }
        // The next order is no name.
        let (cards, _, sent) = after("remove them", async |c| c.on_request("add a queue", Some(now_ms())).await).await;
        assert_eq!((cards, sent), (vec![REMOVE_WHAT.to_string()], vec!["add a queue".to_string()]));
        // Unless it is on the board: the model gets the order and the name.
        for order in ["remove them", "remove the"] {
            let (cards, _, sent) = after(order, async |c| {
                c.st.as_mut().unwrap().turn = Some(turn(vec![]));
                answer(c, 1, r#"{"node":{"id":"a","label":"Label Printer"}}"#).await;
                c.on_request("label printer", Some(now_ms())).await;
            }).await;
            assert_eq!((cards, sent), (vec![], vec!["remove the …".to_string(), "label printer".to_string()]));
        }
        // The drawing ends: no order is taken any more, so none is asked for.
        let (cards, marks, sent) = after("remove them", async |c| c.ask_stop().await).await;
        assert_eq!((cards, sent), (vec![NOT_REMOVED.to_string()], vec![]));
        assert_eq!(marks.last().unwrap().1.as_deref(), Some("Finishing\u{2026}"));
    }

    /// The same inside a sentence, with no final in time: the talk is drawn, and the person is asked. The final changes
    /// nothing, and one that has the name after all removes it.
    #[tokio::test]
    async fn a_removal_inside_talk_whose_name_never_came_is_asked_for() {
        const TALK: &str = "The kiosk and the scanner feed the hub,";
        for (order, said, last, sent) in [
            ("remove the", TALK.to_string(), "remove them.", vec![]), ("remove the", TALK.to_string(), "remove the.", vec![]), ("remove the", TALK.to_string(), "remove the scanner.", vec!["remove the scanner"]),
            ("add a queue and remove the", format!("{TALK} Robin, add a queue"), "add a queue and remove them.", vec![]),
        ] {
            let (mut c, mut seen) = asked(vec![]);
            let end = now_ms();
            c.on_transcript(&tr(5, &format!("{TALK} Robin, {order}"), false, None), false).await;
            c.on_transcript(&tr(5, &format!("{TALK} Robin, {order}m"), false, Some(end)), false).await;
            let p = c.st.as_mut().unwrap().tracker.tick(end + MAX_HOLD_MS);
            c.enqueue(p).await;
            assert_eq!(kept(&c), said);
            c.on_transcript(&tr(5, &format!("{TALK} Robin, {last}"), true, Some(end)), true).await;
            c.on_request(last.trim_end_matches('.'), Some(end)).await;
            assert_eq!(kept(&c), std::iter::once(said.as_str()).chain(sent).collect::<Vec<_>>().join(" | "));
            let cards: Vec<String> = std::iter::from_fn(|| seen.try_recv().ok()).filter_map(|o| match o { Out::Send(Outgoing::Card { text, .. }) => Some(text), _ => None }).collect();
            assert_eq!(cards, [REMOVE_WHAT]);
        }
        // The word comes in the next utterance: it goes with the order, and the model puts them together.
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, &format!("{TALK} Robin, remove the"), false, None), false);
        k.on_transcript(300.0, &tr(1, &format!("{TALK} Robin, remove them"), true, Some(250.0)), false);
        k.on_transcript(900.0, &tr(2, "Scanner.", true, Some(800.0)), false);
        assert_eq!(texts(&k.tick(20_000.0)), vec![format!("{TALK} Robin, remove the … Scanner.")]);
    }

    /// Robin asks which shape to remove while an end waits, or before the model ends the drawing: it stays open for the answer.
    #[tokio::test]
    async fn a_question_to_the_person_keeps_the_drawing_open() {
        for first in [true, false] {
            let (mut c, mut seen) = asked(vec![piece(WRAP, true)]);
            let end = now_ms();
            c.on_transcript(&tr(5, "Robin, wait, remove the", false, None), true).await;
            c.on_transcript(&tr(5, "Robin, wait, remove them", true, Some(end)), true).await;
            c.on_request("wait remove them", Some(end)).await;
            if first {
                answer(&mut c, 1, END).await;
            }
            let p = c.st.as_mut().expect("the order is held").tracker.tick(end + MAX_HOLD_MS);
            c.enqueue(p).await;
            if !first {
                answer(&mut c, 1, END).await;
            }
            assert!(std::iter::from_fn(|| seen.try_recv().ok()).any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text == REMOVE_WHAT)));
            c.tick().await;
            if let Some(t) = c.st.as_mut().and_then(|st| st.end_clear.as_mut()) {
                *t = now_ms() - END_CLEAR_MS;
            }
            c.tick().await;
            assert!(c.st.is_some(), "the end came first: {first}");
        }
    }

    #[test]
    fn a_label_that_sounds_like_a_filler_ends_its_order() {
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, "Robin, connect payments to orders with", true, Some(0.0)), true);
        assert!(k.request("connect payments to orders with", Some(0.0)).is_empty());
        let mut all = k.on_transcript(1500.0, &tr(2, "Yes.", true, Some(1400.0)), false);
        all.extend(k.tick(20_000.0));
        assert_eq!(texts(&all), vec!["connect payments to orders with …", "Yes."]);
    }

    #[test]
    fn an_undo_goes_once_when_an_earlier_word_is_corrected() {
        let mut k = Tracker::new();
        k.on_transcript(0.0, &tr(1, "the gateways slow Robin undo that", false, Some(0.0)), false);
        let sent = k.tick(3000.0);
        assert_eq!(sent.len(), 1, "{sent:?}");
        k.on_transcript(3100.0, &tr(1, "the gateway is slow Robin undo that", true, Some(0.0)), true);
        assert!(!k.request("undo that", Some(0.0)).iter().any(|p| p.text.contains("undo")));
    }

    #[test]
    fn talk_with_the_name_goes_marked_in_its_place() {
        let p = [piece("The shop calls the bank.", false), piece("Robin likes it.", false), piece("Then it ships.", false), piece("add a queue", true)];
        let want = format!("Heard: The shop calls the bank.\n{MAYBE}Robin likes it.\nHeard: Then it ships.\nRequest: add a queue");
        assert_eq!(turn_message(&p, None, &[]), want);
    }

    #[test]
    fn a_page_that_did_not_open_is_said_in_full_and_forgotten_once_it_draws() {
        let (mut c, mut seen) = ctl_out();
        c.st = Some(Active::new(now_ms(), "u".into(), false));
        c.on_opened("u", false);
        let m = marks(&mut seen);
        assert_eq!(m[0].0, PresenceState::Error);
        assert!(m[0].1.as_ref().unwrap().chars().count() <= 40, "the app cuts longer labels");
        c.on_board(BoardEvent::Drawn { rev: 0, t: 0.0 });
        c.on_board(BoardEvent::Drawn { rev: 0, t: 0.0 });
        assert_eq!(marks(&mut seen), vec![(PresenceState::Drawing, Some(DRAWING_LABEL.into()))]);
    }

    #[test]
    fn lesson_ops_never_touch_a_drawing_and_are_never_saved() {
        let node = |id: &str| json!({"node": {"id": id, "label": id}});
        // The user is drawing (with a board file): a lesson's ops change nothing and schedule no save.
        let mut c = ctl();
        c.st = Some(Active::new(0.0, "u".into(), false));
        c.save = Saver { file: Some(std::env::temp_dir().join("x.excalidraw")), ..Default::default() };
        assert_eq!(c.apply_lesson_ops(&[node("a")]), None);
        assert!(c.st.as_ref().unwrap().graph.nodes.is_empty());
        assert!(c.save.due.is_none());
        // Lesson end leaves the user's drawing up.
        c.end_lesson();
        assert!(c.st.is_some());
        // The lesson board: ops apply, no file, nothing to save; its end closes it.
        let mut c = ctl();
        c.st = Some(Active::new(0.0, "l".into(), true));
        assert_eq!(c.apply_lesson_ops(&[node("a"), node("b")]), Some(2));
        c.save.mark(1.0);
        assert!(c.save.due.is_none() && c.save.file.is_none());
        assert!(!c.active.load(Ordering::SeqCst), "a lesson board is not drawing mode");
        c.end_lesson();
        assert!(c.st.is_none());
    }
}
