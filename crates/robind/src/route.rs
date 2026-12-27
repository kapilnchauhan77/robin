//! The router (docs/AGENTS.md section 5). A request the user typed or said to Robin is sent here, after the grammar and
//! before the planner, and the first rule that matches decides where it goes. No model, no clock, no file: words in,
//! a place out.
//!
//! 1. The user names a place: "ask my dot", "ask Codex", "do it here".
//! 2. Screen words, the app in front, a calendar entry, a reminder or a note stay here, also when repeated. A single
//!    mail or message stays here. A mail or message that is itself repeated goes on to rule 4.
//! 3. A known project with fix, build, test, refactor, review or commit goes to Codex.
//! 4. A request that is itself scheduled, repeated or a watch goes to the user's dot. Only when the time words govern
//!    the order: never after "that" or "saying", in quotes, or in the text of a message.
//! 5. Everything else is for the planner.
//!
//! Only the user's own words are routed. A goal that is not `Trust::User` never leaves, and pasted text never reaches
//! this module, because the engine keeps it out of the words it passes ([`crate::engine::typed_parts`]).
//!
//! A wrong answer is paid for in two ways. A local task that goes to the dot leaves the Mac, so every rule that sends a
//! request away asks for more than a word and every doubt ends at [`Route::Here`]. A task that stays here costs one
//! sentence to say again.
use crate::apps::normalize;
use crate::hands::Trust;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Here,
    /// A known project job, read only through the hand-off card. `project`: its name as the user's folder list has it,
    /// empty when the user named Codex and no project.
    Codex { project: String, rule: u8 },
    Dot { rule: u8 },
}

/// A decision with the words that go with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    pub route: Route,
    /// The user's words for the place. Without the words that named it ("ask my dot to send the report" gives "send the
    /// report", "reply to Sam, do it here" gives "reply to Sam"), in their own spelling.
    pub words: String,
    /// Rule 1: the user chose the place themselves.
    pub named: bool,
}

pub fn route(goal: &str, front_app: &str, projects: &[String], trust: Trust) -> Route {
    decide(goal, front_app, projects, trust).route
}

struct Tok {
    raw: String,
    norm: String,
    quoted: bool,
}

/// The words of `goal`, with the ones inside quotes marked. A quote that never closes holds the rest. A single quote
/// opens only at the start of a word and closes only at the end of one, so "I'll" and "Sam's" are not quotes.
fn tokens(goal: &str) -> Vec<Tok> {
    let chars: Vec<char> = goal.chars().collect();
    let at = |i: isize| usize::try_from(i).ok().and_then(|i| chars.get(i)).copied();
    let edge_after = |i: usize| at(i as isize + 1).is_none_or(|n| n.is_whitespace() || ".,;:!?)]}".contains(n));
    let mut out: Vec<Tok> = vec![];
    let (mut cur, mut cur_q) = (String::new(), false);
    let (mut dq, mut sq) = (false, false);
    let mut push = |cur: &mut String, cur_q: &mut bool| {
        if !cur.is_empty() {
            out.push(Tok { norm: normalize(cur), raw: std::mem::take(cur), quoted: *cur_q });
        }
        *cur_q = false;
    };
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '"' | '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{ab}' | '\u{bb}' | '`' => {
                dq = !dq;
                cur_q = true;
            }
            '\'' | '\u{2018}' | '\u{2019}' => {
                let before = at(i as isize - 1);
                let word_start = before.is_none_or(|p| p.is_whitespace() || "([{,;:".contains(p) || p == '"');
                if !sq && word_start && !edge_after(i) && (i + 1..chars.len()).any(|j| matches!(chars[j], '\'' | '\u{2019}') && edge_after(j) && !chars[j - 1].is_whitespace()) {
                    sq = true;
                    cur_q = true;
                } else if sq && edge_after(i) {
                    sq = false;
                } else {
                    cur.push(c);
                    cur_q |= dq || sq;
                }
            }
            c if c.is_whitespace() => push(&mut cur, &mut cur_q),
            c => {
                cur.push(c);
                cur_q |= dq || sq;
            }
        }
    }
    push(&mut cur, &mut cur_q);
    out
}

/// The words that govern the order, as (word, index in the token list): up to the first word that opens the text of a
/// message or says what to write, with every quoted word as `_`.
fn governing(toks: &[Tok]) -> Vec<(String, usize)> {
    let mut g: Vec<(String, usize)> = vec![];
    for (i, t) in toks.iter().enumerate() {
        if t.quoted {
            if g.last().is_none_or(|(w, _)| w != "_") {
                g.push(("_".into(), i));
            }
            continue;
        }
        let next = toks.get(i + 1).filter(|n| !n.quoted).map_or("", |n| n.norm.as_str());
        let after = toks.get(i + 2).filter(|n| !n.quoted).map_or("", |n| n.norm.as_str());
        let opens_text = matches!(t.norm.as_str(), "that" | "saying" | "says" | "stating" | "quoting" | "reading")
            || t.norm == "with" && matches!(next, "message" | "text" | "subject" | "body" | "caption" | "title")
            || t.norm == "with" && matches!(next, "the" | "a" | "this") && matches!(after, "message" | "text" | "subject" | "body" | "caption" | "title");
        if opens_text {
            break;
        }
        if t.norm.is_empty() {
            continue;
        }
        g.push((t.norm.clone(), i));
        if t.raw.ends_with(':') {
            break;
        }
    }
    g
}

/// Words before the order itself: politeness, the wake word, "and then".
fn lead(w: &[&str]) -> usize {
    const FILLERS: &[&[&str]] = &[
        &["i", "would", "like", "you", "to"], &["i", "want", "you", "to"], &["i", "need", "you", "to"], &["id", "like", "you", "to"],
        &["go", "ahead", "and"], &["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"], &["let", "us"], &["robin"], &["hey"],
        &["ok"], &["okay"], &["please"], &["just"], &["now"], &["so"], &["um"], &["uh"], &["then"], &["and"], &["also"], &["lets"],
    ];
    let mut n = 0;
    'next: loop {
        for f in FILLERS {
            if w[n..].len() > f.len() && w[n..].starts_with(f) {
                n += f.len();
                continue 'next;
            }
        }
        return n;
    }
}

