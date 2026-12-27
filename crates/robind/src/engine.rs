//! Per-utterance state machine. Pure: time is passed in (epoch ms), output is returned.
//!
//! Rule that governs everything here: Robin never acts when the user did not ask. A slower action is fine.
use crate::apps::{normalize, AppIndex};
use crate::attention::{about_person, classify_wake, find_wake, Follow, Wake, FOLLOW_MS};
use crate::audit::{self, Timing};
use crate::diagram::point::{self, Names};
use crate::diagram::split::{Part, View};
use crate::grammar::{self, Resolved};
use crate::ipc::{Action, Outgoing, PresenceState, Transcript, TypedAs};
use crate::safety::{self, Risk};
use crate::tongues::{self, CardWords, Said, Stamp, Tables, Voice};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

pub const STABLE_MS: f64 = 100.0;
pub const IDLE_MS: f64 = 1200.0;
pub const PENDING_TIMEOUT_MS: f64 = 30_000.0;
const EPS: f64 = 0.5;
/// How long an error label stays up.
const ERROR_MS: f64 = 2500.0;
/// A correction said with the wake word refines the last task for this long after it ended.
const CORRECTION_MS: f64 = 5.0 * 60_000.0;
/// Without the wake word, only this long after it ended.
const UNNAMED_CORRECTION_MS: f64 = 60_000.0;
/// Apps whose "open X" means a chat.
const CHAT_APPS: &[&str] = &["Slack", "Microsoft Teams", "WhatsApp", "Messages", "Discord", "Telegram", "Signal"];

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Send(Outgoing),
    Audit(Value),
    /// A question about the screen, or "clear" (look.rs).
    Look(crate::look::Hook),
    /// "Robin, start a diagram" / "Robin, stop drawing": for the diagram controller (P0).
    Diagram(crate::diagram::DiagramCmd),
    /// While drawing: something said to Robin that is not one of its commands ("Robin, add a box called Payments").
    /// The drawing model is told to do exactly that. `text` is what followed the wake word, normalised.
    DiagramRequest { text: String, speech_end: Option<f64> },
    /// A task for Hands ("Robin, make a new note that says milk"), or a reply to a running task (hands.rs).
    Hands(crate::hands::Hook),
    /// A connector tool call for the MCP hub (P4). The caller runs it off the loop and answers with
    /// `Hands::on_act_result(id, …)`. Arguments and results are never logged.
    Tool { id: String, server: String, name: String, args: Value },
    /// The task that made the tool call `id` ended while it ran: abort the call.
    CancelTool { id: String },
    /// "Robin, what did I miss?", or "do it" right after a notification summary (notify.rs).
    Notify(crate::notify::Hook),
    /// "Robin, what next?": the running user monitor's next step, on demand (monitor.rs).
    WhatNext,
    /// "Robin, run this demo", or "next" / "skip" / "stop" while a demo guide runs (guide.rs).
    Guide(crate::guide::Hook),
    /// Teaching mode (teach.rs): "Robin, teach me …", a learner's answer or a lesson control.
    Teach(crate::teach::Hook),
    /// Coding agents (agents.rs): "Robin, what are my agents doing?", "Robin, tell the robin agent to …",
    /// "Robin, ask ChatGPT …".
    Agents(crate::agents::Hook),
    /// A timeline row for memory (P5): `kind` (`action`, `task`), `app` (an action kind or outcome) and a hash.
    /// Never raw text.
    Timeline { kind: &'static str, app: String, detail_hash: String },
    /// "Robin, forget Siddarth": the name as said, for a confirmation card (contacts.rs).
    ForgetContact { name: String },
    /// "Robin, what do you know about X?" / "refresh my history" (history.rs).
    History(crate::history::Hook),
    /// Jobs (jobs.rs): "Robin, how's the job going?", "Robin, cancel the job".
    Jobs(crate::jobs::Hook),
    /// Work for the user's dot (dot.rs).
    Dot(crate::dot::Hook),
    /// The user said where the next task runs: here ("do it here"). The task that follows is not offered to a job or the
    /// dot, whatever the planner thinks of its size.
    Here,
    /// "Robin, quiet" (false) / "Robin, speak" (true): whether answers and job news are said aloud. A tour has its own.
    Voice(bool),
    /// A whole phrase about the model: "use Sonnet", "use Haiku for tasks", "go back to automatic", "which model are you
    /// using?" ([`crate::providers::spoken`]). The caller knows which model is ready and what runs ([`crate::route::model_reply`]).
    Model(crate::providers::Spoken),
}

struct Utt {
    id: i64,
    follow_ok: bool,
    for_robin: bool,
    /// The current text carries the wake word (start of utterance or start of its last sentence).
    woke: bool,
    /// The current text is only the wake word.
    wake_only: bool,
    /// Started inside the follow-up window that a bare "Robin." opened: addressed to Robin without the wake word.
    wake_follow: bool,
    acted: bool,
    closed: bool,
    /// A final transcript message arrived for this utterance.
    final_seen: bool,
    words: usize,
    last_cmd: Option<String>,
    last_change: f64,
    cand: Option<Resolved>,
    cand_heard: f64,
    /// First `t_speech_end` received after the candidate text was set.
    cand_se: Option<f64>,
    heard_label: Option<String>,
    /// Mirrors the drawing's view of this utterance as talk: the speech-end time of its latest text. Without a final
    /// for COMMIT_LATE_MS after it, the drawing already took the text as talk.
    talk_text: String,
    talk_se: Option<f64>,
    /// The drawing took some of this utterance as talk.
    talk_taken: bool,
    /// A question asked in the follow-up window without the wake word: it does not keep the window open.
    no_touch: bool,
    /// A partial of this utterance looked like a follow-up question (a screenshot may be waiting for it).
    follow_guess: bool,
    /// Started inside a conversation (Robin had just answered).
    talking: bool,
    /// Talk about Robin ("Robin said…"): never for Robin, whatever window is open.
    about_robin: bool,
    /// When its first transcript message arrived.
    first: f64,
    /// Started right after Robin opened an app or site: a leading "and" goes on with that order.
    after_open: bool,
    /// The command that ran on a partial of this utterance: the final may go on with "and …" (see `chained_order`).
    early: Option<String>,
}

struct Pending {
    utt: i64,
    kind: &'static str,
    target: String,
    speech_end: Option<f64>,
    t_heard: f64,
    t_dispatch: f64,
}

type Finished = (Pending, bool, Option<String>, f64);

pub struct Engine {
    /// Answers in a row to questions asked without the wake word.
    talk_chain: u32,
    index: AppIndex,
    utt: Option<Utt>,
    max_utt: Option<i64>,
    follow: Follow,
    idle_at: Option<f64>,
    pending: HashMap<String, Pending>,
    /// Finished actions whose audit record waits for the utterance's speech-end time (or FINISH_WAIT_MS).
    finished: Vec<Finished>,
    next_id: u64,
    /// Until when the follow-up window opened by a bare "Robin." lasts.
    wake_follow_until: Option<f64>,
    /// A question about the screen is running (set by the caller from look.rs). Room talk then changes nothing.
    look_busy: bool,
    /// Diagram mode is on (set by the caller): what is said to Robin that is not a command goes to the drawing.
    drawing: bool,
    /// The utterance is a piece of one of the app's (diagram/split.rs): it opens no app on a pause.
    cut: bool,
    /// The names on the board while drawing (set by the caller).
    board: Names,
    /// The same, normalised.
    board_labels: Vec<String>,
    /// What the running task is doing (set by the caller from hands.rs).
    hands: crate::hands::Mode,
    /// When the task began to wait for the OK it waits for now: its card came up then.
    waiting_since: Option<f64>,
    /// When Robin last opened an app or site for a command, until it answers a question.
    opened_at: Option<f64>,
    /// A notification summary was just shown: "do it" / "reply to her" are for it.
    notify_follow: Option<String>,
    /// A result card asked something (agents.rs `open_question`): the question, and whether a reply counts without the
    /// wake word.
    job_question: Option<(String, bool)>,
    /// A demo guide runs, waits for "next" or is paused.
    guide: crate::guide::Mode,
    /// A lesson runs (teach.rs): its answers need no wake word.
    teach: crate::teach::Mode,
    /// An explain tour runs: its navigation ("next", "go deeper", "why") needs no wake word.
    tour: bool,
    /// A job runs: "Robin, status" and "what are you working on" are about it.
    jobs_on: bool,
    /// The user's project folder names (normalised), for "how does <name> work".
    projects: Arc<[String]>,
    /// People and chats the user talks with (contacts.rs), normalised: "open Siddarth" is a chat, not an app.
    known_names: Vec<String>,
    /// Names in the history graph (history.rs), normalised: "Robin, who is X" asks it only for these.
    history_names: Vec<String>,
    /// When the last task ended (hands.rs): a correction ("no, it's right there") soon after goes to a new plan (G4).
    last_task_end: Option<f64>,
    /// A dismissal ("thanks", "stop it") since the last task: no correction without the wake word.
    dismissed: bool,
    /// The front app is a chat app (Slack, Teams, WhatsApp…): "open X" with an unknown X is a chat there.
    front_chat: bool,
    /// Utterances heard while Robin spoke (C4): their later partials and finals are its own voice too, even after
    /// the app's `speaking` flag ended (the recogniser finalises well after the speech).
    echo_utts: Vec<i64>,
    /// The word pairs of what Robin said last and when that speech ended (C4 echo check).
    spoken: Option<(Vec<(String, String)>, f64)>,
    /// The text being read was typed to Robin: it needs no wake word and is no echo ([`Engine::on_typed`]).
    typed: bool,
    /// How many texts were typed: each is an utterance of its own, with an id far above those of the microphone.
    typed_count: i64,
    /// The front app's name as the app gave it, for the router (route.rs).
    front_name: String,
    /// When the user's last words for the running task ended (speech end), for the 3 s in which words without the wake
    /// word join it ([`STEER_MS`]).
    task_words_end: Option<f64>,
    /// The last words sent to the dot or to Codex, for the [`STEER_MS`] in which more words may follow them.
    cont: Option<Cont>,
    /// `instant_commands` of settings.json: the phrases of [`grammar::instant`] act at once.
    instant_on: bool,
    /// The last scroll an instant command made (when, direction, lines): "again" and "more" go on with it for
    /// [`grammar::REPEAT_MS`].
    last_scroll: Option<(f64, &'static str, u32)>,
    /// The text being read has pasted parts beside the typed ones: no shortcut, no instant command (I31).
    typed_pasted: bool,
    /// The rows of the model picker, for "use Sonnet" ([`Engine::set_choices`]).
    choices: Vec<crate::settings::Choice>,
    /// The words of the languages besides English ([`crate::tongues`]).
    tables: std::sync::Arc<Tables>,
    /// What is selected, what the app says it listens in, and how often that changed.
    voice: Voice,
    /// What [`Engine::voice`] was when the OK card now up came up. A spoken yes needs it unchanged (W3, W4).
    card: Option<Stamp>,
}

/// Words that went to a place outside the screen: a sentence cut in the middle by a pause goes on there, whole.
struct Cont {
    to_dot: bool,
    words: String,
    end: f64,
}

/// Words without the wake word join a running task when they begin within this long after the user's last words for it.
pub const STEER_MS: f64 = 3000.0;
/// After the microphone button or Cmd-D the next sentence needs no "Robin" for this long.
pub const LISTEN_MS: f64 = 10_000.0;
/// The first utterance id of typed text.
const TYPED_IDS: i64 = 1 << 40;
/// Pasted text alone says nothing about what to do with it.
pub(crate) const PASTED_ONLY: &str = "Type what I should do with the pasted text.";

/// Utterance ids remembered as Robin's own voice.
const ECHO_KEEP: usize = 16;
/// Shown when an utterance dropped as Robin's echo ended after its speech while a question is open.
pub(crate) const SAY_AGAIN: &str = "Didn\u{2019}t catch that, say it again.";

/// What a transcript is ([`Engine::heard`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// Robin's own voice: only its wake-word controls count.
    Own,
    /// The user's words (the leading echo of Robin's speech removed).
    User(Transcript),
}

/// What each speech still playing says, by id: the daemon records each `speak` as it goes out, and on `spoke` the
/// engine gets the text ([`Engine::spoke`]) to tell a late echo from the user.
#[derive(Debug, Default)]
pub struct Speech(Vec<(String, String)>);

impl Speech {
    pub fn sent(&mut self, m: &Outgoing) {
        if let Outgoing::Speak { id, text } = m {
            self.0.push((id.clone(), text.clone()));
            if self.0.len() > 32 {
                self.0.remove(0);
            }
        }
    }

    pub fn has_answer(&self, question: &str) -> bool {
        self.0.iter().any(|(id, _)| id.strip_prefix("an.").is_some_and(|answer| answer == question || answer.strip_suffix(".2") == Some(question)))
    }

    /// Speech `id` ended: its text, once.
    pub fn done(&mut self, id: &str) -> Option<String> {
        let i = self.0.iter().position(|(s, _)| s == id)?;
        Some(self.0.remove(i).1)
    }
}
/// After a speech ends, a final that repeats it is its echo for this long.
const ECHO_MS: f64 = 3000.0;
/// A final whose word pairs are at least this share of the last speech's is its echo.
const ECHO_SHARE: f64 = 0.6;

fn word_pairs(text: &str) -> Vec<(String, String)> {
    // Characters where a text has no spaces (Japanese, Chinese): else Robin's own voice would count as the user's.
    let w = tongues::units(text);
    w.windows(2).map(|p| (p[0].clone(), p[1].clone())).collect()
}

/// What Robin can do now: said when a final text for Robin asks for nothing it knows.
pub const CAN_DO: &str = "Didn\u{2019}t catch that. Try again.";
/// "Open that" right after an answer, without the name: it may be said to somebody else.
pub const NAME_FIRST: &str = "To open it, say \u{201C}Robin\u{201D} first.";
/// A stop by name with nothing to stop.
pub const NOTHING_RUNS: &str = "Nothing is running.";
/// The same while something else runs.
pub const NOT_THAT: &str = "That isn\u{2019}t running.";
/// A task asked for while a lesson is paused.
pub const LESSON_PAUSED: &str = "A lesson is paused. Say \u{201C}Robin, stop\u{201D} to end it, then ask again.";
/// "Robin, help": what to say to it.
pub const HELP: &str = "You can say:\n\u{201C}Robin, open Calculator\u{201D}\n\u{201C}Robin, where is the search box?\u{201D}\n\u{201C}Robin, summarize this page\u{201D}\n\u{201C}Robin, make a new note that says milk\u{201D}\n\u{201C}Robin, start a diagram\u{201D}\n\u{201C}Robin, teach me photosynthesis\u{201D}\n\u{201C}Robin, what did I miss?\u{201D}\n\u{201C}Robin, stop\u{201D}";
/// Shown while a request goes to the drawing model.
pub const DRAWING_REQUEST: &str = "Drawing that\u{2026}";

/// "Robin, restart": relaunch the app (and with it robind). Used after granting Screen Recording.
pub fn is_restart(cmd: &str) -> bool {
    matches!(cmd, "restart" | "restart yourself" | "restart robin" | "relaunch" | "relaunch yourself" | "reload yourself" | "restart the app")
}

/// Capitalised words that name no person.
const DATES: &[&str] = &[
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february", "march", "april", "may", "june", "july",
    "august", "september", "october", "november", "december",
];

/// "Robin, help", "Robin, what can you do?".
fn is_help(cmd: &str) -> bool {
    matches!(strip_lead(cmd), "help" | "what can you do" | "what can i say")
}

/// Without a leading "and" or "then": the rest of a sentence after a pause ("open Notes" … "and make a new note").
fn strip_then(cmd: &str) -> &str {
    let mut c = cmd;
    while let Some(r) = c.strip_prefix("and ").or_else(|| c.strip_prefix("then ")) {
        c = r;
    }
    c
}

/// `c` goes on with a second order after "and" or "then": "slack and message dana", "safari then open youtube", "slack
/// and read the last message", "notes and quit calculator", "notes and calculator".
fn chained_order(c: &str, index: &mut AppIndex) -> bool {
    let w: Vec<&str> = c.split_whitespace().collect();
    (0..w.len()).filter(|&i| matches!(w[i], "and" | "then")).any(|i| {
        let r = w[i + 1..].join(" ");
        crate::hands::task_goal(&r, true).is_some() || grammar::command(&r, index).is_some()
            || crate::look::question_shaped(&r, false) || grammar::names_conversation(&r)
            || grammar::parse(&format!("open {r}")).and_then(|p| grammar::resolve(&p, index)).is_some_and(|a| a.is_exact())
    })
}

/// `c` goes on with "and" or "then" and words that are not only fillers or a dismissal.
fn goes_on(c: &str) -> bool {
    let w: Vec<&str> = c.split_whitespace().skip_while(|w| !matches!(*w, "and" | "then")).skip_while(|w| matches!(*w, "and" | "then")).collect();
    let r = w.join(" ");
    !asks_nothing(&r) && !crate::look::is_dismissal(&r)
}

/// "Stop everything", "end the lesson", said when that may not run: whole phrases only ("cancel the order" is a request).
fn stops_by_name(cmd: &str) -> bool {
    const VERBS: &[&str] = &["stop", "cancel", "end"];
    if !cmd.split_whitespace().any(|word| VERBS.contains(&word)) {
        return false;
    }
    const THINGS: &[&str] = &["everything", "the lesson", "the tour", "the quiz", "the research", "the task", "the demo", "the guide", "the interview"];
    THINGS.iter().any(|t| VERBS.iter().any(|v| crate::hands::only_says(cmd, &[&format!("{v} {t}")])))
}

/// The label for a quit that did not run: why, when the app exists.
fn quit_label(target: &str, woke: bool, index: &AppIndex) -> Option<String> {
    let t = normalize(target);
    if t == "finder" {
        return Some("Can\u{2019}t quit Finder".into());
    }
    // Quit needs the name in the same words, and the app's full name.
    let e = index.exact(&t).filter(|_| !woke).or_else(|| index.loose(&t))?;
    Some(format!("Say \u{201C}Robin, quit {}\u{201D}", e.name))
}

/// Words after "open" or "start" that name no app: "a new tab", "my Downloads folder", "that link".
fn describes_target(target: &str) -> bool {
    let (first, more) = target.split_once(' ').unwrap_or((target, ""));
    matches!(first, "that" | "this") || (matches!(first, "a" | "an" | "my" | "new") && !more.is_empty())
}

/// "Open it", "open them for me": no name either.
fn points_target(target: &str) -> bool {
    matches!(target.split_whitespace().next(), Some("it" | "them" | "these" | "those" | "one"))
}

/// What "open …" or "launch …" without the wake word names, right after an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opens {
    /// "Open the door", "launch is on Friday": said to somebody in the room.
    Talk,
    /// Something a Mac has: "my downloads folder", "a new window".
    MacThing,
    /// "Frobnicator", "that": it could be either.
    Unclear,
}

fn opens(cmd: &str) -> Option<Opens> {
    const ROOM: &[&str] = &[
        "door", "doors", "window", "windows", "gate", "fridge", "curtain", "curtains", "blinds", "drawer", "cupboard", "box", "bottle", "jar", "lid", "bag", "packet",
        "parcel", "umbrella", "mouth", "eyes",
    ];
    const MAC: &[&str] = &[
        "folder", "folders", "file", "files", "tab", "tabs", "window", "windows", "link", "links", "page", "pages", "website", "site", "url", "chat", "chats", "conversation",
        "thread", "channel", "email", "emails", "mail", "inbox", "message", "messages", "document", "documents", "doc", "docs", "spreadsheet", "sheet", "slides", "presentation",
        "pdf", "settings", "preferences", "downloads", "desktop", "photo", "photos", "screenshot", "video", "note", "notes", "calendar", "app", "terminal", "browser", "repo",
        "project", "ticket", "issue", "menu", "sidebar", "dashboard",
    ];
    let mut w = strip_lead(cmd).split_whitespace();
    if !matches!(w.next(), Some("open" | "launch")) {
        return None;
    }
    let w: Vec<&str> = w.take_while(|x| !matches!(*x, "and" | "then")).collect();
    // The verb is a noun or an adjective here: "launch is on Friday", "open to ideas", "open source is the way".
    if w.first().is_none_or(|x| matches!(*x, "is" | "are" | "was" | "were" | "from" | "of" | "goes" | "went" | "to" | "source" | "day" | "date")) {
        return Some(Opens::Talk);
    }
    // Said about something, or to somebody: "launch email went out", "open tabs are slow", "open your book". Not a verb
    // inside the name of the thing ("the file that is on my desktop").
    let tells = |i: usize| {
        const VERBS: &[&str] = &[
            "is", "are", "was", "were", "will", "went", "goes", "go", "has", "had", "got", "gets", "starts", "started", "begins", "ends", "ended", "looks", "looked", "needs",
            "needed", "takes", "took", "comes", "came", "did", "does", "isnt", "arent", "wasnt", "werent", "wont", "hasnt", "didnt", "doesnt",
        ];
        VERBS.contains(&w[i]) && !w[..i].iter().any(|x| matches!(*x, "that" | "which" | "who" | "where" | "what" | "how"))
    };
    if (1..w.len().min(5)).any(tells) {
        return Some(Opens::Talk);
    }
    // The first thing named decides, before any "to", "in" or "on": the page in "open your book to page forty" is not
    // what opens. A window is one of the Mac's when it is a new one or some app's.
    let object = w.iter().position(|x| matches!(*x, "to" | "in" | "on" | "at" | "with" | "for" | "from")).unwrap_or(w.len());
    let thing = w[..object].iter().position(|x| ROOM.contains(x) || MAC.contains(x));
    if thing.is_none() && w[0] == "your" {
        return Some(Opens::Talk);
    }
    Some(match thing {
        None => Opens::Unclear,
        // "Open Box" is the app.
        Some(0) if w == ["box"] => Opens::Unclear,
        Some(i) => {
            let of_mac = w[..i].iter().any(|x| matches!(*x, "new" | "another" | "private" | "incognito" | "browser" | "safari" | "chrome" | "finder" | "terminal"));
            let more = w.get(i + 1).is_some_and(|x| MAC.contains(x));
            if ROOM.contains(&w[i]) && !more && !(of_mac && MAC.contains(&w[i])) { Opens::Talk } else { Opens::MacThing }
        }
    })
}

/// `cmd` answers `question`, which a background job ended with: at least half of its words with a meaning are the
/// question's ("the ones on hold"), or it picks one of two ("the second one"). With the wake word a yes or no counts
/// too. Never a question, a dismissal or a task.
fn answers_question(cmd: &str, question: &str, named: bool) -> bool {
    const SMALL: &[&str] = &[
        "the", "one", "ones", "a", "an", "in", "on", "of", "to", "for", "and", "or", "i", "you", "me", "my", "we", "it", "its", "is", "are", "was", "were", "do", "does",
        "did", "mean", "meant", "want", "need", "please", "just", "that", "this", "those", "these", "with", "by", "at", "from", "as", "yes", "no", "yeah", "okay", "ok",
        "um", "uh", "so", "not", "only", "should", "would", "like", "id", "im", "how", "many", "which", "what",
        // Said about anything: they neither make an answer nor spoil one.
        "today", "yesterday", "tomorrow", "now", "week", "month", "day", "time",
    ];
    const PICKS: &[&str] = &["first", "second", "former", "latter", "both", "either", "neither"];
    const ASKS: &[&str] = &[
        "what", "whats", "where", "wheres", "who", "whos", "whose", "when", "why", "how", "is", "are", "was", "were", "do", "does", "did", "can", "could", "will", "would",
        "should", "has", "have",
        // Asked about the screen: "which parcels are on hold", "show me the parcels on hold".
        "which", "whom", "show", "read", "tell", "list", "find", "explain", "summarize", "summarise", "point", "highlight",
    ];
    // Orders about the screen too, and an answer when the question has the same verb ("Should I compare …?").
    const DOES: &[&str] = &["circle", "describe", "translate", "compare", "count", "look", "sum", "give", "check"];
    let w: Vec<&str> = cmd.split_whitespace().collect();
    let Some(&first) = w.first() else { return false };
    // "Please show me …", "okay, which are …": what they ask comes after the lead.
    let bare = strip_lead(cmd);
    let verb = bare.split_whitespace().next().unwrap_or("");
    // "Any parcels on hold" asks, "any of them" answers.
    if first == "any" && !matches!(w.get(1), None | Some(&("of" | "one"))) {
        return false;
    }
    if w.len() > 20 || ASKS.contains(&first) || ASKS.contains(&verb) || crate::look::is_dismissal(cmd) || crate::hands::task_goal(cmd, named).is_some() {
        return false;
    }
    let q = normalize(question);
    let q: Vec<&str> = q.split_whitespace().collect();
    if DOES.contains(&verb) && !q.contains(&verb) {
        return false;
    }
    if named && w.len() <= 4 && matches!(first, "yes" | "yeah" | "yep" | "no" | "nope" | "sure") {
        return true;
    }
    let stem = |x: &str| x.strip_suffix('s').filter(|s| s.len() >= 3).unwrap_or(x).to_string();
    let theirs: Vec<String> = q.iter().filter(|x| !SMALL.contains(x)).map(|x| stem(x)).collect();
    let said: Vec<&str> = w.into_iter().filter(|x| !SMALL.contains(x)).collect();
    let shared = said.iter().filter(|x| q.contains(&"or") && PICKS.contains(x) || theirs.contains(&stem(x))).count();
    // "Count the ones on hold" could be about the screen: more of the question is needed.
    shared >= if crate::look::question_shaped(bare, false) { 2 } else { 1 } && shared * 2 >= said.len()
}

/// A yes to a question, also right after a notification.
const YES_DO_IT: &[&str] = &["yes do it", "ok do it", "okay do it"];

/// Fillers after the wake word that ask nothing ("Robin, um."): not a request for the drawing.
fn asks_nothing(cmd: &str) -> bool {
    cmd.split_whitespace().all(|w| matches!(w, "um" | "uh" | "hmm" | "so" | "okay" | "ok" | "yeah" | "yes" | "no" | "thanks" | "thank" | "you"))
}

/// While drawing, where a request to Robin goes when it is about the board rather than the screen or an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardIntent {
    /// "Robin, clear the board".
    Clear,
    /// For the drawing model: "Robin, add a box called Payments", "Robin, highlight the Payments box".
    Draw,
}

/// Verbs that change a drawing. As the first word of a request they send it to the drawing model.
const DRAW_VERBS: &[&str] = &[
    "add", "connect", "link", "rename", "remove", "delete", "move", "make", "put", "draw", "change", "label", "call",
    "group", "join", "attach", "insert", "create", "drop", "erase", "swap", "merge", "split", "turn", "set", "replace",
    "switch", "color", "colour", "undo", "unlink", "disconnect",
];
/// An order for the drawing starts here: "now add a cache", "highlight the gateway".
pub fn draw_verb_first(cmd: &str) -> bool {
    strip_lead(cmd).split_whitespace().next().is_some_and(|w| DRAW_VERBS.contains(&w) || POINT_VERBS.contains(&w))
}

/// Look verbs that point at a thing: about the board when they name a shape on it ("highlight the Payments box").
const POINT_VERBS: &[&str] = &["highlight", "circle", "show", "find", "mark", "select"];
const BOARD_NOUNS: &[&str] = &[
    "box", "boxes", "node", "nodes", "arrow", "arrows", "shape", "shapes", "diagram", "board", "title", "group", "groups",
];
/// Questions about the screen: they stay with Look while drawing.
const SCREEN_QUESTIONS: &[&str] = &[
    "where", "wheres", "what is this", "whats this", "what is that", "whats that", "what am i looking at", "what is on",
    "whats on", "point", "how do i", "how can i", "how to", "help me find",
];

pub fn strip_lead(cmd: &str) -> &str {
    let mut c = cmd.trim();
    loop {
        let before = c;
        for f in ["please ", "can you ", "could you ", "would you ", "will you ", "so ", "um ", "uh ", "now ", "okay ", "ok ", "and "] {
            if let Some(r) = c.strip_prefix(f) {
                c = r.trim_start();
            }
        }
        if c == before {
            return c;
        }
    }
}

/// Said to Robin while drawing: an order for the drawing, also with a word before its verb ("also add a cache"), or a
/// sentence that names a part of the drawing ("we need a box here", "stop drawing so many arrows").
fn about_drawing(cmd: &str) -> bool {
    let mut c = strip_lead(cmd);
    while let Some(r) = ["also ", "just ", "kindly ", "then ", "next "].iter().find_map(|p| c.strip_prefix(p)) {
        c = strip_lead(r);
    }
    let first = c.split_whitespace().next().unwrap_or("");
    let part = |w: &str| BOARD_NOUNS.contains(&w) || matches!(w, "draw" | "drawing" | "line" | "lines" | "label" | "labels" | "labelling" | "labeling");
    DRAW_VERBS.contains(&first) || c.split_whitespace().any(part)
}

fn has_words(hay: &str, needle: &str) -> bool {
    format!(" {hay} ").contains(&format!(" {needle} "))
}

/// `cmd` asks to point at shapes on the board, each clearly named. With a word for a thing on the screen in it ("where is
/// the login screen") only whole labels count.
fn points_at_shapes(cmd: &str, board: &Names) -> bool {
    let ui = cmd.split_whitespace().any(|w| UI_NOUNS.contains(&w) || matches!(w, "screen" | "page"));
    if ui { point::asked_whole(cmd, board) } else { point::asked(cmd, board).is_some() }
}

/// `cmd`: normalised words after the wake word. `labels`: the names on the board, normalised.
fn board_intent(cmd: &str, board: &Names, labels: &[String]) -> Option<BoardIntent> {
    if crate::diagram::trigger::is_board_clear(cmd) {
        return Some(BoardIntent::Clear);
    }
    if points_at_shapes(cmd, board) {
        return Some(BoardIntent::Draw);
    }
    let c = strip_lead(cmd);
    // "Point at the gateway", "where is the orders database": about the board when they name a shape on it.
    let points = ["point to ", "point at ", "point out ", "where is ", "where are ", "wheres "].iter().find_map(|p| c.strip_prefix(p));
    if let Some(what) = points {
        let ui = what.split_whitespace().any(|w| UI_NOUNS.contains(&w) || matches!(w, "screen" | "page"));
        let that = c.starts_with("point") && REFS.contains(&what.trim());
        return (!ui && (names_label_word(what, labels) || that)).then_some(BoardIntent::Draw);
    }
    if SCREEN_QUESTIONS.iter().any(|q| c == *q || c.starts_with(&format!("{q} "))) {
        return None;
    }
    let first = c.split_whitespace().next().unwrap_or("");
    let names_shape = labels.iter().any(|l| l.len() >= 3 && has_words(c, l));
    let names_noun = c.split_whitespace().any(|w| BOARD_NOUNS.contains(&w));
    // "Highlight the database" with "Postgres Database" on the board: one word of a label is enough for these, unless
    // the words name a control on the screen ("highlight the login button" with "Login Page" on the board).
    let ui = c.split_whitespace().any(|w| UI_NOUNS.contains(&w));
    let names_part = MARK_VERBS.contains(&first) && !ui && (names_label_word(c, labels) || REFS.contains(&c[first.len()..].trim()));
    (DRAW_VERBS.contains(&first) || names_shape || names_part || unhighlight(c) || (POINT_VERBS.contains(&first) && names_noun))
        .then_some(BoardIntent::Draw)
}

/// Verbs that only change how a shape looks: with one word of a board label they are about the board.
const MARK_VERBS: &[&str] = &["highlight", "circle", "select"];
/// Words for the thing just talked about: "highlight it" while drawing is about the board.
const REFS: &[&str] = &["it", "that", "that one", "them", "those", "both"];
/// Controls on the screen: with one of these the words are about the screen, whatever the board says.
const UI_NOUNS: &[&str] = &[
    "button", "buttons", "field", "fields", "menu", "menus", "icon", "icons", "tab", "tabs", "link", "links", "checkbox",
    "toggle", "dropdown", "input", "toolbar", "sidebar", "window", "dialog", "popup", "scrollbar",
];

/// "Clear the highlight", "stop highlighting", "unhighlight it": takes the highlight off the board.
fn unhighlight(c: &str) -> bool {
    let mut w = c.split_whitespace();
    let first = w.next().unwrap_or("");
    let names = |x: &str| matches!(x, "highlight" | "highlights" | "highlighting" | "highlighted");
    matches!(first, "unhighlight" | "dehighlight")
        || (matches!(first, "clear" | "remove" | "stop" | "turn" | "take" | "drop" | "undo" | "cancel" | "lose" | "get") && w.any(names))
}

/// True when a word of a board label (2+ letters, so "DB" and "UI" count, not a filler) is in `c`.
fn names_label_word(c: &str, labels: &[String]) -> bool {
    const FILLERS: &[&str] = &[
        "the", "and", "for", "our", "with", "from", "into", "of", "to", "in", "on", "an", "my", "at", "by", "or", "is", "it",
        "me", "us", "we", "you", "your", "this", "that",
    ];
    labels.iter().flat_map(|l| l.split_whitespace()).any(|w| w.len() >= 2 && !FILLERS.contains(&w) && has_words(c, w))
}

/// Drawing verbs that make an order of words not said to Robin, while drawing. Narrower than DRAW_VERBS: "make sure",
/// "call me" and "move on" are talk.
const TALK_DRAW_VERBS: &[&str] = &["draw", "rename", "erase", "highlight", "unlink", "disconnect"];
/// These are orders only when they name something on the board or a shape: "add a box for payments", "connect login
/// to home". "Add Sarah to the invite" and "remove him from the thread" are talk.
const TALK_SHAPE_VERBS: &[&str] = &["add", "connect", "link", "remove", "delete", "label", "insert"];
const SHAPE_NOUNS: &[&str] = &[
    "box", "boxes", "node", "nodes", "arrow", "arrows", "shape", "shapes", "circle", "circles", "square", "rectangle",
    "line", "lines", "step", "steps", "group", "title", "diagram", "board",
];

/// The words from the verb of an order on: "okay let's draw a mouse" is "draw a mouse".
fn order_part(norm: &str) -> &str {
    let mut c = strip_lead(norm);
    for p in ["lets ", "let us ", "go ahead and ", "i want you to ", "now "] {
        if let Some(r) = c.strip_prefix(p) {
            c = strip_lead(r);
        }
    }
    c
}

/// Words not said to Robin, and maybe not over, that may turn out to be an order for the board (`talk_request`, or one
/// to point at shapes).
pub fn begins_as_order(norm: &str) -> bool {
    let first = order_part(norm).split_whitespace().next().unwrap_or("");
    first == "point" || [TALK_DRAW_VERBS, TALK_SHAPE_VERBS, POINT_VERBS].iter().any(|v| v.contains(&first))
}

/// While drawing, words not said to Robin that are still an order for the board: "draw a circle", "let's draw a
/// mouse", "connect login to home". `norm`: the normalised utterance. `labels`: the board's labels, normalised.
fn talk_request(norm: &str, labels: &[String]) -> Option<String> {
    let c = order_part(norm);
    let mut w = c.split_whitespace();
    let first = w.next()?;
    w.next()?;
    let names_shape = c.split_whitespace().any(|x| SHAPE_NOUNS.contains(&x)) || labels.iter().any(|l| l.len() >= 3 && has_words(c, l));
    (TALK_DRAW_VERBS.contains(&first) || (TALK_SHAPE_VERBS.contains(&first) && names_shape)).then(|| c.to_string())
}

/// Outside drawing mode, an order for a diagram ("Robin, add a box called Payments"): not a task for Hands.
fn diagram_talk(cmd: &str) -> bool {
    let first = strip_lead(cmd).split_whitespace().next().unwrap_or("");
    talk_request(cmd, &[]).is_some()
        && (matches!(first, "draw" | "erase" | "unlink" | "disconnect" | "highlight") || cmd.split_whitespace().any(|w| BOARD_NOUNS.contains(&w)))
}

/// "Robin, open Notes" … "and make a new note": the rest needs no wake word when it begins this soon after the open.
const AND_MS: f64 = 3000.0;
/// A "yes" begun sooner than this after the OK card came up was not said to the card.
const CARD_SEEN_MS: f64 = 500.0;
/// Said when a yes cannot approve the card because of the language (W3 to W8): only a click can.
pub(crate) const NO_SPOKEN_YES: &str = "Click the button. Robin can\u{2019}t take a spoken yes here.";

/// The first word of an English yes ("yes do it", "ok"): what W8 keeps English-only readers from taking in another language.
fn says_yes(cmd: &str) -> bool {
    matches!(cmd.split_whitespace().next(), Some("yes" | "yeah" | "yep" | "sure" | "ok" | "okay"))
}

/// What a short word of another language does to a task in `mode`, as the English `hands::reply` does it. The name is
/// needed only while the task runs: a card, a pause or a question takes the words without it.
fn control_hook(said: &Said, mode: crate::hands::Mode) -> Option<crate::hands::Hook> {
    use crate::hands::{Hook as H, Mode as M};
    match (mode, said) {
        (M::Waiting, Said::Stop | Said::No | Said::Wait) => Some(H::Deny),
        (M::Paused | M::Running, Said::GoOn) => Some(H::Resume),
        (M::Paused | M::Running | M::Asking, Said::Stop) => Some(H::Stop),
        (M::Paused | M::Running, Said::Wait) => Some(H::Pause),
        _ => None,
    }
}

fn said_kind(s: &Said) -> &'static str {
    match s {
        Said::NotForRobin => "not_for_robin",
        Said::NameOnly => "name_only",
        Said::Stop => "stop",
        Said::No => "no",
        Said::Wait => "wait",
        Said::GoOn => "go_on",
        Said::Yes { counts: true } => "yes",
        Said::Yes { counts: false } => "bare_yes",
        Said::Open(_) => "open",
        Said::Question(_) => "question",
        Said::Order(_) => "order",
    }
}
/// How long a finished action's audit record may wait for its utterance's speech-end time.
const FINISH_WAIT_MS: f64 = 2000.0;

fn presence(out: &mut Vec<Out>, idle_at: &mut Option<f64>, state: PresenceState, label: Option<String>) {
    // Callers that want an idle timer set it after this call. After Idle there is nothing left to wait for.
    *idle_at = None;
    let label = label.map(|l| l.chars().take(40).collect());
    out.push(Out::Send(Outgoing::Presence { state, label }));
}

fn actions_in(out: &[Out]) -> usize {
    out.iter().filter(|o| matches!(o, Out::Send(Outgoing::Action { .. }))).count()
}

/// The words of a sentence to Robin, for the bar (`heard`). Only for what was said: typed words are on screen already.
fn heard(typed: bool, utt: i64, text: &str, stage: crate::ipc::HeardStage) -> Option<Out> {
    (!typed && !text.trim().is_empty()).then(|| Out::Send(Outgoing::Heard { utt, text: text.trim().to_string(), stage }))
}

/// Words for the running task, as the user typed them.
fn steer(text: &str) -> Out {
    Out::Hands(crate::hands::Hook::Steer { text: text.trim().to_string(), trust: crate::hands::Trust::User })
}

/// [`asks_nothing`], but text without a letter the normaliser knows is not empty: it is another language.
fn asks_only_fillers(cmd: &str) -> bool {
    !cmd.is_empty() && asks_nothing(cmd)
}

/// What the user typed, and what was pasted into it, by the `[start, end)` ranges in characters. A range that ends after
/// the text counts up to its end.
pub fn typed_parts(text: &str, pasted: &[(usize, usize)]) -> (String, String) {
    let is_pasted = |i: usize| pasted.iter().any(|&(a, b)| a <= i && i < b);
    let mut parts: Vec<(bool, String)> = vec![];
    for (i, c) in text.chars().enumerate() {
        let p = is_pasted(i);
        match parts.last_mut().filter(|(was, _)| *was == p) {
            Some((_, part)) => part.push(c),
            None => parts.push((p, c.into())),
        }
    }
    // Words on both sides of a paste, and two pastes, stay apart.
    let of = |p: bool| parts.iter().filter(|(q, x)| *q == p && !x.trim().is_empty()).map(|(_, x)| x.trim()).collect::<Vec<_>>().join(" ");
    (of(false), of(true))
}

/// What typed text was taken for, by what comes of it.
pub fn typed_as(outs: &[Out]) -> TypedAs {
    use crate::{agents, hands, history, look, teach};
    outs.iter()
        .find_map(|o| {
            Some(match o {
                Out::Hands(hands::Hook::Start { .. }) => TypedAs::Task,
                Out::Hands(hands::Hook::Steer { .. }) => TypedAs::Steer,
                Out::Hands(hands::Hook::Answer { .. } | hands::Hook::Approve | hands::Hook::Deny) | Out::Teach(teach::Hook::Answer { .. })
                | Out::Agents(agents::Hook::Reply(_)) => TypedAs::Answer,
                Out::Look(look::Hook::Ask { question: Some(_), .. }) | Out::History(history::Hook::Ask { .. })
                | Out::Agents(agents::Hook::Status | agents::Hook::DocAsk { .. }) => TypedAs::Question,
                Out::Agents(_) | Out::Dot(_) => TypedAs::Handoff,
                Out::Voice(_) | Out::Model(_) => TypedAs::Setting,
                Out::Look(look::Hook::Clear) | Out::Send(Outgoing::Action { .. }) | Out::Diagram(_) | Out::DiagramRequest { .. } | Out::Hands(_) | Out::Notify(_)
                | Out::WhatNext | Out::Guide(_) | Out::Teach(_) | Out::ForgetContact { .. } | Out::History(_) | Out::Jobs(_) => TypedAs::Command,
                Out::Send(Outgoing::Card { text, .. }) if text == HELP => TypedAs::Command,
                _ => return None,
            })
        })
        .unwrap_or(TypedAs::Refused)
}

fn audit_finished(now: f64, ready: Vec<Finished>, out: &mut Vec<Out>) {
    for (p, ok, error, t_done) in ready {
        let tm = Timing { speech_end: p.speech_end, heard: Some(p.t_heard), dispatch: Some(p.t_dispatch), done: Some(t_done) };
        out.push(Out::Audit(audit::action(now, p.kind, &p.target, ok, error.as_deref(), &tm)));
    }
}

impl Engine {
    pub fn new(index: AppIndex) -> Self {
        Self {
            index, utt: None, max_utt: None, follow: Follow::default(), idle_at: None, pending: HashMap::new(),
            finished: Vec::new(), next_id: 0, wake_follow_until: None, look_busy: false, drawing: false,
            cut: false, board: Names::default(), board_labels: Vec::new(), talk_chain: 0, hands: crate::hands::Mode::Idle, waiting_since: None, opened_at: None,
            notify_follow: None, job_question: None, guide: crate::guide::Mode::Idle, teach: crate::teach::Mode::Idle, tour: false, jobs_on: false, projects: Arc::default(), known_names: vec![], history_names: vec![], last_task_end: None, dismissed: false, front_chat: false,
            echo_utts: vec![], spoken: None, typed: false, typed_count: 0, front_name: String::new(), task_words_end: None, cont: None,
            instant_on: true, last_scroll: None, typed_pasted: false, choices: vec![],
            tables: tongues::Tables::shipped_arc(), voice: Voice::default(), card: None,
        }
    }

    /// A task runs, waits for an OK or is paused: short replies ("yes", "go on", "stop") are for it.
    pub fn set_hands(&mut self, now: f64, mode: crate::hands::Mode) {
        if mode != self.hands {
            self.waiting_since = (mode == crate::hands::Mode::Waiting).then_some(now);
            self.card = (mode == crate::hands::Mode::Waiting).then(|| self.voice.stamp());
        }
        self.hands = mode;
    }

    /// When the last Hands task ended (corrections refine it for a short while).
    pub fn set_last_task_end(&mut self, at: Option<f64>) {
        self.last_task_end = at;
    }

    /// `instant_commands`: whole phrases like "undo" and "scroll down" act at once (grammar.rs, [`grammar::instant`]).
    pub fn set_instant(&mut self, on: bool) {
        self.instant_on = on;
    }

    /// The model picker's rows now: what "use Sonnet" can name.
    pub fn set_choices(&mut self, choices: Vec<crate::settings::Choice>) {
        self.choices = choices;
    }

    /// The front app's name: in a chat app "open X" opens the chat X.
    /// Another word table than the one that ships (a test hands in a checked one).
    pub fn set_tables(&mut self, tables: std::sync::Arc<Tables>) {
        self.tables = tables;
    }

    /// `voice_language` of settings.json, as written (None: absent). A value that Robin does not offer is English.
    pub fn set_voice_language(&mut self, setting: Option<&str>) {
        let (selected, _) = tongues::Selected::from_setting(setting, &self.tables);
        self.voice.set_selected(selected);
    }

    /// `speech {lang, wanted}` of the app.
    pub fn on_speech(&mut self, lang: &str, wanted: &str) {
        self.voice.on_speech(lang, wanted);
        eprintln!("robind: speech language ready={}", !tongues::base(lang).is_empty());
    }

    pub fn refining_locale(&self, locale: &str) -> bool {
        self.voice.refining_locale(locale)
    }

    pub fn refinement_names(&self) -> impl Iterator<Item = &str> + Clone {
        self.known_names.iter().chain(&self.history_names).map(String::as_str)
    }

    /// A connection began: its recogniser is unknown until it says (W6).
    pub fn on_hello(&mut self) {
        self.voice.reset();
    }

    /// The last line of an OK card that comes up now (hands.rs).
    pub fn card_words(&self) -> CardWords {
        self.voice.card_words(&self.tables)
    }

    /// The code and the locale of the language Robin's answers are written and spoken in. None: English.
    pub fn answer_lang(&self) -> Option<(String, String)> {
        self.voice.answer_lang(&self.tables)
    }

    /// The line for the models when the user speaks another language ([`tongues::answer_line`]).
    pub fn answer_line(&self) -> Option<String> {
        let (code, _) = self.answer_lang()?;
        self.tables.offered(&code).map(tongues::answer_line)
    }

    /// Whether `t` is English as far as the app told: the drawing, the monitor and ambient help read only these.
    pub fn is_english(&self, t: &Transcript) -> bool {
        self.sentence_lang(t) == "en"
    }

    /// The language of a text: what the recogniser ran in, or for typed words the language that is chosen. The words
    /// themselves are never looked at.
    fn sentence_lang(&self, t: &Transcript) -> String {
        if self.typed {
            return self.voice.typed_lang(&self.tables);
        }
        match t.lang.as_deref() {
            None | Some("") => "en".into(),
            Some(l) => match tongues::base(l) {
                b if b.is_empty() => "en".into(),
                b => b,
            },
        }
    }

    /// Whether an English yes may be taken from `t`: by the OK card, a job's question or a notification (W8). Said, it needs
    /// the three languages to agree as the card came up (W3, W4). A typed yes must be in English and have no paste beside it.
    fn english_yes_ok(&self, t: &Transcript) -> bool {
        if self.typed {
            return !self.typed_pasted && self.voice.typed_lang(&self.tables) == "en";
        }
        let stamp = if self.hands == crate::hands::Mode::Waiting {
            match &self.card {
                Some(c) => c.clone(),
                None => return false,
            }
        } else {
            self.voice.stamp()
        };
        self.voice.spoken_yes(&self.tables, t.lang.as_deref().unwrap_or("en"), &stamp).is_ok()
    }

    pub fn set_front_app(&mut self, app: Option<&str>) {
        self.front_chat = app.is_some_and(|a| CHAT_APPS.contains(&a));
        self.front_name = app.unwrap_or("").to_string();
    }

    /// The microphone button or Cmd-D (`listen`): the next sentence needs no "Robin", for [`LISTEN_MS`]. `false` ends it.
    pub fn listen(&mut self, now: f64, on: bool) -> Vec<Out> {
        if !on {
            self.wake_follow_until = None;
            return vec![];
        }
        self.wake_follow_until = Some(now + LISTEN_MS);
        self.idle_at = Some(now + LISTEN_MS);
        vec![Out::Send(Outgoing::Presence { state: PresenceState::Listening, label: Some("Listening\u{2026}".into()) })]
    }

    /// A task runs, or ended within `ms`: a correction may refine it.
    fn task_recent(&self, now: f64, ms: f64) -> bool {
        self.hands != crate::hands::Mode::Idle || self.last_task_end.is_some_and(|e| now - e <= ms)
    }

    /// What the demo guide runner is doing: its short replies need no wake word while it waits or is paused.
    pub fn set_guide(&mut self, mode: crate::guide::Mode) {
        self.guide = mode;
    }

    /// The names of people and chats the user talks with (normalised), from contacts.rs.
    pub fn set_known_names(&mut self, names: Vec<String>) {
        self.known_names = names;
    }

    pub fn set_history_names(&mut self, names: Vec<String>) {
        self.history_names = names;
    }

    /// What the lesson is doing: while it is not idle or paused, the next final utterance is the learner's answer.
    pub fn set_teach(&mut self, mode: crate::teach::Mode) {
        self.teach = mode;
    }

    /// An explain tour runs (teach.rs `touring`).
    pub fn set_tour(&mut self, on: bool) {
        self.tour = on;
    }

    /// A job runs (jobs.rs).
    pub fn set_jobs(&mut self, on: bool) {
        self.jobs_on = on;
    }

    /// The user's project folder names, for "Robin, how does <name> work".
    pub fn set_project_names(&mut self, names: Vec<String>) {
        self.projects = names.iter().map(|n| normalize(n)).filter(|n| !n.is_empty()).collect();
    }

    /// The normalized project names used for routing.
    pub fn project_names(&self) -> &Arc<[String]> {
        &self.projects
    }

    /// A notification summary is on screen or was just shown: who its top item is from (notify.rs `follow_who`).
    pub fn set_notify_follow(&mut self, who: Option<String>) {
        self.notify_follow = who;
    }

    /// A background job's answer ended with a question (agents.rs): what the user says next may be the reply.
    pub fn set_job_question(&mut self, q: Option<(String, bool)>) {
        self.job_question = q;
    }

    /// While a question about the screen runs, utterances without the wake word leave the presence mark alone.
    /// When a question ends, the follow-up window opens from then (the answer can take seconds), so the next
    /// question about it needs no wake word.
    /// `answered`: an answer card went out (not an error). It opens a conversation, unless three answers in a row
    /// came without the wake word: then the next question needs it again.
    pub fn set_look_busy(&mut self, now: f64, busy: bool, answered: bool) {
        if answered && self.talk_chain < 3 {
            self.follow.converse(now);
        }
        if answered {
            self.opened_at = None;
        }
        self.look_busy = busy;
    }

    /// Diagram mode on or off (the diagram controller owns it; the caller copies it in before each transcript).
    pub fn set_drawing(&mut self, on: bool) {
        self.drawing = on;
    }

    /// The names on the board: a request naming one is about the board.
    pub fn set_board(&mut self, names: &Names) {
        if *names != self.board {
            self.board = names.clone();
            self.board_labels = names.shapes.iter().chain(&names.others).map(|l| normalize(l)).filter(|l| !l.is_empty()).collect();
        }
    }

    /// The engine ran a command (or a diagram command) for utterance `utt`.
    pub fn acted_on(&self, utt: i64) -> bool {
        self.utt.as_ref().is_some_and(|u| u.id == utt && u.acted)
    }

    /// Said to Robin, not to the room: acted on, or with the wake word, or in the window a bare "Robin." opened.
    pub fn addressed(&self, utt: i64) -> bool {
        self.utt.as_ref().is_some_and(|u| u.id == utt && (u.acted || u.woke || u.wake_follow))
    }

    pub fn app_count(&self) -> usize {
        self.index.len()
    }

    /// Ends the current utterance: counts it if ignored, or drops presence back to idle.
    fn close_utt(&mut self, now: f64, out: &mut Vec<Out>) {
        let Some(u) = self.utt.as_mut() else { return };
        if u.closed {
            return;
        }
        u.closed = true;
        // A bare "Robin." covers one utterance: what is said after it falls under the ordinary follow-up window.
        if u.wake_follow && (u.acted || u.words >= 2) {
            self.wake_follow_until = None;
        }
        if !u.acted {
            // Not for Robin, or for Robin but no command came of it: counted, never stored.
            let reason = if !u.for_robin {
                "not_addressed"
            } else if u.wake_only {
                "wake_only"
            } else if !u.final_seen {
                "no_final"
            } else if u.last_cmd.as_deref().and_then(|c| grammar::command(c, &mut self.index)).is_some() {
                "no_app"
            } else if u.woke || u.wake_follow {
                "not_understood"
            } else {
                "follow_not_command"
            };
            out.push(Out::Audit(audit::ignored(now, u.words, &audit::Why {
                reason, woke: u.woke, follow: u.follow_ok || u.wake_follow, drawing: self.drawing,
            })));
            let named = u.woke || u.wake_follow;
            let after_answer = reason == "no_app" && u.talking && !self.look_busy && !self.drawing;
            if u.for_robin {
                presence(out, &mut self.idle_at, PresenceState::Idle, None);
                if u.final_seen && u.wake_only {
                    // "Robin." on its own: the command comes in the next utterance. Stay visibly listening.
                    presence(out, &mut self.idle_at, PresenceState::Listening, Some("Listening…".into()));
                    self.idle_at = Some(now + FOLLOW_MS);
                    self.wake_follow_until = Some(now + FOLLOW_MS);
                } else if u.final_seen && (named || after_answer) {
                    // Addressed to Robin on the final text, but nothing to run: say so. Follow-up room talk stays silent,
                    // except an order to open something, or to quit an app, right after an answer.
                    let cmd = u.last_cmd.as_deref().unwrap_or("");
                    let label = match grammar::command(cmd, &mut self.index) {
                        Some(p) => {
                            let quit = Some(&p).filter(|p| p.verb == grammar::Verb::Quit).and_then(|p| quit_label(&p.targets[0], u.woke, &self.index));
                            let no_app = || Some(format!("No app called {}", title_case(&p.targets[0])));
                            match opens(cmd) {
                                _ if quit.is_some() => quit,
                                _ if named => no_app(),
                                None | Some(Opens::Talk) => None,
                                Some(_) if describes_target(&p.targets[0]) || points_target(&p.targets[0]) => Some(NAME_FIRST.into()),
                                Some(_) => no_app(),
                            }
                        }
                        None => Some(CAN_DO.into()),
                    };
                    if label.is_some() {
                        presence(out, &mut self.idle_at, PresenceState::Error, label);
                        self.idle_at = Some(now + ERROR_MS);
                    }
                }
            }
            if u.for_robin && u.wake_only {
                self.follow.touch(now);
            }
        }
        let id = u.id;
        self.flush_finished(now, Some(id), out);
    }

    /// Writes the audit records of finished actions: those of utterance `utt`, and any that waited too long.
    fn flush_finished(&mut self, now: f64, utt: Option<i64>, out: &mut Vec<Out>) {
        let (ready, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.finished)
            .into_iter()
            .partition(|(p, _, _, t_done)| Some(p.utt) == utt || now + EPS >= t_done + FINISH_WAIT_MS);
        self.finished = keep;
        audit_finished(now, ready, out);
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript) -> Vec<Out> {
        self.process_transcript(now, t, false)
    }

    fn process_transcript(&mut self, now: f64, t: &Transcript, held: bool) -> Vec<Out> {
        let mut out = Vec::new();
        // A late message of an older utterance must not act or change anything.
        if self.max_utt.is_some_and(|m| t.utterance < m) {
            return out;
        }
        self.max_utt = Some(t.utterance);
        if t.speaking {
            self.remember_echo(t.utterance);
        }
        // Heard while Robin speaks (C4), later parts of an utterance that began then, or a final that repeats what
        // Robin just said: its own voice. Only "Robin, stop / quiet / pause / skip / next" count; nothing else of it
        // is a command, an answer or talk.
        let user;
        let t = match self.heard(now, t) {
            Heard::User(u) => {
                user = u;
                &user
            }
            Heard::Own => {
                if !t.speaking && t.is_final && !self.echo_utts.contains(&t.utterance) {
                    eprintln!("robind: echo of own speech dropped utt={}", t.utterance);
                    self.remember_echo(t.utterance);
                    if self.utt.as_ref().is_some_and(|u| u.id == t.utterance) {
                        self.utt = None;
                    }
                }
                if t.is_final {
                    let rest = find_wake(&t.text);
                    match rest.as_deref().and_then(|r| speaking_control(r, self.teach, self.tour, self.hands)) {
                        Some(o) => out.extend(o),
                        // Said to Robin over its own voice (which never says the name): the words may be mixed with the
                        // speech, so stop and ask again rather than guess or say nothing.
                        None if rest.as_deref().is_some_and(|r| !r.is_empty()) => {
                            out.push(Out::Send(Outgoing::SpeakStop));
                            out.push(Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false }));
                        }
                        // The learner may have answered over the end of the speech: ask again rather than say nothing.
                        None if !t.speaking && self.teach == crate::teach::Mode::Waiting && self.spoke_before(t.t_speech_end) => {
                            out.push(Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false }));
                        }
                        None => {}
                    }
                }
                return out;
            }
        };
        if self.utt.as_ref().map(|u| u.id) != Some(t.utterance) {
            self.close_utt(now, &mut out);
            self.utt = Some(Utt {
                id: t.utterance,
                follow_ok: self.follow.is_open(now),
                for_robin: false,
                woke: false,
                wake_only: false,
                wake_follow: held || self.wake_follow_until.is_some_and(|t| now <= t),
                acted: false,
                closed: false,
                final_seen: false,
                words: 0,
                last_cmd: None,
                last_change: now,
                cand: None,
                cand_heard: t.t_heard,
                cand_se: None,
                heard_label: None,
                talk_text: String::new(),
                talk_se: None,
                talk_taken: false,
                no_touch: false,
                follow_guess: false,
                talking: self.follow.is_talking(now),
                about_robin: false,
                first: now,
                after_open: self.opened_at.is_some_and(|o| now - o <= AND_MS),
                early: None,
            });
        }
        // Another language than English has its own short path: the English code below never sees its words (D3). Typed
        // words go on to the English path when they are no short word of the chosen language ("Typed English works").
        let lang = self.sentence_lang(t);
        if lang != "en" && self.on_other_language(now, t, &lang, held, &mut out) {
            return out;
        }
        // W8: the English readers of a yes (the OK card, a job's question, a notification's "do it") take one only where
        // English is what is selected, wanted, heard and was heard when the card came up.
        let yes_ok = !held && t.is_final && self.english_yes_ok(t);
        let norm = normalize(&t.text);
        // A stop, or a no to the OK it waits for, while a task is up.
        let ends_task = |r: &str| matches!(crate::hands::reply(r, self.hands), Some(crate::hands::Hook::Stop | crate::hands::Hook::Deny));
        let wake = classify_wake(&t.text, self.drawing && !self.typed);
        let about = !self.typed && matches!(wake, Wake::Tells | Wake::AboutPerson);
        // "Open his chat, Robin": the name at the end counts when the rest is a command, a correction (G4), a stop or a "wait".
        let trailing = || {
            let r = crate::attention::trailing_wake(&t.text)?;
            let ok = grammar::parse(&r).is_some() || crate::hands::task_goal(&r, true).is_some() || crate::teach::start(&r).is_some() || ends_task(&r)
                || crate::hands::reply(&r, self.hands) == Some(crate::hands::Hook::Pause)
                || (crate::attention::is_correction(&r) && !crate::look::is_dismissal(&r) && self.task_recent(now, CORRECTION_MS));
            ok.then_some(r)
        };
        let wake_rest = match wake {
            Wake::Addressed(rest) => Some(rest),
            _ if self.typed => Some(norm.clone()),
            Wake::None | Wake::AboutPerson if t.is_final => trailing(),
            _ => None,
        };
        // The frame has no speech start time. It cannot answer a card or resume a paused task.
        if held && self.held_task_blocked() {
            use crate::hands::{self, Hook};
            let cmd = wake_rest.as_deref().unwrap_or(&norm);
            if let Some(h @ (Hook::Stop | Hook::Deny)) = hands::reply(cmd, self.hands) {
                out.push(Out::Hands(h));
            }
            self.close_utt(now, &mut out);
            return out;
        }
        // "Robin, never mind, open Notes": the request after the thank-you or dismissal counts. So it does in the window a
        // bare "Robin." opened.
        let after = |c: String| {
            // "Never mind, check that later" puts it off, and "check that again" only points back: neither is a request.
            let points_back = |r: &str| r.split_whitespace().skip(1).all(|w| matches!(w, "it" | "that" | "this" | "them" | "those" | "again" | "now"));
            let request = |r: &String| {
                if r.ends_with(" later") {
                    return false;
                }
                grammar::parse(r).is_some() || crate::teach::start(r).is_some() || crate::look::question(r).is_some()
                    || (t.text.contains('?') && crate::look::question_shaped(r, true))
                    || (r.split_whitespace().count() >= 3 && !points_back(r) && crate::hands::task_goal(r, true).is_some())
                    || crate::diagram::trigger::parse(r).is_some() || is_restart(r) || voice_cmd(r).is_some()
                    || stops_by_name(r) || ends_task(r)
                    || (self.drawing && (stops_drawing(r) || talk_request(r, &self.board_labels).is_some()))
                    || crate::jobs::hook(r).is_some_and(|_| self.jobs_on || r.contains("job"))
                    || crate::monitor::is_ask(r) || crate::notify::is_ask(r)
                    || crate::agents::ask(r).is_some() || crate::agents::tell(r).is_some() || crate::agents::is_status(r) || crate::agents::doc_ask(r).is_some()
                    || crate::teach::control(r, true, self.teach).is_some() || crate::teach::is_review(r)
                    || crate::guide::is_run(r) || crate::history::is_refresh(r)
                    || (self.guide != crate::guide::Mode::Idle && crate::guide::named_reply(r, self.guide, self.hands).is_some())
            };
            let c = crate::look::after_dismissal(&c).filter(request).unwrap_or(c);
            // "Robin, stop everything" while something runs is "Robin, stop"; so is "stop the task" while a task runs.
            let task = self.hands != crate::hands::Mode::Idle;
            let runs = task || self.drawing || self.look_busy || self.jobs_on || self.teach != crate::teach::Mode::Idle || self.guide != crate::guide::Mode::Idle;
            if stops_by_name(&c) && (task && c.contains("the task") || runs && c.contains("everything")) {
                return "stop".to_string();
            }
            c
        };
        let named_window = wake_rest.is_none() && self.utt.as_ref().is_some_and(|u| u.wake_follow);
        // Said another way than it is known by: an order to point the recogniser misheard, or a mark to put on the screen.
        let meant = |c: String| {
            let other = if self.drawing { point::misheard(&c, &self.board) } else { crate::diagram::trigger::screen_mark(&c) };
            other.unwrap_or(c)
        };
        let (wake_rest, norm) = (wake_rest.map(after).map(meant), if named_window { after(norm) } else { norm });
        // "Go to Safari", "switch to Safari" and "open up Safari" are "open Safari".
        let wake_rest = wake_rest.map(|c| grammar::open_word(c, &mut self.index));
        let norm = if named_window { grammar::open_word(norm, &mut self.index) } else { norm };
        // The window may open while the speaker is already talking (Robin answered mid-sentence): an utterance that
        // overlaps it counts as in it.
        let (open_now, talking_now) = (self.follow.is_open(now), self.follow.is_talking(now));
        if let Some(u) = self.utt.as_mut() {
            // A partial may read as talk about Robin until its "?" arrives ("Robin did I miss anything").
            u.about_robin = about;
            if !about {
                u.follow_ok |= open_now;
                u.talking |= talking_now;
            }
        }
        if about {
            // "Robin said the API is slow": talk about Robin, even in a follow-up window.
            if let Some(u) = self.utt.as_mut() {
                u.follow_ok = false;
                u.wake_follow = false;
                u.talking = false;
            }
        }
        // While drawing, a request about the board goes to the drawing, not to Look or an app. An exact app or site
        // name still wins ("Robin, open Notes" opens Notes even with a Notes box on the board).
        let board = {
            let u = self.utt.as_ref().unwrap();
            let addressed = wake_rest.is_some() || u.wake_follow;
            if self.drawing && addressed && !u.acted {
                let cmd = wake_rest.as_deref().unwrap_or(&norm);
                let own = crate::diagram::trigger::parse(cmd).is_some() || is_restart(cmd) || stops_drawing(cmd) || stops_by_name(cmd);
                match (!own).then(|| board_intent(cmd, &self.board, &self.board_labels)).flatten() {
                    Some(BoardIntent::Draw) if grammar::parse(cmd).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some_and(|r| r.is_exact()) => None,
                    b => b,
                }
            } else {
                None
            }
        };
        // Hands (docs/HANDS.md 1.1): a final utterance for Robin that starts with a task verb, when the grammar,
        // Look (a question) and the drawing did not take it. Without the wake word (follow-up window or
        // conversation) the verb must come first and no question may be running.
        let mut open_goal = false;
        let untrusted;
        // A paused lesson keeps tasks from starting too, but no question is open: the user is told.
        let paused = self.teach == crate::teach::Mode::Paused;
        let task = {
            let u = self.utt.as_ref().unwrap();
            let named = wake_rest.is_some() || u.wake_follow;
            // Room talk often begins with "and": without the wake word it counts only right after an open.
            let cmd = wake_rest.as_deref().unwrap_or(&norm);
            let cmd = if named || u.after_open { strip_then(cmd) } else { cmd };
            let can_select = t.is_final && !self.drawing && (self.teach == crate::teach::Mode::Idle || paused)
                && board.is_none() && !u.acted && !u.about_robin;
            let task_goal = if can_select && (named || !paused && (u.follow_ok || u.talking) && !self.look_busy) {
                let goal = crate::hands::task_goal(cmd, named);
                // A request to deliver a message or retrieve something beyond this screen belongs to the planner.
                // Keep "tell me what this means" and "find the Save button" in Look.
                let asked = t.text.contains('?');
                let mut words = cmd.split_whitespace();
                let typed_order = self.typed && !asked && match (words.next(), words.next()) {
                    (Some("tell"), Some(who)) => !matches!(who, "me" | "us" | "what" | "who" | "why" | "when" | "how" | "where") && words.next().is_some(),
                    (Some("give"), Some("me")) => matches!(words.next(), Some("a" | "the")) && words.next() == Some("build"),
                    (Some("find"), Some(_)) => words.any(|w| matches!(w, "from" | "for" | "online")),
                    _ => false,
                };
                let goal = if named {
                    goal.or_else(|| typed_order.then(|| cmd.to_string()))
                } else {
                    goal.filter(|g| cmd.starts_with(g.as_str()))
                };
                goal.filter(|g| {
                    let question = !typed_order && crate::look::question_shaped(cmd, asked)
                        && g.split_whitespace().next() != Some("find") && !(named && crate::look::beyond_screen(cmd));
                    !question && !crate::look::is_dismissal(cmd) && !diagram_talk(cmd) && !is_restart(cmd)
                })
            } else {
                None
            };
            // Both routes ask about the same words. Keep their app resolutions separate because a miss can refresh the index.
            let is_diagram = task_goal.as_ref().map(|_| crate::diagram::trigger::parse(cmd).is_some());
            let task = match task_goal {
                Some(_) if is_diagram == Some(true) => None,
                Some(_) if grammar::parse(cmd).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some() => None,
                g => g,
            };
            // "Robin, open the Nori Kitchen chat", "Robin, open Siddarth": not an app, so a task finds it (G1). Only a
            // target that names a chat, a remembered person or chat, or any name while a chat app is in front, words
            // that describe a thing ("open a new tab"), or a second order ("open Slack and message Dana"); "open
            // Frobnicator" elsewhere keeps the "No app called" card. A loose app match gives way only to a remembered name.
            let known = |t: &str| {
                t.split_whitespace().filter(|w| w.len() >= 3 && *w != "the").any(|w| self.known_names.iter().any(|n| n.split_whitespace().any(|x| x == w)))
            };
            // Right after an answer such an order counts without the wake word, as untrusted words, when it names something
            // a Mac has or somebody Robin knows. "Open a beer" may be said to anyone.
            let unnamed = if can_select && task.is_none() && !named && u.talking && !self.look_busy {
                opens(cmd)
            } else {
                None
            };
            let after_answer = matches!(unnamed, Some(Opens::MacThing | Opens::Unclear));
            let open_target = can_select && (named || after_answer) && task.is_none()
                && !is_diagram.unwrap_or_else(|| crate::diagram::trigger::parse(cmd).is_some())
                && grammar::parse(cmd).is_some_and(|p| {
                    let open = p.verb == grammar::Verb::Open;
                    match grammar::resolve(&p, &mut self.index) {
                        None if !named => {
                            let target = p.targets[0].as_str();
                            let first = target.split(" and ").next().unwrap_or(target).split(" then ").next().unwrap_or(target);
                            unnamed == Some(Opens::MacThing) || p.targets.iter().any(|t| grammar::names_conversation(t) || known(t))
                                || grammar::parse(&format!("open {first}")).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some()
                                    && chained_order(target, &mut self.index)
                        }
                        None => {
                            open && (self.front_chat || describes_target(&p.targets[0]) || p.targets.iter().any(|t| grammar::names_conversation(t) || known(t)))
                                || chained_order(&p.targets[0], &mut self.index)
                        }
                        Some(r) => open && !r.is_exact() && p.targets.iter().any(|t| known(t)),
                    }
                });
            // "No, it's right there": a new plan with the previous task as context (hands.rs passes it to the planner).
            // With the wake word: while a task runs or up to 5 minutes after it. Without: only up to 60 s after, never
            // after a dismissal, and as untrusted words (effects need the OK).
            let by_name = wake_rest.is_some() || !held && u.wake_follow;
            let correction = t.is_final && (named || u.follow_ok || u.talking) && !self.drawing && self.teach == crate::teach::Mode::Idle
                && board.is_none() && !u.acted && !u.about_robin && task.is_none() && !crate::look::is_dismissal(cmd)
                && crate::attention::is_correction(cmd)
                && if by_name { self.task_recent(now, CORRECTION_MS) } else { !self.dismissed && self.task_recent(now, UNNAMED_CORRECTION_MS) };
            if open_target {
                open_goal = true;
                untrusted = !by_name;
                Some(cmd.trim_start_matches("please ").to_string())
            } else if correction {
                open_goal = true;
                untrusted = !by_name;
                Some(cmd.to_string())
            } else {
                // In the window it may be room talk ("close the door").
                untrusted = task.is_some() && !by_name && (held || !u.after_open);
                task
            }
        };
        // "No thanks, that's all", said to anyone: no correction without the wake word until the next task.
        if t.is_final && crate::look::is_dismissal(&wake_rest.clone().unwrap_or_else(|| norm.clone())) {
            self.dismissed = true;
        }
        let u = self.utt.as_mut().unwrap();
        if u.closed {
            return out;
        }
        // "Robin, quiet" / "Robin, speak": spoken answers off or on. A tour's own "quiet" mutes only the tour.
        if t.is_final && !u.acted && !u.about_robin && !self.tour {
            let said = wake_rest.clone().or_else(|| u.wake_follow.then(|| norm.clone()));
            if let Some(on) = said.as_deref().and_then(voice_cmd) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                if !on {
                    out.push(Out::Send(Outgoing::SpeakStop));
                }
                out.push(Out::Voice(on));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // "Robin, help" / "Robin, what can you do?": example phrases. Not while a task waits for an OK or an answer, or
        // in a lesson (there it is an answer to the question) unless it is paused.
        if t.is_final && !u.acted && !u.about_robin && (self.teach == crate::teach::Mode::Idle || paused)
            && !matches!(self.hands, crate::hands::Mode::Waiting | crate::hands::Mode::Asking)
        {
            let said = wake_rest.clone().or_else(|| u.wake_follow.then(|| norm.clone()));
            if said.as_deref().is_some_and(is_help) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                out.push(Out::Send(Outgoing::Card { text: HELP.into(), ttl_ms: crate::look::card_ttl(HELP), error: false }));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Jobs (jobs.rs, docs/JOBS.md): "Robin, how's the job going?", "Robin, cancel the job". With the wake word; the
        // general ones ("status", "what are you working on") only while a job runs.
        if t.is_final && !u.acted && !u.about_robin && (wake_rest.is_some() || !held && u.wake_follow) {
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            if let Some(h) = crate::jobs::hook(&cmd).filter(|_| self.jobs_on || cmd.contains("job")) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                out.push(Out::Jobs(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // A question on one of the user's documents (agents.rs `doc_ask`, docs/JOBS.md): "Robin, what does the RCM guide
        // say about …". With the wake word, also during a lesson, whose code panel then shows the lines it rests on.
        if t.is_final && !u.acted && !u.about_robin && (wake_rest.is_some() || u.wake_follow) {
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            if let Some((doc, q)) = crate::agents::doc_ask(&cmd) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                out.push(Out::Agents(crate::agents::Hook::DocAsk { doc, question: crate::hands::raw_goal(&t.text, &q) }));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Teaching mode (teach.rs, docs/TEACH.md): "Robin, teach me …", "quiz me on …", "mock interview for …", "teach me
        // this code", "what should I review?", "forget my progress on …" (wake word). While a lesson runs and is not
        // paused, the next final utterance is the learner's answer, wake word or not, like a task's question; lesson
        // controls ("stop the lesson", "pause", "skip") need no wake word. With the wake word an app command and
        // "restart" still run. A task waiting for an OK or an answer is served first. A lesson does not start while a
        // task or a demo runs.
        let hands_first = matches!(self.hands, crate::hands::Mode::Waiting | crate::hands::Mode::Asking);
        if t.is_final && !u.acted && !u.about_robin && !hands_first {
            use crate::teach::{self, Hook as TH, Mode as TM};
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let own = |c: &str| crate::hands::raw_goal(&t.text, c);
            let busy = self.hands != crate::hands::Mode::Idle || self.guide != crate::guide::Mode::Idle;
            // An explain tour's navigation first: "next", "go deeper", "why" (and with the wake word "quiet", "speak").
            let nav = teach::tour_control(&cmd, named).filter(|_| self.tour);
            let how = teach::how_does(&cmd).filter(|n| named && self.projects.iter().any(|p| p == n || p.replace(' ', "") == n.replace(' ', "")));
            let start = nav.clone().or(how.map(|n| TH::Explain { target: teach::Target::Named(n) })).or_else(|| teach::start(&cmd));
            let hook = match (named, start) {
                (_, Some(h @ TH::Nav(_))) => Some(h),
                (true, Some(TH::Start { .. } | TH::AskTopic | TH::Explain { .. })) if busy => {
                    u.acted = true;
                    u.for_robin = true;
                    u.final_seen = true;
                    out.push(Out::Send(Outgoing::Card { text: teach::BUSY.into(), ttl_ms: 6000, error: false }));
                    self.close_utt(now, &mut out);
                    return out;
                }
                (true, Some(TH::Start { kind, topic, socratic })) => {
                    let topic = if kind == teach::Kind::Code { topic } else { own(&topic) };
                    Some(TH::Start { kind, topic, socratic })
                }
                (true, Some(TH::AskTopic)) => Some(TH::AskTopic),
                (true, Some(TH::Explain { target: teach::Target::Topic(topic) })) => Some(TH::Explain { target: teach::Target::Topic(own(&topic)) }),
                (true, Some(h @ TH::Explain { .. })) => Some(h),
                _ if named && teach::is_review(&cmd) => Some(TH::Review),
                _ => match teach::forget(&cmd).filter(|_| named) {
                    Some(topic) => Some(TH::Forget { topic: own(&topic) }),
                    None => teach::control(&cmd, named, self.teach).or_else(|| {
                        let lesson = matches!(self.teach, TM::Waiting | TM::Thinking);
                        let command = named
                            && (is_restart(&cmd) || grammar::parse(&cmd).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some_and(|r| r.is_exact()));
                        // While the user draws, "Robin, stop drawing" ends the drawing.
                        let undraw = self.drawing && named && crate::diagram::trigger::parse(&cmd) == Some(crate::diagram::DiagramCmd::Stop);
                        (lesson && !command && !undraw).then(|| crate::hands::answer_text(&t.text, &cmd).map(|text| TH::Answer { text })).flatten()
                    }),
                },
            };
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                out.push(Out::Teach(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // What waits for the lesson to end, asked for while it is paused: the user is told, as for a task.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && paused && !hands_first && (wake_rest.is_some() || u.wake_follow) {
            use crate::{agents, contacts, guide, history};
            let cmd = wake_rest.as_ref().unwrap_or(&norm);
            let known: Vec<String> = self.history_names.iter().chain(&self.known_names).cloned().collect();
            if contacts::forget_cmd(cmd).is_some() || history::ask(cmd, &known).is_some() || history::is_refresh(cmd) || guide::is_run(cmd)
                || agents::ask(cmd).is_some() || agents::tell(cmd).is_some() || agents::is_status(cmd)
            {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                out.push(Out::Send(Outgoing::Card { text: LESSON_PAUSED.into(), ttl_ms: 6000, error: false }));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // "Robin, forget Siddarth" (G2): the remembered conversations with that name, after a click-only card.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && wake_rest.is_some() {
            if let Some(name) = wake_rest.as_deref().and_then(crate::contacts::forget_cmd) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                out.push(Out::ForgetContact { name: crate::hands::raw_goal(&t.text, &name) });
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // History (history.rs): "Robin, what do you know about X", "who is X" (a known name only), "refresh my history".
        // Never while a task waits for an OK or an answer.
        let hands_free = !matches!(self.hands, crate::hands::Mode::Waiting | crate::hands::Mode::Asking);
        // In the follow-up window after an answer the name is not needed ("who is Nikhil Sen?" right after a card),
        // as for Look's follow-up questions.
        let follow_cmd = (wake_rest.is_none() && (u.follow_ok || u.wake_follow)).then(|| norm.clone());
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && hands_free
            && (wake_rest.is_some() || follow_cmd.is_some())
        {
            let cmd = wake_rest.as_deref().or(follow_cmd.as_deref()).unwrap_or("");
            // Only names the graph or contacts know (H-7): anything else falls through to Look as before.
            let known: Vec<String> = self.history_names.iter().chain(&self.known_names).cloned().collect();
            let hook = match crate::history::ask(cmd, &known) {
                Some(name) => Some(crate::history::Hook::Ask { name: crate::hands::raw_goal(&t.text, &name) }),
                None => crate::history::is_refresh(cmd).then_some(crate::history::Hook::Refresh),
            };
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                if wake_rest.is_some() {
                    self.talk_chain = 0;
                }
                out.push(Out::History(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Demo guides (guide.rs): "Robin, run this demo"; while one runs "next", "back", "skip", "pause", "retry",
        // "stop" (without the wake word while it waits for "next" or is paused). A task's own replies win while it
        // waits for an OK or is paused, except stopping the demo.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle {
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let quiet_ok = matches!(self.guide, crate::guide::Mode::Waiting | crate::guide::Mode::Paused);
            let hook = if named && crate::guide::is_run(&cmd) {
                Some(crate::guide::Hook::Run)
            } else if named {
                // No demo runs, and a job has asked something that "the next one" answers.
                let to_job = self.guide == crate::guide::Mode::Idle && self.job_question.as_ref().is_some_and(|(q, _)| answers_question(&cmd, q, true));
                crate::guide::named_reply(&cmd, self.guide, self.hands).filter(|_| !to_job)
            } else {
                crate::guide::reply(&cmd, self.guide, self.hands).filter(|_| quiet_ok)
            };
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                out.push(Out::Guide(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // A short reply to a running task: "yes" / "no" while it waits for an OK, "go on" while paused, with or
        // without the wake word; "Robin, stop" while it runs. While it asks a question (HANDS.md 1.3), the next final
        // utterance that is not only fillers is the answer, wake word or not: room talk said then is taken as the
        // answer too (the 60 s limit and one answer per question bound that).
        if t.is_final && !u.acted && !u.about_robin && self.hands != crate::hands::Mode::Idle {
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let asking = self.hands == crate::hands::Mode::Asking;
            let quiet_ok = asking || matches!(self.hands, crate::hands::Mode::Waiting | crate::hands::Mode::Paused);
            let said = || crate::hands::answer_text(&t.text, &cmd).map(|text| crate::hands::Hook::Answer { text, named });
            let hook = crate::hands::reply(&cmd, self.hands).filter(|_| named || quiet_ok).or_else(|| asking.then(said).flatten());
            // A yes the language forbids ends here, as a "yes" begun too early does: nothing else may take it.
            if hook == Some(crate::hands::Hook::Approve) && !yes_ok {
                eprintln!("robind: english yes refused: not the language of the card");
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                if named && !self.typed_pasted {
                    out.push(Out::Send(Outgoing::Card { text: NO_SPOKEN_YES.into(), ttl_ms: 4000, error: false }));
                }
                self.close_utt(now, &mut out);
                return out;
            }
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                // "Yes" to someone else as the card came up: no approval, and no other order either.
                let began = t.t_speech_end.map_or(u.first, |e| e.min(u.first));
                if h == crate::hands::Hook::Approve && wake_rest.is_none() && self.waiting_since.is_some_and(|w| began < w + CARD_SEEN_MS) {
                    eprintln!("robind: approval begun before its card dropped utt={}", u.id);
                    self.close_utt(now, &mut out);
                    return out;
                }
                out.push(Out::Hands(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Coding agents (agents.rs, docs/AGENTS.md): always with the wake word, never while drawing or in a lesson.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && (wake_rest.is_some() || u.wake_follow) {
            use crate::agents::{self, Hook as AH};
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let own = |c: &str| crate::hands::raw_goal(&t.text, c);
            let hook = if let Some((agent, q)) = agents::ask(&cmd) {
                Some(AH::Ask { agent, question: own(&q) })
            } else if let Some((target, msg)) = agents::tell(&cmd) {
                Some(AH::Tell { target, msg: own(&msg) })
            } else {
                agents::is_status(&cmd).then_some(AH::Status)
            };
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                out.push(Out::Agents(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // More words for what just left for the dot or Codex: a pause cut the sentence ("ask my dot" ... "to book the flight",
        // "every Monday send my files" ... "to Sam"). They go there whole, within [`STEER_MS`], by the user's words only.
        // The dot shows its card first (`named: false`), so words nobody meant are read before they are sent.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && wake_rest.is_none() && !u.wake_follow && !self.typed {
            let cmd = norm.clone();
            let recent = self.cont.as_ref().is_some_and(|c| u.first - c.end <= STEER_MS && u.first >= c.end);
            let order = grammar::command(&cmd, &mut self.index).is_some() || crate::look::question_shaped(&cmd, t.text.contains('?')) || crate::look::is_dismissal(&cmd);
            if recent && !order && !asks_only_fillers(&cmd) && !asks_nothing(&cmd) {
                let c = self.cont.take().unwrap();
                let rest = t.text.trim();
                let rest = if c.words.is_empty() { rest.strip_prefix("to ").or_else(|| rest.strip_prefix("To ")).unwrap_or(rest) } else { rest };
                let words = if c.words.is_empty() { rest.to_string() } else { format!("{} {}", c.words, rest) };
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                self.follow.touch(now);
                self.cont = Some(Cont { to_dot: c.to_dot, words: words.clone(), end: t.t_speech_end.unwrap_or(now) });
                out.extend(heard(false, u.id, rest, crate::ipc::HeardStage::Joined));
                out.push(if c.to_dot {
                    Out::Dot(crate::dot::Hook::Ask { words, rule: 4, named: false })
                } else {
                    Out::Agents(crate::agents::Hook::Ask { agent: Some(crate::agents::Agent::Codex), question: words })
                });
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Words that go on with a running task: "and put the date in it", "also use the blue one". With the wake word they
        // start with and, then, also, but, or or with. Without it they must begin within [`STEER_MS`] of the user's last words
        // for the task, and then the task counts as untrusted, so a consequential step still asks. Only final text, and
        // never a short reply to a card or a question a task waits on (taken above).
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && self.hands != crate::hands::Mode::Idle && !self.typed {
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let joins = cmd.split_whitespace().count() >= 2 && matches!(cmd.split_whitespace().next(), Some("and" | "then" | "also" | "but" | "or" | "with"));
            let recent = self.task_words_end.is_some_and(|e| u.first - e <= STEER_MS && u.first >= e);
            let order = grammar::command(&cmd, &mut self.index).is_some() || crate::look::question_shaped(&cmd, t.text.contains('?')) || crate::look::is_dismissal(&cmd);
            let trust = if named && (!held || wake_rest.is_some()) { crate::hands::Trust::User } else { crate::hands::Trust::Untrusted };
            if (named && joins || !named && recent && !asks_nothing(&cmd) && !order) && !asks_only_fillers(&cmd) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                self.follow.touch(now);
                let text = if named { crate::hands::raw_goal(&t.text, &cmd) } else { t.text.trim().to_string() };
                self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
                out.extend(heard(false, u.id, &text, crate::ipc::HeardStage::Joined));
                out.push(Out::Hands(crate::hands::Hook::Steer { text, trust }));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // Whole phrases about the model, and instant commands (docs/WORDS.md section 5): only the user's own words, said with
        // the name or after the microphone button, or typed with nothing pasted beside them. Neither starts a task nor asks a
        // model. What is longer than the phrase ("use Sonnet to write a poem", "undo the last paragraph") is for the planner.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && (wake_rest.is_some() || u.wake_follow || self.typed) && !self.typed_pasted {
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let goal = crate::hands::raw_goal(&t.text, &cmd);
            let taken = match crate::providers::spoken(&goal, &self.choices) {
                Some(m) => Some(Out::Model(m)),
                None => self.quick_for(now, &goal, &cmd),
            };
            if let Some(o) = taken {
                let u = self.utt.as_mut().unwrap();
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                self.follow.touch(now);
                self.talk_chain = 0;
                self.dismissed = false;
                out.extend(heard(self.typed, u.id, &goal, crate::ipc::HeardStage::Sent));
                match o {
                    Out::Hands(crate::hands::Hook::Quick { goal, quick, .. }) => {
                        out.push(Out::Hands(crate::hands::Hook::Quick { utt: u.id, goal, speech_end: t.t_speech_end, quick }))
                    }
                    o => out.push(o),
                }
                self.close_utt(now, &mut out);
                return out;
            }
        }
        let u = self.utt.as_mut().unwrap();
        // Where the request goes (route.rs, docs/AGENTS.md section 5): after the grammar and the coding agents, before the
        // planner. Only the user's own words are routed: said with the wake word, or typed (what was pasted never gets
        // here). A running task is left alone unless the user named the place themselves.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.teach == crate::teach::Mode::Idle && (wake_rest.is_some() || !held && u.wake_follow || self.typed) {
            use crate::route::{self, Route};
            let cmd = wake_rest.as_deref().unwrap_or(&norm);
            let plain = grammar::parse(cmd).and_then(|p| grammar::resolve(&p, &mut self.index)).is_none()
                && !crate::look::is_dismissal(cmd) && !is_restart(cmd) && crate::diagram::trigger::parse(cmd).is_none();
            if plain {
                let goal = crate::hands::raw_goal(&t.text, cmd);
                let d = route::decide(&goal, &self.front_name, &self.projects, crate::hands::Trust::User);
                let running = self.hands != crate::hands::Mode::Idle;
                let sent = match &d.route {
                    Route::Dot { rule } if d.named || !running => Some(Out::Dot(crate::dot::Hook::Ask { words: d.words.clone(), rule: *rule, named: d.named })),
                    Route::Codex { .. } if (d.named || !running) && d.words.split_whitespace().count() >= 2 => {
                        Some(Out::Agents(crate::agents::Hook::Ask { agent: Some(crate::agents::Agent::Codex), question: d.words.clone() }))
                    }
                    _ => None,
                };
                let here = sent.is_none() && d.named && d.route == Route::Here && !running && !d.words.is_empty()
                    && (self.typed || crate::hands::task_goal(&normalize(&d.words), true).is_some());
                if sent.is_some() || here {
                    u.acted = true;
                    u.for_robin = true;
                    u.final_seen = true;
                    self.idle_at = None;
                    self.follow.touch(now);
                    self.talk_chain = 0;
                    self.dismissed = false;
                    match sent {
                        Some(o) => {
                            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                            out.extend(heard(self.typed, u.id, &d.words, crate::ipc::HeardStage::Sent));
                            // A typed order and a one-sentence microphone press give no permission for room speech.
                            // An explicit handoff can already be running. Only join a spoken suggestion still on its card.
                            self.cont = (!held && !self.typed && wake_rest.is_some() && !d.named).then(|| Cont {
                                to_dot: matches!(o, Out::Dot(_)), words: d.words.clone(), end: t.t_speech_end.unwrap_or(now),
                            });
                            out.push(o);
                        }
                        None => {
                            out.extend(heard(self.typed, u.id, &d.words, crate::ipc::HeardStage::Sent));
                            out.push(Out::Here);
                            self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
                            out.push(Out::Hands(crate::hands::Hook::Start { utt: u.id, goal: d.words.clone(), speech_end: t.t_speech_end, trust: crate::hands::Trust::User }));
                        }
                    }
                    self.close_utt(now, &mut out);
                    return out;
                }
            }
        }
        // Notifications (notify.rs): "Robin, what did I miss?" always; "Robin, do it" / "Robin, reply to her" right after
        // a summary, when no task waits for an OK (there "do it" approves). Always with the wake word: room talk must not
        // start a task from a notification.
        if t.is_final && !u.acted && !u.about_robin && !self.drawing {
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            if named && crate::monitor::is_ask(&cmd) {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                out.push(Out::WhatNext);
                self.close_utt(now, &mut out);
                return out;
            }
            let hook = if named && crate::notify::is_ask(&cmd) {
                Some(crate::notify::Hook::Ask)
            } else if let Some(who) = self.notify_follow.as_deref().filter(|_| self.hands == crate::hands::Mode::Idle) {
                // A name the history or contacts know, or a capital in the user's words that is no day or month.
                let person = |w: &str| {
                    self.history_names.iter().chain(&self.known_names).any(|n| n.split_whitespace().any(|x| x == w))
                        || !DATES.contains(&w) && t.text.split_whitespace().any(|x| x.starts_with(char::is_uppercase) && normalize(x) == w)
                };
                // "Yes, do it" to what a job has just asked is not about the notification before it.
                let to_job = matches!(self.job_question, Some((_, true))) && YES_DO_IT.contains(&cmd.as_str());
                crate::notify::act_goal(&cmd, who, &person)
                    .filter(|w| yes_ok || !matches!(w, crate::notify::ActWords::NextStep))
                    .filter(|_| named && !to_job)
                    .map(|w| match w {
                        // The user's own spelling ("I'm", "Q3"), as for a task goal.
                        crate::notify::ActWords::Own(g) => crate::notify::ActWords::Own(crate::hands::raw_goal(&t.text, &g)),
                        w => w,
                    })
                    .map(crate::notify::Hook::Act)
            } else {
                None
            };
            if let Some(h) = hook {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
                out.push(Out::Notify(h));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // The reply to the question a background job's answer ended with (agents.rs `open_question`): "sent today". After
        // everything that is an order of its own: "Robin, research the refund flow", "Robin, draw the checkout flow".
        if t.is_final && !u.acted && !u.about_robin && !self.drawing && self.hands == crate::hands::Mode::Idle && self.teach == crate::teach::Mode::Idle
            && self.guide == crate::guide::Mode::Idle
        {
            let named = wake_rest.is_some() || u.wake_follow;
            let cmd = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let open = self.job_question.as_ref().is_some_and(|(q, near)| {
                (named || *near && !self.look_busy) && answers_question(&cmd, q, named) || named && *near && (matches!(cmd.as_str(), "ok" | "okay") || YES_DO_IT.contains(&cmd.as_str()))
            }) && (yes_ok || !says_yes(&cmd));
            let order = || crate::diagram::trigger::parse(&cmd).is_some() || crate::diagram::trigger::first_order(&cmd).is_some() || talk_request(&cmd, &[]).is_some();
            if open && !order() && grammar::command(&cmd, &mut self.index).is_none() {
                u.acted = true;
                u.for_robin = true;
                u.final_seen = true;
                self.idle_at = None;
                self.job_question = None;
                out.push(Out::Agents(crate::agents::Hook::Reply(crate::hands::raw_goal(&t.text, &cmd))));
                self.close_utt(now, &mut out);
                return out;
            }
        }
        // The drawing took this text as talk already (no final came in time): an order in it must not be drawn twice.
        // The engine does not know if a turn runs: for words that begin as an order the limit is the same.
        u.talk_taken |= u.talk_se.is_some_and(|se| now + 100.0 >= se + crate::diagram::COMMIT_LATE_MS)
            || crate::diagram::settled_words(&u.talk_text, crate::diagram::long_words(&u.talk_text, false)).is_some();
        let late_talk = u.talk_taken;
        if t.text != u.talk_text {
            u.talk_text = t.text.clone();
            u.talk_se = t.t_speech_end;
        } else if u.talk_se.is_none() {
            u.talk_se = t.t_speech_end;
        }
        if let Some(se) = t.t_speech_end {
            // The first speech-end time after an action was dispatched belongs to its timing. Never overwritten.
            let id = u.id;
            for p in self.pending.values_mut().chain(self.finished.iter_mut().map(|f| &mut f.0)) {
                if p.utt == id && p.speech_end.is_none() {
                    p.speech_end = Some(se);
                }
            }
        }
        u.final_seen |= t.is_final;
        u.words = t.text.split_whitespace().count();
        u.woke = wake_rest.is_some();
        u.wake_only = !held && wake_rest.as_deref() == Some("");
        // Room talk while a question about the screen runs must not replace "Looking…" or show its words.
        let mute = self.look_busy && !u.woke && !u.wake_follow;
        if !u.for_robin && (u.woke || u.follow_ok || u.wake_follow) {
            u.for_robin = true;
            presence(&mut out, &mut self.idle_at, PresenceState::Listening, None);
            if u.woke {
                out.push(Out::Look(crate::look::Hook::Woke));
            }
        }
        // Look (look.rs): questions about the screen. Wake word required (or the window a bare "Robin." opened);
        // ink only after the final text.
        // In the follow-up window after an action, a question about the screen counts without the wake word
        // ("Robin, open WhatsApp" … "what's the last message?"). Not while drawing: there it is about the board.
        // Not while a question runs (room talk would replace it), and it does not keep the window open.
        // In a conversation (Robin just answered), any question counts without the wake word.
        let talking = u.talking;
        let asked = t.text.contains('?');
        let follow_text = |c: &str| {
            crate::look::follow_question(c).or_else(|| talking.then(|| crate::look::conversation_question(c, asked)).flatten().filter(|c| grammar::parse(c).is_none()))
        };
        let follow_q = u.follow_ok && !u.woke && !u.wake_follow && !self.drawing && !self.look_busy
            && follow_text(&norm).is_some();
        if task.is_some() {
            // The final text is a task: a guess made on a pause is dropped.
            out.push(Out::Look(crate::look::Hook::Ask { utt: u.id, question: None, is_final: true, speech_end: t.t_speech_end }));
        }
        if (u.woke || u.wake_follow || follow_q) && !u.acted && u.cand.is_none() && board.is_none() && task.is_none() {
            let rest = wake_rest.clone().unwrap_or_else(|| norm.clone());
            let h = if follow_q && !u.woke && !u.wake_follow {
                u.follow_guess = true;
                let q = follow_text(&rest);
                (t.is_final || t.t_speech_end.is_some()).then_some(crate::look::Hook::Ask { utt: u.id, question: q, is_final: t.is_final, speech_end: t.t_speech_end })
            } else {
                crate::look::hook(u.id, &rest, t, self.drawing)
            };
            // "Never mind" on a pause: what it stops is decided on the final text.
            let busy = self.hands != crate::hands::Mode::Idle || self.guide != crate::guide::Mode::Idle || self.teach != crate::teach::Mode::Idle;
            let h = h.filter(|h| t.is_final || !busy || *h != crate::look::Hook::Clear);
            if let Some(h) = h {
                let asks = matches!(&h, crate::look::Hook::Ask { question: Some(_), is_final: true, .. });
                if h == crate::look::Hook::Clear {
                    self.follow.end_talk();
                }
                if asks || h == crate::look::Hook::Clear {
                    u.acted = true;
                    u.no_touch = follow_q;
                    if asks {
                        self.talk_chain = if follow_q { self.talk_chain + 1 } else { 0 };
                    }
                    if asks && !follow_q {
                        self.follow.answered(now); // its window goes with its answer when the user closes that
                    } else if !follow_q {
                        self.follow.touch(now);
                    }
                    self.idle_at = None;
                }
                if asks {
                    presence(&mut out, &mut self.idle_at, PresenceState::Acting, Some(crate::look::LOOKING.into()));
                }
                out.push(Out::Look(h));
            }
        }
        let said = wake_rest.clone().unwrap_or_else(|| norm.clone());
        let mut dispatch = false;
        let had_wake = wake_rest.is_some();
        let mut request: Option<String> = None;
        // A request from words not said to Robin: it must not open the follow-up window, or room talk could open apps.
        let mut talk_req = false;
        let mut restart = false;
        if u.for_robin && !u.acted {
            let cmd = wake_rest.unwrap_or(norm);
            let woke = u.woke;
            // P0 hook: a diagram command is not an app command. It runs on the final text only. While drawing,
            // "Robin, stop" alone stops it too.
            let diagram = if woke || u.wake_follow {
                crate::diagram::trigger::parse(&cmd)
                    .or_else(|| (self.drawing && stops_drawing(&cmd)).then_some(crate::diagram::DiagramCmd::Stop))
                    .or_else(|| (board == Some(BoardIntent::Clear)).then_some(crate::diagram::DiagramCmd::Clear))
            } else if self.drawing && crate::diagram::trigger::is_exit(&cmd) {
                // In the follow-up window after a command, a way out still ends the drawing.
                Some(crate::diagram::DiagramCmd::Stop)
            } else {
                None
            };
            // "Robin, restart": medium risk (it ends what Robin is doing), so the wake word is needed. Final only.
            restart = woke && t.is_final && is_restart(&cmd);
            if u.last_cmd.as_deref() != Some(cmd.as_str()) {
                // Without the wake word only low-risk commands may run, so a medium-risk one is not a candidate.
                let resolved = grammar::parse(&cmd)
                    .and_then(|p| grammar::resolve(&p, &mut self.index))
                    .filter(|_| !open_goal && !self.cut)
                    .filter(|c| woke || safety::risk_of(c.kind()) == Risk::Low)
                    .filter(|_| diagram.is_none() && board.is_none());
                // The recogniser sometimes glues a stray fragment onto the last word ("calculatorcul") and then
                // takes it back. Such a partial keeps the command already heard and its clock.
                let glued = u.cand.is_some()
                    && u.last_cmd
                        .as_deref()
                        .is_some_and(|last| cmd.len() > last.len() && cmd.starts_with(last) && !cmd[last.len()..].contains(' '));
                if glued && resolved.as_ref().is_none_or(|r| !r.is_exact()) && !t.is_final {
                    // keep u.cand, u.last_cmd, u.last_change and u.cand_se
                } else {
                    u.cand = resolved;
                    u.last_cmd = Some(cmd.clone());
                    u.last_change = now;
                    u.cand_heard = t.t_heard;
                    // The app attaches t_speech_end only while the speaker has been quiet for at least 100 ms, so
                    // one in the same message means every word of this text was already spoken: a pause after it.
                    u.cand_se = t.t_speech_end;
                    let label = u.cand.as_ref().map(|c| c.label());
                    if label != u.heard_label {
                        match &label {
                            Some(l) => presence(&mut out, &mut self.idle_at, PresenceState::Heard, Some(l.clone())),
                            None => presence(&mut out, &mut self.idle_at, PresenceState::Listening, None),
                        }
                        u.heard_label = label;
                    }
                }
            } else if u.cand_se.is_none() {
                // The text did not change and the speaker went quiet after it: that is the pause we wait for.
                u.cand_se = t.t_speech_end;
            }
            // "Robin, draw the checkout flow" outside drawing mode: open the board and draw that first.
            let first_order = (woke || u.wake_follow) && t.is_final && !self.drawing && diagram.is_none() && !u.acted;
            let first_order = if first_order { crate::diagram::trigger::first_order(&cmd) } else { None };
            let diagram = diagram.or(first_order.is_some().then_some(crate::diagram::DiagramCmd::Start { topic: None }));
            request = first_order;
            let is_diagram = diagram.is_some();
            if let (true, Some(c)) = (t.is_final, diagram) {
                u.acted = true;
                if c == crate::diagram::DiagramCmd::Clear {
                    // Ink from a question goes too.
                    out.push(Out::Look(crate::look::Hook::Clear));
                }
                out.push(Out::Diagram(c));
            }
            // Quit only on an exact app name: it loses unsaved work.
            dispatch = !restart && t.is_final && u.cand.as_ref().is_some_and(|c| c.is_exact() || !matches!(c, Resolved::QuitApp { .. }));
            // While drawing, anything else said to Robin is an instruction for the drawing ("Robin, add a box
            // called Payments", "Robin, connect Payments to Orders"). Look questions and "clear" were taken above.
            if self.drawing && t.is_final && !dispatch && !restart && !is_diagram && !u.acted && !asks_nothing(&cmd)
                && !crate::look::only_dismisses(&cmd) && !stops_by_name(&cmd)
            {
                // In the follow-up window without the wake word, only an order with a drawing verb counts.
                let addressed = woke || u.wake_follow;
                let text = if addressed {
                    Some(cmd)
                } else {
                    // "Now point at the database", right after an order.
                    talk_request(&cmd, &self.board_labels).or_else(|| points_at_shapes(&cmd, &self.board).then_some(cmd)).filter(|_| !late_talk)
                };
                if text.is_some() {
                    u.acted = true;
                    talk_req = !addressed;
                    request = text;
                }
            }
        } else if u.for_robin && u.acted && !u.no_touch {
            self.follow.touch(now);
            // The command ran on a pause ("open Notes" … "and make a new note that says milk"): the rest is a task. The
            // goal is the whole sentence, as the app may not be in front yet.
            // Anything else after "and" is not run: say so.
            let early = if t.is_final && !u.about_robin { u.early.take() } else { None };
            let more = early.and_then(|e| said.strip_prefix(&e).filter(|r| r.starts_with(' ') && goes_on(r)));
            let order = more.is_some_and(|r| !self.drawing && (self.teach == crate::teach::Mode::Idle || paused) && chained_order(r, &mut self.index));
            if order && paused {
                out.push(Out::Send(Outgoing::Card { text: LESSON_PAUSED.into(), ttl_ms: 6000, error: false }));
            } else if order {
                self.talk_chain = 0;
                self.dismissed = false;
                self.idle_at = None;
                let goal = crate::hands::raw_goal(&t.text, &said);
                out.push(Out::Hands(crate::hands::Hook::Start { utt: u.id, goal, speech_end: t.t_speech_end, trust: crate::hands::Trust::User }));
            } else if more.is_some() {
                out.push(Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false }));
            }
        } else if self.drawing && t.is_final && !u.acted {
            // Not said to Robin, while drawing. A clear way out ends the drawing ("get out of drawing mode"), and an
            // order that starts with a drawing verb is a request ("draw a circle", "let's add a box for payments").
            if crate::diagram::trigger::is_exit(&norm) {
                u.acted = true;
                out.push(Out::Diagram(crate::diagram::DiagramCmd::Stop));
            } else if let Some(text) = talk_request(&norm, &self.board_labels).filter(|_| !late_talk) {
                u.acted = true;
                talk_req = true;
                request = Some(text);
            }
        }
        if dispatch {
            self.dispatch(now, &mut out);
        }
        // Said to Robin, on the final text, and nothing else took it: a question about the screen ("Robin, read
        // the last message", "Robin, what does this say"). Not a command that named no app, not one word, not
        // fillers, not while drawing (there it went to the drawing).
        let u = self.utt.as_mut().unwrap();
        let open = t.is_final && (u.woke || u.wake_follow) && !u.acted && board.is_none() && !restart;
        let idle_for_reply = self.hands == crate::hands::Mode::Idle && self.teach == crate::teach::Mode::Idle && self.guide == crate::guide::Mode::Idle;
        if paused && task.is_some() && !(u.acted || dispatch || restart) {
            u.acted = true;
            u.for_robin = true;
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
            out.push(Out::Send(Outgoing::Card { text: LESSON_PAUSED.into(), ttl_ms: 6000, error: false }));
        } else if let (Some(goal), false) = (task, u.acted || dispatch || restart) {
            u.acted = true;
            u.for_robin = true;
            self.follow.touch(now);
            self.talk_chain = 0;
            self.idle_at = None;
            self.dismissed = false;
            // Typed while a task runs, it adds to that task ("add milk too"). So do words with the wake word that are no
            // order of their own: "Robin, make it bold" ("Robin, open Slack" is the grammar's and replaces the task).
            let named_now = had_wake || u.wake_follow;
            if self.hands != crate::hands::Mode::Idle && (self.typed || named_now && !open_goal) {
                let text = if self.typed { t.text.clone() } else { crate::hands::raw_goal(&t.text, &goal) };
                self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
                out.extend(heard(self.typed, u.id, &text, crate::ipc::HeardStage::Joined));
                if held && !had_wake {
                    out.push(Out::Hands(crate::hands::Hook::Steer { text, trust: crate::hands::Trust::Untrusted }));
                } else {
                    out.push(steer(&text));
                }
                self.close_utt(now, &mut out);
                return out;
            }
            let goal = crate::hands::raw_goal(&t.text, &goal);
            let trust = if untrusted { crate::hands::Trust::Untrusted } else { crate::hands::Trust::User };
            self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
            out.extend(heard(self.typed, u.id, &goal, crate::ipc::HeardStage::Sent));
            out.push(Out::Hands(crate::hands::Hook::Start { utt: u.id, goal, speech_end: t.t_speech_end, trust }));
        } else if open && crate::look::is_dismissal(&said) {
            // "Robin, thanks" / "Robin, stop it": clear what is on screen, take no screenshot.
            u.acted = true;
            self.dismissed = true;
            self.follow.end_talk();
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
            out.push(Out::Look(crate::look::Hook::Clear));
            if self.jobs_on && crate::jobs::stop_word(&said) {
                out.push(Out::Jobs(crate::jobs::Hook::Stopped));
            }
        } else if open && stops_by_name(&said) {
            u.acted = true;
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
            out.push(Out::Look(crate::look::Hook::Clear));
            // A job says for itself that it runs and how to cancel it.
            if self.jobs_on {
                out.push(Out::Jobs(crate::jobs::Hook::Stopped));
            } else {
                let idle = !paused && self.hands == crate::hands::Mode::Idle && self.guide == crate::guide::Mode::Idle && !self.drawing;
                out.push(Out::Send(Outgoing::Card { text: if idle { NOTHING_RUNS } else { NOT_THAT }.into(), ttl_ms: 4000, error: false }));
            }
        } else if open && !self.drawing && !asks_nothing(&said) && matches!(self.job_question, Some((_, true))) && idle_for_reply && (yes_ok || !says_yes(&said))
            && !crate::look::question_shaped(strip_lead(&said), t.text.contains('?')) && grammar::command(&said, &mut self.index).is_none() && grammar::parse(&said).is_none()
            && talk_request(&said, &[]).is_none()
        {
            // A job has just asked something, and nothing else took these words: the reply (agents.rs `open_question`).
            u.acted = true;
            self.job_question = None;
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
            out.push(Out::Agents(crate::agents::Hook::Reply(crate::hands::raw_goal(&t.text, &said))));
        } else if open && self.typed && !self.drawing && self.hands != crate::hands::Mode::Idle && !asks_only_fillers(&said)
            && !crate::look::question_shaped(&said, t.text.contains('?'))
        {
            u.acted = true;
            self.idle_at = None;
            out.push(steer(&t.text));
        } else if open && self.typed && !self.drawing && idle_for_reply && !asks_only_fillers(&said) && t.text.split_whitespace().count() >= 2
            && !crate::look::question_shaped(&said, t.text.contains('?')) && grammar::command(&said, &mut self.index).is_none()
        {
            // Typed text is surely for Robin, so what no rule knows is a task, in any language: the planner reads it.
            u.acted = true;
            self.follow.touch(now);
            self.talk_chain = 0;
            self.idle_at = None;
            self.dismissed = false;
            out.push(Out::Hands(crate::hands::Hook::Start { utt: u.id, goal: t.text.trim().to_string(), speech_end: t.t_speech_end, trust: crate::hands::Trust::User }));
        } else if open && !self.drawing
            && (crate::look::question_shaped(&said, t.text.contains('?')) || u.wake_follow || u.follow_ok || u.talking
                || crate::attention::wake_with_comma(&t.text))
            && said.split_whitespace().count() >= 2
            && grammar::command(&said, &mut self.index).is_none()
            // A drawing order outside drawing mode ("Robin, add a box") is not a question.
            && talk_request(&said, &[]).is_none()
        {
            // Said to Robin, a question or a request, and nothing else took it: a question about the screen
            // ("Robin, give me the gist of this chat"). A statement ("Robin, the meeting is at 3") shows "didn't
            // catch that" instead: no screenshot for room talk.
            u.acted = true;
            self.follow.touch(now);
            self.talk_chain = 0;
            self.idle_at = None;
            presence(&mut out, &mut self.idle_at, PresenceState::Acting, Some(crate::look::LOOKING.into()));
            out.push(Out::Look(crate::look::Hook::Ask { utt: u.id, question: Some(said), is_final: true, speech_end: t.t_speech_end }));
        }
        // A screenshot taken on a pause for a follow-up question that the final text did not confirm: drop it now.
        let u = self.utt.as_mut().unwrap();
        if t.is_final && u.follow_guess && !u.acted {
            out.push(Out::Look(crate::look::Hook::Ask { utt: u.id, question: None, is_final: true, speech_end: t.t_speech_end }));
        }
        if restart {
            let u = self.utt.as_mut().unwrap();
            u.acted = true;
            let (se, heard) = (t.t_speech_end, t.t_heard);
            self.follow.touch(now);
            self.send_action(now, "restart_app", "Robin", "Restarting Robin".into(), Ok(Action::RestartApp), se, heard, &mut out);
        }
        if let Some(text) = request {
            if !talk_req {
                self.follow.touch(now);
            }
            presence(&mut out, &mut self.idle_at, PresenceState::Heard, Some(DRAWING_REQUEST.into()));
            // "Never mind, I found it": what is on the screen goes, as after "never mind" alone.
            if crate::look::is_dismissal(&text) {
                self.dismissed = true;
                out.push(Out::Look(crate::look::Hook::Clear));
            }
            out.push(Out::DiagramRequest { text, speech_end: t.t_speech_end });
        }
        if t.is_final {
            self.close_utt(now, &mut out);
        }
        if mute && actions_in(&out) == 0 {
            out.retain(|o| !matches!(o, Out::Send(Outgoing::Presence { .. })));
        }
        out
    }

    /// Words in a language besides English (`lang`, a base code). True: this path took them. A voice transcript is always
    /// taken here: the English code never sees it (D3). Typed words are taken only when they are a short word of the chosen
    /// language, and go on to the English path otherwise.
    ///
    /// Stop, no, wait and go on work with no model. A yes counts under W1 to W8: the table says it is a yes
    /// ([`tongues::read`]), and the card, the recogniser and the settings still agree as they did when the card came up
    /// ([`Voice::spoken_yes`]). Everything else with the name is a question for Look, an app to open, or a task for Hands.
    fn on_other_language(&mut self, now: f64, t: &Transcript, lang: &str, held: bool, out: &mut Vec<Out>) -> bool {
        use crate::hands::{Hook as H, Mode as M};
        let tables = self.tables.clone();
        let Some(tab) = tables.get(lang) else {
            // W6: no table, a table that was refused, or a language nobody knows: nothing is for Robin in it.
            if self.typed {
                return false;
            }
            if let Some(u) = self.utt.as_mut() {
                u.words = t.text.split_whitespace().count();
                u.final_seen |= t.is_final;
            }
            if t.is_final {
                self.close_utt(now, out);
            }
            return true;
        };
        let window = self.utt.as_ref().is_some_and(|u| u.wake_follow);
        let mut said = tongues::read(&t.text, tab, self.typed || window);
        // A table nobody has checked has short words only: nothing is opened, asked or started from it, and no yes counts.
        if !tab.checked && matches!(said, Said::Yes { .. } | Said::Open(_) | Said::Question(_) | Said::Order(_)) {
            said = Said::NotForRobin;
        }
        let by_name = tab.is_named(&t.text);
        if held && self.held_task_blocked() {
            if let Some(h @ (H::Stop | H::Deny)) = control_hook(&said, self.hands) {
                out.push(Out::Hands(h));
            }
            self.close_utt(now, out);
            return true;
        }
        let trust = if held && !by_name { crate::hands::Trust::Untrusted } else { crate::hands::Trust::User };
        if self.typed && !matches!(said, Said::Stop | Said::No | Said::Wait | Said::GoOn | Said::Yes { .. }) {
            return false;
        }
        let u = self.utt.as_mut().unwrap();
        u.words = t.text.split_whitespace().count();
        u.final_seen |= t.is_final;
        u.woke = by_name;
        let for_robin = by_name || window || self.typed;
        if !t.is_final {
            // Only a final text acts. A partial that carries the name shows that Robin listens.
            if for_robin && !u.for_robin {
                u.for_robin = true;
                presence(out, &mut self.idle_at, PresenceState::Listening, None);
            }
            return true;
        }
        eprintln!("robind: other language lang={lang} said={} typed={}", said_kind(&said), self.typed);
        let (id, mode) = (u.id, self.hands);
        let began = t.t_speech_end.map_or(u.first, |e| e.min(u.first));
        let words = tab.words(&t.text).to_string();
        let mut acted = false;
        // A question a task asked takes the next words as its answer, with the name or without (as English does). Only a
        // stop is for the task.
        if mode == M::Asking && said != Said::Stop {
            if !words.is_empty() {
                out.push(Out::Hands(H::Answer { text: words, named: for_robin }));
                acted = true;
            }
        } else {
            match said {
                Said::NotForRobin => {}
                Said::NameOnly => {
                    // "Robin." alone: the words come in the next utterance (`close_utt` opens the window).
                    u.wake_only = !held;
                    u.for_robin = true;
                }
                Said::Stop | Said::No | Said::Wait | Said::GoOn => {
                    let quiet_ok = matches!(mode, M::Waiting | M::Paused | M::Asking);
                    match control_hook(&said, mode) {
                        Some(h) if for_robin || quiet_ok => {
                            out.push(Out::Hands(h));
                            acted = true;
                        }
                        // Said to Robin with nothing to stop: its voice and marks go, as for "Robin, stop" in English.
                        None if said == Said::Stop && for_robin && mode == M::Idle => {
                            out.push(Out::Send(Outgoing::SpeakStop));
                            out.push(Out::Look(crate::look::Hook::Clear));
                            if self.jobs_on {
                                out.push(Out::Jobs(crate::jobs::Hook::Stopped));
                            } else {
                                out.push(Out::Send(Outgoing::Card { text: NOTHING_RUNS.into(), ttl_ms: 4000, error: false }));
                            }
                            acted = true;
                        }
                        // "Robin, nein, die blaue" is more than a no: it changes the task.
                        _ => {}
                    }
                }
                Said::Yes { counts } => {
                    if mode == M::Waiting {
                        acted = true;
                        if counts {
                            let heard_ok = if self.typed {
                                tab.checked && !self.typed_pasted
                            } else {
                                self.card.as_ref().is_some_and(|c| self.voice.spoken_yes(&tables, t.lang.as_deref().unwrap_or("en"), c).is_ok())
                            };
                            let too_early = !self.typed && self.waiting_since.is_some_and(|w| began < w + CARD_SEEN_MS);
                            if heard_ok && too_early {
                                eprintln!("robind: approval begun before its card dropped utt={id}");
                            } else if heard_ok {
                                out.push(Out::Hands(H::Approve));
                            } else if !self.typed_pasted {
                                eprintln!("robind: spoken yes refused: language utt={id}");
                                out.push(Out::Send(Outgoing::Card { text: NO_SPOKEN_YES.into(), ttl_ms: 4000, error: false }));
                            }
                        }
                    }
                }
                Said::Open(app) => {
                    let free = mode == M::Idle && !self.drawing && self.teach == crate::teach::Mode::Idle && self.guide == crate::guide::Mode::Idle;
                    let p = grammar::Parsed { verb: grammar::Verb::Open, targets: vec![app], misheard: false };
                    // Only an exact app name, on the final text: a name that is almost an app goes to the model.
                    match grammar::resolve(&p, &mut self.index).filter(|r| free && r.is_exact() && matches!(r, Resolved::OpenApp { .. })) {
                        Some(r) => {
                            let u = self.utt.as_mut().unwrap();
                            u.for_robin = true;
                            u.cand = Some(r);
                            u.cand_heard = t.t_heard;
                            u.cand_se = t.t_speech_end;
                            self.dispatch(now, out);
                            acted = true;
                        }
                        None => acted = self.dispatch_model_request(now, t, mode, words, false, trust, out),
                    }
                }
                Said::Question(q) => acted = self.dispatch_model_request(now, t, mode, q, true, trust, out),
                Said::Order(o) => acted = self.dispatch_model_request(now, t, mode, o, false, trust, out),
            }
        }
        let u = self.utt.as_mut().unwrap();
        u.for_robin |= for_robin;
        if acted {
            u.acted = true;
            u.for_robin = true;
            self.idle_at = None;
        }
        self.close_utt(now, out);
        true
    }

    /// The words of an order or a question in another language, said to Robin: a question goes to Look, a task to Hands,
    /// the words of the running task to its steering. They keep the user's own spelling. False: nothing could take them
    /// (a lesson, a demo or a drawing is up: those are English by voice).
    #[expect(clippy::too_many_arguments, reason = "Dispatch uses the original transcript and the routed request separately")]
    fn dispatch_model_request(&mut self, now: f64, t: &Transcript, mode: crate::hands::Mode, words: String, question: bool, trust: crate::hands::Trust, out: &mut Vec<Out>) -> bool {
        use crate::hands::{Hook as H, Mode as M};
        if words.trim().is_empty() || self.drawing || self.teach != crate::teach::Mode::Idle || self.guide != crate::guide::Mode::Idle {
            return false;
        }
        let id = t.utterance;
        self.follow.touch(now);
        self.talk_chain = 0;
        self.dismissed = false;
        self.idle_at = None;
        match mode {
            M::Idle if question => {
                presence(out, &mut self.idle_at, PresenceState::Acting, Some(crate::look::LOOKING.into()));
                out.extend(heard(self.typed, id, &words, crate::ipc::HeardStage::Sent));
                out.push(Out::Look(crate::look::Hook::Ask { utt: id, question: Some(words), is_final: true, speech_end: t.t_speech_end }));
            }
            M::Idle => {
                self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
                out.extend(heard(self.typed, id, &words, crate::ipc::HeardStage::Sent));
                out.push(Out::Hands(H::Start { utt: id, goal: words, speech_end: t.t_speech_end, trust }));
            }
            // The task runs or waits: these words go on with it. Said to Robin, so they are the user's.
            M::Running | M::Waiting | M::Paused => {
                self.task_words_end = Some(t.t_speech_end.unwrap_or(now));
                out.extend(heard(self.typed, id, &words, crate::ipc::HeardStage::Joined));
                out.push(Out::Hands(H::Steer { text: words, trust }));
            }
            M::Asking => return false,
        }
        true
    }

    /// Eval only (`ROBIN_EVAL=1`): a final transcript, as if the user said `text` in an utterance of its own. The
    /// app's utterance numbering is left as it was.
    pub fn on_injected(&mut self, now: f64, text: &str) -> Vec<Out> {
        let mut out = Vec::new();
        self.close_utt(now, &mut out);
        let saved = self.max_utt;
        let id = saved.unwrap_or(0) + 1;
        self.cut = false;
        let t = Transcript { utterance: id, text: text.to_string(), is_final: true, t_speech_end: Some(now), t_heard: now, speaking: false, lang: None };
        out.extend(self.on_transcript(now, &t));
        self.max_utt = saved;
        self.utt = None;
        out
    }

    /// Text typed to Robin: said to it, without the wake word. A sentence of the microphone that is still open goes on as
    /// if nothing was typed. `pasted` are the parts that came from the clipboard or a drop, as `[start, end)` in
    /// characters. They are not the user's words: nothing here reads them as an order. For a running task they become
    /// words of an unknown author, unless what was typed beside them is not for that task. What else is done with them is
    /// up to the caller ([`typed_parts`]).
    pub fn on_typed(&mut self, now: f64, text: &str, pasted: &[(usize, usize)]) -> Vec<Out> {
        let (own, pasted) = typed_parts(text, pasted);
        let running = self.hands != crate::hands::Mode::Idle;
        let mut out = vec![];
        if !own.is_empty() {
            let mic = (self.utt.take(), self.max_utt.take(), self.wake_follow_until.take(), std::mem::take(&mut self.cut), self.follow.clone());
            self.typed = true;
            self.typed_pasted = !pasted.is_empty();
            self.typed_count += 1;
            let t = Transcript { utterance: TYPED_IDS + self.typed_count, text: own, is_final: true, t_speech_end: Some(now), t_heard: now, speaking: false, lang: None };
            out = self.on_transcript(now, &t);
            self.typed = false;
            self.typed_pasted = false;
            (self.utt, self.max_utt, self.wake_follow_until, self.cut, self.follow) = mic;
            // Nobody is speaking.
            out.retain(|o| !matches!(o, Out::Send(Outgoing::Presence { state: PresenceState::Listening, .. })));
        } else if !pasted.is_empty() && !running {
            out.push(Out::Send(Outgoing::Card { text: PASTED_ONLY.into(), ttl_ms: 6000, error: false }));
        }
        // What stands beside words that are not for the task (a question, a hand-off, an app to open) is not for it either.
        use crate::hands::Hook as H;
        let for_task = typed_as(&out) == TypedAs::Refused || out.iter().any(|o| matches!(o, Out::Hands(H::Steer { .. } | H::Answer { .. } | H::Approve | H::Resume)));
        if running && for_task && !pasted.is_empty() {
            out.push(Out::Hands(crate::hands::Hook::Steer { text: pasted, trust: crate::hands::Trust::Untrusted }));
        }
        out
    }

    /// Handle a complete shortcut, clear the newest arrow or explain why a reload needs a browser.
    /// Hands checks each action. Return None when another handler can take the request.
    fn quick_for(&mut self, now: f64, goal: &str, cmd: &str) -> Option<Out> {
        use crate::grammar::Instant;
        use crate::hands::{Action, Hook, Quick};
        if !self.instant_on || self.hands != crate::hands::Mode::Idle {
            return None;
        }
        let said = grammar::instant(goal)?;
        if !said.at().holds(&self.front_name) {
            // A polite or named reload has enough words to start a typed task. Keep it browser-only.
            if matches!(said, Instant::Key { keys: "cmd+r", at: grammar::Where::Browser, .. }) {
                return Some(Out::Send(Outgoing::Card { text: "Switch to a browser to reload the page.".into(), ttl_ms: 4000, error: false }));
            }
            return None;
        }
        // A link that names an app or a site the grammar knows is the grammar's, with its own pause and checks.
        if matches!(said, Instant::Url { .. }) && grammar::parse(cmd).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some() {
            return None;
        }
        let at = said.at();
        let (action, asks) = match said {
            Instant::Key { keys, asks, .. } => (Action::Key { keys: keys.into() }, asks),
            Instant::Scroll { dir, lines } => {
                self.last_scroll = Some((now, dir, lines));
                (Action::Scroll { dir: dir.into(), amount: lines, el: None }, false)
            }
            Instant::Repeat { dir, lines } => {
                let (at, last_dir, last_lines) = self.last_scroll.filter(|(at, ..)| now - at <= grammar::REPEAT_MS)?;
                let (dir, lines) = (dir.unwrap_or(last_dir), lines.unwrap_or(last_lines));
                self.last_scroll = Some((now, dir, lines));
                let _ = at;
                (Action::Scroll { dir: dir.into(), amount: lines, el: None }, false)
            }
            Instant::Url { url } => (Action::OpenUrl { url, src: crate::safety::Src::User }, false),
            Instant::ClearArrow => return Some(Out::Send(Outgoing::ClearMark { only: crate::look::MarkKind::Arrow })),
        };
        Some(Out::Hands(Hook::Quick { utt: 0, goal: goal.to_string(), speech_end: None, quick: Quick { action, at, asks } }))
    }

    fn dispatch(&mut self, now: f64, out: &mut Vec<Out>) {
        let (cand, t_heard, speech_end) = {
            let u = self.utt.as_mut().unwrap();
            u.acted = true;
            (u.cand.clone().unwrap(), u.cand_heard, u.cand_se)
        };
        self.follow.touch(now);
        let kind = cand.kind();
        if matches!(kind, "open_app" | "open_url") {
            self.opened_at = Some(now);
        }
        let target = cand.target().to_string();
        let label = cand.label();
        let built: Result<Action, String> = match &cand {
            Resolved::OpenApp { path, .. } => Ok(Action::OpenApp { path: path.to_string_lossy().into_owned() }),
            Resolved::QuitApp { path, .. } => self
                .index
                .bundle_id(path)
                .map(|bundle_id| Action::QuitApp { bundle_id })
                .ok_or_else(|| "no bundle id".to_string()),
            Resolved::OpenUrl { url, .. } => Ok(Action::OpenUrl { url: url.clone() }),
        };
        self.send_action(now, kind, &target, label, built, speech_end, t_heard, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_action(&mut self, now: f64, kind: &'static str, target: &str, label: String, built: Result<Action, String>, speech_end: Option<f64>, t_heard: f64, out: &mut Vec<Out>) {
        let target = target.to_string();
        match safety::permit(kind).and(built) {
            Ok(action) => {
                self.next_id += 1;
                let id = format!("a{}", self.next_id);
                presence(out, &mut self.idle_at, PresenceState::Acting, Some(label));
                out.push(Out::Send(Outgoing::Action { id: id.clone(), action }));
                let utt = self.utt.as_ref().map_or(0, |u| u.id);
                self.pending.insert(id, Pending { utt, kind, target, speech_end, t_heard, t_dispatch: now });
            }
            Err(e) => {
                let tm = Timing { speech_end, heard: Some(t_heard), dispatch: Some(now), done: None };
                out.push(Out::Audit(audit::action(now, kind, &target, false, Some(&e), &tm)));
                presence(out, &mut self.idle_at, PresenceState::Error, Some(format!("Can't {}", label.to_lowercase())));
                self.idle_at = Some(now + IDLE_MS);
            }
        }
    }

    pub fn on_action_result(&mut self, now: f64, id: &str, ok: bool, error: Option<&str>, t_done: f64) -> Vec<Out> {
        let mut out = Vec::new();
        let Some(p) = self.pending.remove(id) else { return out };
        let utt = p.utt;
        let closed = self.utt.as_ref().is_none_or(|u| u.id != utt || u.closed);
        let label = failure_label(&p, error);
        self.finished.push((p, ok, if ok { None } else { Some(error.unwrap_or("failed").to_string()) }, t_done));
        if closed {
            self.flush_finished(now, Some(utt), &mut out);
        }
        if !ok {
            presence(&mut out, &mut self.idle_at, PresenceState::Error, Some(label));
            self.idle_at = Some(now + ERROR_MS);
        } else if self.hands != crate::hands::Mode::Running {
            // A task that runs now ("open Notes and make a new note") keeps its own label.
            presence(&mut out, &mut self.idle_at, PresenceState::Done, None);
            self.idle_at = Some(now + IDLE_MS);
        }
        out
    }

    /// A partial text may run on its own only when it is clearly a finished command: an exact app or site, a
    /// low-risk open, the speaker paused after it, and it stood unchanged for STABLE_MS.
    fn partial_ready(u: &Utt, now: f64) -> bool {
        u.for_robin
            && u.woke
            && !u.acted
            && !u.closed
            && u.cand_se.is_some()
            && u.cand.as_ref().is_some_and(|c| c.is_exact() && matches!(c.kind(), "open_app" | "open_url"))
            && now + EPS >= u.last_change + STABLE_MS
    }

    pub fn tick(&mut self, now: f64) -> Vec<Out> {
        let mut out = Vec::new();
        if self.utt.as_ref().is_some_and(|u| Self::partial_ready(u, now)) {
            self.dispatch(now, &mut out);
            if let Some(u) = self.utt.as_mut() {
                u.early = u.last_cmd.clone();
            }
        }
        self.flush_finished(now, None, &mut out);
        if self.idle_at.is_some_and(|t| now + EPS >= t) {
            presence(&mut out, &mut self.idle_at, PresenceState::Idle, None);
        }
        let expired: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| now + EPS >= p.t_dispatch + PENDING_TIMEOUT_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for id in expired {
            out.extend(self.fail_pending(now, &id, "timeout"));
        }
        out
    }

    fn fail_pending(&mut self, now: f64, id: &str, why: &str) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(p) = self.pending.remove(id) {
            let tm = Timing { speech_end: p.speech_end, heard: Some(p.t_heard), dispatch: Some(p.t_dispatch), done: None };
            out.push(Out::Audit(audit::action(now, p.kind, &p.target, false, Some(why), &tm)));
            presence(&mut out, &mut self.idle_at, PresenceState::Error, Some(failure_label(&p, Some(why))));
            self.idle_at = Some(now + ERROR_MS);
        }
        out
    }

    /// Records every unfinished action as failed (`why`) and writes every waiting audit record.
    fn drain(&mut self, now: f64, why: &str) -> Vec<Out> {
        let ids: Vec<String> = self.pending.keys().cloned().collect();
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.fail_pending(now, &id, why));
        }
        audit_finished(now, std::mem::take(&mut self.finished), &mut out);
        out
    }

    /// Robin finished saying `text` (`spoke`): a final repeating it within 3 s is its echo, not the user.
    pub fn spoke(&mut self, now: f64, text: &str) {
        self.spoken = Some((word_pairs(text), now));
    }

    /// A spoken answer ended: the follow-up window ("and the other one?") runs from now, unless three answers in a row
    /// came without the wake word (`set_look_busy`).
    pub fn answer_spoken(&mut self, now: f64) {
        if self.talk_chain < 3 {
            self.follow.answered(now);
        }
    }

    /// The user closed (Esc) the newest answer: no conversation follows it.
    pub fn answer_closed(&mut self) {
        self.follow.close_answer();
    }

    fn remember_echo(&mut self, utt: i64) {
        if !self.echo_utts.contains(&utt) {
            self.echo_utts.push(utt);
            if self.echo_utts.len() > ECHO_KEEP {
                self.echo_utts.remove(0);
            }
        }
    }

    /// The speaker went quiet more than 300 ms after Robin's last speech ended.
    fn spoke_before(&self, speech_end: Option<f64>) -> bool {
        matches!((&self.spoken, speech_end), (Some((_, at)), Some(e)) if e > at + 300.0)
    }

    /// Whether `t` is Robin's own voice (nothing but the engine's wake-word controls may hear it: not ambient help,
    /// the monitor or the drawing) or the user's. A final of an utterance that began while Robin spoke is the user's
    /// when it carries the wake word (Robin's voice never says it), is no control and has none of the speech mixed in
    /// after the name, or when 3 words or more are left after its leading echo (the word pairs of the last speech).
    pub fn heard(&self, now: f64, t: &Transcript) -> Heard {
        if self.typed {
            return Heard::User(t.clone());
        }
        if t.speaking {
            return Heard::Own;
        }
        if self.echo_utts.contains(&t.utterance) {
            if !t.is_final {
                return Heard::Own;
            }
            if let (Some(rest), Some(wake)) = (find_wake(&t.text), crate::attention::from_wake(&t.text)) {
                return match speaking_control(&rest, self.teach, self.tour, self.hands) {
                    Some(_) => Heard::Own,
                    None if self.quotes_speech(&rest) => Heard::Own,
                    None => Heard::User(Transcript { text: wake.to_string(), ..t.clone() }),
                };
            }
            return match self.after_echo(&t.text).filter(|rest| !self.is_echo(now, rest)) {
                Some(rest) => Heard::User(Transcript { text: rest, ..t.clone() }),
                None => Heard::Own,
            };
        }
        if t.is_final && self.is_echo(now, &t.text) {
            return Heard::Own;
        }
        Heard::User(t.clone())
    }

    /// 3 words in a row of the last speech are in `text`: its echo may be mixed in. Two are too common ("the page").
    fn quotes_speech(&self, text: &str) -> bool {
        let Some((said, _)) = &self.spoken else { return false };
        word_pairs(text).windows(2).any(|p| said.contains(&p[0]) && said.contains(&p[1]))
    }

    /// The words left after the leading run of the last speech's word pairs, when 3 or more.
    fn after_echo(&self, text: &str) -> Option<String> {
        let said = &self.spoken.as_ref()?.0;
        let words: Vec<&str> = text.split_whitespace().collect();
        let norm: Vec<String> = words.iter().map(|w| normalize(w)).collect();
        let mut k = 0;
        while k + 1 < words.len() && said.contains(&(norm[k].clone(), norm[k + 1].clone())) {
            k += 1;
        }
        let rest = if k == 0 { &words[..] } else { &words[k + 1..] };
        (rest.len() >= 3).then(|| rest.join(" "))
    }

    /// At least 3 words, most of whose word pairs are in the speech that ended up to 3 s ago. A wake word is never
    /// an echo (speech never says it).
    fn is_echo(&self, now: f64, text: &str) -> bool {
        let Some((said, at)) = &self.spoken else { return false };
        if now - at > ECHO_MS || find_wake(text).is_some() {
            return false;
        }
        let pairs = word_pairs(text);
        if pairs.len() < 2 {
            return false;
        }
        let hits = pairs.iter().filter(|p| said.contains(p)).count();
        hits as f64 >= ECHO_SHARE * pairs.len() as f64
    }

    /// The words after the name, when it is said to Robin.
    fn named(&self, text: &str) -> Option<String> {
        if self.typed {
            return find_wake(text).or_else(|| Some(normalize(text)));
        }
        find_wake(text).filter(|_| !(self.drawing && about_person(text)))
    }

    /// What decides where an utterance is cut (diagram/split.rs).
    pub fn view(&self, now: f64) -> View {
        let ran = self.utt.as_ref().filter(|u| u.early.is_some() && !u.closed).map(|u| u.id);
        View { ran, drawing: self.drawing, follow: self.follow.is_open(now), window: self.wake_follow_until.is_some_and(|t| now <= t), names: self.board.clone() }
    }

    /// A part of an utterance: what comes of it, and the words for the drawing, the monitor and ambient help with whether
    /// they were said to Robin. `None`: Robin's own voice. A piece cut out of a longer utterance does only what
    /// `takes_part` allows: "yes" in the middle of an explanation is no approval.
    pub fn hear(&mut self, now: f64, p: &Part) -> (Vec<Out>, Option<(Transcript, bool)>) {
        let heard = self.heard(now, &p.t);
        self.cut = p.cut;
        let refused = p.cut && p.t.is_final && matches!(heard, Heard::User(_)) && self.part_use(now, &p.t) == PartUse::No;
        let outs = if refused {
            // Heard, but not as the end of anything: nothing in it runs.
            let mut out = self.on_transcript(now, &Transcript { is_final: false, t_speech_end: None, ..p.t.clone() });
            let to_robin = self.utt.as_ref().is_some_and(|u| (u.woke || u.wake_follow) && !u.acted);
            self.close_utt(now, &mut out);
            let cmd = self.named(&p.t.text).unwrap_or_else(|| normalize(&p.t.text));
            if to_robin && !asks_nothing(&cmd) && !crate::look::only_dismisses(&cmd) {
                out.push(Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false }));
            }
            out
        } else {
            self.on_transcript(now, &p.t)
        };
        // "… Robin, open Notes" after talk: the talk may go on, so nothing opens on a pause. It opens at the end.
        let after_talk = self.drawing && !p.t.is_final && crate::attention::split_wake(&p.t.text).is_some_and(|(pre, _)| !pre.is_empty());
        if let Some(u) = self.utt.as_mut().filter(|_| after_talk) {
            u.cand_se = None;
        }
        let (mut outs, dropped): (Vec<Out>, Vec<Out>) = outs.into_iter().partition(|o| !p.cut || part_may(o));
        if !dropped.is_empty() && self.addressed(p.t.utterance) {
            outs.push(Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false }));
        }
        let Heard::User(t) = heard else { return (outs, None) };
        let robin = self.addressed(t.utterance);
        (outs, Some((t, robin)))
    }

    fn held_task_blocked(&self) -> bool {
        use crate::hands::Mode;
        matches!(self.hands, Mode::Waiting | Mode::Asking | Mode::Paused)
    }

    /// A validated whole final shares speech routing without leaving any attention for room talk.
    pub fn hear_held(&mut self, now: f64, p: &Part) -> (Vec<Out>, Option<(Transcript, bool)>) {
        let t = &p.t;
        if self.max_utt.is_some_and(|id| t.utterance <= id) {
            return (vec![], None);
        }
        if !matches!(self.heard(now, t), Heard::User(_)) {
            self.max_utt = Some(t.utterance);
            return (vec![], None);
        }
        self.cut = false;
        let follow = self.follow.clone();
        let wake = self.wake_follow_until;
        let opened = self.opened_at;
        let task_end = self.task_words_end;
        let outs = self.process_transcript(now, t, true);
        self.follow = follow;
        if outs.iter().any(|o| matches!(o, Out::Look(crate::look::Hook::Clear))) {
            self.follow.end_talk();
        }
        self.wake_follow_until = wake;
        self.opened_at = opened;
        if self.task_words_end != task_end {
            self.task_words_end = None;
        }
        let addressed = self.addressed(t.utterance);
        self.utt = None;
        let heard = (!self.held_task_blocked()).then(|| (t.clone(), addressed));
        (outs, heard)
    }

    /// Whether a piece cut out of a longer utterance may act: orders for the drawing, questions about the screen, quiet
    /// and help. Not an answer to a task or a lesson, and nothing that opens, quits, sends or starts anything else.
    pub fn takes_part(&mut self, now: f64, t: &Transcript) -> bool {
        self.part_use(now, t) == PartUse::Order
    }

    fn part_use(&mut self, now: f64, t: &Transcript) -> PartUse {
        if self.is_order(now, t) {
            return PartUse::Order;
        }
        // "Robin, we're missing a cache. Then a worker …": no order Robin knows, and nothing else either. It goes to the
        // drawing's model, as it does when nothing follows it.
        let Some(cmd) = self.named(&t.text).filter(|_| self.drawing && !self.tour) else { return PartUse::No };
        let teaching = matches!(self.teach, crate::teach::Mode::Waiting | crate::teach::Mode::Thinking);
        let taken = self.hands == crate::hands::Mode::Asking || teaching || crate::hands::reply(&cmd, self.hands).is_some();
        if taken || self.asks_elsewhere(&cmd) { PartUse::No } else { PartUse::Words }
    }

    fn is_order(&mut self, now: f64, t: &Transcript) -> bool {
        use crate::diagram::{trigger, DiagramCmd};
        let named = self.named(&t.text);
        let (window, follow) = match self.utt.as_ref().filter(|u| u.id == t.utterance) {
            Some(u) => (u.wake_follow, u.follow_ok),
            None => (self.wake_follow_until.is_some_and(|t| now <= t), false),
        };
        let to_robin = named.is_some() || window;
        let by_name = named.is_some();
        let cmd = named.unwrap_or_else(|| normalize(&t.text));
        let stop = self.drawing && matches!(trigger::parse(&cmd), Some(DiagramCmd::Stop));
        let answering = matches!(self.teach, crate::teach::Mode::Waiting | crate::teach::Mode::Thinking);
        let reply = crate::hands::reply(&cmd, self.hands);
        if self.hands == crate::hands::Mode::Asking || answering && !(stop && to_robin) {
            return false;
        }
        if !to_robin {
            return self.drawing && reply.is_none()
                && (trigger::is_exit(&cmd) || talk_request(&cmd, &self.board_labels).is_some()
                    || (follow || self.follow.is_open(now)) && points_at_shapes(&cmd, &self.board));
        }
        if let Some(r) = reply {
            return r == crate::hands::Hook::Stop;
        }
        if self.tour || self.starts_something(&cmd) {
            return false;
        }
        if cmd.is_empty() || matches!(trigger::parse(&cmd), Some(DiagramCmd::Start { .. })) {
            return true;
        }
        if !self.drawing {
            return trigger::first_order(&cmd).is_some();
        }
        // After a bare "Robin." any words are a request for the drawing, as they are when nothing follows them.
        !by_name || stop || stops_drawing(&cmd) || board_intent(&cmd, &self.board, &self.board_labels).is_some() || talk_request(&cmd, &self.board_labels).is_some()
            || about_drawing(&cmd) || point::misheard(&cmd, &self.board).is_some() || crate::look::question(&cmd).is_some() || crate::look::question_shaped(&cmd, t.text.contains('?'))
            || voice_cmd(&cmd).is_some() || is_help(&cmd) || crate::look::only_dismisses(&cmd)
    }

    /// `cmd`, or what follows its thank-you ("never mind, restart"), opens, quits, restarts or cancels something, starts a
    /// lesson, or asks for one of the user's documents, projects or lessons.
    fn starts_something(&mut self, cmd: &str) -> bool {
        use crate::teach;
        [Some(cmd.to_string()), crate::look::after_dismissal(cmd)].into_iter().flatten().any(|c| {
            is_restart(strip_lead(&c)) || crate::jobs::hook(&c).is_some_and(|_| self.jobs_on || c.contains("job")) || crate::agents::doc_ask(&c).is_some()
                || teach::start(&c).is_some() || teach::is_review(&c) || teach::forget(&c).is_some()
                || teach::how_does(&c).is_some_and(|n| self.projects.iter().any(|p| p.replace(' ', "") == n.replace(' ', "")))
                || grammar::parse(&c).and_then(|p| grammar::resolve(&p, &mut self.index)).is_some()
        })
    }

    /// Said to Robin in the middle of talk, and plainly not for the drawing: a command Robin knows ("open Notes", "please
    /// restart"), or an approval of the task that waits for one. What may be either goes to the drawing's model, which
    /// tells "email the summary to the team" from "save the order to the database" (`Op::Elsewhere`).
    fn asks_elsewhere(&mut self, cmd: &str) -> bool {
        const YES: &[&str] = &["yes", "yeah", "yep", "approve", "approved", "send"];
        let waits = self.hands == crate::hands::Mode::Waiting;
        let first = |c: &str| strip_lead(c).split_whitespace().next().is_some_and(|f| YES.contains(&f));
        self.starts_something(cmd) || waits && (first(cmd) || crate::look::after_dismissal(cmd).is_some_and(|c| first(&c)))
    }

    /// The app connection went away: unfinished actions are recorded as failed.
    pub fn on_disconnect(&mut self, now: f64) -> Vec<Out> {
        let out = self.drain(now, "disconnected");
        self.voice.reset();
        self.utt = None;
        self.max_utt = None; // a new app session numbers its utterances from the start
        self.echo_utts.clear();
        self.idle_at = None;
        out
    }

    pub fn on_shutdown(&mut self, now: f64) -> Vec<Out> {
        self.drain(now, "shutdown")
    }

    pub fn next_deadline(&self) -> Option<f64> {
        let mut d: Option<f64> = None;
        let mut min = |x: f64| d = Some(d.map_or(x, |c: f64| c.min(x)));
        if let Some(u) = &self.utt {
            // Only the clock is missing: every other condition for acting on a partial already holds.
            if Self::partial_ready(u, f64::INFINITY) {
                min(u.last_change + STABLE_MS);
            }
        }
        if let Some(t) = self.idle_at {
            min(t);
        }
        for p in self.pending.values() {
            min(p.t_dispatch + PENDING_TIMEOUT_MS);
        }
        for (_, _, _, t_done) in &self.finished {
            min(t_done + FINISH_WAIT_MS);
        }
        d
    }
}

/// A request for quiet, in normalised words: spoken answers off, and a tour's own mute.
pub fn is_quiet(cmd: &str) -> bool {
    let c = cmd.strip_suffix(" please").unwrap_or(cmd);
    stop_talking(c) || matches!(c, "quiet" | "be quiet" | "shush" | "silence" | "mute" | "dont talk" | "no voice" | "voice off")
}

/// Over Robin's own speech these end that speech and mute nothing.
fn stop_talking(cmd: &str) -> bool {
    matches!(cmd.strip_suffix(" please").unwrap_or(cmd), "stop talking" | "shut up")
}

/// What follows the wake word to turn spoken answers off (false) or on (true).
pub fn voice_cmd(rest: &str) -> Option<bool> {
    match normalize(rest).as_str() {
        c if is_quiet(c) => Some(false),
        "speak" | "talk" | "unmute" | "speak up" | "talk to me" | "you can talk" | "voice on" | "speak again" | "talk again" => {
            Some(true)
        }
        _ => None,
    }
}

/// The presence label for an action that failed: what did not happen, never the raw code.
fn failure_label(p: &Pending, error: Option<&str>) -> String {
    match p.kind {
        "quit_app" if error == Some("not running") => format!("{} isn\u{2019}t open", p.target),
        "quit_app" => format!("Couldn\u{2019}t quit {}", p.target),
        "restart_app" => format!("Couldn\u{2019}t restart {}", p.target),
        _ => format!("Couldn\u{2019}t open {}", p.target),
    }
}

/// What a piece cut out of a longer utterance is good for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PartUse {
    /// It acts now, also on a pause.
    Order,
    /// Words to Robin that only the drawing's model can place.
    Words,
    No,
}

/// What a piece cut out of a longer utterance may cause, whatever `takes_part` let through. Anything not named here, also
/// what is added to `Out` later, is dropped.
fn part_may(o: &Out) -> bool {
    match o {
        Out::Send(m) => matches!(
            m,
            Outgoing::Presence { .. } | Outgoing::Card { .. } | Outgoing::ClearInk | Outgoing::DismissChoice { .. } | Outgoing::SpeakStop
        ),
        Out::Audit(_) | Out::Look(_) | Out::Diagram(_) | Out::DiagramRequest { .. } | Out::Voice(_) => true,
        // What stops something.
        Out::Hands(h) => *h == crate::hands::Hook::Stop,
        Out::Teach(h) => *h == crate::teach::Hook::Stop,
        Out::Guide(h) => *h == crate::guide::Hook::Stop,
        Out::Jobs(h) => *h == crate::jobs::Hook::Stopped,
        _ => false,
    }
}

/// Said to Robin while drawing: ends the drawing. "Never mind" and "forget it" only clear the ink.
fn stops_drawing(cmd: &str) -> bool {
    crate::hands::only_says(cmd, &["stop", "stop it", "stop that", "cancel", "cancel that", "cancel it", "thats enough", "abort"])
}

/// Said with the wake word while Robin speaks: "stop" and "quiet" stop the speech ("quiet" mutes the tour), "pause",
/// "skip" and "next" also stop it and act on the lesson. "Stop" and "cancel" also stop a running task, or refuse the
/// OK it waits for, and "wait" pauses it. The lesson's other controls count by name ("stop the tour"). Anything else: None.
fn speaking_control(rest: &str, mode: crate::teach::Mode, tour: bool, hands: crate::hands::Mode) -> Option<Vec<Out>> {
    use crate::hands::Hook as HH;
    use crate::teach::{Hook as TH, Mode as TM, Nav};
    let lesson = mode != TM::Idle;
    let cmd = normalize(rest);
    if stop_talking(&cmd) {
        return Some(vec![Out::Send(Outgoing::SpeakStop)]);
    }
    // Outside a tour "quiet" mutes spoken answers.
    if !tour && voice_cmd(&cmd) == Some(false) {
        return Some(vec![Out::Send(Outgoing::SpeakStop), Out::Voice(false)]);
    }
    let task = crate::hands::reply(&cmd, hands).filter(|h| matches!(h, HH::Stop | HH::Deny) || *h == HH::Pause && !lesson);
    if task.is_some() || crate::hands::is_stop(&cmd) {
        return Some(std::iter::once(Out::Send(Outgoing::SpeakStop)).chain(task.map(Out::Hands)).collect());
    }
    let then = match cmd.as_str() {
        // "Robin, thanks": enough said.
        c if crate::look::is_dismissal(c) => None,
        c if is_quiet(c) => tour.then_some(TH::Nav(Nav::Quiet)),
        "pause" | "pause the lesson" => lesson.then_some(TH::Pause),
        "skip" | "skip this" | "skip it" => lesson.then_some(TH::Skip),
        "next" | "next part" => (lesson && tour).then_some(TH::Nav(Nav::Next)).or(lesson.then_some(TH::Skip)),
        c => Some(crate::teach::control(c, false, mode).or_else(|| crate::teach::tour_control(c, true).filter(|_| tour))?),
    };
    Some(std::iter::once(Out::Send(Outgoing::SpeakStop)).chain(then.map(Out::Teach)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppEntry;

    fn eng() -> Engine {
        Engine::new(AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
        ]))
    }

    fn eng2() -> Engine {
        Engine::new(AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
            AppEntry::new("/System/Applications/Photos.app".into(), Some("com.apple.Photos")),
            AppEntry::new("/System/Applications/Photo Booth.app".into(), Some("com.apple.PhotoBooth")),
            AppEntry::new("/Applications/Google Chrome.app".into(), Some("com.google.Chrome")),
        ]))
    }

    fn tr(u: i64, text: &str, fin: bool, se: Option<f64>, heard: f64) -> Transcript {
        Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: heard, speaking: false, lang: None }
    }

    #[test]
    fn held_transcript_uses_spoken_rules_without_leaving_attention() {
        use crate::hands::{Hook, Mode, Trust};
        let mut e = eng2();
        e.set_front_app(Some("Safari"));
        let held = |id, text, now| Part { t: tr(id, text, true, Some(now - 100.0), now), cut: false, goes_on: false };

        let (outs, words) = e.hear_held(1000.0, &held(1, "New tab", 1000.0));
        assert!(matches!(hands_hooks(&outs).as_slice(), [Hook::Quick { goal, speech_end: Some(900.0), .. }] if goal == "New tab"));
        assert_eq!(words.map(|(t, addressed)| (t.text, addressed)), Some(("New tab".into(), true)));
        assert!(hands_hooks(&e.on_transcript(1100.0, &tr(2, "New tab", true, Some(1000.0), 1100.0))).is_empty());

        let (outs, _) = e.hear_held(1200.0, &held(3, "Write a short message", 1200.0));
        assert!(matches!(hands_hooks(&outs).as_slice(), [Hook::Start { goal, trust: Trust::Untrusted, .. }] if goal == "Write a short message"));
        let (outs, _) = e.hear_held(1300.0, &held(4, "quit Notes", 1300.0));
        assert!(actions(&outs).is_empty());

        e.spoke(1400.0, "please open Wikipedia");
        let (outs, heard) = e.hear_held(1500.0, &held(5, "please open Wikipedia", 1500.0));
        assert!(outs.is_empty() && heard.is_none());

        let mut foreign = held(6, "open Wikipedia", 5000.0);
        foreign.t.lang = Some("zz-ZZ".into());
        let (outs, _) = e.hear_held(5000.0, &foreign);
        assert!(actions(&outs).is_empty());

        e.on_speech("en-US", "en-US");
        e.set_hands(5000.0, Mode::Waiting);
        let (outs, _) = e.hear_held(6000.0, &held(7, "Robin, yes", 6000.0));
        assert!(hands_hooks(&outs).is_empty());
        let normal = e.on_transcript(6100.0, &tr(8, "yes", true, Some(6000.0), 6100.0));
        assert_eq!(hands_hooks(&normal), [&Hook::Approve]);

        e.set_hands(6200.0, Mode::Paused);
        let (outs, _) = e.hear_held(6300.0, &held(9, "open Wikipedia", 6300.0));
        assert!(actions(&outs).is_empty() && hands_hooks(&outs).is_empty());
        let (outs, _) = e.hear_held(6400.0, &held(10, "stop", 6400.0));
        assert_eq!(hands_hooks(&outs), [&Hook::Stop]);
    }

    fn names(shapes: &[&str]) -> Names {
        Names { shapes: shapes.iter().map(|s| s.to_string()).collect(), others: vec![] }
    }

    fn actions(o: &[Out]) -> Vec<&Outgoing> {
        o.iter()
            .filter_map(|x| match x {
                Out::Send(a @ Outgoing::Action { .. }) => Some(a),
                _ => None,
            })
            .collect()
    }

    fn states(o: &[Out]) -> Vec<PresenceState> {
        o.iter()
            .filter_map(|x| match x {
                Out::Send(Outgoing::Presence { state, .. }) => Some(*state),
                _ => None,
            })
            .collect()
    }

    fn audits(o: &[Out]) -> Vec<&Value> {
        o.iter().filter_map(|x| if let Out::Audit(v) = x { Some(v) } else { None }).collect()
    }

    fn open_path(o: &Outgoing) -> String {
        match o {
            Outgoing::Action { action: Action::OpenApp { path }, .. } => path.clone(),
            x => panic!("{x:?}"),
        }
    }

    fn action_id(o: &[Out]) -> String {
        match actions(o)[0] {
            Outgoing::Action { id, .. } => id.clone(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn final_dispatches_immediately() {
        let mut e = eng();
        let o = e.on_transcript(1000.0, &tr(1, "Robin, open Calculator.", true, Some(990.0), 1000.0));
        let a = actions(&o);
        assert_eq!(a.len(), 1);
        assert!(open_path(a[0]).ends_with("Calculator.app"));
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Heard, PresenceState::Acting]);
    }

    #[test]
    fn stability_timer() {
        let mut e = eng();
        let o = e.on_transcript(1000.0, &tr(1, "Robin open", false, None, 1000.0));
        assert!(actions(&o).is_empty());
        assert_eq!(e.next_deadline(), None);
        let o = e.on_transcript(1100.0, &tr(1, "Robin open Calculator", false, None, 1100.0));
        assert!(actions(&o).is_empty());
        // no pause heard yet: no partial action, no deadline
        assert_eq!(e.next_deadline(), None);
        assert!(actions(&e.tick(5000.0)).is_empty());
        e.on_transcript(1150.0, &tr(1, "Robin open Calculator", false, Some(1140.0), 1150.0));
        assert_eq!(e.next_deadline(), Some(1100.0 + STABLE_MS));
        assert!(actions(&e.tick(1100.0 + STABLE_MS - 10.0)).is_empty());
        // unchanged repeat does not reset the timer
        e.on_transcript(1200.0, &tr(1, "Robin, open Calculator", false, Some(1140.0), 1200.0));
        assert_eq!(e.next_deadline(), Some(1100.0 + STABLE_MS));
        let o = e.tick(1100.0 + STABLE_MS);
        assert_eq!(actions(&o).len(), 1);
        assert_eq!(e.next_deadline().map(|d| d > 1300.0), Some(true)); // pending timeout only
    }

    #[test]
    fn text_change_resets_timer_and_one_per_utterance() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "Robin open Notes", false, None, 1000.0));
        e.on_transcript(1150.0, &tr(1, "Robin open Notes please", false, None, 1150.0));
        e.on_transcript(1200.0, &tr(1, "Robin open Notes please", false, Some(1190.0), 1200.0));
        assert!(actions(&e.tick(1150.0 + STABLE_MS - 10.0)).is_empty());
        assert_eq!(actions(&e.tick(1150.0 + STABLE_MS)).len(), 1);
        let o = e.on_transcript(1400.0, &tr(1, "Robin open Notes please", true, Some(1390.0), 1400.0));
        assert!(actions(&o).is_empty());
        assert!(actions(&e.tick(5000.0)).is_empty());
    }

    #[test]
    fn partial_losing_match_goes_back_to_listening() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open notes", false, None, 0.0));
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Heard]);
        let o = e.on_transcript(50.0, &tr(1, "robin open notes and photos", false, None, 50.0));
        assert_eq!(states(&o), vec![PresenceState::Listening]);
        assert_eq!(e.next_deadline(), None);
    }

    #[test]
    fn glued_fragment_keeps_the_command_and_its_clock() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open notes", false, None, 0.0));
        e.on_transcript(100.0, &tr(1, "robin open notes", false, Some(90.0), 100.0));
        let o = e.on_transcript(150.0, &tr(1, "robin open notesx", false, None, 150.0));
        assert!(states(&o).is_empty());
        assert_eq!(actions(&e.tick(200.0)).len(), 1);
    }

    #[test]
    fn glued_text_that_resolves_replaces_the_candidate() {
        let mut e = eng2();
        let o = e.on_transcript(0.0, &tr(1, "robin open photo", false, None, 0.0));
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Heard]); // Photo Booth, loose
        let o = e.on_transcript(100.0, &tr(1, "robin open photos", false, None, 100.0));
        assert_eq!(states(&o), vec![PresenceState::Heard]); // now Photos
        e.on_transcript(150.0, &tr(1, "robin open photos", false, Some(140.0), 150.0));
        let o = e.tick(300.0);
        assert!(open_path(actions(&o)[0]).ends_with("/Photos.app"));
    }

    #[test]
    fn final_after_glued_partial_opens_photos() {
        let mut e = eng2();
        e.on_transcript(0.0, &tr(1, "robin open photo", false, None, 0.0));
        e.on_transcript(100.0, &tr(1, "robin open photos", false, None, 100.0));
        let o = e.on_transcript(200.0, &tr(1, "Robin, open Photos.", true, Some(190.0), 200.0));
        assert!(open_path(actions(&o)[0]).ends_with("/Photos.app"));
    }

    #[test]
    fn glued_final_that_resolves_to_nothing_does_not_act() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open notes", false, None, 0.0));
        let o = e.on_transcript(50.0, &tr(1, "Robin, open notesxyz.", true, Some(40.0), 50.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn wake_word_after_room_talk_in_one_utterance() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "By the way. Okay, Robin, open Notes.", false, Some(0.0), 0.0));
        e.on_transcript(50.0, &tr(1, "By the way. Okay, Robin, open Notes.", false, Some(40.0), 50.0));
        assert_eq!(actions(&e.tick(200.0)).len(), 1);
    }

    #[test]
    fn wake_word_in_the_middle_is_ignored() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Okay. Robin said open Notes. Later.", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert!(states(&o).is_empty());
    }

    #[test]
    fn no_wake_word_is_ignored_and_counted() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "open calculator", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert!(states(&o).is_empty());
        match &o[..] {
            [Out::Audit(v)] => {
                assert_eq!(v["kind"], "ignored");
                assert_eq!(v["words"], 2);
            }
            x => panic!("{x:?}"),
        }
        // never counted twice
        assert!(e.on_transcript(10.0, &tr(2, "hello", false, None, 10.0)).is_empty());
    }

    #[test]
    fn follow_up_window() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "robin open calculator", true, Some(990.0), 1000.0));
        let o = e.on_transcript(5000.0, &tr(2, "open notes", true, Some(4990.0), 5000.0));
        assert_eq!(actions(&o).len(), 1);
        // window renews from the follow-up command
        let o = e.on_transcript(12_000.0, &tr(3, "open calculator", true, Some(11_990.0), 12_000.0));
        assert_eq!(actions(&o).len(), 1);
        let o = e.on_transcript(21_000.0, &tr(4, "open calculator", true, Some(20_990.0), 21_000.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn follow_up_only_decided_at_utterance_start() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        // utterance starts after the window closed, keeps going into where it would have been open
        e.on_transcript(9000.0, &tr(2, "open", false, None, 9000.0));
        let o = e.on_transcript(9100.0, &tr(2, "open notes", true, None, 9100.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn follow_up_never_acts_on_a_partial() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "robin open calculator", true, None, 1000.0));
        e.on_transcript(3000.0, &tr(2, "open notes", false, None, 3000.0));
        e.on_transcript(3100.0, &tr(2, "open notes", false, Some(3090.0), 3100.0));
        assert!(actions(&e.tick(4000.0)).is_empty());
        assert!(e.next_deadline().is_none_or(|d| d > 4000.0)); // only the first action's pending timeout
    }

    #[test]
    fn follow_up_room_talk_cannot_quit_an_app() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "robin open notes", true, None, 1000.0));
        let o = e.on_transcript(4000.0, &tr(2, "close the notes", true, Some(3990.0), 4000.0));
        assert!(actions(&o).is_empty());
        assert!(!states(&o).contains(&PresenceState::Heard));
        // with the wake word in that utterance it does quit
        let o = e.on_transcript(5000.0, &tr(3, "Robin, close the notes", true, Some(4990.0), 5000.0));
        assert_eq!(actions(&o).len(), 1);
    }

    #[test]
    fn wake_word_alone_opens_the_follow_up_window() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "Robin.", false, None, 1000.0));
        e.on_transcript(1300.0, &tr(1, "Robin.", true, Some(1290.0), 1300.0));
        let o = e.on_transcript(2500.0, &tr(2, "open Calculator", true, Some(2490.0), 2500.0));
        assert_eq!(actions(&o).len(), 1);
        // "hey robin" as well, and the window expires
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Hey Robin", true, Some(0.0), 0.0));
        let o = e.on_transcript(9000.0, &tr(2, "open Calculator", true, Some(9000.0), 9000.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn wake_word_alone_then_diagram_command() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "Robin.", true, Some(990.0), 1000.0));
        let o = e.on_transcript(2000.0, &tr(2, "stop drawing", false, None, 2000.0));
        assert!(e.addressed(2), "a partial in the window is Robin's, not room talk");
        assert!(!o.iter().any(|o| matches!(o, Out::Diagram(_))), "commands run on the final text only");
        let o = e.on_transcript(2400.0, &tr(2, "stop drawing", true, Some(2390.0), 2400.0));
        assert!(o.iter().any(|o| matches!(o, Out::Diagram(crate::diagram::DiagramCmd::Stop))));
        // without the window it is room talk
        let mut e = eng();
        let o = e.on_transcript(2400.0, &tr(1, "stop drawing", true, Some(2390.0), 2400.0));
        assert!(!o.iter().any(|o| matches!(o, Out::Diagram(_))));
        assert!(!e.addressed(1));
    }

    #[test]
    fn wake_word_alone_split_utterance_does_not_open_quit() {
        let mut e = eng();
        e.on_transcript(1000.0, &tr(1, "Robin", true, None, 1000.0));
        let o = e.on_transcript(2000.0, &tr(2, "quit Calculator", true, None, 2000.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn no_match_is_idle_after_final() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, quit calculatorcul", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert_eq!(states(&o), vec![PresenceState::Listening, PresenceState::Idle, PresenceState::Error]);
    }

    fn last_presence(o: &[Out]) -> (PresenceState, Option<String>) {
        o.iter()
            .rev()
            .find_map(|x| match x {
                Out::Send(Outgoing::Presence { state, label }) => Some((*state, label.clone())),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn near_miss_names_act_on_final_only() {
        let mut e = Engine::new(AppIndex::from_entries(vec![AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes"))]));
        // partial with pause: no action
        e.on_transcript(0.0, &tr(1, "robin open excalidra", false, None, 0.0));
        e.on_transcript(50.0, &tr(1, "robin open excalidra", false, Some(40.0), 50.0));
        assert!(actions(&e.tick(1000.0)).is_empty());
        let o = e.on_transcript(1100.0, &tr(1, "Robin, open Excalidra.", true, Some(40.0), 1100.0));
        match actions(&o)[..] {
            [Outgoing::Action { action: Action::OpenUrl { url }, .. }] => assert_eq!(url, "https://excalidraw.com"),
            ref x => panic!("{x:?}"),
        }
        assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::Presence { label: Some(l), .. }) if l == "Open Excalidraw")));
        let o = e.on_transcript(2000.0, &tr(2, "Robin, open Excalibur.", true, None, 2000.0));
        assert_eq!(actions(&o).len(), 1);
        let o = e.on_transcript(3000.0, &tr(3, "Robin, open Notez.", true, None, 3000.0));
        assert!(open_path(actions(&o)[0]).ends_with("Notes.app"));
        // quit stays exact, short names never fuzzy
        let o = e.on_transcript(4000.0, &tr(4, "Robin, quit Notez.", true, None, 4000.0));
        assert!(actions(&o).is_empty());
        let o = e.on_transcript(5000.0, &tr(5, "Robin, open Nots", true, None, 5000.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn wake_word_alone_shows_listening_for_the_window() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", false, None, 0.0));
        let o = e.on_transcript(300.0, &tr(1, "Robin.", true, Some(290.0), 300.0));
        assert_eq!(last_presence(&o), (PresenceState::Listening, Some("Listening…".into())));
        assert_eq!(e.next_deadline(), Some(8300.0));
        assert!(states(&e.tick(8000.0)).is_empty());
        assert_eq!(states(&e.tick(8300.0)), vec![PresenceState::Idle]);
        // a command in the window replaces it
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, None, 0.0));
        let o = e.on_transcript(2000.0, &tr(2, "open notes", true, None, 2000.0));
        assert_eq!(last_presence(&o).0, PresenceState::Acting);
    }

    #[test]
    fn unknown_quit_target_shows_error_then_idle() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, quit Frobnicator.", true, None, 0.0));
        assert!(actions(&o).is_empty());
        assert_eq!(last_presence(&o), (PresenceState::Error, Some("No app called Frobnicator".into())));
        assert!(states(&e.tick(2400.0)).is_empty());
        assert_eq!(states(&e.tick(2500.0)), vec![PresenceState::Idle]);
        // long names fit in 40 chars
        let o = e.on_transcript(10_000.0, &tr(2, "Robin, quit the extremely long unknown application name here", true, None, 10_000.0));
        let (_, l) = last_presence(&o);
        assert!(l.unwrap().chars().count() <= 40);
    }

    #[test]
    fn forget_a_name_asks_the_daemon_and_nothing_else_acts() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, forget Siddarth.", true, Some(0.0), 0.0));
        assert!(o.iter().any(|x| matches!(x, Out::ForgetContact { name } if name == "Siddarth")), "{o:?}");
        assert!(o.iter().all(|x| !matches!(x, Out::Hands(_) | Out::Look(_) | Out::Teach(_))));
        assert!(audits(&o).iter().all(|v| !v.to_string().to_lowercase().contains("siddarth")), "no names in audit");
        let o = e.on_transcript(1000.0, &tr(2, "Robin, forget my progress on Rust.", true, Some(1000.0), 1000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::ForgetContact { .. })));
    }

    #[test]
    fn history_questions_go_to_the_daemon_and_who_is_only_for_known_names() {
        use crate::history::Hook as HH;
        let hist = |o: &[Out]| o.iter().find_map(|x| if let Out::History(h) = x { Some(h.clone()) } else { None });
        let mut e = eng();
        e.set_history_names(vec!["nikhil sen".into()]);
        let o = e.on_transcript(0.0, &tr(1, "Robin, what do you know about Nikhil Sen?", true, Some(0.0), 0.0));
        assert_eq!(hist(&o), Some(HH::Ask { name: "Nikhil Sen".into() }), "{o:?}");
        assert!(o.iter().all(|x| !matches!(x, Out::Hands(_) | Out::Look(_))));
        assert!(audits(&o).iter().all(|v| !v.to_string().to_lowercase().contains("nikhil")), "no names in audit");
        let o = e.on_transcript(1000.0, &tr(2, "Robin, who is Nikhil?", true, Some(1000.0), 1000.0));
        assert_eq!(hist(&o), Some(HH::Ask { name: "Nikhil".into() }));
        let o = e.on_transcript(2000.0, &tr(3, "Robin, refresh my history.", true, Some(2000.0), 2000.0));
        assert_eq!(hist(&o), Some(HH::Refresh));
        // An unknown name and "who is this" stay questions about the screen; no wake word, nothing.
        let o = e.on_transcript(3000.0, &tr(4, "Robin, who is this?", true, Some(3000.0), 3000.0));
        assert_eq!(hist(&o), None);
        let o = e.on_transcript(4000.0, &tr(5, "Robin, who is calling?", true, Some(4000.0), 4000.0));
        assert_eq!(hist(&o), None);
        let o = e.on_transcript(60_000.0, &tr(6, "what do you know about Nikhil Sen", true, Some(60_000.0), 60_000.0));
        assert_eq!(hist(&o), None);
        // A name neither the graph nor contacts knows is a question for Look; one contacts knows is history's.
        let o = e.on_transcript(70_000.0, &tr(7, "Robin, what do you know about quantum computing?", true, Some(70_000.0), 70_000.0));
        assert_eq!(hist(&o), None);
        assert!(o.iter().any(|x| matches!(x, Out::Look(_))), "{o:?}");
        e.set_known_names(vec!["siddarth".into()]);
        let o = e.on_transcript(80_000.0, &tr(8, "Robin, what do you know about Siddarth?", true, Some(80_000.0), 80_000.0));
        assert_eq!(hist(&o), Some(HH::Ask { name: "Siddarth".into() }));
        // Beside main's hooks: a project tour and job status keep their words, a project's history is history's.
        e.set_project_names(vec!["notchling".into()]);
        e.set_history_names(vec!["notchling".into()]);
        e.set_jobs(true);
        let o = e.on_transcript(90_000.0, &tr(9, "Robin, how does Notchling work?", true, Some(90_000.0), 90_000.0));
        assert!(hist(&o).is_none() && o.iter().any(|x| matches!(x, Out::Teach(crate::teach::Hook::Explain { .. }))), "{o:?}");
        let o = e.on_transcript(100_000.0, &tr(10, "Robin, how's the job going?", true, Some(100_000.0), 100_000.0));
        assert!(hist(&o).is_none() && o.iter().any(|x| matches!(x, Out::Jobs(_))), "{o:?}");
        let o = e.on_transcript(110_000.0, &tr(11, "Robin, what do you know about Notchling?", true, Some(110_000.0), 110_000.0));
        assert_eq!(hist(&o), Some(HH::Ask { name: "Notchling".into() }));
        // Said with a full stop after the name, as speech often writes it, and with the name split in two.
        e.set_history_names(vec!["openprovider".into(), "notchling".into()]);
        let o = e.on_transcript(120_000.0, &tr(12, "Robin. What do you know about Openprovider?", true, Some(120_000.0), 120_000.0));
        assert!(hist(&o).is_some(), "{o:?}");
        let o = e.on_transcript(130_000.0, &tr(13, "Robin, what do you know about Open Provider?", true, Some(130_000.0), 130_000.0));
        assert!(hist(&o).is_some(), "{o:?}");
        // Live order: a partial with a pause first (Look captures the screen early), then the final.
        e.set_history_names(vec!["nikhil sen".into()]);
        let _ = e.on_transcript(140_000.0, &tr(14, "Robin who is Nikhil", false, Some(140_000.0), 140_000.0));
        let o = e.on_transcript(140_600.0, &tr(14, "Robin who is Nikhil", true, Some(140_000.0), 140_600.0));
        assert!(hist(&o).is_some(), "{o:?}");
        // Right after an answer card, without the name (the recogniser often drops the first word).
        e.follow.touch(150_000.0);
        let o = e.on_transcript(151_000.0, &tr(15, "Who is Nikhil Sen?", true, Some(151_000.0), 151_000.0));
        assert!(hist(&o).is_some(), "{o:?}");
    }

    #[test]
    fn the_name_at_the_end_and_corrections_after_a_task() {
        use crate::hands::{Hook as H, Trust};
        let start = |o: &[Out]| hands_hooks(o).iter().find_map(|h| if let H::Start { goal, trust, .. } = h { Some((goal.clone(), *trust)) } else { None });
        // The live trace: the name after a restart.
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "open his chat Robin, open his chat", true, Some(0.0), 0.0));
        assert_eq!(goal(&o).as_deref(), Some("open his chat"));
        // The task ended; a named correction refines it, as the user's words.
        e.set_last_task_end(Some(20_000.0));
        let o = e.on_transcript(30_000.0, &tr(2, "No, it's right there, Robin.", true, Some(30_000.0), 30_000.0));
        assert_eq!(start(&o), Some(("No, it's right there".into(), Trust::User)));
        // In the follow-up window a correction needs no name, but runs untrusted (effects need the OK).
        e.set_last_task_end(Some(31_000.0));
        let o = e.on_transcript(32_000.0, &tr(3, "No, the one at the top.", true, Some(32_000.0), 32_000.0));
        assert_eq!(start(&o), Some(("No, the one at the top".into(), Trust::Untrusted)));
        // Not corrections: refusals and thanks.
        for (n, line) in ["No thanks, that's all.", "No, I don't think so."].iter().enumerate() {
            e.set_last_task_end(Some(40_000.0 + n as f64));
            let o = e.on_transcript(41_000.0 + n as f64 * 100.0, &tr(4 + n as i64, line, true, Some(41_000.0), 41_000.0));
            assert!(goal(&o).is_none(), "{line}");
        }
        // After a dismissal (said to anyone), no unnamed correction until the next task.
        for (dismiss, starts) in [(true, false), (false, true)] {
            let mut e = eng();
            e.set_last_task_end(Some(0.0));
            assert_eq!(actions(&e.on_transcript(1000.0, &tr(1, "Robin, open Calculator.", true, Some(1000.0), 1000.0))).len(), 1);
            if dismiss {
                e.on_transcript(2000.0, &tr(2, "No thanks, that's all.", true, Some(2000.0), 2000.0));
            }
            let o = e.on_transcript(3000.0, &tr(3, "No, the one at the top.", true, Some(3000.0), 3000.0));
            assert_eq!(goal(&o).is_some(), starts, "dismissed: {dismiss}");
        }
        for (ended, starts) in [(0.0, false), (30_000.0, true)] {
            let mut e = eng();
            e.set_last_task_end(Some(ended));
            assert_eq!(actions(&e.on_transcript(60_000.0, &tr(1, "Robin, open Calculator.", true, Some(60_000.0), 60_000.0))).len(), 1);
            let o = e.on_transcript(61_000.0, &tr(2, "No, the one at the top.", true, Some(61_000.0), 61_000.0));
            assert_eq!(goal(&o).is_some(), starts, "ended at {ended}");
        }
        // Talk that ends with the name, no break before it or too long: not addressed.
        let mut e = eng();
        for (n, line) in ["I had lunch with Robin.", "No, it was great, Robin.", "open the door, Robin", "no Mexican is right there on the screen now, Robin."].iter().enumerate() {
            let o = e.on_transcript(n as f64 * 10_000.0, &tr(n as i64 + 1, line, true, Some(0.0), 0.0));
            assert!(goal(&o).is_none() && actions(&o).is_empty(), "{line}: {o:?}");
        }
        // The name at the end still runs an app command.
        let o = e.on_transcript(90_000.0, &tr(9, "open Calculator, Robin", true, Some(90_000.0), 90_000.0));
        assert_eq!(actions(&o).len(), 1);
    }

    #[test]
    fn open_a_chat_or_unknown_name_goes_to_a_task_not_nowhere() {
        // The live traces: each of these was dropped as no_app.
        for (n, line) in ["Robin, open Nori Kitchen chat.", "Robin, open Nori Kitchen na group chat.", "Robin open Siddarth chat.", "Robin open his chat."].iter().enumerate() {
            let mut e = eng();
            let o = e.on_transcript(n as f64, &tr(1, line, true, Some(0.0), 0.0));
            assert!(actions(&o).is_empty(), "{line}");
            let g = goal(&o).unwrap_or_else(|| panic!("{line}"));
            assert!(g.starts_with("open"), "{g}");
        }
        // An unknown name that is no chat keeps the card; in front of a chat app, or a remembered name, it is a task.
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, open Frobnicator.", true, Some(0.0), 0.0));
        assert!(goal(&o).is_none());
        assert_eq!(last_presence(&o), (PresenceState::Error, Some("No app called Frobnicator".into())));
        let mut e = eng();
        e.set_known_names(vec!["siddarth".into()]);
        assert_eq!(goal(&e.on_transcript(0.0, &tr(1, "Robin, open Siddarth.", true, Some(0.0), 0.0))).as_deref(), Some("open Siddarth"));
        let mut e = eng();
        e.set_front_app(Some("Slack"));
        assert_eq!(goal(&e.on_transcript(0.0, &tr(1, "Robin, open Kunal.", true, Some(0.0), 0.0))).as_deref(), Some("open Kunal"));
        // The user's spelling is kept.
        let mut e = eng();
        assert_eq!(goal(&e.on_transcript(0.0, &tr(1, "Robin, open Nori Kitchen chat.", true, Some(0.0), 0.0))).as_deref(), Some("open Nori Kitchen chat"));
        // A known person: even a loose app match ("Nori" is a prefix of Nori Pay) does not take it; an exact app
        // still opens at once.
        let apps = || AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/Applications/Nori Pay.app".into(), None),
        ]);
        let mut e = Engine::new(apps());
        assert_eq!(actions(&e.on_transcript(0.0, &tr(1, "Robin, open Nori.", true, Some(0.0), 0.0))).len(), 1, "unknown name: the app");
        let mut e = Engine::new(apps());
        e.set_known_names(vec!["nori kitchen".into()]);
        let o = e.on_transcript(0.0, &tr(1, "Robin, open Nori.", true, Some(0.0), 0.0));
        assert!(actions(&o).is_empty() && goal(&o).as_deref() == Some("open Nori"), "{o:?}");
        let o = e.on_transcript(1000.0, &tr(2, "Robin, open Calculator.", true, Some(1000.0), 1000.0));
        assert_eq!(actions(&o).len(), 1);
        assert!(goal(&o).is_none());
    }

    /// An answer card just went out for "Robin, where is the mic".
    fn answered() -> Engine {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(2000.0, false, true);
        e
    }

    #[test]
    fn an_order_to_open_something_after_an_answer_is_never_dropped_in_silence() {
        // 9 s after an answer, "open …" with no such app did nothing and showed nothing.
        let run = |line: &str| answered().on_transcript(11_000.0, &tr(2, line, true, Some(10_900.0), 11_000.0));
        assert_eq!(last_presence(&run("open frobnicator")), (PresenceState::Error, Some("No app called Frobnicator".into())));
        assert_eq!(last_presence(&run("close the notes")).0, PresenceState::Error, "quitting still needs the name, and it says so");
        // What names a thing and not an app is a task, and its effects need the OK.
        for line in [
            "open the Nori Kitchen chat", "open my downloads folder", "open Notes and make a new note that says milk", "open a new window", "please open a new Safari window",
            "open the window settings", "open that link", "open the file that is on my desktop", "open Chrome and go to the invoices page", "open YouTube and play lofi",
        ] {
            let mut e = answered();
            e.index = eng2().index;
            let o = e.on_transcript(11_000.0, &tr(2, line, true, Some(10_900.0), 11_000.0));
            let t = o.iter().find_map(|x| if let Out::Hands(crate::hands::Hook::Start { goal, trust, .. }) = x { Some((goal.clone(), *trust)) } else { None });
            let (g, trust) = t.unwrap_or_else(|| panic!("{line}: {o:?}"));
            assert!(g.to_lowercase().starts_with("open") && trust == crate::hands::Trust::Untrusted, "{line}: {g} {trust:?}");
        }
        assert_eq!(last_presence(&run("open Box")), (PresenceState::Error, Some("No app called Box".into())));
        // It could be said to anyone: no task and no look at the screen, only how to say it.
        for line in ["open that for me", "open my present", "open a beer", "open it", "open them for me"] {
            let o = run(line);
            assert!(goal(&o).is_none(), "{line}: {o:?}");
            assert_eq!(last_presence(&o), (PresenceState::Error, Some(NAME_FIRST.into())), "{line}");
        }
        // An app still opens at once.
        assert_eq!(actions(&run("open notes")).len(), 1);
        // Said to somebody in the room, or while the next question runs: nothing.
        for front_chat in [false, true] {
            for line in [
                "open the door", "open the window please", "open the kitchen window and close the door", "open my bag", "launch is on Friday", "open source is the way to go",
                "launch email went out this morning", "launch video is ready", "launch week starts on Monday", "open tabs are eating my memory", "open your book to page forty",
                "start the car", "start without me", "quit it",
            ] {
                let mut e = answered();
                e.front_chat = front_chat;
                let o = e.on_transcript(11_000.0, &tr(2, line, true, Some(10_900.0), 11_000.0));
                assert!(goal(&o).is_none() && !states(&o).contains(&PresenceState::Error), "{line}: {o:?}");
            }
        }
        let mut e = answered();
        e.set_look_busy(3000.0, true, false);
        let o = e.on_transcript(5000.0, &tr(2, "open the Nori Kitchen chat", true, Some(4900.0), 5000.0));
        assert!(goal(&o).is_none() && !states(&o).contains(&PresenceState::Error), "{o:?}");
        // Long after the answer it is room talk again.
        let o = answered().on_transcript(60_000.0, &tr(2, "open frobnicator", true, Some(59_900.0), 60_000.0));
        assert!(states(&o).is_empty(), "{o:?}");
    }

    #[test]
    fn a_reply_to_a_jobs_question_reaches_the_job() {
        const Q: &str = "Do you mean the ones sent today, or the ones on hold today?";
        let reply = |o: &[Out]| o.iter().find_map(|x| if let Out::Agents(crate::agents::Hook::Reply(t)) = x { Some(t.clone()) } else { None });
        let run = |near: bool, line: &str| {
            let mut e = eng();
            e.set_job_question(Some((Q.into(), near)));
            e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0))
        };
        // A few words, no wake word, 35 s after the card.
        for line in ["The ones sent today.", "on hold", "the second one", "I mean sent"] {
            assert!(reply(&run(true, line)).is_some(), "{line}");
            assert!(reply(&run(false, line)).is_none(), "{line}: too late without the name");
        }
        assert_eq!(reply(&run(true, "The ones sent today.")).as_deref(), Some("The ones sent today"), "the user's spelling");
        assert_eq!(reply(&run(false, "Robin, sent today.")).as_deref(), Some("sent today"));
        // With the name, words the question does not have count too: nothing else takes them.
        assert!(reply(&run(true, "Robin, everything since the morning")).is_some());
        // Room talk, a question, an order and a thank-you are what they were.
        for line in ["lunch was good", "I sent my old phone to Dana last week", "yeah", "today", "what sent today"] {
            assert!(reply(&run(true, line)).is_none(), "{line}");
        }
        for line in [
            "Robin, what is sent here", "Robin, open Notes", "Robin, thanks", "Robin, how's the job going?", "Robin, open Frobnicator", "Robin, which are on hold?",
            "Robin, show me the ones on hold", "Robin, any on hold today?", "Robin, please show me the ones on hold", "Robin, okay, which are on hold?",
        ] {
            for near in [true, false] {
                assert!(reply(&run(near, line)).is_none(), "{line}");
            }
        }
        // Orders of their own that share the question's words.
        let flows = |line: &str| {
            let mut e = eng();
            e.set_job_question(Some(("Do you mean the checkout flow or the refund flow?".into(), true)));
            e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0))
        };
        for line in ["Robin, draw the checkout flow", "Robin, research the refund flow", "Robin, ask Claude about the refund flow", "Robin, teach me the checkout flow"] {
            let o = flows(line);
            assert!(reply(&o).is_none() && o.iter().any(|x| matches!(x, Out::Diagram(_) | Out::Agents(_) | Out::Teach(_))), "{line}: {o:?}");
        }
        for line in ["Robin, draw a circle around the refund flow", "Robin, describe the refund flow", "Robin, translate the refund flow", "Robin, compare the refund flow"] {
            assert!(reply(&flows(line)).is_none(), "{line}");
        }
        assert!(reply(&flows("Robin, the refund flow")).is_some());
        // The verb is the question's own.
        let asked = |q: &str, line: &str| {
            let mut e = eng();
            e.set_notify_follow(Some("Dana".into()));
            e.set_job_question(Some((q.into(), true)));
            e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0))
        };
        assert!(reply(&asked("Should I compare the main depot or the north depot?", "Robin, compare the main depot")).is_some());
        // "No demo is running" and the notification before the question are not what it is about.
        assert!(reply(&asked("Do you mean this order or the next one?", "Robin, next one")).is_some());
        for line in ["Robin, yes, do it.", "Robin, okay, do it."] {
            assert!(reply(&asked("Should I compare the main depot too?", line)).is_some(), "{line}");
        }
        assert!(asked("Should I compare the main depot too?", "Robin, reply to her").iter().any(|x| matches!(x, Out::Notify(_))));
        // An "okay" with the name is a yes while the question is fresh.
        assert!(reply(&run(true, "Robin, okay.")).is_some() && reply(&run(false, "Robin, okay.")).is_none());
        // No question open, or a task that waits for its own answer.
        assert!(reply(&eng().on_transcript(0.0, &tr(1, "Robin, sent today", true, Some(0.0), 0.0))).is_none());
        let mut e = eng();
        e.set_job_question(Some((Q.into(), true)));
        e.set_hands(0.0, crate::hands::Mode::Asking);
        assert!(reply(&e.on_transcript(0.0, &tr(1, "sent today", true, Some(0.0), 0.0))).is_none());
    }

    #[test]
    fn anything_else_said_to_robin_goes_to_look() {
        use crate::look::Hook;
        let mut e = eng();
        // not a pointing question, not a command: still asked about the screen
        let o = e.on_transcript(0.0, &tr(1, "Robin, give me the gist of this chat", true, Some(0.0), 0.0));
        // (after the hook's "asks nothing" for the pointing grammar, which only drops a guess)
        assert!(matches!(looks(&o).last(), Some(Hook::Ask { is_final: true, question: Some(q), .. }) if q == "give me the gist of this chat"));
        assert!(states(&o).contains(&PresenceState::Acting));
        assert!(audits(&o).is_empty());
        // a command naming no app stays an error
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, open Frobnicator.", true, None, 0.0));
        assert!(looks(&o).iter().all(|h| !matches!(h, Hook::Ask { question: Some(_), .. })));
        // a reading question gets the early capture on a pause
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, read the last message", false, Some(0.0), 0.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: false, question: Some(_), .. }]));
    }

    #[test]
    fn room_talk_after_an_action_takes_no_screenshot() {
        use crate::look::Hook;
        let asked = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        for (i, line) in ["what do you want for lunch", "when are we leaving", "who cares", "check the oven", "read my lips", "where are we going for lunch", "where is everyone", "read the room guys", "summarize the meeting for me", "who sent you", "show me your phone"].iter().enumerate() {
            let t = 1000.0 + i as f64 * 1000.0;
            let o = e.on_transcript(t, &tr(2 + i as i64, line, true, Some(t), t));
            assert!(!asked(&o), "{line}");
        }
        // a reading request in the window counts once, and does not keep the window open
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        let o = e.on_transcript(6000.0, &tr(2, "read the last message", true, Some(6000.0), 6000.0));
        assert!(asked(&o));
        e.set_look_busy(0.0, false, false); // no answer (an answer would open a conversation)
        let o = e.on_transcript(6000.0 + FOLLOW_MS - 1000.0, &tr(3, "where is the reply box", true, None, 6000.0 + FOLLOW_MS - 1000.0));
        assert!(!asked(&o), "the follow-up ask must not extend the window");
    }

    #[test]
    fn mail_and_issue_requests_start_a_task_not_a_look() {
        use crate::look::Hook;
        for line in ["Robin, summarise my unread mail", "Robin, summarise my hundred email", "Robin, create an issue in my robin repo titled P4 exit test"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(o.iter().any(|x| matches!(x, Out::Hands(crate::hands::Hook::Start { .. }))), "{line}");
            assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
        }
    }

    #[test]
    fn mail_and_issue_routing_edges() {
        use crate::look::Hook;
        let asked = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        // with the wake word: mail and GitHub requests go to Hands
        for line in ["Robin, do I have any new email?", "Robin, any new mail", "Robin, what's in my inbox", "Robin, find my mail", "Robin, open an issue in my robin repo"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(goal(&o).is_some() && !asked(&o), "{line}");
        }
        // screen questions stay with Look
        for line in ["Robin, what's the issue here", "Robin, is there an issue with this code", "Robin, explain the issue on this page", "Robin, what's in my inbox on screen", "Robin, read my email here"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(goal(&o).is_none() && asked(&o), "{line}");
        }
        // a statement about mail starts no task: "didn't catch that", or Look after "Robin," as for any statement
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin my email is slow", true, Some(0.0), 0.0));
        assert!(goal(&o).is_none() && !asked(&o));
        assert_eq!(last_presence(&o), (PresenceState::Error, Some(CAN_DO.into())));
        let mut e = eng();
        assert!(goal(&e.on_transcript(0.0, &tr(1, "Robin, my email is slow", true, Some(0.0), 0.0))).is_none());
        // room talk in the follow-up window or a conversation starts nothing
        for line in ["my email is so full today", "the issue is the wifi", "summarise my unread mail", "find my mail", "list issues in the robin repo"] {
            let mut e = eng();
            e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
            assert!(goal(&e.on_transcript(1000.0, &tr(2, line, true, Some(1000.0), 1000.0))).is_none(), "{line}");
            let mut e = eng();
            e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
            e.set_look_busy(100.0, true, false);
            e.set_look_busy(3000.0, false, true);
            assert!(goal(&e.on_transcript(4000.0, &tr(2, line, true, Some(4000.0), 4000.0))).is_none(), "{line}");
        }
    }

    #[test]
    fn room_talk_while_looking_does_not_replace_the_question() {
        use crate::look::Hook;
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, summarize this chat", true, Some(0.0), 0.0));
        e.set_look_busy(0.0, true, false);
        let o = e.on_transcript(1500.0, &tr(2, "what is the deadline for this", true, Some(1500.0), 1500.0));
        assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })));
    }

    #[test]
    fn dismissals_and_talk_about_robin_take_no_screenshot() {
        use crate::look::Hook;
        for line in ["Robin, thank you so much", "Robin, stop it", "Robin, cancel that", "Robin, good job", "Robin, go away"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
            assert!(looks(&o).contains(&&Hook::Clear), "{line}");
        }
        for line in ["Robin is slow today", "Robin can't hear me", "Robin keeps mishearing me"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(looks(&o).iter().all(|h| !matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
        }
        // statements and talk with the name in it: no screenshot either
        for line in ["Robin and I went to lunch", "Robin Williams was so funny", "We watched Batman. Robin the sidekick was great."] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(looks(&o).iter().all(|h| !matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
        }
        // commands with polite starts still run, and "never mind" clears
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, will you open Notes", true, Some(0.0), 0.0));
        assert_eq!(actions(&o).len(), 1);
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, never mind", true, Some(0.0), 0.0));
        assert!(looks(&o).contains(&&Hook::Clear));
        for line in ["Robin, thanks", "Robin, okay thanks", "Robin, cool"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(looks(&o).contains(&&Hook::Clear), "{line}");
            assert!(!states(&o).contains(&PresenceState::Error), "{line}");
        }
        // a request after the thank-you or dismissal runs; thanks for something is still only thanks
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, never mind, open Notes", true, Some(0.0), 0.0));
        assert_eq!(actions(&o).len(), 1);
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, thanks. Now where is the save button?", true, Some(0.0), 0.0));
        assert!(looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(q), .. } if q == "where is the save button")), "{o:?}");
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, thanks, type hello world", true, Some(0.0), 0.0));
        assert_eq!(goal(&o).as_deref(), Some("type hello world"));
        // Robin's own commands too, whatever takes them
        for (line, want) in [
            ("Robin, thanks. Quiet.", "Voice(false)"), ("Robin, never mind, what next", "WhatNext"), ("Robin, thanks, what did I miss", "Notify(Ask)"),
            ("Robin, never mind, cancel the job", "Jobs(Cancel)"), ("Robin, thanks, tell the api agent to run the tests", "Agents(Tell"),
            ("Robin, thanks, start a diagram", "Diagram(Start"), ("Robin, never mind, restart", "RestartApp"),
        ] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(format!("{o:?}").contains(want), "{line}: {o:?}");
        }
        for (line, want) in [("Robin, thanks. Stop drawing.", "Diagram(Stop)"), ("Robin, thanks, add a box called Payments", "DiagramRequest")] {
            let mut e = eng();
            e.set_drawing(true);
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(format!("{o:?}").contains(want), "{line}: {o:?}");
        }
        // and in the window a bare "Robin." opened
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        let o = e.on_transcript(1500.0, &tr(2, "Never mind, open Notes.", true, Some(1400.0), 1500.0));
        assert_eq!(actions(&o).len(), 1, "{o:?}");
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        let o = e.on_transcript(1500.0, &tr(2, "Never mind.", true, Some(1400.0), 1500.0));
        assert!(looks(&o).contains(&&Hook::Clear), "{o:?}");
        for line in ["Robin, thanks for the help", "Robin, never mind what I said", "Robin, never mind, move on", "Robin, never mind, check that later"] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(looks(&o).contains(&&Hook::Clear) && goal(&o).is_none(), "{line}");
        }
        // a question to Robin starting with "has" asks
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, has anyone messaged me?", true, Some(0.0), 0.0));
        assert!(looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })));
        // but "Robin, is there a new message" asks
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, is there a new message", true, Some(0.0), 0.0));
        assert!(looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })));
    }

    #[test]
    fn while_drawing_board_questions_stay_with_the_drawing() {
        use crate::look::Hook;
        for line in ["Robin, which step comes after checkout", "Robin, is there a step for refunds", "Robin, when the payment fails add an arrow to retry"] {
            let mut e = eng();
            e.set_drawing(true);
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
            assert_eq!(requests(&o).len(), 1, "{line}");
        }
    }

    #[test]
    fn after_a_bare_wake_word_a_failure_is_shown() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        let o = e.on_transcript(1000.0, &tr(2, "banana", true, Some(1000.0), 1000.0));
        assert_eq!(last_presence(&o), (PresenceState::Error, Some(CAN_DO.into())));
    }

    #[test]
    fn spoken_to_robin_with_a_comma_goes_to_look() {
        use crate::look::Hook;
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, the mic icon is at the top right", true, Some(0.0), 0.0));
        assert!(looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })));
    }

    #[test]
    fn after_an_answer_questions_need_no_wake_word() {
        use crate::look::Hook;
        let asked = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(3000.0, false, true); // answered
        let o = e.on_transcript(12_000.0, &tr(2, "and what about the speaker?", true, Some(12_000.0), 12_000.0));
        assert!(asked(&o), "a follow-up may start with \"and\"");
        e.set_look_busy(12_100.0, true, false);
        e.set_look_busy(13_000.0, false, true);
        let o = e.on_transcript(14_000.0, &tr(3, "how do I turn it off", true, Some(14_000.0), 14_000.0));
        assert!(asked(&o));
        e.set_look_busy(14_100.0, true, false);
        e.set_look_busy(16_000.0, false, true); // answered again: the conversation goes on
        let o = e.on_transcript(34_000.0, &tr(4, "which one is the volume", true, Some(34_000.0), 34_000.0));
        assert!(asked(&o));
        // statements in the conversation are not asked
        e.set_look_busy(34_100.0, true, false);
        e.set_look_busy(35_000.0, false, true);
        let o = e.on_transcript(36_000.0, &tr(5, "I think lunch is ready", true, Some(36_000.0), 36_000.0));
        assert!(!asked(&o));
        // and after it ends, nothing without the wake word
        let o = e.on_transcript(60_000.0, &tr(6, "how do I turn it off", true, Some(60_000.0), 60_000.0));
        assert!(!asked(&o));
    }

    #[test]
    fn conversation_limits() {
        use crate::look::Hook;
        let asked = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        // F1: the name inside room talk is not a wake
        for line in ["Robin and what's his name came over yesterday", "Robin and how many people came"] {
            let mut e = eng();
            assert!(!asked(&e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0))), "{line}");
        }
        // F2: "Robin, thanks" ends the conversation; an error card opens none
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(1000.0, false, true);
        e.on_transcript(3000.0, &tr(2, "Robin, thanks", true, Some(3000.0), 3000.0));
        assert!(!asked(&e.on_transcript(10_000.0, &tr(3, "how does this work", true, Some(10_000.0), 10_000.0))));
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(1000.0, false, false);
        assert!(!asked(&e.on_transcript(10_000.0, &tr(2, "how does this work", true, Some(10_000.0), 10_000.0))));
        // F3: questions to a person are not for Robin; three answers in a row without the wake word end it
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(1000.0, false, true);
        for (i, line) in ["are you coming to lunch?", "did you see the game", "how was your weekend", "tell him I said hi", "help me with the bags", "what do you think"].iter().enumerate() {
            let t = 2000.0 + i as f64 * 500.0;
            assert!(!asked(&e.on_transcript(t, &tr(2 + i as i64, line, true, Some(t), t))), "{line}");
        }
        let mut t = 6000.0;
        for n in 0..3 {
            let o = e.on_transcript(t, &tr(20 + n, "how do I turn it off", true, Some(t), t));
            assert!(asked(&o), "answer {n}");
            e.set_look_busy(t + 100.0, true, false);
            e.set_look_busy(t + 1000.0, false, true);
            t += 10_000.0;
        }
        assert!(!asked(&e.on_transcript(t, &tr(30, "and the volume?", true, Some(t), t))), "fourth needs the wake word");
        // F4: a question that starts inside the conversation counts even if it ends after
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        e.set_look_busy(1000.0, false, true);
        e.on_transcript(20_500.0, &tr(2, "how do I", false, None, 20_500.0));
        assert!(asked(&e.on_transcript(22_500.0, &tr(2, "how do I turn it off", true, Some(22_400.0), 22_500.0))));
        // F5: the comma must follow the wake word
        let mut e = eng();
        assert!(!asked(&e.on_transcript(0.0, &tr(1, "Robin is cool. I told Robin, yes.", true, Some(0.0), 0.0))));
    }

    #[test]
    fn a_follow_up_started_during_the_answer_counts() {
        use crate::look::Hook;
        let asked = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the mic", true, Some(0.0), 0.0));
        e.set_look_busy(100.0, true, false);
        // the speaker starts the next sentence before the answer is up, and finishes long after the 8 s window
        e.on_transcript(1500.0, &tr(2, "and", false, None, 1500.0));
        e.set_look_busy(2500.0, false, true);
        assert!(asked(&e.on_transcript(11_000.0, &tr(2, "and how do I mute it", true, Some(10_900.0), 11_000.0))));
        // corrections count in the conversation
        e.set_look_busy(11_100.0, true, false);
        e.set_look_busy(12_000.0, false, true);
        assert!(asked(&e.on_transcript(14_000.0, &tr(3, "no, the one on the left", true, Some(14_000.0), 14_000.0))));
        // "Robin …" in the conversation counts without a comma
        e.set_look_busy(14_100.0, true, false);
        e.set_look_busy(15_000.0, false, true);
        assert!(asked(&e.on_transcript(16_000.0, &tr(4, "Robin that is not the mic", true, Some(16_000.0), 16_000.0))));
    }

    #[test]
    fn ignored_records_say_why() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "lunch was good", true, None, 0.0));
        assert_eq!(audits(&o)[0]["reason"], "not_addressed");
        assert_eq!(audits(&o)[0]["woke"], false);
        assert!(audits(&o)[0].get("text").is_none());
        let o = e.on_transcript(5000.0, &tr(2, "Robin, quit Frobnicator.", true, None, 5000.0));
        assert_eq!(audits(&o)[0]["reason"], "no_app");
        assert_eq!(audits(&o)[0]["woke"], true);
    }

    #[test]
    fn not_a_command_shows_error() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, banana", true, None, 0.0));
        assert_eq!(last_presence(&o), (PresenceState::Error, Some(CAN_DO.into())));
        assert_eq!(states(&e.tick(2500.0)), vec![PresenceState::Idle]);
        // partial only: nothing yet
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, how are you", false, None, 0.0));
        assert!(!states(&o).contains(&PresenceState::Error));
    }

    #[test]
    fn follow_up_room_talk_and_ignored_stay_silent() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open notes", true, None, 0.0));
        let o = e.on_transcript(3000.0, &tr(2, "how are you", true, None, 3000.0));
        assert!(!states(&o).contains(&PresenceState::Error));
        let o = e.on_transcript(3100.0, &tr(3, "open frobnicator", true, None, 3100.0));
        assert!(!states(&o).contains(&PresenceState::Error));
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "how are you", true, None, 0.0));
        assert!(states(&o).is_empty());
    }

    #[test]
    fn quit_has_bundle_id() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin quit Calculator", true, None, 0.0));
        match actions(&o)[0] {
            Outgoing::Action { action: Action::QuitApp { bundle_id }, .. } => assert_eq!(bundle_id, "com.apple.calculator"),
            x => panic!("{x:?}"),
        }
    }

    #[test]
    fn quit_never_acts_on_a_partial() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin quit notes", false, None, 0.0));
        e.on_transcript(50.0, &tr(1, "robin quit notes", false, Some(40.0), 50.0));
        assert!(actions(&e.tick(1000.0)).is_empty());
        assert_eq!(e.next_deadline(), None);
        // the sentence goes on and the final does not match
        e.on_transcript(1100.0, &tr(1, "robin quit notes and come eat", false, None, 1100.0));
        assert!(actions(&e.tick(3000.0)).is_empty());
        let o = e.on_transcript(3100.0, &tr(1, "Robin, quit notes and come eat.", true, Some(3090.0), 3100.0));
        assert!(actions(&o).is_empty());
    }

    #[test]
    fn loose_match_acts_only_on_final() {
        let mut e = eng2();
        e.on_transcript(0.0, &tr(1, "robin open google", false, None, 0.0));
        e.on_transcript(50.0, &tr(1, "robin open google", false, Some(40.0), 50.0));
        assert!(actions(&e.tick(1000.0)).is_empty());
        assert_eq!(e.next_deadline(), None);
        let o = e.on_transcript(1100.0, &tr(1, "Robin, open Google.", true, Some(1090.0), 1100.0));
        assert!(open_path(actions(&o)[0]).ends_with("Google Chrome.app"));
    }

    #[test]
    fn exact_partial_waits_for_a_pause() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", false, None, 0.0));
        assert!(actions(&e.tick(1000.0)).is_empty());
        // a pause heard before the text changed does not count for the new text
        e.on_transcript(1100.0, &tr(1, "robin open calculator", false, Some(1090.0), 1100.0));
        e.on_transcript(1110.0, &tr(1, "robin open calculator and", false, Some(1105.0), 1110.0));
        assert!(actions(&e.tick(2000.0)).is_empty());
        // a speech end in the message that set the text means the speaker was already quiet after those words
        e.on_transcript(2100.0, &tr(1, "robin open notes", false, Some(2090.0), 2100.0));
        assert!(actions(&e.tick(2100.0 + STABLE_MS - 10.0)).is_empty(), "still waits for the debounce");
        assert_eq!(actions(&e.tick(2100.0 + STABLE_MS)).len(), 1);
    }

    #[test]
    fn url_action() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin open excalidraw", true, None, 0.0));
        match actions(&o)[0] {
            Outgoing::Action { action: Action::OpenUrl { url }, .. } => assert_eq!(url, "https://excalidraw.com"),
            x => panic!("{x:?}"),
        }
    }

    #[test]
    fn result_flow_audit_and_idle() {
        let mut e = eng();
        let o = e.on_transcript(1100.0, &tr(1, "robin open calculator", false, Some(1000.0), 1060.0));
        assert!(actions(&o).is_empty());
        e.on_transcript(1150.0, &tr(1, "robin open calculator", false, Some(1000.0), 1150.0));
        let o = e.tick(1300.0);
        let id = action_id(&o);
        let o = e.on_action_result(1400.0, &id, true, None, 1380.0);
        assert_eq!(states(&o), vec![PresenceState::Done]);
        assert!(audits(&o).is_empty(), "audit waits for the utterance to end");
        let o = e.on_transcript(2000.0, &tr(1, "robin open calculator", true, Some(1000.0), 2000.0));
        let v = audits(&o)[0];
        assert_eq!(v["kind"], "open_app");
        assert_eq!(v["target"], "Calculator");
        assert_eq!(v["ok"], true);
        // the first speech end after the candidate text was set is the one used
        assert_eq!(v["ms"]["speech_end_to_heard"], 60.0);
        assert_eq!(v["ms"]["speech_end_to_dispatch"], 300.0);
        assert_eq!(v["ms"]["speech_end_to_done"], 380.0);
        assert_eq!(states(&e.tick(2600.0)), vec![PresenceState::Idle]);
    }

    #[test]
    fn idle_is_sent_once_and_the_loop_does_not_spin() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open calculator", true, Some(0.0), 0.0));
        let id = action_id(&o);
        e.on_action_result(100.0, &id, true, None, 90.0);
        assert_eq!(e.next_deadline(), Some(100.0 + IDLE_MS));
        assert_eq!(states(&e.tick(1400.0)), vec![PresenceState::Idle]);
        assert!(e.tick(1401.0).is_empty());
        assert!(e.tick(1500.0).is_empty());
        // only the pending-free, finished-free state is left: nothing in the past
        assert!(e.next_deadline().is_none_or(|d| d > 1500.0), "{:?}", e.next_deadline());
    }

    #[test]
    fn failed_result_is_error() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let id = action_id(&o);
        let o = e.on_action_result(10.0, &id, false, Some("not found"), 9.0);
        assert_eq!(last_presence(&o), (PresenceState::Error, Some("Couldn\u{2019}t open Calculator".into())));
        assert!(states(&e.tick(2000.0)).is_empty(), "long enough to read");
        let v = audits(&o)[0];
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "not found");
        assert!(v["ms"]["speech_end_to_heard"].is_null()); // no speech end known
        let id = action_id(&e.on_transcript(5000.0, &tr(2, "robin quit notes", true, None, 5000.0)));
        let o = e.on_action_result(5010.0, &id, false, Some("not running"), 5009.0);
        assert_eq!(last_presence(&o).1.as_deref(), Some("Notes isn\u{2019}t open"));
    }

    #[test]
    fn disconnect_fails_pending() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let o = e.on_disconnect(5.0);
        assert_eq!(audits(&o)[0]["error"], "disconnected");
        assert_eq!(e.next_deadline(), None);
    }

    #[test]
    fn shutdown_fails_pending() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let o = e.on_shutdown(5.0);
        assert_eq!(audits(&o)[0]["error"], "shutdown");
    }

    #[test]
    fn finished_audit_is_flushed_on_disconnect_and_shutdown() {
        for shutdown in [false, true] {
            let mut e = eng();
            // utterance stays open (partial) so the finished record waits
            e.on_transcript(0.0, &tr(1, "robin open calculator", false, None, 0.0));
            e.on_transcript(10.0, &tr(1, "robin open calculator", false, Some(5.0), 10.0));
            let id = action_id(&e.tick(300.0));
            let o = e.on_action_result(400.0, &id, true, None, 390.0);
            assert!(audits(&o).is_empty());
            assert_eq!(e.next_deadline(), Some(390.0 + FINISH_WAIT_MS).map(|d| d.min(400.0 + IDLE_MS)));
            let o = if shutdown { e.on_shutdown(500.0) } else { e.on_disconnect(500.0) };
            let a = audits(&o);
            assert_eq!(a.len(), 1);
            assert_eq!(a[0]["ok"], true);
            assert_eq!(a[0]["kind"], "open_app");
        }
    }

    #[test]
    fn finished_record_has_its_own_deadline() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", false, None, 0.0));
        e.on_transcript(10.0, &tr(1, "robin open calculator", false, Some(5.0), 10.0));
        let id = action_id(&e.tick(300.0));
        e.on_action_result(400.0, &id, true, None, 390.0);
        e.tick(400.0 + IDLE_MS);
        assert_eq!(e.next_deadline(), Some(390.0 + FINISH_WAIT_MS));
        let o = e.tick(390.0 + FINISH_WAIT_MS);
        assert_eq!(audits(&o).len(), 1);
        assert_eq!(e.next_deadline(), None);
    }

    #[test]
    fn stale_utterance_is_ignored() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(5, "Robin, open Calculator.", true, Some(0.0), 0.0));
        assert_eq!(actions(&o).len(), 1);
        e.on_transcript(100.0, &tr(6, "hello there", false, None, 100.0));
        let o = e.on_transcript(150.0, &tr(5, "Robin, open Notes", false, Some(140.0), 150.0));
        assert!(o.is_empty());
        assert!(actions(&e.tick(1000.0)).is_empty());
        // ids start again after a reconnect
        e.on_disconnect(2000.0);
        let o = e.on_transcript(2100.0, &tr(1, "Robin, open Notes.", true, Some(2090.0), 2100.0));
        assert_eq!(actions(&o).len(), 1);
    }

    #[test]
    fn first_speech_end_wins_and_resets_on_text_change() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", false, None, 0.0));
        e.on_transcript(20.0, &tr(1, "robin open calculator", false, Some(100.0), 20.0));
        e.on_transcript(30.0, &tr(1, "robin open calculator", false, Some(500.0), 30.0));
        let id = action_id(&e.tick(250.0));
        e.on_transcript(300.0, &tr(1, "robin open calculator", false, Some(900.0), 300.0));
        e.on_action_result(350.0, &id, true, None, 340.0);
        let o = e.on_transcript(360.0, &tr(1, "robin open calculator", true, Some(950.0), 360.0));
        let v = audits(&o)[0];
        assert_eq!(v["ms"]["speech_end_to_dispatch"], 150.0);
        assert_eq!(v["ms"]["speech_end_to_done"], 240.0);
    }

    #[test]
    fn timing_uses_the_speech_end_in_the_same_message() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open calculator", true, Some(-100.0), 0.0));
        let id = action_id(&o);
        let o = e.on_action_result(50.0, &id, true, None, 40.0);
        assert_eq!(audits(&o)[0]["ms"]["speech_end_to_dispatch"], 100.0);
    }

    #[test]
    fn timing_is_null_when_no_speech_end_arrives() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        let id = action_id(&o);
        let o = e.on_action_result(50.0, &id, true, None, 40.0);
        let v = audits(&o)[0];
        assert!(v["ms"]["speech_end_to_dispatch"].is_null());
        assert!(v["ms"]["speech_end_to_heard"].is_null());
    }

    #[test]
    fn pending_waits_30_seconds() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "robin open calculator", true, None, 0.0));
        assert!(e.tick(29_000.0).is_empty());
        let o = e.tick(30_000.0);
        assert_eq!(audits(&o)[0]["error"], "timeout");
        assert_eq!(last_presence(&o).1.as_deref(), Some("Couldn\u{2019}t open Calculator"));
    }

    fn looks(o: &[Out]) -> Vec<&crate::look::Hook> {
        o.iter().filter_map(|x| if let Out::Look(h) = x { Some(h) } else { None }).filter(|h| **h != crate::look::Hook::Woke).collect()
    }

    #[test]
    fn look_question_needs_the_wake_word_and_acts_on_final() {
        use crate::look::Hook;
        let mut e = eng();
        // a pause after the question: a guess goes out, nothing is marked as acted yet
        let o = e.on_transcript(0.0, &tr(1, "Robin, where is the search box", false, Some(0.0), 0.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: false, question: Some(_), .. }]));
        let o = e.on_transcript(10.0, &tr(1, "Robin, where is the search box?", true, Some(0.0), 10.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: true, question: Some(_), .. }]));
        assert!(states(&o).contains(&PresenceState::Acting));
        assert!(audits(&o).is_empty(), "not counted as ignored");
        // no wake word: in the follow-up window after it acted, a question still counts
        let o = e.on_transcript(1000.0, &tr(2, "where is the search box", true, Some(990.0), 1000.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: true, question: Some(_), .. }]));
        // room talk that is not a question does not
        let o = e.on_transcript(2000.0, &tr(3, "lunch was good", true, Some(1990.0), 2000.0));
        assert!(looks(&o).iter().all(|h| !matches!(h, Hook::Ask { question: Some(_), .. })));
        // and without any window, nothing
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "where is the search box", true, Some(0.0), 0.0));
        assert!(looks(&o).is_empty());
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Where is the search box? Robin said so.", true, Some(0.0), 0.0));
        assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })));
        // clear
        let o = e.on_transcript(100.0, &tr(2, "Robin, clear.", true, Some(90.0), 100.0));
        assert_eq!(looks(&o), vec![&Hook::Clear]);
        // a command still opens apps
        let o = e.on_transcript(200.0, &tr(3, "Robin, open Notes.", true, Some(190.0), 200.0));
        assert_eq!(actions(&o).len(), 1);
    }

    #[test]
    fn quick_note_does_not_quit_notes() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, quick note", false, Some(0.0), 0.0));
        assert!(actions(&e.tick(1000.0)).is_empty());
        let o = e.on_transcript(1100.0, &tr(1, "Robin, quick note.", true, Some(0.0), 1100.0));
        assert!(actions(&o).is_empty());
        // the exact name still quits
        let o = e.on_transcript(5000.0, &tr(2, "Robin, quit Notes.", true, Some(4990.0), 5000.0));
        assert!(matches!(actions(&o)[..], [Outgoing::Action { action: Action::QuitApp { .. }, .. }]));
    }

    #[test]
    fn question_after_a_bare_wake_word_is_asked() {
        use crate::look::Hook;
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        let o = e.on_transcript(1500.0, &tr(2, "Where is the save button?", true, Some(1490.0), 1500.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: true, question: Some(q), .. }] if q == "where is the save button"));
        assert!(states(&o).contains(&PresenceState::Acting));
        // not after the window
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        let o = e.on_transcript(FOLLOW_MS + 100.0, &tr(2, "Where is the save button?", true, None, FOLLOW_MS + 100.0));
        assert!(looks(&o).is_empty());
        // but in the window after a command it does ("Robin, open WhatsApp" … "what's the last message?")
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        let o = e.on_transcript(1000.0, &tr(2, "Whats the last message?", true, None, 1000.0));
        assert!(matches!(looks(&o)[..], [Hook::Ask { is_final: true, question: Some(_), .. }]));
        assert!(states(&o).contains(&PresenceState::Acting));
    }

    #[test]
    fn room_talk_while_looking_leaves_the_mark_alone() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, where is the search box?", true, Some(0.0), 0.0));
        e.set_look_busy(0.0, true, false);
        // inside the follow-up window, no wake word
        let o = e.on_transcript(500.0, &tr(2, "and then we went home", false, None, 500.0));
        assert!(states(&o).is_empty(), "{o:?}");
        let o = e.on_transcript(900.0, &tr(2, "and then we went home.", true, Some(890.0), 900.0));
        assert!(states(&o).is_empty(), "{o:?}");
        // the wake word still shows
        let o = e.on_transcript(1500.0, &tr(3, "Robin, open Calculator", false, None, 1500.0));
        assert!(!states(&o).is_empty());
        e.set_look_busy(0.0, false, true);
        let o = e.on_transcript(1600.0, &tr(4, "something else", false, None, 1600.0));
        assert!(states(&o).contains(&PresenceState::Listening), "follow-up window shows again once the answer is up");
    }

    #[test]
    fn wake_word_warms_the_model_once_per_utterance() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin", false, None, 0.0));
        assert_eq!(o.iter().filter(|x| matches!(x, Out::Look(crate::look::Hook::Woke))).count(), 1);
        let o = e.on_transcript(50.0, &tr(1, "Robin open", false, None, 50.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Woke))));
        let o = e.on_transcript(5000.0, &tr(2, "hello there", false, None, 5000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Woke))));
    }

    fn requests(o: &[Out]) -> Vec<String> {
        o.iter().filter_map(|x| if let Out::DiagramRequest { text, .. } = x { Some(text.clone()) } else { None }).collect()
    }

    #[test]
    fn while_drawing_anything_said_to_robin_goes_to_the_drawing() {
        let mut e = eng();
        e.set_drawing(true);
        // partials never send a request
        let o = e.on_transcript(0.0, &tr(1, "Robin, add a box called", false, Some(0.0), 0.0));
        assert!(requests(&o).is_empty());
        let o = e.on_transcript(400.0, &tr(1, "Robin, add a box called Payments.", true, Some(300.0), 400.0));
        assert_eq!(requests(&o), vec!["add a box called payments"]);
        assert!(matches!(o.iter().find_map(|x| if let Out::DiagramRequest { speech_end, .. } = x { Some(*speech_end) } else { None }), Some(Some(300.0))));
        assert_eq!(last_presence(&o), (PresenceState::Heard, Some(DRAWING_REQUEST.into())));
        assert!(e.addressed(1));
        // commands keep working and are not requests
        let o = e.on_transcript(1000.0, &tr(2, "Robin, open Calculator.", true, Some(900.0), 1000.0));
        assert_eq!(actions(&o).len(), 1);
        assert!(requests(&o).is_empty());
        let o = e.on_transcript(20_000.0, &tr(3, "Robin, where is the export button?", true, Some(19_900.0), 20_000.0));
        assert!(requests(&o).is_empty());
        assert!(o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Ask { question: Some(_), .. }))));
        // "Robin." then the request in its own utterance
        e.on_transcript(30_000.0, &tr(4, "Robin.", true, Some(29_900.0), 30_000.0));
        let o = e.on_transcript(31_000.0, &tr(5, "connect payments to orders", true, Some(30_900.0), 31_000.0));
        assert_eq!(requests(&o), vec!["connect payments to orders"]);
        // talk without the wake word is not a request
        let o = e.on_transcript(60_000.0, &tr(6, "and then the API writes to Postgres", true, Some(59_900.0), 60_000.0));
        assert!(requests(&o).is_empty());
        // ...but an order with a drawing verb is, and a way out ends the drawing without the wake word
        let o = e.on_transcript(62_000.0, &tr(60, "Draw circle.", true, Some(61_900.0), 62_000.0));
        assert_eq!(requests(&o), vec!["draw circle"]);
        assert!(e.addressed(60));
        let o = e.on_transcript(63_000.0, &tr(61, "OK, let's draw a mouse", true, Some(62_900.0), 63_000.0));
        assert_eq!(requests(&o), vec!["draw a mouse"]);
        let o = e.on_transcript(64_000.0, &tr(62, "make sure the API is fast", true, Some(63_900.0), 64_000.0));
        assert!(requests(&o).is_empty());
        for (i, t) in ["Add Sarah to the invite.", "Link is in the chat.", "Remove him from the thread.", "Delete that email later."].iter().enumerate() {
            let o = e.on_transcript(64_100.0 + i as f64, &tr(62_000 + i as i64, t, true, Some(64_000.0), 64_100.0 + i as f64));
            assert!(requests(&o).is_empty(), "{t}");
        }
        let o = e.on_transcript(64_200.0, &tr(62_100, "Add a box for payments.", true, Some(64_100.0), 64_200.0));
        assert_eq!(requests(&o), vec!["add a box for payments"]);
        // a request without the wake word does not open the follow-up window: "open Calculator" after it is talk
        let o = e.on_transcript(64_300.0, &tr(62_200, "open Calculator", true, Some(64_250.0), 64_300.0));
        assert!(actions(&o).is_empty());
        // the drawing took a late text as talk already: its final is not drawn again as a request
        e.on_transcript(64_400.0, &tr(62_300, "Draw a square", false, Some(64_400.0), 64_400.0));
        let o = e.on_transcript(66_000.0, &tr(62_300, "Draw a square.", true, Some(64_400.0), 66_000.0));
        assert!(requests(&o).is_empty());
        let o = e.on_transcript(64_500.0, &tr(62_400, "Get out of", false, None, 64_500.0));
        assert!(!o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)));
        let o = e.on_transcript(65_000.0, &tr(62_400, "Get out of drawing mode.", true, Some(64_900.0), 65_000.0));
        assert!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)));
        assert!(requests(&o).is_empty());
        // "Robin, stop" alone stops the drawing, "never mind" only clears the ink; fillers ask nothing
        for (i, (t, stops)) in [("Robin, stop.", true), ("Robin, stop that.", true), ("Robin, cancel.", true), ("Robin, cancel that.", true), ("Robin, never mind.", false)].iter().enumerate() {
            let at = 70_000.0 + i as f64 * 1000.0;
            let o = e.on_transcript(at, &tr(70_000 + i as i64, t, true, Some(at - 100.0), at));
            assert_eq!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)), *stops, "{t}");
        }
        let o = e.on_transcript(80_000.0, &tr(80_000, "Robin, um.", true, Some(79_900.0), 80_000.0));
        assert!(requests(&o).is_empty());
    }

    #[test]
    fn without_drawing_the_same_words_are_not_understood() {
        let mut e = eng();
        let o = e.on_transcript(400.0, &tr(1, "Robin, add a box called Payments.", true, Some(300.0), 400.0));
        assert!(requests(&o).is_empty());
        assert_eq!(last_presence(&o), (PresenceState::Error, Some(CAN_DO.into())));
        let o = e.on_transcript(1000.0, &tr(2, "Robin, stop.", true, Some(900.0), 1000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))));
    }

    #[test]
    fn a_first_draw_order_opens_the_board_and_is_drawn() {
        let mut e = eng();
        let partial = e.on_transcript(0.0, &tr(1, "Robin, draw the checkout", false, None, 0.0));
        assert!(requests(&partial).is_empty() && !partial.iter().any(|x| matches!(x, Out::Diagram(_))));
        let o = e.on_transcript(400.0, &tr(1, "Robin, draw the checkout flow.", true, Some(300.0), 400.0));
        let start = o.iter().position(|x| *x == Out::Diagram(crate::diagram::DiagramCmd::Start { topic: None }));
        let order = o.iter().position(|x| matches!(x, Out::DiagramRequest { .. }));
        assert!(start.is_some() && start < order, "{o:?}");
        assert_eq!(requests(&o), vec!["draw the checkout flow"]);
        assert!(looks(&o).iter().all(|h| !matches!(h, crate::look::Hook::Ask { question: Some(_), .. })));
        // without Robin's name it is talk
        let o = eng().on_transcript(400.0, &tr(1, "Draw the checkout flow.", true, Some(300.0), 400.0));
        assert!(requests(&o).is_empty());
    }

    #[test]
    fn while_drawing_pointing_at_a_shape_goes_to_the_board() {
        use crate::look::Hook;
        let asks = |o: &[Out]| looks(o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. }));
        for (text, board) in [
            ("Robin, point at the gateway.", true), ("Robin, where is the orders database?", true), ("Robin, point at that.", true),
            ("Robin, point at the login button.", false), ("Robin, where is the export menu?", false), ("Robin, point to the wifi icon.", false),
        ] {
            let mut e = eng();
            e.set_drawing(true);
            e.set_board(&names(&["API Gateway", "Orders Database", "Login Page"]));
            let o = e.on_transcript(0.0, &tr(1, text, true, Some(0.0), 0.0));
            assert_eq!((requests(&o).len() == 1, asks(&o)), (board, !board), "{text} {o:?}");
        }
    }

    #[test]
    fn a_cut_piece_can_only_draw_ask_and_stop_things() {
        use crate::{agents, guide, hands, history, jobs, notify, teach};
        for o in [
            Out::Send(Outgoing::Action { id: "a1".into(), action: Action::RestartApp }), Out::Hands(hands::Hook::Approve), Out::Hands(hands::Hook::Resume),
            Out::Teach(teach::Hook::Review), Out::Teach(teach::Hook::AskTopic), Out::Jobs(jobs::Hook::Cancel), Out::Agents(agents::Hook::Status),
            Out::Guide(guide::Hook::Run), Out::Notify(notify::Hook::Ask), Out::History(history::Hook::Refresh), Out::WhatNext,
            Out::ForgetContact { name: "Mara".into() },
        ] {
            assert!(!part_may(&o), "{o:?}");
        }
        for o in [Out::Hands(hands::Hook::Stop), Out::Teach(teach::Hook::Stop), Out::Diagram(crate::diagram::DiagramCmd::Stop), Out::Look(crate::look::Hook::Clear)] {
            assert!(part_may(&o), "{o:?}");
        }
    }

    /// A final while drawing, with `labels` on the board: where it went.
    fn routed(labels: &[&str], text: &str) -> (Vec<String>, bool) {
        let mut e = eng();
        e.set_drawing(true);
        e.set_board(&names(labels));
        let o = e.on_transcript(0.0, &tr(1, text, true, Some(0.0), 0.0));
        (requests(&o), looks(&o).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(_), .. })))
    }

    #[test]
    fn pointing_at_a_shape_the_words_name_goes_to_the_board() {
        let board = ["Login Page", "Home Screen", "API Gateway", "Orders Database", "Payment Link"];
        for text in [
            // a whole label, though it says page, screen or link
            "Robin, point at the login page.", "Robin, where is the home screen?", "Robin, where's the payment link?",
            // one word or a plural is enough for every way to ask
            "Robin, show me the gateway.", "Robin, find the gateway.", "Robin, point at the databases.", "Robin, circle the gateway.",
        ] {
            let (asked, look) = routed(&board, text);
            assert_eq!((asked.len(), look), (1, false), "{text}");
        }
        // one word of a label next to a word for the screen stays a question about the screen
        for text in ["Robin, where is the login screen?", "Robin, show me the home button."] {
            assert_eq!(routed(&board, text), (vec![], true), "{text}");
        }
    }

    #[test]
    fn misheard_pointing_counts_only_when_it_names_one_shape() {
        let board = ["Payment Gateway", "Order Service", "Job Queue", "Audit Service"];
        for (text, to) in [
            ("Robin going to the payment gateway", "payment gateway"), ("Robin going at the queue", "queue"),
            ("Robin coins at the payment gateway", "payment gateway"), ("Robin coins to the queue", "queue"),
            ("Robin, I like the order service.", "order service"), ("Robin, point of the payment gateway.", "payment gateway"),
            ("Robin pointed the queue", "queue"), ("Robin pointed at the queue", "queue"), ("Robin pointed to the queue", "queue"),
            ("Robin, find out the payment gateway.", "payment gateway"),
        ] {
            assert_eq!(routed(&board, text), (vec![format!("point at the {to}")], false), "{text}");
        }
        // two shapes, or none: the words are left as they were said
        assert_eq!(routed(&board, "Robin, I like the service.").0, ["i like the service"]);
        assert_eq!(routed(&board, "Robin, going to the shop.").0, ["going to the shop"]);
        // real verbs, and words not said to Robin
        assert_eq!(routed(&board, "Robin, connect the queue to the order service.").0, ["connect the queue to the order service"]);
        for text in ["I like the payment gateway.", "Going to the queue."] {
            assert_eq!(routed(&board, text), (vec![], false), "{text}");
        }
    }

    #[test]
    fn in_the_follow_up_window_pointing_needs_no_wake_word() {
        let mut e = eng();
        e.set_drawing(true);
        e.set_board(&names(&["API Gateway", "Orders Database"]));
        e.on_transcript(0.0, &tr(1, "Robin, point at the gateway.", true, Some(0.0), 0.0));
        let o = e.on_transcript(3000.0, &tr(2, "Now point at the database.", true, Some(2900.0), 3000.0));
        assert_eq!(requests(&o).len(), 1, "{o:?}");
        let o = e.on_transcript(4000.0, &tr(3, "Point at the door.", true, Some(3900.0), 4000.0));
        assert!(requests(&o).is_empty());
        let o = e.on_transcript(60_000.0, &tr(4, "Now point at the database.", true, Some(59_900.0), 60_000.0));
        assert!(requests(&o).is_empty(), "the window closed");
    }

    #[test]
    fn talk_of_finishing_the_diagram_does_not_stop_it() {
        use crate::diagram::DiagramCmd;
        let mut e = eng();
        e.set_drawing(true);
        for (n, text) in [(1, "Okay, let's finish the diagram."), (2, "Let's finish drawing.")] {
            let o = e.on_transcript(n as f64 * 1000.0, &tr(n, text, true, Some(n as f64 * 1000.0), n as f64 * 1000.0));
            assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))), "{text}");
        }
        let o = e.on_transcript(30_000.0, &tr(3, "Robin, let's start over.", true, Some(30_000.0), 30_000.0));
        assert!(o.contains(&Out::Diagram(DiagramCmd::Clear)));
        let o = e.on_transcript(60_000.0, &tr(4, "Robin, let's finish the diagram.", true, Some(60_000.0), 60_000.0));
        assert!(o.contains(&Out::Diagram(DiagramCmd::Stop)));
    }

    #[test]
    fn marks_on_the_screen_and_figures_of_speech_open_no_board() {
        use crate::look::Hook;
        for (text, question) in [
            ("Robin, draw a circle around the save button.", Some("circle the save button")),
            ("Robin, draw an arrow to the export menu.", Some("highlight the export menu")),
            ("Robin, draw attention to the deadline in this email.", Some("highlight the deadline in this email")),
            ("Robin, draw a conclusion from this chart.", None), ("Robin, draw the line somewhere.", None), ("Robin, I draw a blank.", None),
        ] {
            let o = eng().on_transcript(0.0, &tr(1, text, true, Some(0.0), 0.0));
            assert!(requests(&o).is_empty() && !o.iter().any(|x| matches!(x, Out::Diagram(_))), "{text}: {o:?}");
            if let Some(q) = question {
                assert!(looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(x), .. } if x == q)), "{text}: {o:?}");
            }
        }
        // a shape to draw is still a drawing, also one with a line in it
        for text in ["Robin, draw a circle.", "Robin, draw a box for payments.", "Robin, draw a line from login to home."] {
            let o = eng().on_transcript(0.0, &tr(1, text, true, Some(0.0), 0.0));
            assert_eq!(requests(&o).len(), 1, "{text}");
        }
    }

    #[test]
    fn an_order_the_drawing_took_in_part_is_not_drawn_twice() {
        let mut e = eng();
        e.set_drawing(true);
        e.on_transcript(0.0, &tr(1, "Draw a square", false, Some(0.0), 0.0));
        // after a pause the same utterance goes on
        e.on_transcript(3000.0, &tr(1, "Draw a square and then", false, None, 3000.0));
        let o = e.on_transcript(5000.0, &tr(1, "Draw a square and then a circle.", true, Some(4500.0), 5000.0));
        assert!(requests(&o).is_empty(), "{o:?}");
        assert!(!e.addressed(1), "the rest still reaches the drawing as talk");
        // the same without a pause: the drawing takes a part of long talk
        let long = "draw a box for the app that sends every order to the gateway which checks it and signs it and sends it on to the worker that stores it in";
        assert_eq!(long.split(' ').count(), crate::diagram::LONG_WORDS);
        e.on_transcript(20_000.0, &tr(2, long, false, None, 20_000.0));
        let o = e.on_transcript(21_000.0, &tr(2, &format!("{long} the database."), true, Some(20_900.0), 21_000.0));
        assert!(requests(&o).is_empty(), "{o:?}");
    }

    #[test]
    fn a_long_order_without_the_name_is_still_a_request() {
        for order in [
            "highlight the payment service and the order service and the warehouse and the email worker and the customer because those five are new",
            "okay let's remove the arrow from the payment service to the old warehouse because the orders go to the new one in Lyon now",
        ] {
            let w: Vec<&str> = order.split(' ').collect();
            let mut e = eng();
            e.set_drawing(true);
            let mut k = crate::diagram::Tracker::new();
            for n in 1..=w.len() {
                let now = n as f64 * 300.0;
                let t = tr(1, &w[..n].join(" "), n == w.len(), (n == w.len()).then_some(now), now);
                let o = e.on_transcript(now, &t);
                if n < w.len() {
                    assert!(k.on_transcript(now, &t, false).is_empty(), "the drawing took a part of it at {n} words");
                } else {
                    assert_eq!(requests(&o).len(), 1, "{o:?}");
                }
            }
        }
    }

    #[test]
    fn restart_needs_the_wake_word_and_the_final_text() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, restart", false, Some(0.0), 0.0));
        assert!(actions(&o).is_empty());
        assert!(actions(&e.tick(5000.0)).is_empty(), "never on a partial");
        let o = e.on_transcript(5100.0, &tr(1, "Robin, restart.", true, Some(0.0), 5100.0));
        assert!(matches!(actions(&o)[..], [Outgoing::Action { action: Action::RestartApp, .. }]));
        // in the follow-up window, without the wake word: nothing
        let o = e.on_transcript(6000.0, &tr(2, "restart", true, Some(5900.0), 6000.0));
        assert!(actions(&o).is_empty());
        // while drawing it is still a restart, not a request
        e.set_drawing(true);
        let o = e.on_transcript(20_000.0, &tr(3, "Robin, restart yourself.", true, Some(19_900.0), 20_000.0));
        assert_eq!(actions(&o).len(), 1);
        assert!(requests(&o).is_empty());
    }

    #[test]
    fn talk_about_robin_is_never_a_request_or_command() {
        let mut e = eng();
        e.set_drawing(true);
        let o = e.on_transcript(400.0, &tr(1, "Robin said the API is slow.", true, Some(300.0), 400.0));
        assert!(requests(&o).is_empty());
        assert!(states(&o).iter().all(|s| *s == PresenceState::Idle || *s == PresenceState::Listening), "{o:?}");
        assert!(!e.addressed(1));
        let o = e.on_transcript(2000.0, &tr(2, "Robin started drawing the new flow yesterday.", true, Some(1900.0), 2000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))));
        assert!(requests(&o).is_empty());
        assert!(!e.addressed(2));
        // its first partial was only "Robin"
        e.on_transcript(2500.0, &tr(30, "Robin", false, None, 2500.0));
        let o = e.on_transcript(2600.0, &tr(30, "Robin said the API is slow.", true, Some(2550.0), 2600.0));
        assert!(requests(&o).is_empty());
        assert!(!e.addressed(30));
        // in the window a bare "Robin." opened, too
        e.on_transcript(3000.0, &tr(31, "Robin.", true, Some(2900.0), 3000.0));
        let o = e.on_transcript(4000.0, &tr(32, "Robin was right about the cache.", true, Some(3900.0), 4000.0));
        assert!(requests(&o).is_empty());
        assert!(!e.addressed(32));
        // not drawing: silent, no "Try open…"
        let mut e = eng();
        let o = e.on_transcript(400.0, &tr(1, "Robin said open Calculator.", true, Some(300.0), 400.0));
        assert!(actions(&o).is_empty());
        assert!(!states(&o).contains(&PresenceState::Error));
        // the exact misheard command still works
        let o = e.on_transcript(1000.0, &tr(2, "Robin, started a diagram.", true, Some(900.0), 1000.0));
        assert!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Start { topic: None })));
    }

    #[test]
    fn while_drawing_requests_about_the_board_go_to_the_drawing() {
        let mut e = Engine::new(AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/Applications/Payment.app".into(), Some("com.example.payment")),
        ]));
        // not drawing: "open Payments" is a near-miss for the Payment app
        let o = e.on_transcript(400.0, &tr(1, "Robin, open Payments.", true, Some(300.0), 400.0));
        assert_eq!(actions(&o).len(), 1);
        e.set_drawing(true);
        e.set_board(&names(&["Payments", "Calculator", "Orders DB"]));
        // a fuzzy app name that names a shape on the board: the drawing
        let o = e.on_transcript(20_000.0, &tr(2, "Robin, open Payments.", true, Some(19_900.0), 20_000.0));
        assert!(actions(&o).is_empty(), "{o:?}");
        assert_eq!(requests(&o), vec!["open payments"]);
        // an exact app name still opens the app
        let o = e.on_transcript(40_000.0, &tr(3, "Robin, open Calculator.", true, Some(39_900.0), 40_000.0));
        assert_eq!(actions(&o).len(), 1);
        // highlight / circle / show me / find a shape: the drawing, and no screen capture on the pause
        let o = e.on_transcript(60_000.0, &tr(4, "Robin, highlight the Payments box", false, Some(59_900.0), 60_000.0));
        assert!(looks(&o).is_empty(), "{o:?}");
        let o = e.on_transcript(60_400.0, &tr(4, "Robin, highlight the Payments box.", true, Some(59_900.0), 60_400.0));
        assert!(looks(&o).is_empty());
        assert_eq!(requests(&o), vec!["highlight the payments box"]);
        for (n, text) in [(5, "Robin, circle the orders DB."), (6, "Robin, show me the Payments node."), (7, "Robin, find the box for orders DB."), (8, "Robin, make Payments red."), (9, "Robin, connect Payments to the orders DB."), (10, "Robin, delete the arrow."), (11, "Robin, highlight the DB."), (12, "Robin, highlight orders.")] {
            let o = e.on_transcript(80_000.0 + n as f64 * 20_000.0, &tr(n, text, true, Some(79_900.0 + n as f64 * 20_000.0), 80_000.0 + n as f64 * 20_000.0));
            assert_eq!(requests(&o).len(), 1, "{text}: {o:?}");
            assert!(looks(&o).is_empty(), "{text}");
        }
        // a shape on the board is pointed at there; other questions about the screen stay with Look
        let o = e.on_transcript(300_000.0, &tr(20, "Robin, where is the Payments box?", true, Some(299_900.0), 300_000.0));
        assert_eq!(requests(&o), vec!["where is the payments box"]);
        assert!(looks(&o).is_empty());
        let o = e.on_transcript(320_000.0, &tr(21, "Robin, show me the export button.", true, Some(319_900.0), 320_000.0));
        assert!(requests(&o).is_empty());
        assert!(matches!(looks(&o)[..], [crate::look::Hook::Ask { question: Some(_), .. }]));
        let o = e.on_transcript(340_000.0, &tr(22, "Robin, what's this?", true, Some(339_900.0), 340_000.0));
        assert!(matches!(looks(&o)[..], [crate::look::Hook::Ask { question: Some(_), .. }]));
        // clear: the board (and any ink)
        for (n, text) in [(23, "Robin, clear the board."), (24, "Robin, clear it."), (25, "Robin, clear.")] {
            let o = e.on_transcript(400_000.0 + n as f64 * 20_000.0, &tr(n, text, true, Some(399_900.0 + n as f64 * 20_000.0), 400_000.0 + n as f64 * 20_000.0));
            assert!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Clear)), "{text}: {o:?}");
            assert!(requests(&o).is_empty());
        }
        // not drawing: "clear" is Look's again
        e.set_drawing(false);
        let o = e.on_transcript(1_000_000.0, &tr(40, "Robin, clear.", true, Some(999_900.0), 1_000_000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))));
        assert_eq!(looks(&o), vec![&crate::look::Hook::Clear]);
    }

    #[test]
    fn highlighting_a_thing_not_on_the_board_is_a_screen_question() {
        let mut e = eng();
        e.set_drawing(true);
        e.set_board(&names(&["Postgres Database", "Our API"]));
        let o = e.on_transcript(1000.0, &tr(1, "Robin, highlight the database.", true, Some(900.0), 1000.0));
        assert_eq!(requests(&o), vec!["highlight the database"]);
        let o = e.on_transcript(20_000.0, &tr(2, "Robin, highlight the export button.", true, Some(19_900.0), 20_000.0));
        assert!(requests(&o).is_empty());
        assert!(matches!(looks(&o)[..], [crate::look::Hook::Ask { question: Some(_), .. }]));
        // "our" is a filler: it names nothing
        let o = e.on_transcript(40_000.0, &tr(3, "Robin, highlight our menu.", true, Some(39_900.0), 40_000.0));
        assert!(requests(&o).is_empty());
        // a control on the screen whose name shares a word with a box: the screen
        e.set_board(&names(&["Login Page", "HR Sends Welcome Email"]));
        for (n, t) in [(4, "Robin, highlight the login button."), (5, "Robin, circle the email field.")] {
            let o = e.on_transcript(60_000.0 + n as f64 * 20_000.0, &tr(n, t, true, Some(59_900.0 + n as f64 * 20_000.0), 60_000.0 + n as f64 * 20_000.0));
            assert!(requests(&o).is_empty(), "{t}");
        }
        // taking the highlight off, and "highlight it": the board
        for (n, t) in [(10, "Robin, clear the highlight."), (11, "Robin, stop highlighting."), (12, "Robin, unhighlight it."), (13, "Robin, highlight it."), (14, "Robin, highlight the login page.")] {
            let o = e.on_transcript(300_000.0 + n as f64 * 20_000.0, &tr(n, t, true, Some(299_900.0 + n as f64 * 20_000.0), 300_000.0 + n as f64 * 20_000.0));
            assert_eq!(requests(&o).len(), 1, "{t}: {o:?}");
        }
    }

    fn hands_hooks(o: &[Out]) -> Vec<&crate::hands::Hook> {
        o.iter().filter_map(|x| if let Out::Hands(h) = x { Some(h) } else { None }).collect()
    }

    fn goal(o: &[Out]) -> Option<String> {
        hands_hooks(o).iter().find_map(|h| if let crate::hands::Hook::Start { goal, .. } = h { Some(goal.clone()) } else { None })
    }

    #[test]
    fn task_verbs_go_to_hands() {
        use crate::look::Hook;
        for (line, g) in [
            ("Robin, type hello world.", "type hello world"), ("Robin, can you make a new note that says milk", "make a new note that says milk"),
            ("Robin, close this window", "close this window"), ("Robin, find the invoice and open it", "find the invoice and open it"),
            ("Robin, turn on dark mode", "turn on dark mode"), ("Robin, please send this to Dana", "send this to Dana"),
            ("Robin, rename draft.txt to final.txt.", "rename draft.txt to final.txt"), ("Robin, write milk on a new line", "write milk on a new line"), ("Robin, check my mail", "check my mail"),
        ] {
            let mut e = eng();
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert_eq!(goal(&o).as_deref(), Some(g), "{line}");
            assert!(!looks(&o).iter().any(|h| matches!(h, Hook::Ask { question: Some(_), .. })), "{line}");
            assert!(actions(&o).is_empty() && audits(&o).is_empty(), "{line}");
        }
        // never on a partial
        let mut e = eng();
        assert!(goal(&e.on_transcript(0.0, &tr(1, "Robin, type hello", false, Some(0.0), 0.0))).is_none());
        // questions stay with Look, commands with the grammar, board talk with the drawing, statements nowhere
        for line in ["Robin, find the save button", "Robin, where is the send button", "Robin, open Notes", "Robin, close Notes", "Robin, add a box called Payments.", "Robin said type hello", "type hello world"] {
            let mut e = eng();
            assert!(goal(&e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0))).is_none(), "{line}");
        }
        let mut e = eng();
        e.set_drawing(true);
        let o = e.on_transcript(0.0, &tr(1, "Robin, rename Orders to Checkout", true, Some(0.0), 0.0));
        assert!(goal(&o).is_none() && requests(&o).len() == 1);
        // after a bare "Robin." the next utterance counts
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        assert_eq!(goal(&e.on_transcript(1000.0, &tr(2, "type hello", true, Some(1000.0), 1000.0))).as_deref(), Some("type hello"));
        // in the follow-up window only when the verb comes first
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        assert!(goal(&e.on_transcript(1000.0, &tr(2, "so can you type hello", true, Some(1000.0), 1000.0))).is_none());
        assert_eq!(goal(&e.on_transcript(2000.0, &tr(3, "type hello", true, Some(2000.0), 2000.0))).as_deref(), Some("type hello"));
    }

    #[test]
    fn replies_to_a_task_need_no_wake_word_while_it_waits_or_is_paused() {
        use crate::hands::{Hook as H, Mode};
        let mut e = eng();
        e.set_hands(-1000.0, Mode::Waiting);
        assert_eq!(hands_hooks(&e.on_transcript(0.0, &tr(1, "Yes.", true, Some(0.0), 0.0))), vec![&H::Approve]);
        assert_eq!(hands_hooks(&e.on_transcript(1000.0, &tr(2, "No, I meant the other one.", true, Some(0.0), 1000.0))).len(), 0, "not an exact reply");
        assert_eq!(hands_hooks(&e.on_transcript(2000.0, &tr(3, "Robin, no.", true, Some(0.0), 2000.0))), vec![&H::Deny]);
        assert!(hands_hooks(&e.on_transcript(3000.0, &tr(4, "yes I think so", true, Some(0.0), 3000.0))).is_empty());
        e.set_hands(-1000.0, Mode::Paused);
        assert_eq!(hands_hooks(&e.on_transcript(4000.0, &tr(5, "Go on.", true, Some(0.0), 4000.0))), vec![&H::Resume]);
        assert_eq!(hands_hooks(&e.on_transcript(5000.0, &tr(6, "stop", true, Some(0.0), 5000.0))), vec![&H::Stop]);
        // while it runs, stop needs the name, and the dismissal clears nothing else
        e.set_hands(-1000.0, Mode::Running);
        assert!(hands_hooks(&e.on_transcript(6000.0, &tr(7, "stop", true, Some(0.0), 6000.0))).is_empty());
        let o = e.on_transcript(7000.0, &tr(8, "Robin, stop.", true, Some(0.0), 7000.0));
        assert_eq!(hands_hooks(&o), vec![&H::Stop]);
        assert!(looks(&o).is_empty() && audits(&o).is_empty());
        // with no task, "yes" is room talk and "Robin, go on" is not a resume
        e.set_hands(-1000.0, Mode::Idle);
        assert!(hands_hooks(&e.on_transcript(8000.0, &tr(9, "yes", true, Some(0.0), 8000.0))).is_empty());
        assert!(hands_hooks(&e.on_transcript(9000.0, &tr(10, "Robin, go on", true, Some(0.0), 9000.0))).is_empty());
    }

    #[test]
    fn a_yes_begun_before_the_card_came_up_approves_nothing() {
        use crate::hands::{Hook as H, Mode};
        let waiting = |text: &str, partial: bool| {
            let mut e = eng();
            // The follow-up window is open, so "send it" could also start a task.
            e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
            e.set_hands(100.0, Mode::Running);
            if partial {
                e.on_transcript(1000.0, &tr(2, text, false, None, 1000.0));
            }
            e.set_hands(1200.0, Mode::Waiting);
            e.on_transcript(1700.0, &tr(2, text, true, Some(1100.0), 1700.0)).into_iter().filter_map(|x| if let Out::Hands(h) = x { Some(h) } else { None }).collect::<Vec<_>>()
        };
        for partial in [true, false] {
            assert!(waiting("Yes.", partial).is_empty());
            assert!(waiting("Send it.", partial).is_empty(), "no new task either");
            assert_eq!(waiting("No.", partial), vec![H::Deny]);
        }
        assert_eq!(waiting("Robin, yes.", true), vec![H::Approve]);
        // The same wait, set again by the main loop, keeps its time.
        let mut e = eng();
        e.set_hands(1200.0, Mode::Waiting);
        e.set_hands(1900.0, Mode::Waiting);
        assert_eq!(hands_hooks(&e.on_transcript(2100.0, &tr(1, "Yes.", true, Some(2000.0), 2100.0))), vec![&H::Approve]);
    }

    fn teach_hooks(o: &[Out]) -> Vec<&crate::teach::Hook> {
        o.iter().filter_map(|x| if let Out::Teach(h) = x { Some(h) } else { None }).collect()
    }

    #[test]
    fn lesson_start_phrases_go_to_teach_not_look_or_hands() {
        use crate::teach::{Hook as T, Kind};
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, teach me Rust ownership.", true, Some(0.0), 0.0));
        assert_eq!(teach_hooks(&o), vec![&T::Start { kind: Kind::Topic, topic: "Rust ownership".into(), socratic: false }]);
        assert!(looks(&o).iter().all(|h| !matches!(h, crate::look::Hook::Ask { question: Some(_), .. })) && goal(&o).is_none());
        let o = e.on_transcript(1000.0, &tr(2, "Robin, explain this code.", true, Some(1000.0), 1000.0));
        assert!(matches!(teach_hooks(&o)[..], [T::Start { kind: Kind::Code, .. }]));
        let o = e.on_transcript(2000.0, &tr(3, "Robin, mock interview for a backend role.", true, Some(2000.0), 2000.0));
        assert!(matches!(teach_hooks(&o)[..], [T::Start { kind: Kind::Interview, .. }]));
        let o = e.on_transcript(3000.0, &tr(4, "Robin, what should I review?", true, Some(3000.0), 3000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Review]);
        let o = e.on_transcript(4000.0, &tr(5, "Robin, forget my progress on Rust.", true, Some(4000.0), 4000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Forget { topic: "Rust".into() }]);
        // Without the wake word, never.
        assert!(teach_hooks(&e.on_transcript(5000.0, &tr(6, "teach me Rust ownership", true, Some(5000.0), 5000.0))).is_empty());
    }

    #[test]
    fn a_lesson_takes_the_next_final_utterance_as_the_answer_and_commands_still_work() {
        use crate::teach::{Hook as T, Mode};
        let answer = |o: &[Out]| teach_hooks(o).iter().find_map(|h| if let T::Answer { text } = h { Some(text.clone()) } else { None });
        let mut e = eng();
        e.set_teach(Mode::Waiting);
        // No wake word, the learner's spelling, final only.
        assert!(teach_hooks(&e.on_transcript(0.0, &tr(1, "The owner frees it", false, None, 0.0))).is_empty());
        let o = e.on_transcript(100.0, &tr(1, "The owner frees it.", true, Some(100.0), 100.0));
        assert_eq!(answer(&o).as_deref(), Some("The owner frees it"));
        // A task verb is an answer, not a task; a question is an answer, not Look.
        let o = e.on_transcript(1000.0, &tr(2, "Robin, delete the reference first?", true, Some(1000.0), 1000.0));
        assert_eq!(answer(&o).as_deref(), Some("delete the reference first"));
        assert!(goal(&o).is_none() && !looks(&o).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(_), .. })));
        // Fillers answer nothing; controls without the wake word.
        assert!(teach_hooks(&e.on_transcript(2000.0, &tr(3, "Um.", true, Some(2000.0), 2000.0))).is_empty());
        assert_eq!(teach_hooks(&e.on_transcript(3000.0, &tr(4, "Stop the lesson.", true, Some(3000.0), 3000.0))), vec![&T::Stop]);
        assert_eq!(teach_hooks(&e.on_transcript(3500.0, &tr(5, "Skip this.", true, Some(3500.0), 3500.0))), vec![&T::Skip]);
        // "Robin, open Notes" still opens Notes.
        let o = e.on_transcript(4000.0, &tr(6, "Robin, open Notes.", true, Some(4000.0), 4000.0));
        assert!(teach_hooks(&o).is_empty());
        assert_eq!(actions(&o).len(), 1);
        // Paused: talk is not an answer, "resume" is.
        e.set_teach(Mode::Paused);
        assert!(answer(&e.on_transcript(5000.0, &tr(7, "The owner frees it.", true, Some(5000.0), 5000.0))).is_none());
        assert_eq!(teach_hooks(&e.on_transcript(6000.0, &tr(8, "Resume.", true, Some(6000.0), 6000.0))), vec![&T::Resume]);
        // No lesson: the same words are room talk, and a task verb starts a task again.
        e.set_teach(Mode::Idle);
        assert!(teach_hooks(&e.on_transcript(7000.0, &tr(9, "The owner frees it.", true, Some(7000.0), 7000.0))).is_empty());
        assert!(goal(&e.on_transcript(8000.0, &tr(10, "Robin, delete the reference.", true, Some(8000.0), 8000.0))).is_some());
    }

    #[test]
    fn explain_this_to_me_is_a_question_for_look_not_a_lesson() {
        use crate::teach::{Hook as T, Kind};
        for (n, line) in ["Robin, explain this to me.", "Robin, explain this error to me.", "Robin, explain what this does to me.", "Robin, help me understand the error.", "Robin, teach me how this works."].iter().enumerate() {
            let mut e = eng();
            let o = e.on_transcript(n as f64, &tr(1, line, true, Some(0.0), 0.0));
            assert!(teach_hooks(&o).is_empty(), "{line}");
            assert!(o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Ask { .. }))), "{line}: {o:?}");
        }
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, explain recursion to me.", true, Some(0.0), 0.0));
        assert_eq!(teach_hooks(&o), vec![&T::Explain { target: crate::teach::Target::Topic("recursion".into()) }], "a topic tour");
        let o = e.on_transcript(1000.0, &tr(2, "Robin, explain this code.", true, Some(1000.0), 1000.0));
        assert!(matches!(teach_hooks(&o)[..], [T::Start { kind: Kind::Code, .. }]), "the code on screen stays a screen lesson");
    }

    #[test]
    fn explain_your_code_and_project_tours_and_their_navigation() {
        use crate::teach::{Hook as T, Nav, Target};
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, explain your code to me.", true, Some(0.0), 0.0));
        assert_eq!(teach_hooks(&o), vec![&T::Explain { target: Target::Robin }]);
        let o = e.on_transcript(1000.0, &tr(2, "Robin, explain this project.", true, Some(1000.0), 1000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Explain { target: Target::Front }]);
        let o = e.on_transcript(2000.0, &tr(3, "Robin, explain the Notchling code.", true, Some(2000.0), 2000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Explain { target: Target::Named("notchling".into()) }]);
        // "How does <name> work": a tour only for a known project; otherwise as before.
        let o = e.on_transcript(3000.0, &tr(4, "Robin, how does notchling work?", true, Some(3000.0), 3000.0));
        assert!(teach_hooks(&o).is_empty());
        e.set_project_names(vec!["notchling".into(), "notchling-web".into()]);
        let o = e.on_transcript(4000.0, &tr(5, "Robin, how does Notchling work?", true, Some(4000.0), 4000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Explain { target: Target::Named("notchling".into()) }]);
        // Busy with a task: not now.
        e.set_hands(-1000.0, crate::hands::Mode::Running);
        let o = e.on_transcript(5000.0, &tr(6, "Robin, explain your code.", true, Some(5000.0), 5000.0));
        assert!(teach_hooks(&o).is_empty());
        assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::Card { text, .. }) if text == crate::teach::BUSY)));
        e.set_hands(-1000.0, crate::hands::Mode::Idle);
        // During a tour: navigation without the wake word; "quiet" needs it.
        e.set_teach(crate::teach::Mode::Waiting);
        e.set_tour(true);
        assert_eq!(teach_hooks(&e.on_transcript(6000.0, &tr(7, "Go deeper.", true, Some(6000.0), 6000.0))), vec![&T::Nav(Nav::Deeper)]);
        assert_eq!(teach_hooks(&e.on_transcript(7000.0, &tr(8, "Why?", true, Some(7000.0), 7000.0))), vec![&T::Nav(Nav::Why)]);
        assert_eq!(teach_hooks(&e.on_transcript(8000.0, &tr(9, "Next.", true, Some(8000.0), 8000.0))), vec![&T::Nav(Nav::Next)]);
        assert_eq!(teach_hooks(&e.on_transcript(9000.0, &tr(10, "Quiet.", true, Some(9000.0), 9000.0))), vec![&T::Answer { text: "Quiet".into() }]);
        assert_eq!(teach_hooks(&e.on_transcript(10_000.0, &tr(11, "Robin, quiet.", true, Some(10_000.0), 10_000.0))), vec![&T::Nav(Nav::Quiet)]);
        // Not touring: "next" is an answer.
        e.set_tour(false);
        assert!(matches!(teach_hooks(&e.on_transcript(11_000.0, &tr(12, "Next.", true, Some(11_000.0), 11_000.0)))[..], [T::Answer { .. }]));
    }

    #[test]
    fn quiet_and_speak_turn_spoken_answers_off_and_on_outside_a_tour() {
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, quiet.", true, Some(0.0), 0.0));
        assert_eq!(o.iter().filter(|x| matches!(x, Out::Send(Outgoing::SpeakStop) | Out::Voice(_))).collect::<Vec<_>>(), vec![&Out::Send(Outgoing::SpeakStop), &Out::Voice(false)]);
        assert!(!o.iter().any(|x| matches!(x, Out::Look(_))), "not a screen question: {o:?}");
        let o = e.on_transcript(1000.0, &tr(2, "Robin, speak.", true, Some(1000.0), 1000.0));
        assert!(o.contains(&Out::Voice(true)) && !o.contains(&Out::Send(Outgoing::SpeakStop)), "{o:?}");
        // Without the wake word it is talk, not a command.
        assert!(!e.on_transcript(20_000.0, &tr(3, "Be quiet.", true, Some(20_000.0), 20_000.0)).iter().any(|x| matches!(x, Out::Voice(_))));
        // During a tour "quiet" is the tour's own mute.
        e.set_teach(crate::teach::Mode::Thinking);
        e.set_tour(true);
        let o = e.on_transcript(30_000.0, &tr(4, "Robin, quiet.", true, Some(30_000.0), 30_000.0));
        assert!(!o.iter().any(|x| matches!(x, Out::Voice(_))) && o.contains(&Out::Teach(crate::teach::Hook::Nav(crate::teach::Nav::Quiet))), "{o:?}");
        // While an answer is being said (no tour): it stops and mutes; "stop talking" only stops.
        let sp = |u: i64, text: &str, t: f64| Transcript { speaking: true, ..tr(u, text, true, Some(t), t) };
        let mut e = eng();
        assert_eq!(e.on_transcript(0.0, &sp(5, "Robin, mute.", 0.0)), vec![Out::Send(Outgoing::SpeakStop), Out::Voice(false)]);
        assert_eq!(e.on_transcript(100.0, &sp(6, "Robin, stop talking.", 100.0)), vec![Out::Send(Outgoing::SpeakStop)]);
        assert_eq!(voice_cmd("Don't talk."), Some(false));
        assert_eq!(e.on_transcript(200.0, &sp(7, "Robin, shut up please.", 200.0)), vec![Out::Send(Outgoing::SpeakStop)]);
        // With nothing being said there is only the mute to ask for: no screen question, and in a lesson no answer.
        for line in ["Robin, stop talking.", "Robin, shut up.", "Robin, be quiet please."] {
            for mode in [crate::teach::Mode::Idle, crate::teach::Mode::Waiting] {
                let mut e = eng();
                e.set_teach(mode);
                let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
                assert!(o.contains(&Out::Voice(false)) && !o.iter().any(|x| matches!(x, Out::Look(_) | Out::Teach(_))), "{line}: {o:?}");
            }
        }
        // "Robin." then "quiet." in the window the bare name opened.
        let mut e = eng();
        e.on_transcript(0.0, &tr(7, "Robin.", true, Some(0.0), 0.0));
        assert!(e.on_transcript(1500.0, &tr(8, "Quiet.", true, Some(1500.0), 1500.0)).contains(&Out::Voice(false)));
        assert_eq!(voice_cmd("talk to me"), Some(true));
        assert_eq!(voice_cmd("talk to Siddarth"), None);
    }

    #[test]
    fn two_apps_in_one_sentence_are_one_task() {
        for line in ["Robin, quit Notes and open Calculator.", "Robin, open Notes and Calculator.", "Robin, open Notes and then quit Calculator."] {
            let o = eng().on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert_eq!(goal(&o).as_deref(), Some(&line["Robin, ".len()..line.len() - 1]));
            assert!(actions(&o).is_empty(), "{line}: {o:?}");
        }
        for line in ["Robin, quit Calculator and then come eat with us", "Robin, quit Notes and quick question for you"] {
            let o = eng().on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(goal(&o).is_none() && actions(&o).is_empty(), "{line}: {o:?}");
        }
    }

    #[test]
    fn a_refused_quit_says_what_to_say() {
        let quit = |e: &mut Engine, line: &str| {
            let o = e.on_transcript(1000.0, &tr(2, line, true, Some(1000.0), 1000.0));
            assert!(actions(&o).is_empty(), "{line}: {o:?}");
            last_presence(&o).1
        };
        assert_eq!(quit(&mut eng2(), "Robin, quit Chrome.").as_deref(), Some("Say \u{201C}Robin, quit Google Chrome\u{201D}"));
        assert_eq!(quit(&mut eng2(), "Robin, quit Finder.").as_deref(), Some("Can\u{2019}t quit Finder"));
        assert_eq!(quit(&mut eng2(), "Robin, quit Frobnicator.").as_deref(), Some("No app called Frobnicator"));
        let mut e = eng2();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        assert_eq!(quit(&mut e, "Quit Notes.").as_deref(), Some("Say \u{201C}Robin, quit Notes\u{201D}"));
    }

    #[test]
    fn a_paused_lesson_is_named_when_a_task_cannot_start() {
        let card = |t: &str| Out::Send(Outgoing::Card { text: t.into(), ttl_ms: 6000, error: false });
        let paused = || {
            let mut e = eng();
            e.set_teach(crate::teach::Mode::Paused);
            e
        };
        for line in ["Robin, make a new note that says milk.", "Robin, open Notes and make a new note."] {
            let o = paused().on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(o.contains(&card(LESSON_PAUSED)) && goal(&o).is_none() && !o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Ask { question: Some(_), .. }))), "{line}: {o:?}");
            assert!(!states(&o).contains(&PresenceState::Error), "{line}: {o:?}");
        }
        // Nor does anything else that waits for the lesson to end: no screenshot instead.
        for line in ["Robin, forget Siddarth.", "Robin, who is Nikhil Sen?", "Robin, refresh my history.", "Robin, what are my agents doing?", "Robin, ask ChatGPT what a monad is.", "Robin, tell the robin agent to run the tests.", "Robin, run this demo."] {
            let mut e = paused();
            e.set_history_names(vec!["nikhil sen".into()]);
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(o.contains(&card(LESSON_PAUSED)) && looks(&o).is_empty(), "{line}: {o:?}");
        }
        let o = paused().on_transcript(0.0, &tr(1, "Robin, help.", true, Some(0.0), 0.0));
        assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::Card { text, .. }) if text == HELP)), "{o:?}");
        assert_eq!(actions(&paused().on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0))).len(), 1);
        // Talk without the name shows nothing.
        let mut e = paused();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        assert!(!e.on_transcript(5000.0, &tr(2, "Make a new note.", true, Some(5000.0), 5000.0)).contains(&card(LESSON_PAUSED)));
    }

    #[test]
    fn intent_cost_named_stop_boundaries() {
        for (id, words, expected) in [
            (1, "\tplease \u{a0}cancel the interview \tthanks\n", true),
            (2, "end the lesson \tend the lesson", true),
            (3, "stop the guide\n", true),
            (4, "nonstop the lesson", false),
            (5, "stop\tthe lesson", false),
            (6, "stop the lesson\tthanks", false),
            (7, "stop the lesson!", false),
            (8, "stop the lesson and stop the tour", false),
        ] {
            assert_eq!(stops_by_name(words), expected, "case {id}");
        }
    }

    #[test]
    fn intent_cost_read_then_stop_by_typing_and_voice() {
        use crate::hands::{Hook, Mode, Trust};

        for typed in [false, true] {
            let mut e = eng();
            let out = if typed {
                e.on_typed(0.0, "read my older reminders", &[])
            } else {
                e.on_transcript(0.0, &tr(1, "Robin, read my older reminders", true, Some(0.0), 0.0))
            };
            assert_eq!(goal(&out).as_deref(), Some("read my older reminders"), "typed {typed}");
            assert!(matches!(hands_hooks(&out).as_slice(), [Hook::Start { trust: Trust::User, .. }]), "typed {typed}");
            assert!(!looks(&out).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(_), .. })), "typed {typed}");

            e.set_hands(100.0, Mode::Running);
            let out = if typed {
                e.on_typed(1000.0, "please end the task then end the task", &[])
            } else {
                e.on_transcript(1000.0, &tr(2, "Robin, please end the task then end the task", true, Some(1000.0), 1000.0))
            };
            assert_eq!(hands_hooks(&out), [&Hook::Stop], "typed {typed}");
        }
    }

    #[test]
    fn a_stop_by_name_stops_what_runs_or_says_that_nothing_does() {
        use crate::look::Hook;
        let say = |e: &mut Engine, line: &str| e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
        let card = |t: &str| Out::Send(Outgoing::Card { text: t.into(), ttl_ms: 4000, error: false });
        for line in ["Robin, stop everything.", "Robin, stop the lesson.", "Robin, cancel the research.", "Robin, stop the demo.", "Robin, stop the guide.", "Robin, please stop the interview now."] {
            let o = say(&mut eng(), line);
            assert!(o.contains(&card(NOTHING_RUNS)) && looks(&o).contains(&&Hook::Clear), "{line}: {o:?}");
            assert!(looks(&o).iter().all(|h| !matches!(h, Hook::Ask { question: Some(_), .. })), "{line}: {o:?}");
        }
        let mut e = eng();
        e.set_hands(0.0, crate::hands::Mode::Running);
        assert!(say(&mut e, "Robin, stop everything.").contains(&Out::Hands(crate::hands::Hook::Stop)));
        let mut e = eng();
        e.set_teach(crate::teach::Mode::Paused);
        assert!(say(&mut e, "Robin, stop everything.").contains(&Out::Teach(crate::teach::Hook::Stop)));
        let mut e = eng();
        e.set_jobs(true);
        let o = say(&mut e, "Robin, stop the tour.");
        // While drawing they are no order for the board.
        for line in ["Robin, stop the lesson.", "Robin, end the tour.", "Robin, stop the task.", "Robin, stop the research.", "Robin, stop the demo."] {
            let mut e = eng();
            e.set_drawing(true);
            let o = say(&mut e, line);
            assert!(o.contains(&card(NOT_THAT)) && requests(&o).is_empty(), "{line}: {o:?}");
        }
        assert!(o.contains(&Out::Jobs(crate::jobs::Hook::Stopped)) && !o.contains(&card(NOTHING_RUNS)), "{o:?}");
    }

    #[test]
    fn every_way_to_say_stop_stops_a_task_and_never_approves_one() {
        use crate::hands::{Hook as H, Mode as M};
        let hooks = |mode: M, line: &str| {
            let mut e = eng();
            e.set_hands(-10_000.0, mode);
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            hands_hooks(&o).into_iter().cloned().collect::<Vec<_>>()
        };
        for line in ["Robin, stop.", "Robin, please stop.", "Robin, please cancel that.", "Robin, can you stop?", "Robin, could you please stop that?", "Robin, never mind, stop.",
            "Robin, never mind, stop everything.", "Robin, stop now.", "Robin, stop, stop!", "Robin, stop stop stop.", "Robin, okay stop.", "Robin, ok, stop it now please.", "Robin, no stop.", "Robin, no, no, stop!",
            "Robin, that's enough.", "Robin, stop please, thanks.", "Robin, wait, stop.", "Robin, stop, that's enough.", "Robin, please stop everything.", "Robin, okay, stop the task now.", "Robin, stop right now.",
            "Robin, just stop.", "Robin, thanks, stop.", "Stop, Robin.", "Robin, yes, stop.", "Robin, yeah, stop it."] {
            assert_eq!(hooks(M::Running, line), [H::Stop], "running: {line}");
            assert_eq!(hooks(M::Paused, line), [H::Stop], "paused: {line}");
            assert_eq!(hooks(M::Asking, line), [H::Stop], "asking: {line}");
            assert_eq!(hooks(M::Waiting, line), [H::Deny], "waiting: {line}");
        }
        for line in ["Robin, please don't send it.", "Robin, do not send it.", "Don't send that.", "Robin, please don't.", "No, don't press that.", "Robin, stop, don't send it!", "Robin, no, please.", "Okay, no.",
            "Please stop.", "No, no, no.", "Stop everything.", "Hold on.", "Not now."] {
            assert_eq!(hooks(M::Waiting, line), [H::Deny], "waiting: {line}");
        }
        assert_eq!(hooks(M::Running, "Robin, don't send it."), [H::Stop]);
        // Only a clear yes approves. What says both, or not to stop, does neither.
        for line in ["Robin, no, send it.", "No, send it.", "Robin, wait, okay, send it.", "Robin, don't stop.", "Robin, don't cancel it.", "Robin, okay, stop, do it."] {
            assert!(!hooks(M::Waiting, line).iter().any(|h| matches!(h, H::Approve | H::Deny)), "{line}");
        }
        assert_eq!(hooks(M::Waiting, "Yes, please."), [H::Approve]);
        // Room talk stops nothing that runs.
        assert_eq!(hooks(M::Running, "Please stop."), []);
        assert_eq!(hooks(M::Running, "Wait."), []);
        for line in ["Robin, wait.", "Wait, Robin.", "Hold on, Robin."] {
            assert_eq!(hooks(M::Running, line), [H::Pause], "{line}");
            assert_eq!(hooks(M::Paused, line), [H::Pause], "it no longer goes on by itself: {line}");
        }
        // A correction is a new plan, not a stop. An answer that only begins like one is the answer.
        assert!(matches!(&hooks(M::Running, "Robin, no, don't click that one, it's the other.")[..], [H::Start { .. }]));
        assert!(matches!(&hooks(M::Asking, "No, the second one.")[..], [H::Answer { .. }]));
    }

    #[test]
    fn go_on_said_as_the_task_goes_on_by_itself_is_no_question_and_no_error() {
        for line in ["Robin, go on.", "Robin, continue.", "Robin, keep going."] {
            let mut e = eng();
            e.set_hands(-10_000.0, crate::hands::Mode::Running);
            let o = e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert_eq!(hands_hooks(&o), [&crate::hands::Hook::Resume], "{line}");
            assert!(looks(&o).is_empty() && !states(&o).contains(&PresenceState::Error), "{line}: {o:?}");
        }
        // Without the name it is room talk.
        let mut e = eng();
        e.set_hands(-10_000.0, crate::hands::Mode::Running);
        assert!(hands_hooks(&e.on_transcript(0.0, &tr(1, "Go on.", true, Some(0.0), 0.0))).is_empty());
    }

    #[test]
    fn a_never_mind_heard_on_a_pause_still_stops_the_task() {
        let mut e = eng();
        e.set_hands(-10_000.0, crate::hands::Mode::Running);
        e.on_transcript(0.0, &tr(1, "Robin, never mind", false, Some(0.0), 0.0));
        let o = e.on_transcript(500.0, &tr(1, "Robin, never mind.", true, Some(0.0), 500.0));
        assert_eq!(hands_hooks(&o), [&crate::hands::Hook::Stop]);
    }

    #[test]
    fn a_polite_stop_ends_a_demo_and_a_drawing() {
        let say = |e: &mut Engine, line: &str| e.on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
        for line in ["Robin, please stop.", "Robin, okay, stop now.", "Robin, stop it please.", "Robin, cancel that please.", "Robin, abort."] {
            for m in [crate::guide::Mode::Waiting, crate::guide::Mode::Paused] {
                let mut e = eng();
                e.set_guide(m);
                assert_eq!(guide_hook(&say(&mut e, line)), Some(crate::guide::Hook::Stop), "{line}");
            }
            let mut e = eng();
            e.set_drawing(true);
            let o = say(&mut e, line);
            assert!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)) && requests(&o).is_empty(), "{line}: {o:?}");
        }
        // These only clear the ink.
        for line in ["Robin, never mind.", "Robin, forget it please."] {
            let mut e = eng();
            e.set_drawing(true);
            let o = say(&mut e, line);
            assert!(looks(&o).contains(&&crate::look::Hook::Clear) && !o.iter().any(|x| matches!(x, Out::Diagram(_))), "{line}: {o:?}");
        }
    }

    #[test]
    fn words_in_the_window_after_an_answer_start_a_task_that_asks_first() {
        use crate::hands::{Hook as H, Trust};
        let after_answer = |line: &str| {
            let mut e = eng();
            e.set_look_busy(0.0, false, true);
            let o = e.on_transcript(8000.0, &tr(1, line, true, Some(8000.0), 8000.0));
            hands_hooks(&o).into_iter().map(|h| if let H::Start { trust, .. } = h { *trust } else { panic!("{h:?}") }).collect::<Vec<_>>()
        };
        for line in ["email is down again", "message from Dana just came in", "change of plans everyone", "play is important for kids"] {
            assert_eq!(after_answer(line), [], "{line}");
        }
        for line in ["new pricing goes live in May", "share price went down today", "send it over when you can", "close the door", "make a new note"] {
            assert_eq!(after_answer(line), [Trust::Untrusted], "{line}");
        }
        assert_eq!(after_answer("Robin, make a new note."), [Trust::User]);
        // Right after an open it is the rest of the user's sentence.
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        let o = e.on_transcript(2000.0, &tr(2, "and make a new note", true, Some(2000.0), 2000.0));
        assert!(matches!(hands_hooks(&o)[..], [H::Start { trust: Trust::User, .. }]), "{o:?}");
    }

    #[test]
    fn stop_drawing_ends_the_drawing_during_a_lesson() {
        let mut e = eng();
        e.set_drawing(true);
        e.set_teach(crate::teach::Mode::Waiting);
        let o = e.on_transcript(0.0, &tr(1, "Robin, stop drawing.", true, Some(0.0), 0.0));
        assert!(o.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)) && !o.iter().any(|x| matches!(x, Out::Teach(_))), "{o:?}");
    }

    #[test]
    fn a_spoken_answer_reopens_the_follow_up_window_when_it_ends() {
        let mut e = eng();
        e.answer_spoken(50_000.0);
        assert!(e.follow.is_open(57_000.0));
        assert!(!e.follow.is_open(59_000.0));
        // Not after three answers in a row without the wake word, until a named question.
        let mut e = eng();
        e.set_history_names(vec!["siddarth".into()]);
        e.talk_chain = 3;
        e.answer_spoken(50_000.0);
        assert!(!e.follow.is_open(50_100.0));
        e.on_transcript(60_000.0, &tr(1, "Robin, who is Siddarth?", true, Some(60_000.0), 60_000.0));
        e.answer_spoken(64_000.0);
        assert!(e.follow.is_open(64_100.0));
    }

    #[test]
    fn closing_an_answer_ends_the_conversation_it_opened_but_not_a_newer_commands_window() {
        let mut e = eng();
        e.set_look_busy(0.0, true, false);
        e.set_look_busy(1000.0, false, true); // answered
        e.answer_closed();
        assert!(!e.follow.is_open(1100.0));
        e.set_look_busy(2000.0, true, false);
        e.set_look_busy(3000.0, false, true);
        e.follow.touch(4000.0); // a command while the answer is up
        e.answer_closed();
        assert!(e.follow.is_open(11_900.0) && !e.follow.is_talking(4100.0));
    }

    #[test]
    fn help_shows_what_to_say() {
        let help = |o: &[Out]| o.iter().any(|x| matches!(x, Out::Send(Outgoing::Card { text, error: false, .. }) if text == HELP));
        for line in ["Robin, help.", "Robin, what can you do?", "Robin, what can I say?"] {
            let o = eng().on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(help(&o) && looks(&o).is_empty(), "{line}: {o:?}");
        }
        assert!(!help(&eng().on_transcript(0.0, &tr(1, "Help.", true, Some(0.0), 0.0))), "room talk");
        // Never on top of a task's open question.
        let mut e = eng();
        e.set_hands(-1000.0, crate::hands::Mode::Asking);
        assert!(!help(&e.on_transcript(0.0, &tr(1, "Robin, help.", true, Some(0.0), 0.0))));
    }

    #[test]
    fn a_question_about_the_past_with_the_name_is_answered() {
        // The partial has no question mark yet and reads as talk about Robin: the final still counts.
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin did I miss anything", false, None, 0.0));
        let o = e.on_transcript(500.0, &tr(1, "Robin did I miss anything?", true, Some(400.0), 500.0));
        assert!(o.contains(&Out::Notify(crate::notify::Hook::Ask)), "{o:?}");
    }

    #[test]
    fn a_bare_name_covers_one_utterance() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin.", true, Some(0.0), 0.0));
        assert_eq!(actions(&e.on_transcript(1000.0, &tr(2, "open Notes", true, Some(1000.0), 1000.0))).len(), 1);
        let o = e.on_transcript(3000.0, &tr(3, "we should get lunch soon", true, Some(3000.0), 3000.0));
        assert!(!e.addressed(3) && looks(&o).is_empty(), "{o:?}");
    }

    #[test]
    fn what_follows_an_early_open_becomes_a_task() {
        let early = || {
            let mut e = eng();
            e.on_transcript(0.0, &tr(1, "Robin, open Notes", false, Some(0.0), 0.0));
            assert_eq!(actions(&e.tick(150.0)).len(), 1, "opened on the pause");
            e
        };
        let mut e = early();
        let o = e.on_transcript(2000.0, &tr(1, "Robin, open Notes and make a new note that says Milk.", true, Some(1900.0), 2000.0));
        assert_eq!(goal(&o).as_deref(), Some("open Notes and make a new note that says Milk"));
        assert!(actions(&o).is_empty(), "not opened twice");
        for line in ["Robin, open Notes and read the last message.", "Robin, open Notes and tell me who messaged me.", "Robin, open Notes and quit Calculator.", "Robin, open Notes and then Calculator."] {
            let o = early().on_transcript(2000.0, &tr(1, line, true, Some(1900.0), 2000.0));
            assert_eq!(goal(&o).as_deref(), Some(&line["Robin, ".len()..line.len() - 1]));
        }
        // More than Robin can take on: it says so.
        let card = Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false });
        let o = early().on_transcript(900.0, &tr(1, "Robin, open Notes and whistle a tune.", true, Some(800.0), 900.0));
        assert!(goal(&o).is_none() && o.contains(&card), "{o:?}");
        // Nothing more said, or only a thank-you: only the open.
        for line in ["Robin, open Notes.", "Robin, open Notes and thanks.", "Robin, open Notes and then never mind.", "Robin, open Notes and"] {
            let o = early().on_transcript(900.0, &tr(1, line, true, Some(800.0), 900.0));
            assert!(goal(&o).is_none() && !o.contains(&card), "{line}: {o:?}");
        }
        // The app closed the utterance at the pause: the rest comes on its own, without the name.
        let mut e = early();
        e.on_transcript(400.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 400.0));
        let o = e.on_transcript(2000.0, &tr(2, "and make a new note", true, Some(1900.0), 2000.0));
        assert_eq!(goal(&o).as_deref(), Some("make a new note"));
    }

    #[test]
    fn and_with_a_verb_is_room_talk_unless_it_follows_an_open_at_once() {
        for line in ["and send the report to Bob", "then go home and relax", "and turn left at the lights", "and book the table for eight"] {
            // Later in the follow-up window after an open.
            let mut e = eng();
            e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
            assert!(goal(&e.on_transcript(6000.0, &tr(2, line, true, Some(6000.0), 6000.0))).is_none(), "{line}");
            // In the conversation after an answer, also one right after an open.
            let mut e = eng();
            e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
            e.set_look_busy(1000.0, false, true);
            assert!(goal(&e.on_transcript(2000.0, &tr(2, line, true, Some(2000.0), 2000.0))).is_none(), "{line}");
        }
        // A long sentence that began in time still counts.
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0));
        e.on_transcript(2000.0, &tr(2, "and make a", false, None, 2000.0));
        assert!(goal(&e.on_transcript(5000.0, &tr(2, "and make a new note that says milk and eggs", true, Some(5000.0), 5000.0))).is_some());
    }

    #[test]
    fn open_with_no_app_in_it_goes_to_a_task() {
        for line in ["Robin, open a new tab.", "Robin, open my Downloads folder.", "Robin, start a timer for five minutes.", "Robin, open that link.", "Robin, open Safari and search for flights."] {
            let o = eng().on_transcript(0.0, &tr(1, line, true, Some(0.0), 0.0));
            assert!(goal(&o).is_some() && !states(&o).contains(&PresenceState::Error), "{line}: {o:?}");
        }
        // More words alone are no reason: a misheard app name keeps its card.
        assert!(goal(&eng().on_transcript(0.0, &tr(1, "Robin, open final cut prone.", true, Some(0.0), 0.0))).is_none());
        // "quick" is "quit" only with an app after it.
        let o = eng().on_transcript(0.0, &tr(1, "Robin, quick question, what's this icon?", true, Some(0.0), 0.0));
        assert!(looks(&o).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(q), .. } if q.contains("icon"))), "{o:?}");
        assert!(!states(&o).contains(&PresenceState::Error), "{o:?}");
    }

    #[test]
    fn a_finished_open_leaves_a_running_tasks_label_alone() {
        let mut e = eng();
        let id = action_id(&e.on_transcript(0.0, &tr(1, "Robin, open Notes.", true, Some(0.0), 0.0)));
        e.set_hands(-1000.0, crate::hands::Mode::Running);
        assert!(states(&e.on_action_result(100.0, &id, true, None, 90.0)).is_empty());
        assert!(states(&e.tick(5000.0)).is_empty());
    }

    #[test]
    fn while_robin_speaks_only_wake_word_controls_count() {
        use crate::teach::{Hook as T, Mode, Nav};
        let sp = |u: i64, text: &str, t: f64| Transcript { speaking: true, ..tr(u, text, true, Some(t), t) };
        let mut e = eng();
        e.set_teach(Mode::Thinking);
        e.set_tour(true);
        // Its own voice: nothing, not even an answer or a task.
        assert!(e.on_transcript(0.0, &sp(1, "The entry point calls run.", 0.0)).is_empty());
        // A command said over it does not run, but Robin stops and asks for it again.
        let o = e.on_transcript(100.0, &sp(2, "Robin, open Notes.", 100.0));
        assert_eq!(o, vec![Out::Send(Outgoing::SpeakStop), Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false })]);
        assert!(e.on_transcript(200.0, &sp(3, "Next.", 200.0)).is_empty());
        let o = e.on_transcript(300.0, &sp(4, "Robin, quiet.", 300.0));
        assert_eq!(o, vec![Out::Send(Outgoing::SpeakStop), Out::Teach(T::Nav(Nav::Quiet))]);
        let o = e.on_transcript(400.0, &sp(5, "Robin, stop.", 400.0));
        assert_eq!(o, vec![Out::Send(Outgoing::SpeakStop)], "stops the speech, not the lesson");
        assert_eq!(e.on_transcript(500.0, &sp(6, "Robin, next.", 500.0))[1], Out::Teach(T::Nav(Nav::Next)));
        assert_eq!(e.on_transcript(600.0, &sp(7, "Robin, pause.", 600.0))[1], Out::Teach(T::Pause));
        for (i, (line, h)) in [("Robin, stop the tour.", T::Stop), ("Robin, stop the lesson.", T::Stop), ("Robin, pause the tour.", T::Pause), ("Robin, repeat the question.", T::Nav(Nav::Repeat))].into_iter().enumerate() {
            let at = 610.0 + i as f64;
            assert_eq!(e.on_transcript(at, &sp(8 + i as i64, line, at)), vec![Out::Send(Outgoing::SpeakStop), Out::Teach(h)], "{line}");
        }
        // Not speaking any more: heard as usual.
        assert!(!e.on_transcript(700.0, &tr(20, "Robin, open Notes.", true, Some(700.0), 700.0)).is_empty());
    }

    #[test]
    fn a_named_command_that_began_over_the_speech_runs_on_its_final() {
        let mut e = eng();
        e.on_transcript(100.0, &Transcript { speaking: true, ..tr(1, "one of them", false, None, 100.0) });
        e.spoke(500.0, "There are two of them.");
        // The app's flag has ended: the echo before the name is cut off.
        let o = e.on_transcript(2500.0, &tr(1, "Two of them. Robin, open Notes.", true, Some(2400.0), 2500.0));
        assert_eq!(actions(&o).len(), 1, "{o:?}");
        // The speech mixed in after the name must not become part of the goal: ask again.
        let mut e = eng();
        e.on_transcript(100.0, &Transcript { speaking: true, ..tr(1, "Robin", false, None, 100.0) });
        e.spoke(500.0, "Dana says please send the contract to Bob today.");
        let t = tr(1, "Robin, make a note please send the contract to Bob today.", true, Some(2400.0), 2500.0);
        assert_eq!(e.heard(2500.0, &t), Heard::Own, "nobody else hears it either");
        let o = e.on_transcript(2500.0, &t);
        assert_eq!(o, vec![Out::Send(Outgoing::SpeakStop), Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false })]);
        // Two words of it are the user's own.
        e.on_transcript(2600.0, &Transcript { speaking: true, ..tr(2, "Robin", false, None, 2600.0) });
        assert_eq!(goal(&e.on_transcript(4500.0, &tr(2, "Robin, rename the contract.", true, Some(4400.0), 4500.0))).as_deref(), Some("rename the contract"));
    }

    #[test]
    fn stop_said_while_robin_speaks_also_stops_the_task() {
        use crate::hands::{Hook, Mode};
        let sp = |u: i64, text: &str| Transcript { speaking: true, ..tr(u, text, true, Some(0.0), 0.0) };
        let hooks = |mode: Mode, text: &str| {
            let mut e = eng();
            e.set_hands(-1000.0, mode);
            let o = e.on_transcript(0.0, &sp(1, text));
            assert_eq!(o[0], Out::Send(Outgoing::SpeakStop), "{text}");
            o.into_iter().filter_map(|x| if let Out::Hands(h) = x { Some(h) } else { None }).collect::<Vec<_>>()
        };
        assert_eq!(hooks(Mode::Running, "Robin, stop."), [Hook::Stop]);
        assert_eq!(hooks(Mode::Asking, "Robin, never mind."), [Hook::Stop]);
        assert_eq!(hooks(Mode::Waiting, "Robin, cancel."), [Hook::Deny]);
        for line in ["Robin, stop please.", "Robin, stop the task.", "Robin, stop everything."] {
            assert_eq!(hooks(Mode::Running, line), [Hook::Stop], "{line}");
        }
        assert_eq!(hooks(Mode::Waiting, "Robin, no, don't send it."), [Hook::Deny]);
        assert_eq!(hooks(Mode::Running, "Robin, stop talking."), [], "only the speech");
        assert_eq!(hooks(Mode::Waiting, "Robin, yes."), [], "words over the speech never approve");
        for mode in [Mode::Running, Mode::Paused] {
            assert_eq!(hooks(mode, "Robin, wait."), [Hook::Pause], "{mode:?}");
        }
        // A lesson keeps its own "pause", as it does when Robin is silent.
        let mut e = eng();
        e.set_hands(-1000.0, Mode::Running);
        e.set_teach(crate::teach::Mode::Waiting);
        let o = e.on_transcript(0.0, &sp(1, "Robin, pause."));
        assert_eq!(o, [Out::Send(Outgoing::SpeakStop), Out::Teach(crate::teach::Hook::Pause)]);
    }

    #[test]
    fn the_echo_of_robins_speech_finalised_after_it_ended_is_not_an_answer() {
        use crate::teach::{Hook as T, Mode};
        let answers = |o: &[Out]| teach_hooks(o).into_iter().filter(|h| matches!(h, T::Answer { .. })).count();
        let mut e = eng();
        e.set_teach(Mode::Waiting);
        e.set_tour(true);
        let said = "The entry point calls run, then the loop reads each message from the socket.";
        // While it speaks the app flags what it hears; the speech ends at 2000 ms, the app's flag 400 ms later.
        assert!(e.on_transcript(500.0, &Transcript { speaking: true, ..tr(5, "the entry point calls", false, None, 500.0) }).is_empty());
        e.spoke(2000.0, said);
        // The recogniser goes on with the same utterance, unflagged, and finalises after 600 ms of quiet.
        assert!(e.on_transcript(2500.0, &tr(5, "the entry point calls run then the loop", false, None, 2500.0)).is_empty());
        assert!(e.on_transcript(3100.0, &tr(5, "The entry point calls run, then the loop reads each message.", true, Some(2000.0), 3100.0)).is_empty());
        // A later utterance of the same echo, never flagged: most of its word pairs were just said.
        assert_eq!(answers(&e.on_transcript(3600.0, &tr(6, "reads each message from the socket", true, Some(3500.0), 3600.0))), 0);
        // A short reply is never taken for an echo; a wake-word control in an echo utterance still works.
        assert_eq!(answers(&e.on_transcript(4000.0, &tr(7, "Yes.", true, Some(4000.0), 4000.0))), 1);
        e.set_teach(Mode::Waiting);
        assert_eq!(e.on_transcript(4200.0, &Transcript { speaking: true, ..tr(8, "the loop", false, None, 4200.0) }), vec![]);
        assert_eq!(e.on_transcript(4900.0, &tr(8, "Robin, stop.", true, Some(4800.0), 4900.0)), vec![Out::Send(Outgoing::SpeakStop)]);
        // The user's own answer, later: heard.
        assert_eq!(answers(&e.on_transcript(9000.0, &tr(9, "The entry point calls run first.", true, Some(9000.0), 9000.0))), 1);
    }

    #[test]
    fn an_answer_over_the_end_of_the_speech_is_kept_or_asked_again() {
        use crate::teach::{Hook as T, Mode};
        let answer = |o: &[Out]| teach_hooks(o).into_iter().find_map(|h| if let T::Answer { text } = h { Some(text.clone()) } else { None });
        let mut e = eng();
        e.set_teach(Mode::Waiting);
        e.set_tour(true);
        let said = "The loop reads each message from the socket.";
        // The daemon records the speech as it goes out and hands its text to the engine on `spoke`.
        let mut speech = Speech::default();
        speech.sent(&Outgoing::Speak { id: "l1.s1".into(), text: said.into() });
        e.on_transcript(100.0, &Transcript { speaking: true, ..tr(3, "the loop reads", false, None, 100.0) });
        e.spoke(1000.0, &speech.done("l1.s1").unwrap());
        assert_eq!(speech.done("l1.s1"), None, "once");
        // The learner starts answering before the app's flag ends: the echo is cut off, the rest is the answer.
        let t = tr(3, "The loop reads each message, I think it retries", true, Some(2400.0), 2500.0);
        assert!(matches!(e.heard(2500.0, &t), Heard::User(ref u) if u.text == "I think it retries"));
        assert_eq!(answer(&e.on_transcript(2500.0, &t)).as_deref(), Some("I think it retries"));
        // Too short to tell from the echo, said after the speech ended: dropped, and Robin asks again.
        e.set_teach(Mode::Waiting);
        e.spoke(5000.0, said);
        e.on_transcript(4800.0, &Transcript { speaking: true, ..tr(4, "the loop", false, None, 4800.0) });
        let t = tr(4, "the loop reads yes", true, Some(6000.0), 6100.0);
        assert_eq!(e.heard(6100.0, &t), Heard::Own);
        assert_eq!(e.on_transcript(6100.0, &t), vec![Out::Send(Outgoing::Card { text: SAY_AGAIN.into(), ttl_ms: 4000, error: false })]);
        // Robin's own echo, ended with the speech: dropped without a card.
        e.on_transcript(6200.0, &Transcript { speaking: true, ..tr(5, "the", false, None, 6200.0) });
        e.spoke(7000.0, said);
        assert!(e.on_transcript(7600.0, &tr(5, "the loop reads each message", true, Some(7100.0), 7600.0)).is_empty());
    }

    #[test]
    fn own_voice_is_told_apart_before_anyone_else_hears_it_and_its_ids_stay_bounded() {
        let mut e = eng();
        let said = "The entry point calls run, then the loop reads each message from the socket.";
        e.spoke(0.0, said);
        assert_eq!(e.heard(500.0, &tr(1, "then the loop reads each message", true, Some(400.0), 500.0)), Heard::Own);
        assert!(matches!(e.heard(500.0, &tr(2, "open the notes app please", true, Some(400.0), 500.0)), Heard::User(_)));
        for u in 10..40 {
            e.on_transcript(600.0 + u as f64, &tr(u, "then the loop reads each message", true, Some(600.0), 600.0 + u as f64));
        }
        assert!(e.echo_utts.len() <= ECHO_KEEP, "{}", e.echo_utts.len());
        let mut s = Speech::default();
        for i in 0..40 {
            s.sent(&Outgoing::Speak { id: format!("s{i}"), text: "x".into() });
        }
        s.sent(&Outgoing::SpeakStop);
        assert_eq!((s.done("s0"), s.done("s39").as_deref()), (None, Some("x")), "the oldest go first");
    }

    #[test]
    fn job_status_and_cancel_need_the_wake_word_and_a_job_for_the_general_phrases() {
        use crate::jobs::Hook as J;
        let jobs = |o: &[Out]| o.iter().filter_map(|x| if let Out::Jobs(h) = x { Some(*h) } else { None }).collect::<Vec<_>>();
        let mut e = eng();
        assert_eq!(jobs(&e.on_transcript(0.0, &tr(1, "Robin, how's the job going?", true, Some(0.0), 0.0))), vec![J::Status]);
        assert_eq!(jobs(&e.on_transcript(1000.0, &tr(2, "Robin, cancel the job.", true, Some(1000.0), 1000.0))), vec![J::Cancel]);
        assert!(jobs(&e.on_transcript(2000.0, &tr(3, "Robin, what are you working on?", true, Some(2000.0), 2000.0))).is_empty());
        assert!(jobs(&e.on_transcript(3000.0, &tr(4, "how's the job going", true, Some(3000.0), 3000.0))).is_empty());
        e.set_jobs(true);
        assert_eq!(jobs(&e.on_transcript(4000.0, &tr(5, "Robin, what are you working on?", true, Some(4000.0), 4000.0))), vec![J::Status]);
        assert_eq!(jobs(&e.on_transcript(5000.0, &tr(6, "Robin, status.", true, Some(5000.0), 5000.0))), vec![J::Status]);
        // "Stop" clears the screen, then says the job goes on. A thank-you does not.
        let o = e.on_transcript(6000.0, &tr(7, "Robin, stop.", true, Some(6000.0), 6000.0));
        assert!(matches!(&o[..], [.., Out::Look(crate::look::Hook::Clear), Out::Jobs(J::Stopped)]), "{o:?}");
        assert!(jobs(&e.on_transcript(7000.0, &tr(8, "Robin, thanks.", true, Some(7000.0), 7000.0))).is_empty());
        e.set_jobs(false);
        assert!(jobs(&e.on_transcript(8000.0, &tr(9, "Robin, stop.", true, Some(8000.0), 8000.0))).is_empty());
    }

    #[test]
    fn a_question_on_a_document_needs_the_wake_word_and_works_in_a_lesson() {
        let docq = |o: &[Out]| o.iter().find_map(|x| if let Out::Agents(crate::agents::Hook::DocAsk { doc, question }) = x { Some((doc.clone(), question.clone())) } else { None });
        let mut e = eng();
        e.set_teach(crate::teach::Mode::Waiting);
        let (doc, q) = docq(&e.on_transcript(0.0, &tr(1, "Robin, what does the RCM guide say about claim denials?", true, Some(0.0), 0.0))).expect("a document question");
        assert_eq!(doc, "rcm guide");
        assert!(q.contains("RCM guide say about claim denials"), "{q}");
        let o = e.on_transcript(1000.0, &tr(2, "What does the RCM guide say about claim denials?", true, Some(1000.0), 1000.0));
        assert!(docq(&o).is_none(), "without the wake word it is the lesson's answer");
        assert!(teach_hooks(&o).iter().any(|h| matches!(h, crate::teach::Hook::Answer { .. })));
    }

    #[test]
    fn teaching_mode_phrases_start_a_lesson_not_the_drawing() {
        use crate::teach::{Hook as T, Kind};
        let mut e = eng();
        let o = e.on_transcript(0.0, &tr(1, "Robin, start teaching mode.", true, Some(0.0), 0.0));
        assert_eq!(teach_hooks(&o), vec![&T::AskTopic]);
        assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))));
        let o = e.on_transcript(1000.0, &tr(2, "Robin, explain this on the board.", true, Some(1000.0), 1000.0));
        assert!(matches!(teach_hooks(&o)[..], [T::Start { kind: Kind::Code, .. }]));
        assert!(!o.iter().any(|x| matches!(x, Out::Diagram(_))));
        let o = e.on_transcript(2000.0, &tr(3, "Robin, let's learn Kafka.", true, Some(2000.0), 2000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Start { kind: Kind::Topic, topic: "Kafka".into(), socratic: false }]);
        // The topic card is up: the answer needs no wake word.
        e.set_teach(crate::teach::Mode::Waiting);
        let o = e.on_transcript(3000.0, &tr(4, "Rust lifetimes.", true, Some(3000.0), 3000.0));
        assert_eq!(teach_hooks(&o), vec![&T::Answer { text: "Rust lifetimes".into() }]);
    }

    #[test]
    fn a_lesson_waits_for_a_running_task_and_its_replies_come_first() {
        use crate::hands::{Hook as H, Mode as HM};
        let mut e = eng();
        // A task or a demo runs: no lesson, a card says why.
        let cases = [(HM::Running, crate::guide::Mode::Idle), (HM::Paused, crate::guide::Mode::Idle), (HM::Idle, crate::guide::Mode::Waiting)];
        for (n, (hm, gm)) in cases.into_iter().enumerate() {
            e.set_hands(-1000.0, hm);
            e.set_guide(gm);
            let at = n as f64 * 100.0;
            let o = e.on_transcript(at, &tr(n as i64 + 1, "Robin, teach me Rust.", true, Some(at), at));
            assert!(teach_hooks(&o).is_empty());
            assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::Card { text, .. }) if text == crate::teach::BUSY)));
        }
        // A task asks while a lesson waits: the answer is the task's, and says whether the wake word named Robin.
        e.set_guide(crate::guide::Mode::Idle);
        e.set_hands(-1000.0, HM::Asking);
        e.set_teach(crate::teach::Mode::Waiting);
        let o = e.on_transcript(1000.0, &tr(12, "The robin repo.", true, Some(1000.0), 1000.0));
        assert!(teach_hooks(&o).is_empty());
        assert_eq!(hands_hooks(&o), vec![&H::Answer { text: "The robin repo".into(), named: false }]);
        let o = e.on_transcript(2000.0, &tr(13, "Robin, the robin repo.", true, Some(2000.0), 2000.0));
        assert!(matches!(hands_hooks(&o)[..], [H::Answer { named: true, .. }]));
        e.set_hands(2000.0, HM::Waiting);
        assert_eq!(hands_hooks(&e.on_transcript(3000.0, &tr(14, "Yes.", true, Some(3000.0), 3000.0))), vec![&H::Approve]);
    }

    #[test]
    fn a_task_question_takes_the_next_final_utterance_as_its_answer() {
        use crate::hands::{Hook as H, Mode};
        let answer = |o: &[Out]| hands_hooks(o).iter().find_map(|h| if let H::Answer { text, .. } = h { Some(text.clone()) } else { None });
        let mut e = eng();
        e.set_hands(-1000.0, Mode::Asking);
        // no wake word needed, the user's spelling kept; never on a partial
        assert!(hands_hooks(&e.on_transcript(0.0, &tr(1, "The Robin repo", false, None, 0.0))).is_empty());
        let o = e.on_transcript(100.0, &tr(1, "The Robin repo.", true, Some(100.0), 100.0));
        assert_eq!(answer(&o).as_deref(), Some("The Robin repo"));
        assert!(goal(&o).is_none() && looks(&o).is_empty());
        // with the wake word too, and a task verb is an answer, not a new task
        let o = e.on_transcript(1000.0, &tr(2, "Robin, create it in notchling.", true, Some(1000.0), 1000.0));
        assert_eq!(answer(&o).as_deref(), Some("create it in notchling"));
        assert!(goal(&o).is_none());
        // fillers answer nothing
        assert!(hands_hooks(&e.on_transcript(2000.0, &tr(3, "Um, uh.", true, Some(2000.0), 2000.0))).is_empty());
        // "never mind" stops the task
        assert_eq!(hands_hooks(&e.on_transcript(3000.0, &tr(4, "Never mind.", true, Some(3000.0), 3000.0))), vec![&H::Stop]);
        // a demo's "next" is the answer while a task asks
        e.set_guide(crate::guide::Mode::Waiting);
        let o = e.on_transcript(4000.0, &tr(5, "next", true, Some(4000.0), 4000.0));
        assert_eq!(answer(&o).as_deref(), Some("next"));
        assert!(!o.iter().any(|x| matches!(x, Out::Guide(_))));
        e.set_guide(crate::guide::Mode::Idle);
        // with no question, the same words are room talk
        e.set_hands(-1000.0, Mode::Running);
        assert!(answer(&e.on_transcript(5000.0, &tr(6, "The Robin repo.", true, Some(5000.0), 5000.0))).is_none());
        e.set_hands(-1000.0, Mode::Idle);
        assert!(hands_hooks(&e.on_transcript(6000.0, &tr(7, "The Robin repo.", true, Some(6000.0), 6000.0))).is_empty());
    }

    #[test]
    fn injected_transcripts_leave_the_app_numbering_alone() {
        let mut e = eng();
        e.on_transcript(0.0, &tr(5, "hello there", true, None, 0.0));
        let o = e.on_injected(1000.0, "Robin, type hello");
        assert_eq!(goal(&o).as_deref(), Some("type hello"));
        // the app's next utterance (6) is heard, not taken for the injected one
        let o = e.on_transcript(2000.0, &tr(6, "Robin, open Notes", true, Some(2000.0), 2000.0));
        assert_eq!(actions(&o).len(), 1);
    }

    fn agents_hook(o: &[Out]) -> Option<crate::agents::Hook> {
        o.iter().find_map(|x| if let Out::Agents(h) = x { Some(h.clone()) } else { None })
    }

    #[test]
    fn agents_need_the_wake_word_and_keep_the_users_words() {
        use crate::agents::{Agent, Hook as A};
        let mut e = eng();
        let o = e.on_transcript(1000.0, &tr(1, "Robin, what are my agents doing?", true, Some(990.0), 1000.0));
        assert_eq!(agents_hook(&o), Some(A::Status));
        assert!(!o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Ask { .. }))), "not a question about the screen");
        assert_eq!(agents_hook(&e.on_transcript(2000.0, &tr(2, "What are my agents doing?", true, Some(1990.0), 2000.0))), None, "room talk");
        let o = e.on_transcript(3000.0, &tr(3, "Robin, tell the robin agent to run cargo test in CI.", true, Some(2990.0), 3000.0));
        assert_eq!(agents_hook(&o), Some(A::Tell { target: "robin".into(), msg: "run cargo test in CI".into() }));
        assert!(!o.iter().any(|x| matches!(x, Out::Hands(_))));
        let o = e.on_transcript(4000.0, &tr(4, "Robin, ask ChatGPT about Rust's borrow checker.", true, Some(3990.0), 4000.0));
        assert_eq!(agents_hook(&o), Some(A::Ask { agent: Some(Agent::Codex), question: "Rust's borrow checker".into() }));
        // During a lesson the words are the learner's answer.
        e.set_teach(crate::teach::Mode::Waiting);
        assert_eq!(agents_hook(&e.on_transcript(5000.0, &tr(5, "Robin, what are my agents doing?", true, Some(4990.0), 5000.0))), None);
    }

    fn notify_hook(o: &[Out]) -> Option<crate::notify::Hook> {
        o.iter().find_map(|x| if let Out::Notify(h) = x { Some(h.clone()) } else { None })
    }

    #[test]
    fn what_did_i_miss_and_do_it_after_a_summary() {
        use crate::notify::{ActWords, Hook as N};
        let mut e = eng();
        assert_eq!(notify_hook(&e.on_transcript(1000.0, &tr(1, "Robin, what did I miss?", true, Some(990.0), 1000.0))), Some(N::Ask));
        // Without the wake word it is room talk.
        assert_eq!(notify_hook(&e.on_transcript(2000.0, &tr(2, "What did I miss?", true, Some(1990.0), 2000.0))), None);
        // "Do it" counts only right after a summary.
        assert_eq!(notify_hook(&e.on_transcript(3000.0, &tr(3, "Do it.", true, Some(2990.0), 3000.0))), None);
        e.set_notify_follow(Some("Dana".into()));
        // Right after a summary still only with the wake word: "do it" or "reply" said in the room starts nothing.
        assert_eq!(notify_hook(&e.on_transcript(3500.0, &tr(4, "Do it.", true, Some(3490.0), 3500.0))), None);
        assert_eq!(notify_hook(&e.on_transcript(3600.0, &tr(5, "Reply to her.", true, Some(3590.0), 3600.0))), None);
        assert_eq!(notify_hook(&e.on_transcript(4000.0, &tr(6, "Robin, do it.", true, Some(3990.0), 4000.0))), Some(N::Act(ActWords::NextStep)));
        let o = e.on_transcript(5000.0, &tr(7, "Robin, reply to her and say I'm on it.", true, Some(4990.0), 5000.0));
        assert_eq!(notify_hook(&o), Some(N::Act(ActWords::Own("reply to her and say I'm on it".into()))));
        assert!(!o.iter().any(|x| matches!(x, Out::Hands(_))), "not a plain task without the notification");
        let o = e.on_transcript(5500.0, &tr(10, "Robin, reply to Dana that I'm running late.", true, Some(5490.0), 5500.0));
        assert_eq!(notify_hook(&o), Some(N::Act(ActWords::Own("reply to Dana that I'm running late".into()))));
        // A thing or a day after "to" is no other person. A known or capitalised name is.
        e.set_history_names(vec!["sam lee".into()]);
        for (i, (line, own)) in [("Robin, reply yes to lunch.", true), ("Robin, reply yes to both.", true), ("Robin, reply no to Friday.", true), ("Robin, answer yes to tomorrow.", true),
            ("Robin, reply yes to sam.", false), ("Robin, reply yes to Priya.", false)].into_iter().enumerate() {
            let at = 5600.0 + i as f64;
            let o = e.on_transcript(at, &tr(11 + i as i64, line, true, Some(at), at));
            assert_eq!(notify_hook(&o).is_some(), own, "{line}: {o:?}");
        }
        // A long sentence without the wake word is room talk.
        assert_eq!(notify_hook(&e.on_transcript(6000.0, &tr(20, "reply to him later when you get the numbers", true, Some(5990.0), 6000.0))), None);
        // While a task waits for an OK, "do it" approves it.
        e.set_hands(6000.0, crate::hands::Mode::Waiting);
        let o = e.on_transcript(7000.0, &tr(21, "Do it.", true, Some(6990.0), 7000.0));
        assert_eq!(notify_hook(&o), None);
        assert!(o.contains(&Out::Hands(crate::hands::Hook::Approve)));
    }

    #[test]
    fn what_next_needs_the_wake_word() {
        let mut e = eng();
        assert!(e.on_transcript(1000.0, &tr(1, "Robin, what next?", true, Some(990.0), 1000.0)).contains(&Out::WhatNext));
        let o = e.on_transcript(2000.0, &tr(2, "Robin, what should I do next?", true, Some(1990.0), 2000.0));
        assert!(o.contains(&Out::WhatNext) && !o.iter().any(|x| matches!(x, Out::Look(_))), "not a question about the screen");
        assert!(!e.on_transcript(3000.0, &tr(3, "What next?", true, Some(2990.0), 3000.0)).contains(&Out::WhatNext), "room talk");
        assert!(!e.on_transcript(4000.0, &tr(4, "Robin, what's next on my calendar?", true, Some(3990.0), 4000.0)).contains(&Out::WhatNext));
    }

    fn guide_hook(o: &[Out]) -> Option<crate::guide::Hook> {
        o.iter().find_map(|x| if let Out::Guide(h) = x { Some(h.clone()) } else { None })
    }

    #[test]
    fn demo_guide_words() {
        use crate::guide::{Hook as G, Mode as M};
        let mut e = eng();
        assert_eq!(guide_hook(&e.on_transcript(1000.0, &tr(1, "Robin, run this demo.", true, Some(990.0), 1000.0))), Some(G::Run));
        assert_eq!(guide_hook(&e.on_transcript(2000.0, &tr(2, "Run this demo.", true, Some(1990.0), 2000.0))), None, "needs the wake word");
        // Running: "next" alone is room talk, "Robin, skip" is for the guide.
        e.set_guide(M::Running);
        assert_eq!(guide_hook(&e.on_transcript(3000.0, &tr(3, "Next.", true, Some(2990.0), 3000.0))), None);
        assert_eq!(guide_hook(&e.on_transcript(4000.0, &tr(4, "Robin, skip.", true, Some(3990.0), 4000.0))), Some(G::Skip));
        // Waiting for "next": no wake word needed.
        e.set_guide(M::Waiting);
        assert_eq!(guide_hook(&e.on_transcript(5000.0, &tr(5, "Next.", true, Some(4990.0), 5000.0))), Some(G::Next));
        // A task waiting for an OK keeps "yes" and "no"; "stop" ends the demo.
        e.set_guide(M::Running);
        e.set_hands(-1000.0, crate::hands::Mode::Waiting);
        let o = e.on_transcript(6000.0, &tr(6, "No.", true, Some(5990.0), 6000.0));
        assert!(o.contains(&Out::Hands(crate::hands::Hook::Deny)) && guide_hook(&o).is_none());
        assert_eq!(guide_hook(&e.on_transcript(7000.0, &tr(7, "Robin, stop.", true, Some(6990.0), 7000.0))), Some(G::Stop));
        // "Cancel" is the task's own answer. With no task it ends the demo, and only with the wake word.
        let o = e.on_transcript(8000.0, &tr(8, "Robin, cancel.", true, Some(7990.0), 8000.0));
        assert!(o.contains(&Out::Hands(crate::hands::Hook::Deny)) && guide_hook(&o).is_none());
        for m in [M::Running, M::Waiting, M::Paused] {
            for t in ["Robin, stop it.", "Robin, stop that.", "Robin, cancel.", "Robin, cancel that.", "Robin, never mind.", "Robin, forget it."] {
                let mut e = eng();
                e.set_guide(m);
                assert_eq!(guide_hook(&e.on_transcript(1000.0, &tr(1, t, true, Some(990.0), 1000.0))), Some(G::Stop), "{m:?} {t}");
            }
        }
        let mut e = eng();
        e.set_guide(M::Waiting);
        assert_eq!(guide_hook(&e.on_transcript(1000.0, &tr(1, "Cancel that.", true, Some(990.0), 1000.0))), None, "room talk");
    }

    #[test]
    fn typed_words_start_a_task_and_the_open_sentence_goes_on() {
        use crate::hands::Trust;
        let mut e = eng();
        e.on_transcript(0.0, &tr(1, "Robin, open", false, None, 0.0));
        let o = e.on_typed(100.0, "open Notes and write hello", &[]);
        assert_eq!(goal(&o).as_deref(), Some("open Notes and write hello"));
        assert!(matches!(hands_hooks(&o)[..], [crate::hands::Hook::Start { trust: Trust::User, .. }]) && hands_hooks(&o)[0].by_voice());
        assert_eq!(typed_as(&o), TypedAs::Task);
        assert!(!states(&o).contains(&PresenceState::Listening), "nobody speaks");
        let o = e.on_transcript(400.0, &tr(1, "Robin, open Calculator.", true, Some(390.0), 400.0));
        assert!(open_path(actions(&o)[0]).ends_with("Calculator.app"));
        // Typing opens no follow-up window for the microphone.
        let mut e = eng();
        assert_eq!(actions(&e.on_typed(0.0, "open Notes", &[])).len(), 1);
        assert!(actions(&e.on_transcript(1000.0, &tr(1, "open Calculator", true, Some(1000.0), 1000.0))).is_empty(), "room talk");
        // The same words typed twice are two orders.
        assert_eq!(actions(&e.on_typed(2000.0, "open Notes", &[])).len(), 1);
    }

    #[test]
    fn typed_words_are_taken_for_what_they_are() {
        use crate::hands::Mode as M;
        for (mode, text, want) in [
            (M::Idle, "open Notes", TypedAs::Command), (M::Idle, "what is this?", TypedAs::Question),
            (M::Idle, "schreib Dana eine Nachricht", TypedAs::Task), (M::Idle, "напиши Дане привет", TypedAs::Task), (M::Idle, "hmm", TypedAs::Refused),
            (M::Running, "add milk too", TypedAs::Steer), (M::Running, "type hello instead", TypedAs::Steer), (M::Running, "stop", TypedAs::Command),
            (M::Waiting, "yes", TypedAs::Answer), (M::Waiting, "send it to Dana instead", TypedAs::Steer), (M::Asking, "the second one", TypedAs::Answer),
        ] {
            let mut e = eng();
            e.set_hands(-1000.0, mode);
            let o = e.on_typed(0.0, text, &[]);
            assert_eq!(typed_as(&o), want, "{mode:?} {text}: {o:?}");
            if want == TypedAs::Steer {
                assert_eq!(hands_hooks(&o), [&crate::hands::Hook::Steer { text: text.into(), trust: crate::hands::Trust::User }]);
            }
        }
    }

    #[test]
    fn pasted_text_is_never_an_order() {
        use crate::hands::{Hook as H, Mode as M, Trust};
        assert_eq!(typed_parts("send this Hello Dana please", &[(10, 20)]), ("send this please".into(), "Hello Dana".into()));
        assert_eq!(typed_parts("é ab", &[(2, 99)]), ("é".into(), "ab".into()), "characters, not bytes, and no range past the end");
        // Pasted alone: nothing runs, and the user reads what is missing.
        let mut e = eng();
        let o = e.on_typed(0.0, "open Calculator", &[(0, 15)]);
        assert_eq!(o, [Out::Send(Outgoing::Card { text: PASTED_ONLY.into(), ttl_ms: 6000, error: false })]);
        // Beside the user's words it is no part of the goal.
        let o = e.on_typed(100.0, "type hello then open Calculator", &[(11, 31)]);
        assert_eq!(goal(&o).as_deref(), Some("type hello"));
        assert!(actions(&o).is_empty());
        // A pasted yes approves nothing, and a stop typed beside a paste is only a stop.
        for (mode, text, pasted, want) in [
            (M::Waiting, "yes", (0, 3), vec![H::Steer { text: "yes".into(), trust: Trust::Untrusted }]),
            (M::Running, "stop go on", (5, 10), vec![H::Stop]),
            (M::Running, "add this too Dear Dana", (13, 22), vec![H::Steer { text: "add this too".into(), trust: Trust::User }, H::Steer { text: "Dear Dana".into(), trust: Trust::Untrusted }]),
            // A question and an app to open leave the task and its card alone. The paste belongs to the question.
            (M::Waiting, "what does this mean? Dear Dana", (21, 30), vec![]),
            (M::Running, "open Calculator Dear Dana", (16, 25), vec![]),
        ] {
            let mut e = eng();
            e.set_hands(-1000.0, mode);
            assert_eq!(hands_hooks(&e.on_typed(0.0, text, &[pasted])).into_iter().cloned().collect::<Vec<_>>(), want, "{text}");
        }
    }

    // The router and the steering rules (PK5).

    fn dots(o: &[Out]) -> Vec<(String, u8, bool)> {
        o.iter().filter_map(|x| if let Out::Dot(crate::dot::Hook::Ask { words, rule, named }) = x { Some((words.clone(), *rule, *named)) } else { None }).collect()
    }

    fn codex(o: &[Out]) -> Vec<String> {
        o.iter().filter_map(|x| if let Out::Agents(crate::agents::Hook::Ask { agent: Some(crate::agents::Agent::Codex), question }) = x { Some(question.clone()) } else { None }).collect()
    }

    fn steers(o: &[Out]) -> Vec<(String, crate::hands::Trust)> {
        hands_hooks(o).into_iter().filter_map(|h| if let crate::hands::Hook::Steer { text, trust } = h { Some((text.clone(), *trust)) } else { None }).collect()
    }

    /// What left the engine for a place other than the screen: dot, Codex, or nothing.
    fn leaves(o: &[Out]) -> bool {
        !dots(o).is_empty() || !codex(o).is_empty()
    }

    fn said(e: &mut Engine, at: f64, utt: i64, text: &str) -> Vec<Out> {
        e.on_transcript(at, &tr(utt, text, true, Some(at - 20.0), at))
    }

    #[test]
    fn a_scheduled_request_goes_to_the_dot_by_voice_and_typing_and_asks() {
        let want = vec![("every Monday send my files to Sam".to_string(), 4u8, false)];
        let mut e = eng();
        let o = said(&mut e, 1000.0, 1, "Robin, every Monday send my files to Sam.");
        assert_eq!(dots(&o), want, "{o:?}");
        assert!(hands_hooks(&o).is_empty() && actions(&o).is_empty(), "the planner never sees it: {o:?}");
        assert_eq!(typed_as(&o), TypedAs::Handoff);
        let mut e = eng();
        let o = e.on_typed(0.0, "every Monday send my files to Sam", &[]);
        assert_eq!(dots(&o), want);
        assert_eq!(typed_as(&o), TypedAs::Handoff);
        // Tomorrow at the start, keep an eye on, and the words of the user in their own spelling.
        for (text, goal) in [
            ("tomorrow at 9 email Dana the totals", "tomorrow at 9 email Dana the totals"),
            ("Keep an eye on the flight price to Lisbon", "Keep an eye on the flight price to Lisbon"),
            ("back up Sam's photos every night", "back up Sam's photos every night"),
        ] {
            let o = eng().on_typed(0.0, text, &[]);
            assert_eq!(dots(&o), vec![(goal.to_string(), 4, false)], "{text}");
        }
        // Rules 3 and 4 never name the dot: the dot's own card asks before anything leaves.
        assert!(dots(&e.on_typed(1.0, "every Friday back up my notes folder to the drive", &[])).iter().all(|d| !d.2));
    }

    #[test]
    fn a_dot_the_user_names_opens_without_the_card_and_without_its_name() {
        let mut e = eng();
        let o = said(&mut e, 1000.0, 1, "Robin, ask my dot to book the flight to Lisbon.");
        assert_eq!(dots(&o), vec![("book the flight to Lisbon".to_string(), 1, true)], "{o:?}");
        let o = eng().on_typed(0.0, "tell my dot to back up my photos every night", &[]);
        assert_eq!(dots(&o), vec![("back up my photos every night".to_string(), 1, true)]);
        let o = eng().on_typed(0.0, "ask my dot", &[]);
        assert_eq!(dots(&o), vec![(String::new(), 1, true)], "dot.rs answers what to ask");
    }

    #[test]
    fn a_known_project_job_goes_to_codex_through_the_hand_off_card() {
        let mut e = eng();
        e.set_project_names(vec!["robin".into(), "Nori Kitchen".into()]);
        let o = said(&mut e, 1000.0, 1, "Robin, fix the failing tests in robin.");
        assert_eq!(codex(&o), vec!["fix the failing tests in robin".to_string()], "{o:?}");
        assert!(hands_hooks(&o).is_empty() && dots(&o).is_empty());
        assert_eq!(typed_as(&o), TypedAs::Handoff);
        let o = e.on_typed(0.0, "review the changes in the nori kitchen project", &[]);
        assert_eq!(codex(&o).len(), 1);
        // The user asks Codex themselves.
        let o = e.on_typed(0.0, "have codex refactor the router in robin", &[]);
        assert_eq!(codex(&o), vec!["refactor the router in robin".to_string()]);
        // No known project, or no code verb: the planner.
        for text in ["fix the failing tests in zorblax", "write a poem about robin", "send Sam the review of robin"] {
            let o = e.on_typed(0.0, text, &[]);
            assert!(!leaves(&o), "{text}: {o:?}");
        }
    }

    #[test]
    fn what_must_stay_on_this_mac_stays_by_voice_and_typing() {
        let all = [
            "reply to Sam that I'll come tomorrow",
            "write to Sam that I'll come tomorrow",
            "add a meeting tomorrow at 3",
            "add lunch tomorrow at one to my calendar",
            "remind me when I get home to call Dana",
            "copy the total from Numbers into Slack",
        ];
        for text in all {
            let mut e = eng();
            e.set_project_names(vec!["robin".into()]);
            let o = said(&mut e, 1000.0, 1, &format!("Robin, {text}."));
            assert!(!leaves(&o), "{text}: {o:?}");
            assert!(goal(&o).is_some(), "{text} is still a task for the planner: {o:?}");
            let mut e = eng();
            let o = e.on_typed(0.0, text, &[]);
            assert!(!leaves(&o), "{text}: {o:?}");
            assert_eq!(typed_as(&o), TypedAs::Task, "{text}");
        }
    }

    #[test]
    fn quoted_words_and_the_text_of_a_message_never_reach_the_dot() {
        for text in [
            "reply to Priya \"every Monday at nine\"",
            "type \"every Monday send my files\" into the box",
            "send Sam a message saying every Friday I'm out",
            "email Sam that tomorrow at 3 works",
            "write 'keep an eye on the build' in my notes",
        ] {
            let o = eng().on_typed(0.0, text, &[]);
            assert!(!leaves(&o), "{text}: {o:?}");
        }
    }

    #[test]
    fn do_it_here_starts_the_task_here_without_a_job_and_without_the_phrase() {
        let mut e = eng();
        let o = said(&mut e, 1000.0, 1, "Robin, send the report to Sam every Monday, do it here.");
        assert_eq!(o.iter().filter(|x| **x == Out::Here).count(), 1, "{o:?}");
        assert_eq!(goal(&o).as_deref(), Some("send the report to Sam every Monday"));
        assert!(!leaves(&o));
        assert!(o.iter().position(|x| *x == Out::Here) < o.iter().position(|x| matches!(x, Out::Hands(_))), "the choice comes before the task");
        let o = eng().on_typed(0.0, "back up my photos every night but don't ask my dot", &[]);
        // Out::Here disables automatic delegation even if the planner later calls this a heavy job.
        assert!(!leaves(&o) && o.iter().position(|x| *x == Out::Here).is_some_and(|i| matches!(o.get(i + 1), Some(Out::Hands(crate::hands::Hook::Start { .. })))),
            "an explicit refusal must keep the whole task local: {o:?}");
        assert_eq!(goal(&o).as_deref(), Some("back up my photos every night but don't ask my dot"));
    }

    #[test]
    fn pasted_text_never_reaches_the_router_or_a_dot() {
        use crate::hands::Trust;
        // The user's own words say what to do with the paste.
        let text = "send this every Monday send my files to Sam";
        let o = eng().on_typed(0.0, text, &[(10, 43)]);
        assert!(!leaves(&o), "{o:?}");
        assert_eq!(goal(&o).as_deref(), Some("send this"));
        // Pasted alone: nothing runs.
        let o = eng().on_typed(0.0, "every Monday send my files to Sam", &[(0, 33)]);
        assert_eq!(o, [Out::Send(Outgoing::Card { text: PASTED_ONLY.into(), ttl_ms: 6000, error: false })]);
        // A dot request beside a paste carries only the typed words.
        let typed = "ask my dot to summarize ";
        let text = format!("{typed}Dear Dana, every Monday I pay");
        let o = eng().on_typed(0.0, &text, &[(typed.chars().count(), text.chars().count())]);
        assert_eq!(dots(&o), vec![("summarize".to_string(), 1, true)], "{o:?}");
        // A running task gets the paste as untrusted words, and no router rule sees it.
        let mut e = eng();
        e.set_hands(-1000.0, crate::hands::Mode::Running);
        let o = e.on_typed(0.0, "add this too every Monday send my files", &[(13, 40)]);
        assert!(!leaves(&o));
        assert_eq!(steers(&o), vec![("add this too".to_string(), Trust::User), ("every Monday send my files".to_string(), Trust::Untrusted)]);
    }

    #[test]
    fn no_router_rule_runs_on_unfinished_or_unaddressed_words() {
        // A partial never leaves, whatever it says.
        for text in ["Robin, every Monday send my files to Sam", "Robin, ask my dot to book the flight", "Robin, fix the tests in robin"] {
            let mut e = eng();
            e.set_project_names(vec!["robin".into()]);
            let o = e.on_transcript(1000.0, &tr(1, text, false, Some(990.0), 1000.0));
            assert!(!leaves(&o) && hands_hooks(&o).is_empty(), "{text}: {o:?}");
            let o = e.on_transcript(1700.0, &tr(1, text, false, Some(990.0), 1700.0));
            assert!(!leaves(&o) && hands_hooks(&o).is_empty() && o.iter().all(|x| !matches!(x, Out::Look(_))), "{text} 700 ms on: {o:?}");
        }
        // Room talk without the name, and a conversation window without it, never reach the dot.
        let mut e = eng();
        let o = said(&mut e, 1000.0, 1, "every Monday send my files to Sam");
        assert!(!leaves(&o) && hands_hooks(&o).is_empty(), "{o:?}");
        let mut e = eng();
        e.set_look_busy(0.0, false, true);
        let o = said(&mut e, 2000.0, 1, "every Monday send my files to Sam");
        assert!(!leaves(&o), "a window of conversation sends nothing away: {o:?}");
        // Talk about Robin.
        let o = said(&mut eng(), 3000.0, 1, "Robin said every Monday send my files to Sam");
        assert!(!leaves(&o), "{o:?}");
    }

    #[test]
    fn the_microphone_button_makes_the_next_sentence_addressed_for_ten_seconds() {
        let mut e = eng();
        let o = e.listen(1000.0, true);
        assert!(matches!(&o[..], [Out::Send(Outgoing::Presence { state: PresenceState::Listening, .. })]));
        let o = said(&mut e, 1000.0 + LISTEN_MS, 1, "every Monday send my files to Sam");
        assert_eq!(dots(&o).len(), 1, "at the very end of the window: {o:?}");
        let mut e = eng();
        e.listen(1000.0, true);
        let o = said(&mut e, 1000.0 + LISTEN_MS + 1.0, 1, "every Monday send my files to Sam");
        assert!(!leaves(&o) && hands_hooks(&o).is_empty(), "a millisecond later: {o:?}");
        let mut e = eng();
        e.listen(1000.0, true);
        e.listen(1500.0, false);
        let o = said(&mut e, 2000.0, 1, "every Monday send my files to Sam");
        assert!(!leaves(&o), "the button pressed again: {o:?}");
        // It covers one sentence.
        let mut e = eng();
        e.listen(0.0, true);
        assert_eq!(dots(&said(&mut e, 1000.0, 1, "ask my dot to book the flight")).len(), 1);
        let o = said(&mut e, 2000.0, 2, "every Monday send my files to Sam");
        assert!(!leaves(&o), "the second sentence needs the name: {o:?}");
    }

    #[test]
    fn handoff_continuations_need_the_wake_word_on_the_original_and_a_short_gap() {
        for (typed, gap, joins) in [(true, 1000.0, false), (false, 3000.0, true), (false, 3001.0, false)] {
            let mut e = eng();
            let o = if typed { e.on_typed(980.0, "every Monday send my files", &[]) }
                else { said(&mut e, 1000.0, 1, "Robin, every Monday send my files") };
            assert_eq!(dots(&o), vec![("every Monday send my files".to_string(), 4, false)]);
            let o = said(&mut e, 980.0 + gap, 2, "to Priya");
            if joins { assert_eq!(dots(&o), vec![("every Monday send my files to Priya".to_string(), 4, false)]); }
            else { assert!(!leaves(&o), "{o:?}"); }
        }
    }

    #[test]
    fn a_running_task_is_left_alone_unless_the_user_names_the_place() {
        use crate::hands::{Mode, Trust};
        for mode in [Mode::Running, Mode::Waiting, Mode::Paused] {
            let mut e = eng();
            e.set_hands(-1000.0, mode);
            let o = e.on_typed(0.0, "every Monday send my files to Sam", &[]);
            assert!(!leaves(&o), "{mode:?}: typed words add to the task: {o:?}");
            assert_eq!(steers(&o), vec![("every Monday send my files to Sam".to_string(), Trust::User)], "{mode:?}");
            let o = e.on_typed(1.0, "ask my dot to book the flight", &[]);
            assert_eq!(dots(&o), vec![("book the flight".to_string(), 1, true)], "{mode:?}: a named place is a separate order");
            assert!(steers(&o).is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn words_that_go_on_with_a_running_task_steer_it() {
        use crate::hands::{Mode, Trust};
        for (text, want) in [
            ("Robin, and put the date in it.", "and put the date in it"), ("Robin, then save it as a PDF", "then save it as a PDF"),
            ("Robin, also use the blue one", "also use the blue one"), ("Robin, but not on Friday", "but not on Friday"),
            ("Robin, or just the first page", "or just the first page"), ("Robin, with a red border", "with a red border"),
        ] {
            for mode in [Mode::Running, Mode::Waiting] {
                let mut e = eng();
                e.set_hands(-1000.0, mode);
                let o = said(&mut e, 1000.0, 1, text);
                assert_eq!(steers(&o), vec![(want.to_string(), Trust::User)], "{mode:?} {text}: {o:?}");
                assert!(!leaves(&o) && actions(&o).is_empty());
            }
        }
        // The same words after the end of the task are no steer.
        let mut e = eng();
        let o = said(&mut e, 1000.0, 1, "Robin, and put the date in it");
        assert!(steers(&o).is_empty(), "{o:?}");
        // Named words that are no order of their own go on with the task, and an app to open replaces it.
        let mut e = eng();
        e.set_hands(-1000.0, Mode::Running);
        let o = said(&mut e, 1000.0, 1, "Robin, make it bold");
        assert_eq!(steers(&o), vec![("make it bold".to_string(), Trust::User)], "{o:?}");
        let o = said(&mut e, 5000.0, 2, "Robin, open Calculator");
        assert!(steers(&o).is_empty() && actions(&o).len() == 1, "{o:?}");
    }

    #[test]
    fn words_without_the_name_join_a_task_only_within_three_seconds_and_untrusted() {
        use crate::hands::{Mode, Trust};
        let started = |e: &mut Engine| {
            let o = said(e, 1000.0, 1, "Robin, make a new note that says milk");
            assert!(goal(&o).is_some(), "{o:?}");
            e.set_hands(1000.0, Mode::Running);
        };
        // The user stopped speaking at 980. Their next words begin at `first`.
        for (first, joined) in [(980.0 + 2999.0, true), (980.0 + 3000.0, true), (980.0 + 3001.0, false), (980.0 + 500.0, true), (980.0 + 20_000.0, false)] {
            let mut e = eng();
            started(&mut e);
            let o = said(&mut e, first, 2, "and put the date in it too");
            let got = steers(&o);
            if joined {
                assert_eq!(got, vec![("and put the date in it too".to_string(), Trust::Untrusted)], "{first}: {o:?}");
            } else {
                assert!(got.is_empty() && hands_hooks(&o).is_empty(), "{first}: {o:?}");
            }
        }
        // Not after the end, not from a card's yes or no, not a question, and not an order of its own.
        let mut e = eng();
        started(&mut e);
        e.set_hands(1500.0, Mode::Idle);
        assert!(steers(&said(&mut e, 2000.0, 2, "and put the date in it too")).is_empty(), "after the end");
        let mut e = eng();
        started(&mut e);
        e.set_hands(1500.0, Mode::Waiting);
        // said() ends speech 20 ms before delivery. Respect the full time the card must have been visible.
        let o = said(&mut e, 1500.0 + CARD_SEEN_MS + 20.0, 2, "yes");
        assert!(steers(&o).is_empty() && hands_hooks(&o) == [&crate::hands::Hook::Approve], "a yes is an answer to the card: {o:?}");
        let o = said(&mut e, 2500.0, 3, "also use the blue one");
        assert_eq!(steers(&o), vec![("also use the blue one".to_string(), Trust::Untrusted)], "with a card up: {o:?}");
        let mut e = eng();
        started(&mut e);
        assert!(steers(&said(&mut e, 2000.0, 2, "what is this?")).is_empty(), "a question");
    }

    #[test]
    fn steer_words_are_sent_once_and_only_when_final() {
        use crate::hands::Mode;
        let mut e = eng();
        e.set_hands(-1000.0, Mode::Running);
        let o = e.on_transcript(1000.0, &tr(1, "Robin, and put the date in", false, Some(990.0), 1000.0));
        assert!(hands_hooks(&o).is_empty(), "an unfinished sentence is not sent: {o:?}");
        let o = e.on_transcript(1800.0, &tr(1, "Robin, and put the date in it", true, Some(1700.0), 1800.0));
        assert_eq!(steers(&o).len(), 1);
        let o = e.on_transcript(1900.0, &tr(1, "Robin, and put the date in it", true, Some(1700.0), 1900.0));
        assert!(steers(&o).is_empty(), "the same final again sends nothing: {o:?}");
    }

    #[test]
    fn a_hundred_typed_phrases_go_where_the_router_says() {
        use crate::hands::{Action as HandsAction, Hook, Quick};

        // A request to read or translate the visible page is a Look question, not a new planner task.
        #[derive(Debug, PartialEq)]
        enum W { Dot, Codex, Task, ScrollDown, UnexpectedQuick, Question, Nothing }
        let cases = [
            ("every monday send my files to sam", W::Dot), ("send my files to sam every monday", W::Dot), ("every morning email sam the numbers", W::Dot),
            ("each friday clean up my downloads", W::Dot), ("tomorrow at 7 pm email the team the agenda", W::Dot), ("tonight back up my laptop", W::Dot),
            ("on monday morning pull the numbers", W::Dot), ("in an hour check the deploy", W::Dot), ("keep an eye on the flight price", W::Dot),
            ("watch for new emails from the bank", W::Dot), ("while im away check the inbox", W::Dot), ("whenever a ticket comes in label it", W::Dot),
            ("weekly send the metrics to the team", W::Dot), ("check the status page hourly", W::Dot), ("twice a week back up the photos", W::Dot),
            ("ask my dot to check the flight price", W::Dot), ("tell my dot to back up my photos", W::Dot), ("every 15 minutes check the queue", W::Dot),
            ("fix the failing tests in robin", W::Codex), ("run the tests in robin", W::Codex), ("build robin", W::Codex), ("review the changes in alfredx", W::Codex),
            ("commit the work in freefall", W::Codex), ("ask codex to fix the tests in robin", W::Codex), ("have codex review the router in robin", W::Codex),
            ("reply to sam that ill come tomorrow", W::Task), ("write to sam that ill come tomorrow", W::Task), ("add a meeting tomorrow at 3", W::Task),
            ("add lunch tomorrow at one to my calendar", W::Task), ("remind me when i get home to call dana", W::Task), ("copy the total from numbers into slack", W::Task),
            ("email sam the report", W::Task), ("email sam the report every monday", W::Task), ("send the report to sam", W::Task), ("message priya about lunch tomorrow", W::Task),
            ("text dana that i am running late", W::Task), ("tell sam i will be in every tuesday", W::Task), ("tell sam that every tuesday is fine", W::Task),
            ("let sam know i am out tomorrow at 3", W::Task), ("write a note every monday", W::Task), ("add milk to my list", W::Task), ("put a reminder every day at nine", W::Task),
            ("remind me tomorrow at 3 to call dana", W::Task), ("set an alarm for tomorrow at 7", W::Task), ("schedule a call with priya every friday", W::Task),
            ("book a meeting tomorrow at noon", W::Task), ("create an event every month", W::Task), ("click save", W::Task), ("scroll down", W::ScrollDown),
            ("every monday click the refresh button", W::Task), ("copy this to the clipboard", W::Task), ("paste it every morning", W::Task), ("send this to dana", W::Task),
            ("do it here every monday send my files to sam", W::Task), ("back up my photos every night do it here", W::Task), ("every monday send my files to sam dont ask my dot", W::Task),
            ("fix the failing tests", W::Task), ("fix the build in zorblax", W::Task), ("fix the typo in this paragraph", W::Task), ("summarize this page", W::Question),
            ("make a new note that says milk", W::Task), ("turn on do not disturb", W::Task), ("rename the file to final", W::Task), ("sort my downloads by date", W::Task),
            ("draft a reply to the landlord", W::Task), ("order a pizza", W::Task), ("play my morning playlist", W::Task), ("write a poem about monday", W::Task),
            ("translate this into french", W::Question), ("create a pull request", W::Task), ("make a list of tasks for tomorrow", W::Task), ("find the contract from last year", W::Task),
            ("type \"every monday send my files\" into the box", W::Task), ("write 'tomorrow at 3 email sam' in my notes", W::Task), ("put \"every morning back up my photos\" in a note", W::Task),
            ("add \"keep an eye on the build\" to my reminders", W::Task), ("say \"whenever i leave\" to sam", W::Task), ("reply with \"tomorrow at 3\"", W::Task),
            ("email sam that every monday works for me", W::Task), ("send sam a message saying every friday at 5 im out", W::Task), ("text dana saying tomorrow at 3 is fine", W::Task),
            ("write to sam: every day this week im in", W::Task), ("reply to sam with the message tomorrow at 3 works", W::Task), ("let sam know ill be in every tuesday", W::Task),
            ("close this window every night", W::Task), ("fill in the form on screen", W::Task), ("drag these files to the folder", W::Task), ("select the highlighted rows", W::Task),
            ("schedule a call with priya tomorrow at 4", W::Task), ("every friday add a meeting with the team", W::Task), ("remind me every morning to take my pills", W::Task),
            ("set a timer for 10 minutes", W::Task), ("write a note every friday", W::Task), ("jot down the idea", W::Task), ("every day add a note to my journal", W::Task),
            ("forward this to dana", W::Task), ("reply to sam", W::Task), ("write to the team", W::Task), ("send sam the build for robin", W::Task),
            ("run the tests in work", W::Task), ("send the review of robin to sam", W::Task), ("give me a build of robin", W::Task), ("write a summary of the weekly report", W::Task),
            ("buy a ticket for friday", W::Task), ("find a flight for next week", W::Task), ("make a list of daily habits", W::Task),
        ];
        assert!(cases.len() >= 100, "{} phrases", cases.len());
        let mut wrong = vec![];
        for (text, want) in &cases {
            let mut e = eng();
            e.set_project_names(vec!["robin".into(), "alfredx".into(), "freefall".into()]);
            let o = e.on_typed(0.0, text, &[]);
            let destination = |o: &[Out], check_question: bool| {
                let hooks = hands_hooks(o);
                if !dots(o).is_empty() { W::Dot }
                else if !codex(o).is_empty() { W::Codex }
                else if matches!(
                    hooks.as_slice(),
                    [Hook::Quick {
                        quick: Quick {
                            action: HandsAction::Scroll { dir, amount: 5, el: None },
                            at: grammar::Where::Anywhere,
                            asks: false,
                        },
                        ..
                    }] if dir == "down"
                ) { W::ScrollDown }
                else if hooks.iter().any(|h| matches!(h, Hook::Quick { .. })) { W::UnexpectedQuick }
                else if goal(o).is_some() { W::Task }
                else if check_question && o.iter().any(|x| matches!(x, Out::Look(crate::look::Hook::Ask { question: Some(_), is_final: true, .. }))) { W::Question }
                else { W::Nothing }
            };
            let got = destination(&o, true);
            if got != *want {
                wrong.push(format!("{text}: {got:?}, wanted {want:?}"));
            }
            // By voice the same words end in the same place.
            let mut e = eng();
            e.set_project_names(vec!["robin".into(), "alfredx".into(), "freefall".into()]);
            let o = said(&mut e, 1000.0, 1, &format!("Robin, {text}"));
            let voice = destination(&o, *want == W::Question);
            // Said, a few phrases are no task: the grammar's own ("click save" reads as no verb Robin knows by voice).
            if voice != *want && !(*want == W::Task && voice == W::Nothing) {
                wrong.push(format!("by voice {text}: {voice:?}, wanted {want:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn sentences_cut_by_a_pause_reach_the_task_whole() {
        use crate::hands::Mode;
        let rows: Vec<Value> = serde_json::from_str(include_str!("../../../evals/voice/pauses.json")).unwrap();
        assert_eq!(rows.len(), 32);
        let words = |s: &str| normalize(s);
        let (mut split, mut total, mut wrong) = (0, 0, vec![]);
        for row in &rows {
            let (first, rest, own, dangling) = (row["first"].as_str().unwrap(), row["rest"].as_str().unwrap(), row["gap_ms"].as_f64().unwrap(), row["dangling"].as_bool().unwrap());
            let whole = format!("{first} {rest}");
            for gap in [own, 700.0, 800.0] {
                total += 1;
                let mut e = eng();
                e.set_project_names(vec!["robin".into(), "alfredx".into()]);
                let mut got: Vec<String> = vec![];
                let take = |o: &[Out], got: &mut Vec<String>| {
                    for x in o {
                        match x {
                            Out::Hands(crate::hands::Hook::Start { goal, .. }) => got.push(goal.clone()),
                            Out::Hands(crate::hands::Hook::Steer { text, .. }) => got.push(text.clone()),
                            // What the dot or Codex has now is all the words so far.
                            Out::Dot(crate::dot::Hook::Ask { words, .. }) | Out::Agents(crate::agents::Hook::Ask { question: words, .. }) => {
                                got.clear();
                                got.push(words.clone());
                            }
                            _ => {}
                        }
                    }
                };
                // Waiting longer after a word that needs more (Ears.quietMs): one piece. Otherwise the pause splits it.
                if dangling && gap < 1300.0 {
                    let o = said(&mut e, 10_000.0, 1, &whole);
                    take(&o, &mut got);
                } else {
                    split += 1;
                    let o = said(&mut e, 10_000.0, 1, first);
                    if goal(&o).is_some() {
                        e.set_hands(10_000.0, Mode::Running);
                    }
                    take(&o, &mut got);
                    let at = 10_000.0 - 20.0 + gap;
                    let o = e.on_transcript(at + 400.0, &tr(2, rest, true, Some(at + 380.0), at + 400.0));
                    // The next words begin `gap` after the first ended.
                    let _ = at;
                    take(&o, &mut got);
                }
                let delivered = words(&got.join(" "));
                let want = words(&whole);
                let want = want.strip_prefix("robin ").unwrap_or(&want).to_string();
                if delivered != want {
                    wrong.push(format!("{first} | {rest} at {gap}: {delivered}"));
                }
            }
        }
        eprintln!("sentences cut by a pause: {split} of {total} runs were split, none lost");
        assert!(wrong.is_empty(), "{} of {total} not whole:\n{}", wrong.len(), wrong.join("\n"));
        assert!(split > 0 && split < total, "some runs are cut and some are not");
    }

    // MARK: instant commands and models by voice

    fn say(e: &mut Engine, now: f64, u: i64, text: &str) -> Vec<Out> {
        e.on_transcript(now, &tr(u, text, true, Some(now), now))
    }

    fn quick(o: &[Out]) -> Option<crate::hands::Quick> {
        hands_hooks(o).iter().find_map(|h| if let crate::hands::Hook::Quick { quick, .. } = h { Some(quick.clone()) } else { None })
    }

    fn key_of(o: &[Out]) -> Option<String> {
        match quick(o)?.action {
            crate::hands::Action::Key { keys } => Some(keys),
            _ => None,
        }
    }

    fn scroll_of(o: &[Out]) -> Option<(String, u32)> {
        match quick(o)?.action {
            crate::hands::Action::Scroll { dir, amount, .. } => Some((dir, amount)),
            _ => None,
        }
    }

    fn at_front(app: &str) -> Engine {
        let mut e = eng();
        e.set_front_app(Some(app));
        e
    }

    #[test]
    fn wake_cost_first_sentence_addresses_the_whole_utterance() {
        let mut e = at_front("Notes");
        let out = say(&mut e, 1000.0, 1, "Okay, Robyn! Zoom In.");
        assert!(matches!(hands_hooks(&out).as_slice(), [crate::hands::Hook::Quick { utt: 1, goal, .. }] if goal == "Zoom In"));
        assert_eq!(key_of(&out).as_deref(), Some("cmd+="));
        assert!(actions(&out).is_empty() && !leaves(&out));
    }

    #[test]
    fn wake_cost_typed_shortcut_preserves_the_open_speech_utterance() {
        let mut e = at_front("Notes");
        let partial = e.on_transcript(1000.0, &tr(1, "That can wait. Robyn, Zoom Out", false, None, 1000.0));
        assert!(hands_hooks(&partial).is_empty() && actions(&partial).is_empty());

        let typed = e.on_typed(1100.0, "Save it", &[]);
        assert_eq!(typed_as(&typed), TypedAs::Command);
        assert_eq!(key_of(&typed).as_deref(), Some("cmd+s"));
        assert!(quick(&typed).is_some_and(|q| q.asks));

        let out = say(&mut e, 1200.0, 1, "That can wait. Robyn, Zoom Out.");
        assert!(matches!(hands_hooks(&out).as_slice(), [crate::hands::Hook::Quick { utt: 1, goal, .. }] if goal == "Zoom Out"));
        assert_eq!(key_of(&out).as_deref(), Some("cmd+-"));
    }

    #[test]
    fn wake_cost_room_talk_and_board_orders_have_distinct_results() {
        let mut e = eng();
        e.set_drawing(true);
        e.set_board(&names(&["Queue"]));

        let room = say(&mut e, 1000.0, 1, "Robyn owns the queue.");
        assert!(!e.addressed(1));
        assert!(actions(&room).is_empty() && requests(&room).is_empty() && looks(&room).is_empty());

        let order = say(&mut e, 2000.0, 2, "Robyn, where is the Queue box?");
        assert_eq!(requests(&order), ["where is the queue box"]);
        assert!(actions(&order).is_empty());
        assert!(!looks(&order).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(_), .. })));

        let stop = say(&mut e, 3000.0, 3, "That is settled. Robyn stopped drawing.");
        assert!(stop.contains(&Out::Diagram(crate::diagram::DiagramCmd::Stop)));
        assert!(requests(&stop).is_empty());

        e.set_drawing(false);
        let screen = say(&mut e, 4000.0, 4, "Robyn, where is the Queue box?");
        assert!(requests(&screen).is_empty());
        assert!(looks(&screen).iter().any(|h| matches!(h, crate::look::Hook::Ask { question: Some(_), is_final: true, .. })));
    }

    #[test]
    fn wake_cost_resolved_app_takes_priority_over_a_schedule() {
        let path = "/Applications/Metrics Every Monday.app";
        let mut e = Engine::new(AppIndex::from_entries(vec![AppEntry::new(path.into(), Some("example.metrics"))]));
        let app = say(&mut e, 1000.0, 1, "Start Metrics Every Monday, Robyn.");
        assert!(matches!(actions(&app).as_slice(), [Outgoing::Action { action: Action::OpenApp { path: opened }, .. }] if opened.as_str() == path));
        assert!(!leaves(&app) && hands_hooks(&app).is_empty());

        let handoff = say(&mut e, 2000.0, 2, "That's settled. Robyn, Every Monday Back up Metrics.");
        assert_eq!(dots(&handoff), vec![("Every Monday Back up Metrics".into(), 4, false)]);
        assert!(actions(&handoff).is_empty() && hands_hooks(&handoff).is_empty());
    }

    #[test]
    fn classify_cost_known_name_after_an_answer_needs_untrusted_hands() {
        use crate::hands::{Hook, Trust};

        let mut e = answered();
        e.set_known_names(vec!["cedar vale".into()]);
        let known = say(&mut e, 11_000.0, 2, "Open Cedar Vale");
        assert!(matches!(hands_hooks(&known).as_slice(), [Hook::Start { goal, trust: Trust::Untrusted, .. }] if goal == "Open Cedar Vale"));
        assert!(actions(&known).is_empty() && !leaves(&known));

        let mut e = answered();
        let unknown = say(&mut e, 11_000.0, 2, "Open Cedar Vale");
        assert!(hands_hooks(&unknown).is_empty() && actions(&unknown).is_empty());
        assert_eq!(last_presence(&unknown).0, PresenceState::Error);
    }

    #[test]
    fn classify_cost_tell_order_requires_typing_without_question_mark() {
        use crate::hands::{Hook, Trust};

        let mut e = eng();
        let voice = say(&mut e, 1000.0, 1, "Robin, Tell Casey the samples arrived");
        assert!(hands_hooks(&voice).is_empty() && actions(&voice).is_empty());

        let question = e.on_typed(2000.0, "Tell Casey the samples arrived?", &[]);
        assert!(hands_hooks(&question).is_empty() && actions(&question).is_empty());

        let typed = e.on_typed(3000.0, "Tell Casey the samples arrived", &[]);
        assert!(matches!(hands_hooks(&typed).as_slice(), [Hook::Start { goal, trust: Trust::User, .. }] if goal == "Tell Casey the samples arrived"));
        assert!(actions(&typed).is_empty() && !leaves(&typed));
    }

    #[test]
    fn classify_cost_find_with_a_second_order_starts_hands() {
        use crate::hands::{Hook, Trust};

        let out = say(&mut eng(), 1000.0, 1, "Robin, find the coupon and apply it");
        assert!(matches!(hands_hooks(&out).as_slice(), [Hook::Start { goal, trust: Trust::User, .. }] if goal == "find the coupon and apply it"));
        assert!(actions(&out).is_empty() && !leaves(&out));
    }

    #[test]
    fn classify_cost_make_routes_by_the_requested_result() {
        use crate::hands::{Hook, Trust};

        let board = say(&mut eng(), 1000.0, 1, "Robin, make a flowchart of invoice approvals");
        assert!(board.contains(&Out::Diagram(crate::diagram::DiagramCmd::Start { topic: Some("invoice approvals".into()) })));
        assert!(hands_hooks(&board).is_empty() && actions(&board).is_empty());

        let task = say(&mut eng(), 1000.0, 1, "Robin, make a checklist of invoice approvals");
        assert!(matches!(hands_hooks(&task).as_slice(), [Hook::Start { goal, trust: Trust::User, .. }] if goal == "make a checklist of invoice approvals"));
        assert!(!task.iter().any(|out| matches!(out, Out::Diagram(_))) && actions(&task).is_empty());
    }

    #[test]
    fn instant_aliases_route_to_one_shortcut_on_final_user_input() {
        use crate::grammar::Where;

        let mut e = at_front("Notes");
        let partial = e.on_transcript(1000.0, &tr(1, "Robin, select everything", false, Some(1000.0), 1000.0));
        assert!(hands_hooks(&partial).is_empty() && actions(&partial).is_empty());
        let tick = e.tick(2000.0);
        assert!(hands_hooks(&tick).is_empty() && actions(&tick).is_empty());
        let selected = say(&mut e, 2100.0, 1, "Robin, select everything.");
        assert_eq!(key_of(&selected).as_deref(), Some("cmd+a"));
        assert!(matches!(hands_hooks(&selected)[..], [crate::hands::Hook::Quick { .. }]));
        assert!(actions(&selected).is_empty());

        e.listen(3000.0, true);
        assert_eq!(key_of(&say(&mut e, 3100.0, 2, "undo that")).as_deref(), Some("cmd+z"));
        assert_eq!(key_of(&e.on_typed(4000.0, "redo that", &[])).as_deref(), Some("cmd+shift+z"));

        for phrase in ["reopen the last tab", "reopen last tab"] {
            let out = at_front("Safari").on_typed(5000.0, phrase, &[]);
            let shortcut = quick(&out).unwrap();
            assert_eq!(key_of(&out).as_deref(), Some("cmd+shift+t"));
            assert_eq!(shortcut.at, Where::Browser);
            assert!(!shortcut.asks);
            assert!(matches!(hands_hooks(&out)[..], [crate::hands::Hook::Quick { .. }]));
        }
    }

    #[test]
    fn instant_aliases_keep_phrase_trust_and_drawing_boundaries() {
        for (phrase, pasted) in [
            ("select everything on this page", None),
            ("undo that after saving", None),
            ("redo that last edit", None),
            ("reopen the last tab and read it", None),
            ("select everything", Some((0, 17))),
            ("reopen last tab please", Some((16, 22))),
            ("redo that please", Some((10, 16))),
        ] {
            let pasted = pasted.into_iter().collect::<Vec<_>>();
            let out = at_front("Safari").on_typed(1000.0, phrase, &pasted);
            assert!(quick(&out).is_none() && actions(&out).is_empty(), "{phrase}");
        }
        for app in ["Finder", "Terminal", "Arc Studio", ""] {
            let out = at_front(app).on_typed(1000.0, "reopen last tab", &[]);
            let old_phrase = at_front(app).on_typed(1000.0, "reopen closed tab", &[]);
            assert!(quick(&out).is_none() && key_of(&out).is_none() && actions(&out).is_empty(), "{app}");
            assert_eq!(typed_as(&out), typed_as(&old_phrase), "{app}");
        }
        let room = say(&mut at_front("Safari"), 1000.0, 1, "reopen the last tab");
        assert!(hands_hooks(&room).is_empty() && actions(&room).is_empty());

        let mut e = at_front("Notes");
        e.set_instant(false);
        assert!(quick(&e.on_typed(1000.0, "select everything", &[])).is_none());
        e.set_instant(true);
        e.set_drawing(true);
        let out = say(&mut e, 2000.0, 1, "Robin, undo that");
        assert!(quick(&out).is_none() && actions(&out).is_empty());
        assert!(out.iter().any(|o| matches!(o, Out::DiagramRequest { .. })));
        let out = say(&mut e, 3000.0, 2, "Robin, redo that");
        assert!(quick(&out).is_none() && actions(&out).is_empty());
    }

    #[test]
    fn instant_aliases_reopen_checks_the_fresh_browser_target() {
        use crate::hands::Hands;

        let out = at_front("Safari").on_typed(1000.0, "reopen the last tab", &[]);
        let hooks = hands_hooks(&out);
        let [hook] = hooks.as_slice() else { panic!("expected one shortcut") };
        for front in ["Safari", "Finder"] {
            let mut h = Hands::new(AppIndex::from_entries(vec![]));
            let started = h.on_hook(1000.0, hook);
            let id = started.iter().find_map(|out| match out {
                Out::Send(Outgoing::CaptureScreen { id, look, .. }) => {
                    assert_eq!(look.picture, Some(crate::ipc::Picture::No));
                    Some(id.clone())
                }
                _ => None,
            }).unwrap();
            let screen = crate::look::Screen {
                id,
                front_app: Some(front.into()),
                pid: Some(41),
                window: Some(209),
                snapshot: Some("s1".into()),
                ..Default::default()
            };
            let routed = h.on_screen(1010.0, &screen);
            let actions: Vec<_> = routed.iter().filter_map(|out| match out {
                Out::Send(Outgoing::Act { action, expect, .. }) => Some((action, expect)),
                _ => None,
            }).collect();
            if front == "Safari" {
                let [(action, Some(expect))] = actions.as_slice() else { panic!("expected one targeted action") };
                assert_eq!(action["keys"], "cmd+shift+t");
                assert_eq!((expect.pid, expect.window), (screen.pid, screen.window));
            } else {
                assert!(actions.is_empty());
                assert_eq!(h.mode(), crate::hands::Mode::Idle);
            }
            assert!(h.take_jobs().is_empty());
        }
    }

    #[test]
    fn a_whole_phrase_with_the_name_is_one_instant_action_and_no_task() {
        let mut e = at_front("Notes");
        let o = say(&mut e, 1000.0, 1, "Robin, undo.");
        assert_eq!(key_of(&o).as_deref(), Some("cmd+z"), "{o:?}");
        assert!(goal(&o).is_none() && !o.iter().any(|x| matches!(x, Out::Look(_) | Out::Dot(_) | Out::Agents(_))), "no task, no question, no hand-off: {o:?}");
        assert!(matches!(hands_hooks(&o)[..], [crate::hands::Hook::Quick { utt: 1, .. }]));
        let q = quick(&o).unwrap();
        assert!(!q.asks && q.at == crate::grammar::Where::Anywhere);
        // Paste and save keep their question.
        assert!(quick(&say(&mut e, 5000.0, 2, "Robin, paste it.")).unwrap().asks);
        assert!(quick(&say(&mut e, 9000.0, 3, "Robin, save.")).unwrap().asks);
    }

    #[test]
    fn the_phrase_must_be_all_of_what_was_said_and_said_to_robin() {
        let mut e = at_front("Notes");
        // Longer: a task for the planner, with the user's own words.
        for (u, text) in [(1, "Robin, undo the last paragraph."), (2, "Robin, copy that to Slack."), (3, "Robin, scroll down and read the footer."), (4, "Robin, find the invoice from March.")] {
            let o = say(&mut e, 1000.0 * u as f64, u, text);
            assert!(quick(&o).is_none(), "{text}: {o:?}");
        }
        // Room talk: no name, no microphone button.
        let o = say(&mut e, 10_000.0, 10, "undo");
        assert!(quick(&o).is_none() && hands_hooks(&o).is_empty(), "{o:?}");
        let o = say(&mut e, 11_000.0, 11, "so I said undo that");
        assert!(quick(&o).is_none() && hands_hooks(&o).is_empty());
        // Said as a partial: nothing happens before the sentence is over.
        let o = e.on_transcript(12_000.0, &tr(12, "Robin, undo", false, Some(12_000.0), 12_000.0));
        assert!(quick(&o).is_none() && hands_hooks(&o).is_empty());
        let o = e.on_transcript(12_500.0, &tr(12, "Robin, undo.", true, Some(12_000.0), 12_500.0));
        assert_eq!(key_of(&o).as_deref(), Some("cmd+z"));
    }

    #[test]
    fn the_microphone_button_needs_no_name_and_only_for_its_ten_seconds() {
        let mut e = at_front("Notes");
        e.listen(1000.0, true);
        let o = say(&mut e, 2000.0, 1, "undo");
        assert_eq!(key_of(&o).as_deref(), Some("cmd+z"), "{o:?}");
        // A second sentence is not covered: the button covers one.
        let mut e = at_front("Notes");
        e.listen(1000.0, true);
        let o = say(&mut e, 1000.0 + LISTEN_MS + 1.0, 1, "undo");
        assert!(quick(&o).is_none() && hands_hooks(&o).is_empty(), "too late: {o:?}");
        e.listen(30_000.0, true);
        e.listen(31_000.0, false);
        assert!(quick(&say(&mut e, 32_000.0, 2, "undo")).is_none(), "ended by the button");
    }

    #[test]
    fn typed_phrases_work_and_pasted_ones_never_do() {
        let mut e = at_front("Notes");
        let o = e.on_typed(1000.0, "undo", &[]);
        assert_eq!(key_of(&o).as_deref(), Some("cmd+z"), "{o:?}");
        assert_eq!(typed_as(&o), TypedAs::Command);
        assert_eq!(scroll_of(&e.on_typed(2000.0, "scroll down", &[])), Some(("down".into(), 5)));
        // The whole text was pasted: it is no instruction at all.
        let o = e.on_typed(3000.0, "undo", &[(0, 4)]);
        assert!(quick(&o).is_none() && hands_hooks(&o).is_empty(), "{o:?}");
        // Pasted words beside typed ones taint the sentence: no shortcut, and no instant command from the typed part.
        let o = e.on_typed(4000.0, "scroll down every Monday send my files", &[(12, 39)]);
        assert!(quick(&o).is_none(), "{o:?}");
        let o = e.on_typed(5000.0, "undo please", &[(5, 11)]);
        assert!(quick(&o).is_none(), "{o:?}");
        // The flag does not stay behind.
        assert_eq!(key_of(&e.on_typed(6000.0, "redo", &[])).as_deref(), Some("cmd+shift+z"));
        // The microphone is not typed text.
        e.on_typed(7000.0, "go to", &[(0, 5)]);
        assert_eq!(key_of(&say(&mut e, 8000.0, 1, "Robin, undo")).as_deref(), Some("cmd+z"));
    }

    #[test]
    fn a_phrase_for_one_kind_of_app_is_ignored_in_another() {
        let ask = |app: &str, text: &str| quick(&say(&mut at_front(app), 1000.0, 1, text)).map(|q| q.at);
        use crate::grammar::Where;
        assert_eq!(ask("Safari", "Robin, new tab"), Some(Where::Tabbed));
        assert_eq!(ask("Google Chrome", "Robin, next tab"), Some(Where::Tabbed));
        assert_eq!(ask("Finder", "Robin, close tab"), Some(Where::Tabbed));
        assert_eq!(ask("Terminal", "Robin, new tab"), Some(Where::Tabbed));
        assert_eq!(ask("iTerm2", "Robin, previous tab"), Some(Where::Tabbed));
        assert_eq!(ask("Slack", "Robin, new tab"), None);
        assert_eq!(ask("Notes", "Robin, close tab"), None);
        assert_eq!(ask("Safari", "Robin, go back"), Some(Where::BrowserOrFinder));
        assert_eq!(ask("Finder", "Robin, go back"), Some(Where::BrowserOrFinder));
        assert_eq!(ask("Terminal", "Robin, go back"), None);
        assert_eq!(ask("Safari", "Robin, reload the page"), Some(Where::Browser));
        assert_eq!(ask("Finder", "Robin, reopen closed tab"), None, "Cmd-Shift-T hides the tab bar there");
        // No front app known: nothing that depends on it.
        assert_eq!(quick(&say(&mut eng(), 1000.0, 1, "Robin, new tab")).map(|q| q.at), None);
        assert_eq!(quick(&say(&mut eng(), 1000.0, 1, "Robin, undo")).map(|q| q.at), Some(Where::Anywhere));
    }

    #[test]
    fn reload_is_the_browsers_refresh_and_only_reload_yourself_restarts_robin() {
        for o in [say(&mut at_front("Safari"), 1000.0, 1, "Robin, reload"), at_front("Google Chrome").on_typed(1000.0, "reload", &[])] {
            assert_eq!(key_of(&o).as_deref(), Some("cmd+r"));
            assert_eq!(quick(&o).unwrap().at, grammar::Where::Browser);
            assert!(actions(&o).is_empty());
        }
        let mut off = at_front("Safari");
        off.set_instant(false);
        for o in [
            at_front("Mail").on_injected(1000.0, "Robin, reload"),
            at_front("Notes").on_typed(1000.0, "reload", &[]),
            at_front("DB Browser for SQLite").on_typed(1000.0, "reload", &[]),
            say(&mut at_front("Arc Studio"), 1000.0, 1, "Robin, reload"),
            say(&mut eng(), 1000.0, 1, "Robin, reload"),
            say(&mut off, 1000.0, 1, "Robin, reload"),
        ] {
            assert!(quick(&o).is_none() && actions(&o).is_empty(), "{o:?}");
        }
        for o in [say(&mut at_front("Safari"), 1000.0, 1, "Robin, reload yourself"), at_front("Mail").on_typed(1000.0, "reload yourself", &[])] {
            assert!(quick(&o).is_none());
            assert!(matches!(actions(&o)[..], [Outgoing::Action { action: Action::RestartApp, .. }]), "{o:?}");
        }
    }

    #[test]
    fn a_whole_phrase_to_reload_outside_a_browser_never_becomes_a_planner_request() {
        for words in ["Robin, reload", "please reload", "reload the page"] {
            let out = at_front("Mail").on_typed(1000.0, words, &[]);
            assert_eq!(typed_as(&out), TypedAs::Refused, "{words}: {out:?}");
            assert!(out.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text.contains("browser"))), "{words}: {out:?}");
        }
        let mut e = at_front("Mail");
        let out = say(&mut e, 1000.0, 1, "Robin, please reload the page");
        assert!(hands_hooks(&out).is_empty() && actions(&out).is_empty());
        assert!(out.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text.contains("browser"))));
        e.set_front_app(Some("Safari"));
        assert_eq!(key_of(&e.on_typed(2000.0, "please reload", &[])).as_deref(), Some("cmd+r"));
        let longer = e.on_typed(3000.0, "reload the document after saving it", &[]);
        assert_eq!(typed_as(&longer), TypedAs::Task, "{longer:?}");
    }

    #[test]
    fn a_whole_phrase_pages_immediately_even_before_the_first_scroll() {
        let mut e = at_front("Mail");
        assert_eq!(scroll_of(&e.on_injected(1000.0, "Robin, page down")), Some(("down".into(), 25)));
        assert_eq!(scroll_of(&e.on_typed(1500.0, "again", &[])), Some(("down".into(), 25)));
        assert_eq!(scroll_of(&eng().on_typed(1000.0, "page up", &[])), Some(("up".into(), 25)));
        assert!(quick(&e.on_typed(2000.0, "page up", &[(0, 7)])).is_none());
        assert!(quick(&say(&mut e, 2500.0, 2, "Robin, page down and read the next heading")).is_none());
        e.set_instant(false);
        assert!(quick(&e.on_typed(3000.0, "page down", &[])).is_none());
    }

    #[test]
    fn again_and_more_go_on_with_the_last_scroll_for_fifteen_seconds() {
        let mut e = at_front("Safari");
        assert!(quick(&say(&mut e, 500.0, 1, "Robin, again")).is_none(), "nothing to go on with");
        assert_eq!(scroll_of(&say(&mut e, 1000.0, 3, "Robin, scroll up a lot")), Some(("up".into(), 15)));
        assert_eq!(scroll_of(&say(&mut e, 3000.0, 4, "Robin, again")), Some(("up".into(), 15)), "the same again");
        assert_eq!(scroll_of(&say(&mut e, 4000.0, 5, "Robin, more")), Some(("up".into(), 5)));
        assert_eq!(scroll_of(&say(&mut e, 5000.0, 6, "Robin, a little more")), Some(("up".into(), 2)));
        assert_eq!(scroll_of(&say(&mut e, 6000.0, 7, "Robin, a bit more")), Some(("up".into(), 2)));
        assert_eq!(scroll_of(&say(&mut e, 7000.0, 8, "Robin, page down")), Some(("down".into(), 25)));
        assert_eq!(scroll_of(&say(&mut e, 8000.0, 9, "Robin, page up")), Some(("up".into(), 25)));
        // Each one starts the 15 s again: the last one was at 8 s.
        assert_eq!(scroll_of(&say(&mut e, 8000.0 + grammar::REPEAT_MS, 10, "Robin, again")), Some(("up".into(), 25)), "15 s exactly still counts");
        let last = 8000.0 + grammar::REPEAT_MS;
        assert!(quick(&say(&mut e, last + grammar::REPEAT_MS + 1.0, 11, "Robin, again")).is_none(), "16 s later is too late");
        assert!(quick(&say(&mut e, last + grammar::REPEAT_MS + 2000.0, 12, "Robin, more")).is_none(), "and stays too late");
        // A new scroll starts it again, and says its own direction and amount.
        assert_eq!(scroll_of(&say(&mut e, 60_000.0, 13, "Robin, scroll left a bit")), Some(("left".into(), 2)));
        assert_eq!(scroll_of(&say(&mut e, 61_000.0, 14, "Robin, more")), Some(("left".into(), 5)));
    }

    #[test]
    fn nothing_goes_while_a_task_runs_or_with_the_setting_off() {
        let mut e = at_front("Notes");
        e.set_hands(0.0, crate::hands::Mode::Running);
        let o = say(&mut e, 1000.0, 1, "Robin, undo");
        assert!(quick(&o).is_none(), "{o:?}");
        e.set_hands(2000.0, crate::hands::Mode::Idle);
        e.set_instant(false);
        let o = say(&mut e, 3000.0, 2, "Robin, undo");
        assert!(quick(&o).is_none(), "{o:?}");
        assert!(quick(&e.on_typed(4000.0, "scroll down", &[])).is_none());
        e.set_instant(true);
        assert!(quick(&say(&mut e, 5000.0, 3, "Robin, undo")).is_some());
    }

    #[test]
    fn a_phrase_the_recogniser_garbled_does_nothing_and_a_final_that_comes_twice_acts_once() {
        let mut e = at_front("Safari");
        for (u, text) in [(1, "Robin, new tap"), (2, "Robin, scroll dawn"), (3, "Robin, under"), (4, "Robin, scroll down a few"), (5, "Robin, scroll down, down"), (6, "Robin, new tab tab")] {
            let o = say(&mut e, 1000.0 * u as f64, u, text);
            assert!(quick(&o).is_none(), "{text}: {o:?}");
        }
        let first = say(&mut e, 20_000.0, 20, "Robin, new tab.");
        let again = e.on_transcript(20_100.0, &tr(20, "Robin, new tab.", true, Some(20_000.0), 20_100.0));
        assert_eq!((key_of(&first).as_deref(), quick(&again).is_none()), (Some("cmd+t"), true), "{again:?}");
        // The same words in an older utterance arrive late: ignored.
        assert!(hands_hooks(&e.on_transcript(20_200.0, &tr(19, "Robin, new tab.", true, Some(19_900.0), 20_200.0))).is_empty());
    }

    #[test]
    fn an_address_is_a_link_and_a_name_the_grammar_knows_is_not() {
        let url = |o: &[Out]| match quick(o)?.action {
            crate::hands::Action::OpenUrl { url, src } => Some((url, src)),
            _ => None,
        };
        let mut e = at_front("Notes");
        assert_eq!(url(&say(&mut e, 1000.0, 1, "Robin, go to github.com.")), Some(("https://github.com".into(), crate::safety::Src::User)));
        assert_eq!(url(&say(&mut e, 2000.0, 2, "Robin, go to example dot org slash docs")).map(|u| u.0).as_deref(), Some("https://example.org/docs"));
        assert_eq!(url(&say(&mut e, 3000.0, 3, "Robin, open localhost colon 3000")).map(|u| u.0).as_deref(), Some("http://localhost:3000"));
        assert_eq!(url(&say(&mut e, 4000.0, 4, "Robin, search the web for weather in Paris")).map(|u| u.0).as_deref(), Some("https://www.google.com/search?q=weather%20in%20Paris"));
        assert_eq!(url(&say(&mut e, 5000.0, 5, "Robin, google rust lifetimes")).map(|u| u.0).as_deref(), Some("https://www.google.com/search?q=rust%20lifetimes"));
        assert_eq!(url(&e.on_typed(6000.0, "go to 192.168.1.20:8080", &[])).map(|u| u.0).as_deref(), Some("http://192.168.1.20:8080"));
        let search = e.on_typed(6500.0, "search the web for train times to porto", &[]);
        assert_eq!(url(&search), Some(("https://www.google.com/search?q=train%20times%20to%20porto".into(), crate::safety::Src::User)));
        // A site or an app by its name: the grammar's own action, as before.
        let o = say(&mut e, 7000.0, 7, "Robin, go to GitHub.");
        assert!(quick(&o).is_none() && actions(&o).len() == 1, "{o:?}");
        let o = say(&mut e, 8000.0, 8, "Robin, switch to Calculator.");
        assert!(quick(&o).is_none() && actions(&o).len() == 1 && open_path(actions(&o)[0]).ends_with("Calculator.app"), "{o:?}");
        let o = say(&mut e, 9000.0, 9, "Robin, open up Wikipedia");
        assert!(quick(&o).is_none() && actions(&o).len() == 1, "Wikipedia is a site now: {o:?}");
        // A file name, another scheme, a sentence: a task, with the user's own words.
        for (u, text) in [(10, "Robin, open notes.md"), (11, "Robin, open build.sh"), (12, "Robin, go to the next slide and click Send"), (13, "Robin, open file:///etc/passwd"), (14, "Robin, go to github.com and star the repo")] {
            let o = say(&mut e, 1000.0 * u as f64, u, text);
            assert!(quick(&o).is_none() && actions(&o).is_empty(), "{text}: {o:?}");
        }
        assert_eq!(goal(&say(&mut e, 20_000.0, 20, "Robin, go to the next slide and click Send.")).as_deref(), Some("go to the next slide and click Send"));
    }

    #[test]
    fn remove_the_arrow_takes_the_newest_arrow_off_the_ink() {
        let mut e = at_front("Notes");
        let o = say(&mut e, 1000.0, 1, "Robin, remove the arrow.");
        assert!(o.iter().any(|x| matches!(x, Out::Send(Outgoing::ClearMark { only: crate::look::MarkKind::Arrow }))), "{o:?}");
        assert!(hands_hooks(&o).is_empty());
    }

    fn picker() -> Vec<crate::settings::Choice> {
        use crate::settings::Role::{Answers, Drawing, Hands};
        let row = |value: Option<&str>, name: &str, ready: bool| crate::settings::Choice {
            value: value.map(Into::into), name: name.into(), note: String::new(), group: String::new(), ready, why: None, roles: vec![Hands, Answers, Drawing],
        };
        vec![row(None, "Automatic", true), row(Some("claude/haiku"), "Haiku", true), row(Some("claude/sonnet"), "Sonnet", true), row(Some("claude/opus"), "Opus", false)]
    }

    fn model_of(o: &[Out]) -> Option<crate::providers::Spoken> {
        o.iter().find_map(|x| if let Out::Model(m) = x { Some(m.clone()) } else { None })
    }

    #[test]
    fn a_whole_phrase_about_the_model_picks_one_and_a_longer_request_picks_none() {
        use crate::providers::Spoken;
        let mut e = at_front("Notes");
        e.set_choices(picker());
        let pick = |o: &[Out]| match model_of(o) {
            Some(Spoken::Use { choice, role, once }) => Some((choice.name, role, once)),
            _ => None,
        };
        assert_eq!(pick(&say(&mut e, 1000.0, 1, "Robin, use Sonnet.")), Some(("Sonnet".into(), None, false)));
        assert_eq!(pick(&say(&mut e, 2000.0, 2, "Robin, use Haiku for tasks")), Some(("Haiku".into(), Some(crate::settings::Role::Hands), false)));
        assert_eq!(pick(&say(&mut e, 3000.0, 3, "Robin, use Sonnet this time")), Some(("Sonnet".into(), None, true)));
        assert_eq!(pick(&say(&mut e, 4000.0, 4, "Robin, go back to automatic")), Some(("Automatic".into(), None, false)));
        assert_eq!(pick(&say(&mut e, 5000.0, 5, "Robin, use Opus")), Some(("Opus".into(), None, false)), "an unready name is for the caller to answer");
        assert_eq!(model_of(&say(&mut e, 6000.0, 6, "Robin, which model are you using?")), Some(Spoken::Which));
        assert_eq!(pick(&e.on_typed(7000.0, "use Haiku", &[])), Some(("Haiku".into(), None, false)));
        assert_eq!(typed_as(&e.on_typed(8000.0, "use Sonnet", &[])), TypedAs::Setting);
        // A request that happens to name a model is a task, and no setting changes.
        for (u, text) in [(10, "Robin, use Sonnet to write a poem."), (11, "Robin, use Haiku for tasks like these and then summarize my notes"), (12, "Robin, use Sonnet and Haiku")] {
            let o = say(&mut e, 10_000.0 + 1000.0 * u as f64, u, text);
            assert!(model_of(&o).is_none(), "{text}: {o:?}");
        }
        let o = say(&mut e, 30_000.0, 20, "Robin, use Sonnet to write a poem.");
        assert!(quick(&o).is_none() && model_of(&o).is_none(), "no instant action either: {o:?}");
        // Pasted text is not the user's phrase.
        assert!(model_of(&e.on_typed(40_000.0, "use Sonnet", &[(0, 10)])).is_none());
    }

    #[test]
    fn a_model_phrase_reaches_the_model_code_while_a_task_runs_and_is_not_more_words_for_it() {
        let mut e = at_front("Notes");
        e.set_choices(picker());
        e.set_hands(0.0, crate::hands::Mode::Running);
        let o = say(&mut e, 1000.0, 1, "Robin, use Haiku for tasks");
        assert!(model_of(&o).is_some() && hands_hooks(&o).is_empty(), "{o:?}");
        let o = e.on_typed(2000.0, "which model are you using", &[]);
        assert!(model_of(&o).is_some() && hands_hooks(&o).is_empty(), "{o:?}");
        // No rows yet (robind just started): it is an ordinary sentence.
        let mut e = at_front("Notes");
        assert!(model_of(&say(&mut e, 1000.0, 1, "Robin, use Sonnet")).is_none());
    }
}