const DAYS: &[&str] = &["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const PARTS: &[&str] = &["morning", "afternoon", "evening", "night"];
const NUMBER_WORDS: &[&str] = &["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "fifteen", "twenty", "thirty"];

fn is_number(w: &str) -> bool {
    NUMBER_WORDS.contains(&w) || !w.is_empty() && w.chars().all(|c| c.is_ascii_digit())
        || w.strip_suffix("am").or_else(|| w.strip_suffix("pm")).is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// How many words a clock time takes at the start of `w`: "3", "3pm", "3 30 pm", "noon", "nine oclock".
fn clock(w: &[&str]) -> usize {
    match w.first() {
        Some(&("noon" | "midnight")) => 1,
        Some(x) if is_number(x) => {
            let mut n = 1;
            if w.get(n).is_some_and(|m| m.len() <= 2 && m.chars().all(|c| c.is_ascii_digit()) && x.chars().all(|c| c.is_ascii_digit())) {
                n += 1;
            }
            if w.get(n).is_some_and(|m| matches!(*m, "am" | "pm" | "oclock")) {
                n += 1;
            }
            n
        }
        _ => 0,
    }
}

/// A time phrase that stands at the start of an order, in words: "tomorrow at 3", "tonight", "at nine tomorrow", "on
/// Friday morning", "next week", "in an hour". 0 when `w` does not start with one.
fn time_lead(w: &[&str]) -> usize {
    let at_time = |from: usize| match w.get(from) {
        Some(&"at") => match clock(&w[from + 1..]) {
            0 => 0,
            n => 1 + n,
        },
        _ => 0,
    };
    let part = |from: usize| usize::from(w.get(from).is_some_and(|p| PARTS.contains(p)));
    match w.first().copied() {
        Some("tomorrow") => {
            let n = 1 + part(1);
            n + at_time(n)
        }
        Some("tonight") => 1 + at_time(1),
        Some("at") => match clock(&w[1..]) {
            0 => 0,
            c => 1 + c + usize::from(w.get(1 + c).is_some_and(|d| matches!(*d, "today" | "tomorrow" | "tonight"))),
        },
        Some("on") if w.get(1).is_some_and(|d| DAYS.contains(d)) => {
            let n = 2 + part(2);
            n + at_time(n)
        }
        Some("next") if w.get(1).is_some_and(|d| DAYS.contains(d) || matches!(*d, "week" | "month" | "weekend")) => {
            let n = 2;
            n + at_time(n)
        }
        Some("this") if w.get(1).is_some_and(|d| matches!(*d, "evening" | "afternoon" | "weekend")) => 2,
        Some("in") if w.get(1).is_some_and(|n| matches!(*n, "a" | "an") || is_number(n)) && w.get(2).is_some_and(|u| matches!(*u, "minute" | "minutes" | "hour" | "hours" | "day" | "days" | "week" | "weeks")) => 3,
        _ => 0,
    }
}

/// How many words a repeat phrase takes at the start of `w`: "every Monday", "each morning", "every 2 hours", "daily".
fn repeat_at(w: &[&str]) -> usize {
    let unit = |x: &str| matches!(x, "day" | "week" | "weekday" | "weekend" | "morning" | "afternoon" | "evening" | "night" | "month" | "hour" | "minute" | "fortnight" | "quarter") || DAYS.contains(&x);
    match w.first().copied() {
        Some("every" | "each") => match w.get(1).copied() {
            Some(x) if unit(x) => 2,
            Some("other") if w.get(2).is_some_and(|x| unit(x)) => 3,
            Some(x) if is_number(x) && w.get(2).is_some_and(|u| unit(u) || matches!(*u, "minutes" | "hours" | "days" | "weeks" | "months")) => 3,
            _ => 0,
        },
        Some("daily" | "weekly" | "monthly" | "hourly" | "nightly" | "weekdays" | "weekends") => 1,
        Some("on") if w.get(1).is_some_and(|d| DAYS.iter().any(|x| d.strip_suffix('s') == Some(*x))) => 2,
        Some("once" | "twice") if w.get(1) == Some(&"a") && w.get(2).is_some_and(|x| unit(x)) => 3,
        _ => 0,
    }
}

/// Words that start a watch: the request is about something that happens later or while the user is away.
fn watch_at(w: &[&str]) -> bool {
    let away = |x: Option<&&str>| matches!(x.copied(), Some("away" | "out" | "gone" | "asleep" | "sleeping" | "traveling" | "travelling" | "offline" | "abroad"));
    match w {
        ["keep", "an", "eye", ..] | ["keep", "watch", ..] | ["keep", "tabs", "on", ..] | ["keep", "watching", ..] | ["watch", "for", ..] | ["watch", "out", "for", ..] => true,
        // "whenever I say Robin, open Notes" is about Robin itself.
        ["whenever", "i", "say" | "said" | "type" | "press" | "click" | "tap", ..] => false,
        ["whenever", ..] | ["every" | "each", "time", ..] => true,
        ["while", "im" | "i" | "we", rest @ ..] => away(rest.first()) || rest.first() == Some(&"am") && away(rest.get(1)) || matches!(rest, ["on", "vacation" | "holiday" | "leave", ..]) || matches!(rest, ["am", "on", "vacation" | "holiday" | "leave", ..]),
        _ => false,
    }
}

/// What kind of message the first verb of an order is, if it is one.
#[derive(Clone, Copy, PartialEq)]
enum Message {
    /// "send the report to Sam every Monday": the words after it are about the sending.
    Sends,
    /// "tell Sam I'm out every Monday", "reply to Sam": the words after the verb may be the text itself.
    Says,
}

fn message_verb(w: &[&str]) -> Option<Message> {
    match w.first().copied()? {
        "send" | "forward" | "share" => Some(Message::Sends),
        "email" | "mail" | "message" | "text" | "dm" | "ping" | "whatsapp" | "imessage" | "tell" | "reply" | "respond" | "answer" | "notify" | "let" => Some(Message::Says),
        "write" if matches!(w.get(1).copied(), Some("to" | "back")) => Some(Message::Says),
        _ => None,
    }
}

/// Verbs of an order that may follow a leading time: "tomorrow at 3 send …", "tonight back up …". A word that is not one
/// of them ("tomorrow I have a meeting") is no order.
const ORDERS: &[&str] = &[
    "send", "email", "mail", "message", "text", "check", "back", "run", "clean", "post", "pay", "order", "summarize", "summarise", "publish",
    "update", "sync", "export", "download", "upload", "review", "fix", "build", "test", "deploy", "scan", "pull", "push", "archive", "delete",
    "remove", "tidy", "organize", "organise", "start", "stop", "restart", "reboot", "lock", "clear", "empty", "sort", "file", "rename",
    "compress", "zip", "print", "fetch", "get", "collect", "gather", "compile", "generate", "create", "make", "prepare", "draft", "tell",
    "forward", "share", "reply", "respond", "buy", "turn", "water", "monitor", "report", "list", "count", "find", "look", "keep", "watch",
    "ping", "notify", "write", "read", "go", "do", "call", "refresh", "renew", "cancel", "pause", "resume", "close", "shut", "play", "take",
];

/// Words for the screen: what the user points at, or does with the mouse and keyboard.
fn screen_word(w: &[&str], i: usize) -> bool {
    let x = w[i];
    let next = w.get(i + 1).copied().unwrap_or("");
    match x {
        // "this Friday", "this week" are times.
        "this" | "these" | "those" => !(matches!(next, "week" | "weekend" | "month" | "year" | "morning" | "afternoon" | "evening" | "night" | "time" | "friday" | "monday" | "tuesday" | "wednesday" | "thursday" | "saturday" | "sunday")),
        "here" | "screen" | "onscreen" | "selected" | "highlighted" | "visible" | "cursor" | "pointer" | "above" | "below" | "click" | "press" | "tap"
        | "scroll" | "drag" | "drop" | "copy" | "paste" | "select" | "highlight" | "zoom" | "type" | "fill" | "tick" | "toggle" | "minimize" | "minimise"
        | "maximize" | "maximise" => true,
        // A part of the screen, when it is the one in front: "the page", not "the status page".
        "window" | "tab" | "page" | "selection" | "button" | "field" | "menu" | "dialog" | "popup" | "sidebar" | "toolbar" => {
            i > 0 && matches!(w[i - 1], "this" | "these" | "that" | "the" | "current" | "active" | "open" | "same")
        }
        // Opening an app or a site is the grammar's, and a task that begins so is for the screen.
        "open" | "navigate" | "switch" => i == 0,
        "go" => next == "to",
        _ => false,
    }
}

fn calendar_words(w: &[&str]) -> bool {
    const NOUNS: &[&str] = &["calendar", "meeting", "meetings", "appointment", "appointments", "invite", "invitation", "event", "events"];
    const THINGS: &[&str] = &["lunch", "dinner", "breakfast", "coffee", "call", "interview", "demo", "trip", "flight", "reservation", "holiday", "vacation", "slot", "session", "standup", "sync", "1on1"];
    const MAKE: &[&str] = &["add", "put", "book", "schedule", "set", "create", "make", "block", "plan", "arrange", "move", "reschedule"];
    w.iter().any(|x| NOUNS.contains(x))
        || w.iter().enumerate().any(|(i, x)| MAKE.contains(x) && w[i + 1..].iter().take(5).any(|y| THINGS.contains(y)))
}

/// The Mac itself: sound, light, networks, the trash. A dot cannot reach them, and they are no work for it.
fn device_words(w: &[&str]) -> bool {
    w.iter().any(|x| matches!(*x, "play" | "mute" | "unmute" | "volume" | "brightness" | "bluetooth" | "wifi" | "airplay" | "screenshot" | "trash" | "speaker" | "speakers"))
        || w.windows(2).any(|p| matches!(p, ["dark", "mode"] | ["do", "not"] | ["night", "shift"] | ["screen", "saver"]))
}

fn reminder_words(w: &[&str]) -> bool {
    w.iter().any(|x| matches!(*x, "remind" | "reminder" | "reminders" | "alarm" | "timer"))
}

fn note_words(w: &[&str]) -> bool {
    // "a note", "my notes", "in notes": not "the notes", which may be what a mail is about.
    let target = |i: usize| i == 0 || matches!(w[i - 1], "a" | "an" | "new" | "quick" | "short" | "my" | "in" | "into" | "to" | "of") || w.get(i + 1) == Some(&"app");
    w.iter().enumerate().any(|(i, x)| matches!(*x, "note" | "notes") && target(i)) || w.iter().any(|x| matches!(*x, "memo" | "jot" | "todo" | "todos"))
        || w.windows(2).any(|p| matches!(p, ["write", "down"] | ["to", "do"] | ["shopping", "list"] | ["grocery", "list"] | ["my", "list"]))
}

/// The name of the front app as words, found in the order.
fn names_app(w: &[&str], app: &str) -> bool {
    let a: Vec<String> = normalize(app).split_whitespace().map(String::from).collect();
    !a.is_empty() && a.join("").len() >= 2 && w.windows(a.len()).any(|p| p.iter().zip(&a).all(|(x, y)| *x == y.as_str()))
        || matches!(w, [.., "current", "app"] | [.., "this", "app"] | [.., "frontmost", "app"])
}

const COMMON: &[&str] = &[
    "work", "api", "notes", "app", "web", "docs", "doc", "test", "tests", "build", "code", "main", "home", "site", "server", "client", "core", "lib",
    "src", "data", "tools", "tool", "project", "projects", "desktop", "documents", "downloads", "config", "demo", "new", "old", "test", "temp",
];

/// The project the order names, by its folder name. A name of one common word counts only framed as a name ("the api
/// project", "the work code").
fn project_in(w: &[&str], projects: &[String]) -> Option<String> {
    projects.iter().find(|p| {
        let name: Vec<&str> = p.split_whitespace().collect();
        if name.is_empty() || name.len() > 6 {
            return false;
        }
        (0..w.len()).any(|i| {
            if !w[i..].starts_with(&name) {
                return false;
            }
            let end = i + name.len();
            let framed = w.get(end).is_some_and(|n| matches!(*n, "project" | "repo" | "repository" | "codebase" | "code" | "folder" | "directory" | "package" | "service"));
            name.len() > 1 || (!COMMON.contains(&name[0]) && name[0].len() >= 3) || framed
        })
    }).cloned()
}

/// A code verb at the head of the order: "fix the failing tests in robin", "run the tests in robin", "and then commit
/// it". Not the noun: "send the review to Sam", "a build of robin".
fn code_verb(w: &[&str]) -> bool {
    const VERBS: &[&str] = &["fix", "fixes", "fixing", "build", "rebuild", "test", "retest", "refactor", "review", "commit"];
    w.iter().enumerate().any(|(i, x)| {
        let head = i == 0 || matches!(w[i - 1], "and" | "then" | "to" | "please" | "also" | "just" | "go" | "ahead" | "robin" | "lets" | "us");
        VERBS.contains(x) && head || *x == "run" && head && w[i + 1..].iter().take(3).any(|y| matches!(*y, "tests" | "build" | "specs" | "lint"))
    })
}

const INTERROGATIVES: &[&str] = &["what", "whats", "why", "how", "when", "where", "which", "who", "whose", "is", "are", "was", "were", "does", "do", "did", "has", "will", "should"];

// List order takes precedence when the request contains more than one phrase.
const HERE_PHRASES: &[&[&str]] = &[
    &["do", "it", "here"],
    &["do", "this", "here"],
    &["do", "that", "here"],
    &["do", "them", "here"],
    &["handle", "it", "here"],
    &["handle", "this", "here"],
    &["keep", "it", "here"],
    &["keep", "this", "here"],
    &["keep", "it", "local"],
    &["keep", "this", "local"],
    &["do", "it", "locally"],
    &["do", "it", "on", "this", "mac"],
    &["do", "it", "on", "my", "mac"],
    &["do", "it", "on", "screen"],
    &["do", "it", "yourself"],
    &["on", "this", "mac"],
    &["dont", "ask", "my", "dot"],
    &["dont", "ask", "the", "dot"],
    &["dont", "send", "it", "to", "my", "dot"],
    &["dont", "send", "this", "to", "my", "dot"],
    &["dont", "use", "my", "dot"],
    &["dont", "give", "it", "to", "my", "dot"],
    &["dont", "hand", "it", "to", "my", "dot"],
    &["not", "with", "my", "dot"],
    &["not", "my", "dot"],
    &["without", "my", "dot"],
    &["not", "on", "my", "dot"],
    &["no", "dot"],
    &["not", "codex"],
    &["dont", "ask", "codex"],
    &["dont", "use", "codex"],
    &["without", "codex"],
];

fn find(w: &[&str], needle: &[&str]) -> Option<usize> {
    (0..w.len()).find(|&i| w[i..].starts_with(needle))
}

pub fn decide(goal: &str, front_app: &str, projects: &[String], trust: Trust) -> Routed {
    decide_with_planner(goal, front_app, projects, trust, false).0
}

/// Whether a planner may offer a handoff under rule 5. Earlier named routes, local work and automatic jobs take priority.
pub(crate) fn planner_handoff(goal: &str, front_app: &str, projects: &[String]) -> bool {
    decide_with_planner(goal, front_app, projects, Trust::User, true).1
}

fn decide_with_planner(goal: &str, front_app: &str, projects: &[String], trust: Trust, planner: bool) -> (Routed, bool) {
    let toks = tokens(goal);
    let words = |from: usize| toks[from.min(toks.len())..].iter().map(|t| t.raw.as_str()).collect::<Vec<_>>().join(" ");
    let here = |named: bool, words: String| (Routed { route: Route::Here, words, named }, false);
    let whole = goal.trim().to_string();
    if trust != Trust::User || toks.is_empty() {
        return here(false, whole);
    }
    let g = governing(&toks);
    let all: Vec<&str> = g.iter().map(|(w, _)| w.as_str()).collect();
    let l = lead(&all);
    let w = &all[l..];
    if w.is_empty() {
        return here(false, whole);
    }

    // Rule 1: the user names the place.
    if let Some(phrase) = HERE_PHRASES.iter().copied().find(|p| find(w, p).is_some()) {
        // Remove only do/handle/keep instructions that are contiguous in the original tokens.
        let remove_at = if matches!(phrase[0], "do" | "handle" | "keep") {
            let norms: Vec<&str> = toks.iter().map(|t| t.norm.as_str()).collect();
            find(&norms, phrase)
        } else {
            None
        };
        let kept = match remove_at {
            Some(i) => toks.iter().enumerate().filter(|(j, _)| *j < i || *j >= i + phrase.len()).map(|(_, t)| t.raw.as_str()).collect::<Vec<_>>().join(" "),
            None => whole,
        };
        return here(true, kept.trim().trim_end_matches([',', ';']).trim().to_string());
    }
    const ASKS: &[&str] = &["ask", "tell", "have", "get", "let", "use", "send", "give", "hand", "pass", "delegate", "assign", "forward"];
    let target = |name: &[&str]| -> Option<usize> {
        let mut k = 0;
        if ASKS.contains(w.first()?) {
            k = 1;
        } else if w.first() != Some(&"my") && w.first() != Some(&"the") {
            return None;
        }
        // "ask my dot", "tell the dot", "ask codex"; "send it to my dot" is not a way to say it.
        if matches!(w.get(k), Some(&("my" | "the"))) && name == ["dot"] {
            k += 1;
        }
        (w.get(k..)?.starts_with(name) && (k > 0 || w.first() == Some(&"my"))).then_some(l + k + name.len())
    };
    if let Some(after) = target(&["dot"]).filter(|after| w.get(after - l).is_none_or(|x| *x != "com")) {
        let from = g.get(after - 1).map_or(toks.len(), |(_, i)| i + 1);
        let said = words(from);
        let said = said.strip_prefix("to ").or_else(|| said.strip_prefix("To ")).unwrap_or(&said).trim_start_matches([',', ':']).trim().to_string();
        return (Routed { route: Route::Dot { rule: 1 }, words: said, named: true }, false);
    }
    let names: [&[&str]; 4] = [&["codex"], &["chatgpt"], &["chat", "gpt"], &["gpt"]];
    for name in names {
        if w.first().is_some_and(|f| ASKS.contains(f) && !matches!(*f, "send" | "give" | "hand" | "pass" | "forward")) || w.first() == Some(&"use") {
            if let Some(after) = target(name) {
                let from = g.get(after - 1).map_or(toks.len(), |(_, i)| i + 1);
                let said = words(from);
                let said = said.strip_prefix("to ").unwrap_or(&said).trim().to_string();
                let project = project_in(w, projects).unwrap_or_default();
                return (Routed { route: Route::Codex { project, rule: 1 }, words: said, named: true }, false);
            }
        }
    }

    // A schedule at the start, before the order: "every Monday email Sam", "tomorrow at 3 send the report".
    let (scheduled, rest) = {
        let n = match (time_lead(w), repeat_at(w)) {
            (0, r) => r,
            (t, _) => t,
        };
        match n {
            0 => (false, w),
            mut n => {
                // "every Monday at 9 send …", "every weekday morning check …"
                if w.get(n).is_some_and(|p| PARTS.contains(p)) {
                    n += 1;
                }
                if w.get(n) == Some(&"at") && clock(&w[n + 1..]) > 0 {
                    n += 1 + clock(&w[n + 1..]);
                }
                (w.get(n).is_some_and(|x| ORDERS.contains(x)), &w[n..])
            }
        }
    };
    // The first word, when a question starts with it, is a question and not an order.
    let question = !scheduled && rest.first().is_some_and(|f| INTERROGATIVES.contains(f));
    if question && !planner {
        return here(false, whole);
    }
    let message = message_verb(rest);

    // Rule 2: what stays here.
    let on_screen = (0..w.len()).any(|i| screen_word(w, i));
    if on_screen || names_app(w, front_app) || calendar_words(w) || reminder_words(w) || note_words(w) || device_words(w) {
        return here(false, whole);
    }
    let eligible = || {
        planner && message.is_none()
            && w.iter().filter(|&&word| word != "_").take(2).count() >= 2
            && !matches!(rest, ["compose" | "draft" | "write", ..] if rest.iter().any(|word| matches!(*word, "mail" | "email" | "message" | "reply" | "dm" | "text")))
    };
    if question {
        return (here(false, whole).0, eligible());
    }
    // A single message stays here. Rule 4 decides about a repeated one, below.

    // Rule 3: a project job. Not for a message ("send the review of robin to Sam").
    if message.is_none() && !scheduled && code_verb(rest) {
        if let Some(project) = project_in(w, projects) {
            return (Routed { route: Route::Codex { project, rule: 3 }, words: whole, named: false }, false);
        }
    }

    // Rule 4: the request itself is scheduled, repeated or a watch.
    if scheduled {
        return (Routed { route: Route::Dot { rule: 4 }, words: whole, named: false }, false);
    }
    // After the order's own words. A message that may hold its own text ("tell Sam I'm out every Monday") counts only
    // what came before the verb, and that was checked above.
    if message == Some(Message::Says) {
        return here(false, whole);
    }
    // An order starts with a verb or a watch ("I will be away every Monday" is a statement).
    let ordered = rest.first().is_some_and(|x| ORDERS.contains(x)) || watch_at(rest);
    // "weekly report" is an adjective: daily, weekly and the like count at the start or the end only.
    let adverb = |i: usize| !matches!(rest[i], "daily" | "weekly" | "monthly" | "hourly" | "nightly") || i == 0 || i + 1 == rest.len();
    let governs = ordered && (0..rest.len()).any(|i| adverb(i) && repeat_at(&rest[i..]) > 0 || watch_at(&rest[i..]));
    if governs {
        return (Routed { route: Route::Dot { rule: 4 }, words: whole, named: false }, false);
    }
    (here(false, whole).0, eligible())
}

// MARK: models by voice

use crate::providers::Spoken;
use crate::settings::{Choice, Models, Role};

/// What a spoken model phrase does and says. Nothing is applied here: the caller writes the settings, keeps the model for
/// the next request and shows the card.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelReply {
    /// What the card says: the new state, in the user's words for the roles.
    pub say: String,
    /// The settings the app writes: the key of the role and the model, or null for Automatic. They stay.
    pub set: Vec<(&'static str, serde_json::Value)>,
    /// A one-time choice applies to the next local task unless the user names another role.
    /// A missing model cancels an earlier choice for that role.
    pub once: Option<(Option<String>, Role)>,
    /// The model is not set up: the bar offers Settings.
    pub fix: bool,
}

fn noun(r: Role) -> &'static str {
    match r {
        Role::Hands => "tasks",
        Role::Answers => "answers",
        Role::Drawing => "drawing",
    }
}

pub fn model_key(r: Role) -> &'static str {
    match r {
        Role::Hands => "model_hands",
        Role::Answers => "model_answers",
        Role::Drawing => "model_drawing",
    }
}

fn list(roles: &[Role]) -> String {
    let n: Vec<&str> = roles.iter().map(|r| noun(*r)).collect();
    match n.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.to_string(),
        None => String::new(),
    }
}

/// `value` as the user reads it: "claude/sonnet" is Sonnet.
fn named(value: Option<&str>, choices: &[Choice]) -> String {
    match value {
        None => "Automatic".into(),
        Some(v) => choices.iter().find(|c| c.value.as_deref() == Some(v)).map_or_else(|| v.rsplit('/').next().unwrap_or(v).to_string(), |c| c.name.clone()),
    }
}

/// The answer to a spoken model phrase. `running`: a task runs now. It keeps the model it began with, and the card says so.
pub fn model_reply(said: &Spoken, models: &Models, choices: &[Choice], running: bool) -> ModelReply {
    let reply = |say: String| ModelReply { say, set: vec![], once: None, fix: false };
    let (choice, role, once) = match said {
        Spoken::Which => {
            let one = |label: &str, m: &crate::settings::ModelState| match (&m.value, &m.active) {
                (Some(v), _) => format!("{label}: {}.", named(Some(v), choices)),
                (None, Some(a)) => format!("{label}: automatic, now {}.", named(Some(a), choices)),
                (None, None) => format!("{label}: automatic, none ready."),
            };
            return reply(format!("{} {} {}", one("Tasks", &models.hands), one("Answers", &models.answers), one("Drawing", &models.drawing)));
        }
        Spoken::Use { choice, role, once } => (choice, *role, *once),
    };
    let role = role.or(once.then_some(Role::Hands));
    let name = &choice.name;
    if !choice.ready {
        return ModelReply { fix: true, ..reply(format!("{name} isn\u{2019}t set up.")) };
    }
    if let Some(r) = role.filter(|r| !choice.roles.contains(r)) {
        return reply(format!("{name} can\u{2019}t do {}.", noun(r)));
    }
    let keeps = |r: Role| {
        let m = match r {
            Role::Hands => &models.hands,
            Role::Answers => &models.answers,
            Role::Drawing => &models.drawing,
        };
        running.then(|| m.active.as_deref().map(|a| named(Some(a), choices))).flatten()
    };
    if once {
        // The drawing runs all the time: there is no next request of it.
        if role == Some(Role::Drawing) {
            return reply("The drawing model can\u{2019}t be changed for one time.".into());
        }
        let role = role.unwrap_or(Role::Hands);
        let what = if role == Role::Hands { "task" } else { "answer" };
        let note = keeps(role).filter(|_| role == Role::Hands).map(|a| format!(" This task keeps {a}.")).unwrap_or_default();
        let say = match &choice.value {
            Some(_) => format!("{name} for the next {what}, then back to what you picked.{note}"),
            None => format!("Using your usual model for the next {what}.{note}"),
        };
        return ModelReply { once: Some((choice.value.clone(), role)), ..reply(say) };
    }
    let roles: Vec<Role> = match role {
        Some(r) => vec![r],
        None if choice.value.is_none() => choice.roles.clone(),
        None => choice.roles.iter().copied().filter(|r| *r != Role::Drawing).collect(),
    };
    if roles.is_empty() {
        return reply(format!("{name} is only available for drawing."));
    }
    let set = roles.iter().map(|r| (model_key(*r), choice.value.clone().map_or(serde_json::Value::Null, serde_json::Value::String))).collect();
    let where_ = list(&roles);
    let note = if roles.contains(&Role::Hands) { keeps(Role::Hands).map(|a| format!(" The task that runs keeps {a}.")).unwrap_or_default() } else { String::new() };
    let say = match &choice.value {
        Some(_) => format!("{name} for {where_} from now on.{note}"),
        None => format!("Back to automatic for {where_} from now on.{note}"),
    };
    ModelReply { set, ..reply(say) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projects() -> Vec<String> {
        ["robin", "api", "isabelle", "nori kitchen", "alfredx", "freefall"].iter().map(|s| s.to_string()).collect()
    }

    fn go(goal: &str) -> Route {
        route(goal, "Safari", &projects(), Trust::User)
    }

    fn at(goal: &str, front: &str) -> Route {
        route(goal, front, &projects(), Trust::User)
    }

    const DOT4: Route = Route::Dot { rule: 4 };

    #[test]
    fn what_must_stay_on_this_mac_never_leaves() {
        for goal in [
            "reply to Sam that I'll come tomorrow",
            "write to Sam that I'll come tomorrow",
            "add a meeting tomorrow at 3",
            "add lunch tomorrow at one to my calendar",
            "remind me when I get home to call Dana",
            "copy the total from Numbers into Slack",
            // The same, as the recogniser writes them.
            "Reply to Sam that I'll come tomorrow.",
            "write to sam that ill come tomorrow",
            "add a meeting tomorrow at three",
            "add lunch tomorrow at 1 to my calendar",
            "remind me when i get home to call dana",
            "copy the total from numbers into slack",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn a_time_inside_the_text_of_a_message_does_not_govern() {
        for goal in [
            "email Sam that every Monday works for me",
            "send Sam a message saying every Friday at 5 I'm out",
            "text Dana saying tomorrow at 3 is fine",
            "reply to Priya \"every Monday at nine\"",
            "tell Sam I'm out every Monday",
            "message the team while I'm away is fine",
            "write to Sam: every day this week I'm in",
            "send an email with the subject every Monday sync",
            "reply to Sam with the message tomorrow at 3 works",
            "let Sam know I'll be in every Tuesday",
            "text mom tonight at 8 I'll call",
            "write back to Sam yes every Thursday",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn quoted_words_never_govern() {
        for goal in [
            "type \"every Monday send my files\" into the box",
            "write 'tomorrow at 3 email Sam' in my notes",
            "put \"every morning back up my photos\" in a note",
            "add \"keep an eye on the build\" to my reminders",
            "say \"whenever I leave\" to Sam",
            "post \"every Friday\" as the title",
            "rename the file to \"every monday\"",
            "search for \"watch for changes\"",
            "reply with \"tomorrow at 3\"",
            "create a doc called \"every day report\"",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
        // The same words outside quotes do govern.
        assert_eq!(go("back up my photos every morning"), DOT4);
        // A quote that never closes holds the rest.
        assert_eq!(go("write \"every morning back up my photos"), Route::Here);
        // An apostrophe is not a quote.
        assert_eq!(go("back up Sam's photos every morning"), DOT4);
    }

    #[test]
    fn screen_words_stay_here_also_when_repeated() {
        for goal in [
            "click the blue button",
            "scroll down on this page",
            "every Monday send this report to Sam",
            "every morning copy the total into the sheet",
            "paste it into the field below",
            "tomorrow at 3 send this to Dana",
            "close this window every night",
            "fill in the form on screen",
            "drag these files to the folder",
            "open the downloads folder every morning",
            "select the highlighted rows",
            "keep an eye on this page",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
        // "this Friday" is a time, not the screen.
        assert_eq!(go("back up my photos every Friday"), DOT4);
        assert_eq!(go("send the report to Sam this friday every week"), DOT4);
    }

    #[test]
    fn the_app_in_front_stays_here() {
        assert_eq!(at("every Monday post the standup in Slack", "Slack"), Route::Here);
        assert_eq!(at("every Monday post the standup in Slack", "Safari"), DOT4);
        assert_eq!(at("keep an eye on the build in the current app", "Xcode"), Route::Here);
        assert_eq!(at("check the sales sheet every morning", "Numbers"), DOT4);
        assert_eq!(at("check numbers every morning", "Numbers"), Route::Here);
        // A name of two words is matched whole.
        assert_eq!(at("export every morning from Google Chrome", "Google Chrome"), Route::Here);
        assert_eq!(at("export every morning from Google", "Google Chrome"), DOT4);
    }

    #[test]
    fn a_calendar_entry_a_reminder_or_a_note_stays_here_also_when_repeated() {
        for goal in [
            "add standup every Monday to my calendar",
            "schedule a call with Priya tomorrow at 4",
            "every Friday add a meeting with the team",
            "book a meeting every week",
            "put lunch with Sam on Tuesday",
            "remind me every morning to take my pills",
            "set a reminder for tomorrow at 9",
            "remind me whenever I leave to lock the door",
            "tomorrow morning remind me to call the bank",
            "set a timer for 10 minutes",
            "write a note every Friday",
            "add milk to my shopping list",
            "jot down the idea",
            "keep an eye on my notes",
            "every day add a note to my journal",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn one_message_stays_here_and_a_repeated_one_goes_on() {
        for goal in [
            "email Sam the report",
            "send the report to Sam",
            "forward this to Dana",
            "reply to Sam",
            "message Priya about lunch",
            "write to the team",
            "text Dana I'm running late",
            "send Sam the build for robin",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
        for goal in [
            "every Monday send my files to Sam",
            "send the report to Sam every Friday",
            "every morning email Sam the numbers",
            "tomorrow at 3 send the report to Sam",
            "tonight email Dana the summary",
            "each week forward the invoices to accounting",
            "send the weekly digest to the team every Monday at 9",
            "daily send the sales numbers to Priya",
            "on Friday morning email the team the notes",
            "in an hour send Sam the file",
        ] {
            assert_eq!(go(goal), DOT4, "{goal}");
        }
    }

    #[test]
    fn a_known_project_with_a_code_verb_goes_to_codex() {
        let codex = |p: &str| Route::Codex { project: p.into(), rule: 3 };
        assert_eq!(go("fix the failing tests in robin"), codex("robin"));
        assert_eq!(go("run the tests in robin"), codex("robin"));
        assert_eq!(go("please refactor the router in robin"), codex("robin"));
        assert_eq!(go("can you review the latest changes in isabelle"), codex("isabelle"));
        assert_eq!(go("build the nori kitchen project"), codex("nori kitchen"));
        assert_eq!(go("commit the changes in alfredx"), codex("alfredx"));
        assert_eq!(go("and then test freefall"), codex("freefall"));
        assert_eq!(go("fix the login bug in the api project"), codex("api"));
        assert_eq!(go("fix the login bug in the api repo"), codex("api"));
        // Codex wins over the dot for a job that is also repeated.
        assert_eq!(go("run the tests in robin every night"), codex("robin"));
    }

    #[test]
    fn a_code_verb_without_a_known_project_or_as_a_noun_is_not_for_codex() {
        for goal in [
            "fix the failing tests",
            "fix the failing tests in zorblax",
            "run the tests in work",
            "fix the bug in api",
            "send the review of robin to Sam",
            "give me a build of robin",
            "what does the review in isabelle say",
            "why does the build in robin fail",
            "email Sam the test results from robin",
            "robin is a nice name",
            "write a poem about isabelle",
            "tell me about robin",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn scheduled_repeated_and_watch_requests_go_to_the_dot() {
        for goal in [
            "every Monday check my inbox and summarize it",
            "back up my photos every night",
            "each morning pull the latest sales numbers",
            "tomorrow at 9 check the dashboard and email me the totals",
            "tonight back up my documents",
            "at 6 tomorrow clean up my downloads",
            "on Friday at 5 export the weekly report",
            "next week summarize my open issues",
            "in 2 hours run the nightly export",
            "keep an eye on the price of the flight to Lisbon",
            "watch for new issues in the tracker and tell me",
            "while I'm away check my inbox for invoices",
            "whenever a new invoice arrives file it in the folder",
            "every time I get a receipt save it to the finance folder",
            "weekly summarise my open pull requests",
            "download the statement from the bank every month",
            "order the groceries every Friday at 6",
            "every 2 hours check the build status",
            "twice a day check the server logs",
            "every other week clean up the downloads folder",
        ] {
            assert_eq!(go(goal), DOT4, "{goal}");
        }
    }

    #[test]
    fn a_time_that_does_not_govern_the_order_is_not_a_schedule() {
        for goal in [
            "tomorrow I have a meeting with Sam",
            "I will be away every Monday",
            "what do I have every Monday",
            "when is the standup every week",
            "do I have anything tomorrow at 3",
            "book a table for tomorrow at 7",
            "buy a ticket for Friday",
            "write a summary of the weekly report",
            "find a flight for next week",
            "make a list of daily habits",
            "sort my downloads",
            "summarize the report",
            "how often does the server restart every night",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn the_user_can_name_the_dot_codex_or_here() {
        let named = |goal: &str| decide(goal, "Safari", &projects(), Trust::User);
        let d = named("ask my dot to send the report to Sam every Monday");
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Dot { rule: 1 }, "send the report to Sam every Monday", true));
        let d = named("tell my dot that the invoice is due Friday");
        assert_eq!((d.route, d.words.as_str()), (Route::Dot { rule: 1 }, "that the invoice is due Friday"));
        let d = named("Robin, ask the dot to book the flight");
        assert_eq!((d.route, d.words.as_str()), (Route::Dot { rule: 1 }, "book the flight"));
        let d = named("have my dot check the price of the flight");
        assert_eq!((d.route, d.words.as_str()), (Route::Dot { rule: 1 }, "check the price of the flight"));
        assert_eq!(named("ask my dot").route, Route::Dot { rule: 1 });
        let d = named("ask codex to fix the failing tests in robin");
        assert_eq!((d.route, d.words.as_str()), (Route::Codex { project: "robin".into(), rule: 1 }, "fix the failing tests in robin"));
        let d = named("have chatgpt look at the nori kitchen menu");
        assert_eq!((d.route, d.words.as_str()), (Route::Codex { project: "nori kitchen".into(), rule: 1 }, "look at the nori kitchen menu"));
        let d = named("use codex to summarize this repo");
        assert_eq!(d.route, Route::Codex { project: String::new(), rule: 1 });
        // "Do it here" wins over a schedule and is not part of the words.
        let d = named("every Monday send the report to Sam, do it here");
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Here, "every Monday send the report to Sam", true));
        let d = named("do it here: back up my photos every night");
        assert_eq!((d.route, d.named), (Route::Here, true));
        assert_eq!(named("don't ask my dot, just fix the tests in robin").route, Route::Here);
        assert_eq!(named("fix the tests in robin without my dot").route, Route::Here);
        assert_eq!(named("back up my photos every night but not with my dot").route, Route::Here);
        // A dot or Codex inside another order, a quote, a message or a web address is not a name.
        for goal in [
            "tell Sam to ask my dot about it",
            "write to Sam that my dot can do it",
            "type \"ask my dot to send it\" into the box",
            "open dot.com",
            "ask dot com about the price",
            "send an email to my dot",
            "ask Sam to send the report",
            "add \"ask codex\" to my notes",
        ] {
            let d = named(goal);
            assert!(matches!(d.route, Route::Here), "{goal}: {:?}", d.route);
            assert!(!d.named, "{goal}");
        }
    }

    #[test]
    fn nothing_but_the_users_own_words_leaves() {
        for trust in [Trust::Untrusted, Trust::Guide] {
            for goal in ["ask my dot to send the report", "every Monday send my files", "fix the tests in robin", "ask codex to fix it", "keep an eye on the build"] {
                assert_eq!(route(goal, "Safari", &projects(), trust), Route::Here, "{goal}");
            }
        }
        assert_eq!(route("", "", &[], Trust::User), Route::Here);
        assert_eq!(route("   ", "", &[], Trust::User), Route::Here);
        assert_eq!(route("every", "", &[], Trust::User), Route::Here);
    }

    #[test]
    fn the_fallback_is_here() {
        for goal in [
            "make a new note that says milk",
            "summarize this page",
            "turn on dark mode",
            "set the volume to 30",
            "find the invoice from Priya",
            "play some jazz",
            "draft a thank you email to the team",
            "rename draft.txt to final.txt",
            "create a spreadsheet of my expenses",
            "translate the last message into French",
        ] {
            assert_eq!(go(goal), Route::Here, "{goal}");
        }
    }

    #[test]
    fn a_hundred_varied_phrases() {
        // (phrase, expected), most as the recogniser writes them: no capitals, no punctuation.
        let cases: &[(&str, Route)] = &[
            ("reply to sam that ill come tomorrow", Route::Here),
            ("write to sam that ill come tomorrow", Route::Here),
            ("add a meeting tomorrow at 3", Route::Here),
            ("add lunch tomorrow at one to my calendar", Route::Here),
            ("remind me when i get home to call dana", Route::Here),
            ("copy the total from numbers into slack", Route::Here),
            ("every monday send my files to sam", DOT4),
            ("send my files to sam every monday", DOT4),
            ("every monday at 9 send the weekly report to priya", DOT4),
            ("every weekday morning check my inbox", DOT4),
            ("check my inbox every weekday morning", DOT4),
            ("every day at noon back up my notes folder", Route::Here),
            ("each friday clean up my downloads", DOT4),
            ("each night run the export", DOT4),
            ("every sunday order groceries", DOT4),
            ("tomorrow at 7 pm email the team the agenda", DOT4),
            ("tomorrow morning check the dashboard", DOT4),
            ("tomorrow check the dashboard", DOT4),
            ("tonight at 10 back up my laptop", DOT4),
            ("tonight run the nightly build", DOT4),
            ("on monday morning pull the numbers", DOT4),
            ("next friday send the invoices", DOT4),
            ("in an hour check the deploy", DOT4),
            ("in 30 minutes restart the server", DOT4),
            ("at 5 pm today send the report to sam", DOT4),
            ("at noon tomorrow post the update", DOT4),
            ("keep an eye on the flight price", DOT4),
            ("keep watch on the server logs", DOT4),
            ("watch for new emails from the bank", DOT4),
            ("watch out for price drops on the camera", DOT4),
            ("while im away check the inbox", DOT4),
            ("while im on vacation watch the support queue", DOT4),
            ("whenever a ticket comes in label it", DOT4),
            ("every time i get an invoice file it", DOT4),
            ("weekly send the metrics to the team", DOT4),
            ("monthly download the statement", DOT4),
            ("hourly check the status page", DOT4),
            ("check the status page hourly", DOT4),
            ("once a day check the queue", DOT4),
            ("twice a week back up the photos", DOT4),
            ("on fridays clean up the desktop", DOT4),
            ("every 15 minutes check the queue", DOT4),
            ("every other day water the plants reminder", Route::Here),
            ("fix the failing tests in robin", Route::Codex { project: "robin".into(), rule: 3 }),
            ("run the test suite in robin", Route::Here),
            ("run the tests in robin", Route::Codex { project: "robin".into(), rule: 3 }),
            ("build robin", Route::Codex { project: "robin".into(), rule: 3 }),
            ("refactor the engine in robin", Route::Codex { project: "robin".into(), rule: 3 }),
            ("review the changes in alfredx", Route::Codex { project: "alfredx".into(), rule: 3 }),
            ("commit the work in freefall", Route::Codex { project: "freefall".into(), rule: 3 }),
            ("test the login in isabelle", Route::Codex { project: "isabelle".into(), rule: 3 }),
            ("please fix the build in nori kitchen", Route::Codex { project: "nori kitchen".into(), rule: 3 }),
            ("fix the failing tests", Route::Here),
            ("fix the build in zorblax", Route::Here),
            ("fix the typo in this paragraph", Route::Here),
            ("ask my dot to check the flight price", Route::Dot { rule: 1 }),
            ("ask codex to fix the tests in robin", Route::Codex { project: "robin".into(), rule: 1 }),
            ("tell my dot to back up my photos", Route::Dot { rule: 1 }),
            ("have codex review the router in robin", Route::Codex { project: "robin".into(), rule: 1 }),
            ("do it here every monday send my files to sam", Route::Here),
            ("back up my photos every night do it here", Route::Here),
            ("every monday send my files to sam dont ask my dot", Route::Here),
            ("click save", Route::Here),
            ("scroll down", Route::Here),
            ("every monday click the refresh button", Route::Here),
            ("copy this to the clipboard", Route::Here),
            ("paste it every morning", Route::Here),
            ("send this to dana", Route::Here),
            ("email sam the report", Route::Here),
            ("email sam the report every monday", Route::Here),
            ("message priya about lunch tomorrow", Route::Here),
            ("text dana that i am running late", Route::Here),
            ("tell sam i will be in every tuesday", Route::Here),
            ("tell sam that every tuesday is fine", Route::Here),
            ("let sam know i am out tomorrow at 3", Route::Here),
            ("write a note every monday", Route::Here),
            ("add milk to my list", Route::Here),
            ("put a reminder every day at nine", Route::Here),
            ("remind me tomorrow at 3 to call dana", Route::Here),
            ("set an alarm for tomorrow at 7", Route::Here),
            ("schedule a call with priya every friday", Route::Here),
            ("book a meeting tomorrow at noon", Route::Here),
            ("create an event every month", Route::Here),
            ("what is on my calendar every monday", Route::Here),
            ("when is my next meeting", Route::Here),
            ("how do i back up my photos every night", Route::Here),
            ("why does the nightly build in robin fail", Route::Here),
            ("is the server up every morning", Route::Here),
            ("summarize this page", Route::Here),
            ("summarize my unread mail", Route::Here),
            ("make a new note that says milk", Route::Here),
            ("turn on do not disturb", Route::Here),
            ("find the contract from last year", Route::Here),
            ("rename the file to final", Route::Here),
            ("sort my downloads by date", Route::Here),
            ("draft a reply to the landlord", Route::Here),
            ("order a pizza", Route::Here),
            ("play my morning playlist", Route::Here),
            ("write a poem about monday", Route::Here),
            ("translate this into french", Route::Here),
            ("open github", Route::Here),
            ("go to the settings page", Route::Here),
            ("use sonnet to write a poem", Route::Here),
            ("create a pull request", Route::Here),
            ("make a list of tasks for tomorrow", Route::Here),
            ("tomorrow is friday", Route::Here),
        ];
        assert!(cases.len() >= 100, "{} cases", cases.len());
        let mut wrong = vec![];
        for (goal, want) in cases {
            let got = go(goal);
            if &got != want {
                wrong.push(format!("{goal}: {got:?}, wanted {want:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} of {} wrong:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
    }

    #[test]
    fn words_of_the_user_come_back_in_their_own_spelling() {
        let d = decide("Every Monday, send Sam's files to Dana.", "Safari", &projects(), Trust::User);
        assert_eq!((d.route.clone(), d.words.as_str()), (DOT4, "Every Monday, send Sam's files to Dana."));
        let d = decide("  Ask my dot to Send the Q3 report  ", "Safari", &projects(), Trust::User);
        assert_eq!(d.words, "Send the Q3 report");
    }

    #[test]
    fn route_cost_local_phrases_keep_list_order_and_raw_spelling() {
        let d = decide("Keep This Local, Review Orion; HANDLE It Here", "Safari", &[], Trust::User);
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Here, "Keep This Local, Review Orion", true));

        // Punctuation-only tokens can be skipped for recognition, but still occupy a raw token.
        let goal = "Review Orion; Do ... It Here";
        let d = decide(goal, "Safari", &[], Trust::User);
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Here, goal, true));
    }

    #[test]
    fn route_cost_local_phrase_close_miss_keeps_the_named_destination() {
        let d = decide("Ask the Dot to Keep It Locally", "Safari", &[], Trust::User);
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Dot { rule: 1 }, "Keep It Locally", true));
    }

    #[test]
    fn route_cost_negative_handoff_stays_local_with_its_words() {
        let d = decide("Ask the Dot to Review  Orion, but DON'T Use Codex;", "Safari", &[], Trust::User);
        assert_eq!((d.route, d.words.as_str(), d.named), (Route::Here, "Ask the Dot to Review  Orion, but DON'T Use Codex", true));
    }

    #[test]
    fn route_cost_local_phrases_respect_quotes_and_payload_boundaries() {
        let projects = ["orion".into()];
        for goal in [
            "Review Orion, \"Keep It Here\"",
            "Review Orion, saying KEEP It Local",
            "Review Orion, do THAT Here",
        ] {
            let d = decide(goal, "Safari", &projects, Trust::User);
            assert_eq!((d.route, d.words.as_str(), d.named), (Route::Codex { project: "orion".into(), rule: 3 }, goal, false));
        }
    }

    // MARK: models by voice

    fn choice(value: Option<&str>, name: &str, ready: bool, roles: &[Role]) -> Choice {
        Choice { value: value.map(Into::into), name: name.into(), note: String::new(), group: String::new(), ready, why: None, roles: roles.to_vec() }
    }

    fn choices() -> Vec<Choice> {
        let all = [Role::Hands, Role::Answers, Role::Drawing];
        vec![
            choice(None, "Automatic", true, &all),
            choice(Some("claude/haiku"), "Haiku", true, &all),
            choice(Some("claude/sonnet"), "Sonnet", true, &all),
            choice(Some("claude/opus"), "Opus", false, &all[..2]),
            choice(Some("codex/gpt-6"), "Codex", true, &all),
        ]
    }

    fn state(value: Option<&str>, active: Option<&str>) -> crate::settings::ModelState {
        crate::settings::ModelState { value: value.map(Into::into), source: crate::settings::Source::File, problem: None, active: active.map(Into::into) }
    }

    fn models() -> Models {
        Models { hands: state(None, Some("claude/haiku")), answers: state(Some("claude/sonnet"), Some("claude/sonnet")), drawing: state(None, Some("codex/gpt-6")) }
    }

    fn said(words: &str) -> ModelReply {
        let spoken = crate::providers::spoken(words, &choices()).expect(words);
        model_reply(&spoken, &models(), &choices(), false)
    }

    #[test]
    fn a_plain_pick_leaves_drawing_alone() {
        let r = said("use Sonnet");
        assert_eq!(r.set, [("model_hands", "claude/sonnet".into()), ("model_answers", "claude/sonnet".into())]);
        assert_eq!((r.once, r.fix), (None, false));
        assert_eq!(r.say, "Sonnet for tasks and answers from now on.");
        assert_eq!(said("use Sonnet for drawing").set, [("model_drawing", "claude/sonnet".into())]);
        // A model offered only for drawing cannot become a task model.
        let diagram = choice(Some("local/diagram"), "Diagram", true, &[Role::Drawing]);
        for once in [true, false] {
            let r = model_reply(&Spoken::Use { choice: diagram.clone(), role: None, once }, &models(), &choices(), false);
            assert!(r.once.is_none() && r.set.is_empty());
        }
        let r = model_reply(&Spoken::Use { choice: choice(Some("claude/opus"), "Opus", true, &[Role::Hands, Role::Answers]), role: None, once: false }, &models(), &choices(), false);
        assert_eq!(r.set.iter().map(|s| s.0).collect::<Vec<_>>(), ["model_hands", "model_answers"]);
        assert_eq!(r.say, "Opus for tasks and answers from now on.");
    }

    #[test]
    fn a_role_changes_that_role_alone_and_automatic_is_null() {
        assert_eq!(said("use Haiku for tasks").set, [("model_hands", "claude/haiku".into())]);
        assert_eq!(said("use Haiku for answers").set, [("model_answers", "claude/haiku".into())]);
        let r = said("go back to automatic");
        assert_eq!(r.set.iter().map(|s| (s.0, s.1.is_null())).collect::<Vec<_>>(), [("model_hands", true), ("model_answers", true), ("model_drawing", true)]);
        assert_eq!(r.say, "Back to automatic for tasks, answers and drawing from now on.");
        assert_eq!(said("go back to automatic for tasks").say, "Back to automatic for tasks from now on.");
    }

    #[test]
    fn this_time_defaults_to_the_next_task_and_saves_nothing() {
        let r = said("use Sonnet this time");
        assert_eq!((r.set.is_empty(), r.once.clone()), (true, Some((Some("claude/sonnet".into()), Role::Hands))));
        assert_eq!(r.say, "Sonnet for the next task, then back to what you picked.");
        let r = said("use Haiku for tasks this time");
        assert_eq!(r.once, Some((Some("claude/haiku".into()), Role::Hands)));
        assert_eq!(said("use automatic this time").once, Some((None, Role::Hands)));
        // The drawing runs all the time: there is no next one.
        let r = said("use Sonnet for drawing just this time");
        assert_eq!((r.once, r.set.len()), (None, 0));
        assert_eq!(r.say, "The drawing model can\u{2019}t be changed for one time.");
    }

    #[test]
    fn a_task_that_runs_keeps_its_model_and_the_card_says_so() {
        let spoken = crate::providers::spoken("use Sonnet for tasks", &choices()).unwrap();
        let r = model_reply(&spoken, &models(), &choices(), true);
        assert_eq!(r.say, "Sonnet for tasks from now on. The task that runs keeps Haiku.");
        let once = crate::providers::spoken("use Sonnet for tasks this time", &choices()).unwrap();
        assert_eq!(model_reply(&once, &models(), &choices(), true).say, "Sonnet for the next task, then back to what you picked. This task keeps Haiku.");
        // Nothing runs: nothing to say about it. And answers are not a task.
        let answers = crate::providers::spoken("use Haiku for answers", &choices()).unwrap();
        assert_eq!(model_reply(&answers, &models(), &choices(), true).say, "Haiku for answers from now on.");
    }

    #[test]
    fn a_model_that_is_not_ready_or_cannot_do_it_changes_nothing() {
        let r = said("use Opus");
        assert_eq!((r.say.as_str(), r.fix, r.set.is_empty(), r.once), ("Opus isn\u{2019}t set up.", true, true, None));
        assert!(said("use Opus this time").fix);
        let ready = choice(Some("claude/opus"), "Opus", true, &[Role::Hands, Role::Answers]);
        let r = model_reply(&Spoken::Use { choice: ready, role: Some(Role::Drawing), once: false }, &models(), &choices(), false);
        assert_eq!((r.say.as_str(), r.fix, r.set.is_empty()), ("Opus can\u{2019}t do drawing.", false, true));
    }

    #[test]
    fn which_model_names_every_role_and_whether_it_was_picked() {
        let r = said("which model are you using");
        assert_eq!(r.say, "Tasks: automatic, now Haiku. Answers: Sonnet. Drawing: automatic, now Codex.");
        assert!(r.set.is_empty() && r.once.is_none() && !r.fix);
        let none = Models { hands: state(None, None), answers: state(None, None), drawing: state(None, None) };
        assert_eq!(model_reply(&Spoken::Which, &none, &choices(), false).say, "Tasks: automatic, none ready. Answers: automatic, none ready. Drawing: automatic, none ready.");
    }
}
