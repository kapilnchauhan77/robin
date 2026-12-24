//! Work handed to the user's dot (docs/JOBS.md section 6): their agent in ChatGPT. OpenAI offers no interface for it.
//! What there is, is a link that fills the message box of the ChatGPT app. The user presses Return there, and Robin
//! cannot see what happens after that.
//!
//! Each request is a file in the outbox from before its first card until 7 days later, so none is lost, and it is
//! `sending` on disk before the link opens, so none goes out twice: what a restart finds in that state is `unknown` and
//! is never opened again.
//!
//! Pure state machine like jobs.rs: time comes in, output goes out ([`DOut`]). Records and logs carry references, states
//! and buttons, never the words.
use crate::ipc::Outgoing;
use crate::jobs;
use crate::settings::DotChannel;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The app has this long to say that it opened the link.
const DRAFTED_MS: f64 = 10_000.0;
/// The same words again within this are the same request.
const SAME_MS: f64 = 120_000.0;
const KEEP_MS: f64 = 7.0 * 86_400_000.0;
/// After a restart a card comes back by itself only for a request this young. An older one waits to be asked for.
const FRESH_MS: f64 = 3_600_000.0;
const ASK_TTL_MS: u64 = 60_000;
/// The user is in ChatGPT meanwhile.
const LATER_TTL_MS: u64 = 120_000;
/// How often a waiting card looks whether the screen is free.
const RETRY_MS: f64 = 1000.0;
/// Lines of text on one card. The app draws ten and cuts the rest, and a line in another script is higher.
const CARD_LINES: usize = 8;
/// The width of a line on the card, in points.
const LINE_PT: f64 = 480.0;
/// A card another one took the place of comes back this often.
const COMES_BACK: u8 = 2;
const FOR_DOT: &str = "This sounds like work for your dot.";
const NOTHING_RAN: &str = "Nothing has run.";
const NO_ANSWER: &str = "Codex gave no answer.";
const NOT_SAVED: &str = "I couldn\u{2019}t save your request, so I sent nothing.";
/// Without the ChatGPT app. The text is never part of the address: it would stay in the browser's history.
pub const WEB_PAGE: &str = "https://chatgpt.com/dots";

/// What was said or typed about the dot.
#[derive(Debug, Clone, PartialEq)]
pub enum Hook {
    /// Hand `words` over: the user's own, never a text from the screen, a notification or the clipboard. `rule`: the row
    /// of the router that chose the dot. `named`: the user asked for the dot by name, and every word is what they said or
    /// typed. Anything else is shown on a card before it leaves the Mac.
    Ask { words: String, rule: u8, named: bool },
    Cancel,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Waits for a free place at Codex.
    Queued,
    WaitingForOk,
    /// On its way. On disk before anything leaves.
    Sending,
    Sent,
    NeedsYou,
    Answered,
    /// The link was opened. The rest is up to the user.
    Drafted,
    /// Nothing left the Mac.
    NotSent,
    /// It may have left, or not. Never sent again by itself.
    Unknown,
    NoAnswer,
    /// Robin stopped following it.
    Dropped,
}

const STATES: [(State, &str); 11] = [
    (State::Queued, "queued"),
    (State::WaitingForOk, "waiting_for_ok"),
    (State::Sending, "sending"),
    (State::Sent, "sent"),
    (State::NeedsYou, "needs_you"),
    (State::Answered, "answered"),
    (State::Drafted, "drafted"),
    (State::NotSent, "not_sent"),
    (State::Unknown, "unknown"),
    (State::NoAnswer, "no_answer"),
    (State::Dropped, "dropped"),
];

impl State {
    pub fn as_str(self) -> &'static str {
        STATES.iter().find(|s| s.0 == self).map_or("", |s| s.1)
    }
    /// Nothing more happens to it.
    fn over(self) -> bool {
        matches!(self, State::Answered | State::Dropped)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Link,
    /// Codex on this Mac, read only.
    Codex,
}

impl Channel {
    fn as_str(self) -> &'static str {
        match self {
            Channel::Link => "link",
            Channel::Codex => "codex",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    reference: String,
    words: String,
    /// The words are not needed on disk any more. They stay in memory, so that "Ask Codex" still works.
    wiped: bool,
    /// Tells the same words again from other ones once they are gone ([`mark`]). Only for [`SAME_MS`]: a short sentence
    /// can be guessed from it.
    same: Option<String>,
    channel: Channel,
    rule: u8,
    state: State,
    t_created: f64,
    t_sent: Option<f64>,
    /// Why nothing left the Mac, for its card.
    why: &'static str,
}

impl Entry {
    /// What the dot gets: the user's words, and nothing Robin knows or sees.
    fn message(&self) -> String {
        format!("{}\n\nReply in this thread. [{}]", self.words, self.reference)
    }

    fn to_json(&self) -> Value {
        let words = if self.wiped { "" } else { &self.words };
        let mut v = json!({"ref": self.reference, "words": words, "channel": self.channel.as_str(), "rule": self.rule, "state": self.state.as_str(), "t_created": self.t_created, "t_sent": self.t_sent});
        if let Some(m) = &self.same {
            v["same"] = m.as_str().into();
        }
        v
    }

    /// The words leave the disk with the next save.
    fn wipe(&mut self) {
        if !self.wiped {
            let mut salt = [0u8; 16];
            getrandom::fill(&mut salt).expect("system random");
            self.same = Some(mark(&hex(&salt), &sentence(&self.words)));
            self.wiped = true;
        }
    }

    /// `key`: what `sentence` makes of the words asked for now.
    fn is_same(&self, key: &str) -> bool {
        if self.words.is_empty() {
            return self.same.as_ref().is_some_and(|m| m.split_once('.').is_some_and(|(salt, _)| mark(salt, key) == *m));
        }
        sentence(&self.words) == key
    }

    fn parse(v: &Value) -> Option<Entry> {
        let words = v["words"].as_str()?.to_string();
        Some(Entry {
            reference: v["ref"].as_str().filter(|r| is_reference(r))?.into(),
            wiped: words.is_empty(),
            same: v["same"].as_str().map(Into::into),
            words,
            channel: [Channel::Link, Channel::Codex].into_iter().find(|c| v["channel"] == c.as_str())?,
            rule: v["rule"].as_u64()? as u8,
            state: STATES.iter().find(|s| v["state"] == s.1)?.0,
            t_created: v["t_created"].as_f64()?,
            t_sent: v["t_sent"].as_f64(),
            why: "",
        })
    }
}

/// What makes two requests the same: not the case, the spaces or the mark at the end. A point or a colon inside counts,
/// or a corrected amount would pass for the one before it.
fn sentence(words: &str) -> String {
    let s = words.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    s.trim_end_matches(['.', '!', '?', '\u{2026}', ' ']).into()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn mark(salt: &str, key: &str) -> String {
    format!("{salt}.{}", hex(&Sha256::digest(format!("{salt}{key}"))))
}

/// No letter or digit that is easily read as another one.
const LETTERS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

fn is_reference(r: &str) -> bool {
    r.strip_prefix("R-").is_some_and(|r| r.len() == 4 && r.bytes().all(|b| LETTERS.contains(&b)))
}

fn new_reference() -> String {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("system random");
    format!("R-{}", b.map(|b| LETTERS[b as usize % LETTERS.len()] as char).iter().collect::<String>())
}

/// The cards. Every button is a click: no key and no spoken yes answers one, because the click moves the keyboard to
/// ChatGPT, where the next Return sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// May it go to the dot?
    Ask,
    /// The link was opened. Did the text arrive? Asked until the user said yes once.
    There,
    Press,
    /// Nobody knows whether the link opened.
    Unsure,
    /// Nothing left the Mac.
    Kept,
    Copied,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Button {
    Open,
    Here,
    Codex,
    /// A request too long for one card: the rest of it.
    Next,
    /// Back to its beginning.
    First,
    There,
    Copy,
    /// Bring ChatGPT to the front, with no text.
    Chat,
    Done,
}

impl Button {
    fn label(self, k: Kind, channel: Channel) -> &'static str {
        match self {
            Button::Open => "Open in ChatGPT",
            Button::Here => "Do it here",
            Button::Codex if channel == Channel::Codex => "Try again",
            Button::Codex => "Ask Codex",
            Button::Next => "Next part",
            Button::First => "First part",
            Button::There => "It\u{2019}s there",
            Button::Copy => "Copy text",
            Button::Chat if k == Kind::Status => "Open dot",
            Button::Chat => "Open ChatGPT",
            Button::Done => "Done",
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Button::Open => "open",
            Button::Here => "here",
            Button::Codex => "codex",
            Button::Next | Button::First => "part",
            Button::There => "there",
            Button::Copy => "copy",
            Button::Chat => "chatgpt",
            Button::Done => "done",
        }
    }
}

impl Kind {
    fn buttons(self) -> &'static [Button] {
        match self {
            // The part button is last, so it has the same place on each part, and a second click there hands nothing over.
            Kind::Ask => &[Button::Open, Button::Here, Button::Codex, Button::Next, Button::First],
            Kind::There => &[Button::There, Button::Codex, Button::Copy],
            Kind::Press | Kind::Copied => &[Button::Codex],
            Kind::Unsure => &[Button::Chat, Button::Copy, Button::Codex],
            Kind::Kept => &[Button::Codex, Button::Copy],
            Kind::Status => &[Button::Chat, Button::Done, Button::Codex],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DOut {
    Send(Outgoing),
    Audit(Value),
    /// Codex answers `words`, read only (`Jobs::for_dot`). What becomes of it comes back as [`Dot::on_codex`].
    Codex { reference: String, words: String },
    /// "Do it here": a task for Hands.
    Here { goal: String },
    /// Put `text` on the clipboard, then [`Dot::on_copied`]. `page`: the dot's web page opens after that.
    Copy { reference: String, text: String, page: bool },
    /// The dot has nothing: it is about a job here.
    Jobs(jobs::Hook),
}

struct Card {
    id: String,
    reference: String,
    kind: Kind,
    /// Which part of a long request it shows, from 0.
    part: usize,
    /// The app has answered or closed it by then.
    until: f64,
    /// How often it came back.
    n: u8,
}

pub struct Dot {
    entries: Vec<Entry>,
    /// `~/Robin/outbox`. None: not the app's own daemon, nothing is written.
    dir: Option<PathBuf>,
    channel: DotChannel,
    /// The user said once that the text arrived, so there is a dot.
    confirmed: bool,
    /// `dot_confirmed` as the settings said it last.
    confirmed_on: Option<String>,
    card: Option<Card>,
    /// Cards that wait for a free screen, one for a request, and how often each came back.
    due: Vec<(String, Kind, u8)>,
    look_at: f64,
    /// An app is connected, and no card of another part waits for its answer.
    free: bool,
    /// Nothing the user may be reading is on the screen, and no answer or task is on its way.
    quiet: bool,
    /// The app was asked to bring ChatGPT to the front, under this name.
    chat: Option<String>,
    next: u64,
    eval: bool,
    /// Seconds east of UTC at a time.
    offset: fn(i64) -> i32,
}

fn plain(text: &str, error: bool) -> DOut {
    DOut::Send(Outgoing::Card { text: text.into(), ttl_ms: 8000, error })
}

impl Dot {
    /// Reads the outbox. What a stopped robind left on its way may have gone out, so it is `unknown` from now on.
    pub fn open(dir: Option<PathBuf>, now: f64) -> Dot {
        let mut d = Dot {
            entries: vec![], dir, channel: DotChannel::Link, confirmed: false, confirmed_on: None, card: None, due: vec![], look_at: now, free: false, quiet: false, chat: None, next: 0, eval: false,
            offset: crate::proactive::local_offset_secs,
        };
        d.load(now);
        for i in 0..d.entries.len() {
            let e = &mut d.entries[i];
            let (state, card) = match (e.channel, e.state) {
                // The file says `sending` until the user has seen that card, so a second restart shows it too.
                (Channel::Link, State::Sending) => (State::Unknown, Kind::Unsure),
                // The run ended with robind.
                (Channel::Codex, State::Queued | State::Sent) => (State::NotSent, Kind::Kept),
                (Channel::Link, State::WaitingForOk) => (State::WaitingForOk, Kind::Ask),
                _ => continue,
            };
            if state == State::NotSent {
                e.why = if e.state == State::Queued { NOTHING_RAN } else { NO_ANSWER };
            }
            e.state = state;
            if state == State::Unknown || now - e.t_created < FRESH_MS {
                let r = e.reference.clone();
                d.later(now, &r, card, 0);
            }
        }
        d.forget_marks(now);
        d
    }

    fn load(&mut self, now: f64) {
        let Some(dir) = &self.dir else { return };
        let Ok(files) = std::fs::read_dir(dir) else { return };
        for f in files.flatten() {
            let p = f.path();
            // Only what Robin wrote.
            if !p.file_stem().and_then(|n| n.to_str()).is_some_and(is_reference) || !p.extension().is_some_and(|x| x == "json" || x == "tmp") {
                continue;
            }
            let e = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).as_ref().and_then(Entry::parse);
            // A file cut short by a crash: its age is all there is to go by.
            let age = |p: &Path| p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |t| now - t.as_secs_f64() * 1000.0);
            match e.filter(|e| p.file_name().is_some_and(|n| n == format!("{}.json", e.reference).as_str())) {
                Some(e) if now - e.t_created < KEEP_MS => self.entries.push(e),
                None if age(&p) < KEEP_MS => {}
                _ => drop(std::fs::remove_file(&p)),
            }
        }
        self.entries.sort_by(|a, b| a.t_created.total_cmp(&b.t_created));
    }

    /// An eval run: nothing leaves the Mac.
    pub fn set_eval(&mut self, on: bool) {
        self.eval = on;
    }

    /// `free`: a card can take the screen, no other part's card waits for its answer. `quiet`: nor would it take away
    /// anything else. Only a card that answers the user at once goes by `free` alone.
    pub fn set_screen(&mut self, free: bool, quiet: bool) {
        self.free = free;
        self.quiet = free && quiet;
    }

    /// From settings.json. `confirmed`: the day the user said that a text arrived.
    pub fn set_settings(&mut self, channel: DotChannel, confirmed: Option<&str>) {
        self.channel = channel;
        // "It's there" counts at once. The file says the same a moment later.
        if self.confirmed_on.as_deref() != confirmed {
            self.confirmed_on = confirmed.map(Into::into);
            self.confirmed = confirmed.is_some();
            self.wipe_drafted();
        }
    }

    pub fn owns(&self, id: &str) -> bool {
        self.card.as_ref().is_some_and(|c| c.id == id)
    }

    /// The id of the card that is up.
    pub fn card(&self) -> Option<&str> {
        self.card.as_ref().map(|c| c.id.as_str())
    }

    /// The newest request that is not over and not with Codex: a job here tells about that one.
    fn newest(&self) -> Option<&Entry> {
        self.entries.iter().rev().find(|e| !e.state.over() && !(e.channel == Channel::Codex && matches!(e.state, State::Queued | State::Sent)))
    }

    /// "How's it going?" with no job running is about the dot.
    pub fn asked_about(&self, now: f64) -> bool {
        self.newest().is_some_and(|e| now - e.t_created < FRESH_MS)
    }

    pub fn next_deadline(&self) -> Option<f64> {
        let sending = self.entries.iter().filter(|e| e.state == State::Sending).filter_map(|e| e.t_sent).map(|t| t + DRAFTED_MS);
        let old = self.entries.iter().map(|e| e.t_created + KEEP_MS);
        let card = (!self.due.is_empty()).then_some(self.look_at);
        let marks = self.entries.iter().filter(|e| e.same.is_some()).map(|e| e.t_created + SAME_MS);
        sending.chain(old).chain(card).chain(marks).reduce(f64::min)
    }

    pub fn on_hook(&mut self, now: f64, h: Hook) -> Vec<DOut> {
        if self.eval {
            return vec![];
        }
        let mut out = vec![];
        match h {
            Hook::Ask { words, rule, named } => self.ask(now, words.trim(), rule, named, &mut out),
            Hook::Status => self.status(now, &mut out),
            Hook::Cancel => self.cancel(now, &mut out),
        }
        out
    }

    fn ask(&mut self, now: f64, words: &str, rule: u8, named: bool, out: &mut Vec<DOut>) {
        if words.is_empty() {
            return out.push(plain("What should your dot do? Say \u{201c}Robin, ask my dot to \u{2026}\u{201d}.", false));
        }
        let key = sentence(words);
        if let Some(e) = self.entries.iter().rev().find(|e| !e.state.over() && now - e.t_created < SAME_MS && e.is_same(&key)) {
            let r = e.reference.clone();
            out.push(self.audit(now, "again", &r, json!({})));
            return self.show_open(now, &r, out);
        }
        let reference = loop {
            let r = new_reference();
            if self.at(&r).is_none() {
                break r;
            }
        };
        let (channel, state) = match (self.channel, named) {
            (DotChannel::Off, _) => (Channel::Codex, State::Queued),
            // Sending mail is not built yet: the link takes its place.
            (_, true) => (Channel::Link, State::Sending),
            (_, false) => (Channel::Link, State::WaitingForOk),
        };
        self.entries.push(Entry { reference: reference.clone(), words: words.into(), wiped: false, same: None, channel, rule, state: State::WaitingForOk, t_created: now, t_sent: None, why: "" });
        match state {
            State::Queued => self.codex(now, &reference, out),
            State::Sending => self.send(now, &reference, out),
            _ => {
                if self.set(now, &reference, State::WaitingForOk, out) {
                    self.show(now, &reference, Kind::Ask, out);
                }
            }
        }
    }

    fn at(&self, reference: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.reference == reference)
    }

    /// `reference` is in `state` from now on, on disk before the caller goes on. False: it could not be written, and
    /// nothing may leave the Mac.
    fn set(&mut self, now: f64, reference: &str, state: State, out: &mut Vec<DOut>) -> bool {
        let Some(i) = self.at(reference) else { return false };
        self.entries[i].state = state;
        if state.over() {
            // Nobody needs the words any more.
            self.entries[i].words.clear();
            self.entries[i].wiped = true;
            self.entries[i].same = None;
            self.due.retain(|d| d.0 != reference);
        }
        let saved = self.save(i);
        if !saved && matches!(state, State::WaitingForOk | State::Sending) {
            self.entries[i].state = State::NotSent;
            self.entries[i].why = NOT_SAVED;
            out.push(self.audit(now, "not_saved", reference, json!({})));
            self.show(now, reference, Kind::Kept, out);
            return false;
        }
        out.push(self.audit(now, "state", reference, json!({})));
        true
    }

    fn audit(&self, now: f64, event: &str, reference: &str, extra: Value) -> DOut {
        let e = self.at(reference).map(|i| &self.entries[i]);
        let mut v = json!({"t": now, "kind": "dot", "event": event, "ref": reference, "state": e.map(|e| e.state.as_str()), "channel": e.map(|e| e.channel.as_str()), "rule": e.map(|e| e.rule)});
        if let (Some(v), Value::Object(x)) = (v.as_object_mut(), extra) {
            v.extend(x);
        }
        DOut::Audit(v)
    }

    /// The user said yes, by name or by click. Opens the link for this reference, once.
    fn send(&mut self, now: f64, reference: &str, out: &mut Vec<DOut>) {
        let Some(i) = self.at(reference) else { return };
        self.entries[i].t_sent = Some(now);
        if self.set(now, reference, State::Sending, out) {
            out.push(DOut::Send(Outgoing::DotDraft { reference: reference.into(), text: self.entries[i].message() }));
        }
    }

    /// The same words to Codex on this Mac. It only reads, so it runs also when the outbox cannot be written.
    fn codex(&mut self, now: f64, reference: &str, out: &mut Vec<DOut>) {
        let Some(i) = self.at(reference) else { return };
        self.entries[i].channel = Channel::Codex;
        // On disk again until Codex has answered: its run ends with robind.
        self.entries[i].wiped = self.entries[i].words.is_empty();
        self.entries[i].same = None;
        self.set(now, reference, State::Queued, out);
        out.push(DOut::Codex { reference: reference.into(), words: self.entries[i].words.clone() });
    }

    /// The app's answer to `dot_draft`. A late one still counts, until the user went another way.
    pub fn on_drafted(&mut self, now: f64, reference: &str, ok: bool, code: Option<&str>) -> Vec<DOut> {
        let mut out = vec![];
        if self.chat.take_if(|c| c == reference).is_some() {
            if !ok {
                self.web_page(&mut out);
            }
            return out;
        }
        let Some(i) = self.at(reference).filter(|i| self.entries[*i].channel == Channel::Link && matches!(self.entries[*i].state, State::Sending | State::Unknown)) else { return out };
        let in_time = self.entries[i].state == State::Sending;
        out.push(self.audit(now, "drafted", reference, json!({"ok": ok, "code": code.filter(|c| ["no_app", "not_openai", "refused", "typing"].contains(c))})));
        self.due.retain(|d| d.0 != reference);
        match code {
            _ if ok => {
                if self.confirmed {
                    self.entries[i].wipe();
                }
                self.set(now, reference, State::Drafted, &mut out);
                let kind = if self.confirmed { Kind::Press } else { Kind::There };
                if in_time { self.show(now, reference, kind, &mut out) } else { self.show_unasked(now, reference, kind, &mut out) }
            }
            // A key was pressed just before, so the next one would have gone to ChatGPT. Nothing was opened.
            Some("typing") => {
                if self.set(now, reference, State::WaitingForOk, &mut out) {
                    if in_time { self.show(now, reference, Kind::Ask, &mut out) } else { self.show_unasked(now, reference, Kind::Ask, &mut out) }
                }
            }
            _ => {
                self.entries[i].why = match code {
                    Some("no_app") => "I can\u{2019}t find the ChatGPT app.",
                    Some("not_openai") => "The ChatGPT app here is not signed by OpenAI, so I gave it nothing.",
                    _ => "ChatGPT did not open.",
                };
                self.set(now, reference, State::NotSent, &mut out);
                // Late, the user is somewhere else already: no page comes up unasked.
                if in_time {
                    out.push(DOut::Copy { reference: reference.into(), text: self.entries[i].message(), page: true });
                } else {
                    self.show_unasked(now, reference, Kind::Kept, &mut out);
                }
            }
        }
        out
    }

    fn web_page(&mut self, out: &mut Vec<DOut>) {
        self.next += 1;
        out.push(DOut::Send(Outgoing::Action { id: format!("dot.w{}", self.next), action: crate::ipc::Action::OpenUrl { url: WEB_PAGE.into() } }));
    }

    /// The text is on the clipboard, or not.
    pub fn on_copied(&mut self, now: f64, reference: &str, ok: bool, page: bool) -> Vec<DOut> {
        let mut out = vec![];
        let Some(i) = self.at(reference).filter(|i| !self.entries[*i].state.over()) else { return out };
        match (ok, page) {
            (true, true) => {
                self.web_page(&mut out);
                self.show(now, reference, Kind::Copied, &mut out);
            }
            (true, false) => out.push(plain("I copied your request. Paste it to your dot.", false)),
            (false, true) => self.show(now, reference, Kind::Kept, &mut out),
            (false, false) => {
                self.entries[i].why = "I couldn\u{2019}t copy the text.";
                self.show(now, reference, Kind::Kept, &mut out);
            }
        }
        out
    }

    /// What became of the job that `DOut::Codex` started.
    pub fn on_codex(&mut self, now: f64, reference: &str, end: jobs::DotJob) -> Vec<DOut> {
        let mut out = vec![];
        let Some(i) = self.at(reference).filter(|i| self.entries[*i].channel == Channel::Codex && !self.entries[*i].state.over()) else { return out };
        let why = match end {
            jobs::DotJob::Started => {
                self.entries[i].t_sent = Some(now);
                self.set(now, reference, State::Sent, &mut out);
                return out;
            }
            jobs::DotJob::Answered => {
                self.set(now, reference, State::Answered, &mut out);
                return out;
            }
            jobs::DotJob::Cancelled => {
                self.set(now, reference, State::Dropped, &mut out);
                return out;
            }
            jobs::DotJob::Refused => NOTHING_RAN,
            jobs::DotJob::Failed => NO_ANSWER,
        };
        self.entries[i].why = why;
        self.set(now, reference, State::NotSent, &mut out);
        // After the job's own card about it.
        self.later(now, reference, Kind::Kept, 0);
        out
    }

    /// The app went. The link it was opening may or may not have opened, and its card is gone.
    pub fn on_disconnect(&mut self, now: f64) -> Vec<DOut> {
        let mut out = vec![];
        self.set_screen(false, false);
        for r in self.on_the_way() {
            self.unsure(now, &r, &mut out);
        }
        if let Some(c) = self.card.take() {
            out.push(DOut::Send(Outgoing::DismissChoice { id: c.id }));
            self.later(now, &c.reference, c.kind, 0);
        }
        out
    }

    /// Nobody said whether the link opened. The file says `sending` until the card is up: robind may stop before that.
    fn unsure(&mut self, now: f64, reference: &str, out: &mut Vec<DOut>) {
        let Some(i) = self.at(reference) else { return };
        self.entries[i].state = State::Unknown;
        out.push(self.audit(now, "state", reference, json!({})));
        self.show_unasked(now, reference, Kind::Unsure, out);
    }

    fn on_the_way(&self) -> Vec<String> {
        self.entries.iter().filter(|e| e.state == State::Sending).map(|e| e.reference.clone()).collect()
    }

    pub fn tick(&mut self, now: f64) -> Vec<DOut> {
        let mut out = vec![];
        for r in self.on_the_way() {
            if self.at(&r).and_then(|i| self.entries[i].t_sent).is_none_or(|t| now + 0.5 >= t + DRAFTED_MS) {
                self.unsure(now, &r, &mut out);
            }
        }
        while let Some(i) = self.entries.iter().position(|e| now + 0.5 >= e.t_created + KEEP_MS) {
            let e = self.entries.remove(i);
            self.due.retain(|d| d.0 != e.reference);
            if let Some(p) = self.path(&e.reference) {
                let _ = std::fs::remove_file(p);
            }
        }
        self.forget_marks(now);
        if now + 0.5 >= self.look_at && !self.due.is_empty() {
            self.look_at = now + RETRY_MS;
            if self.quiet && self.card.as_ref().is_none_or(|c| now >= c.until) {
                let (r, k, n) = self.due.remove(0);
                self.put(now, &r, k, n, 0, &mut out);
            }
        }
        out
    }

    /// The same words are a new request by now, so nothing has to know them any more.
    fn forget_marks(&mut self, now: f64) {
        for i in 0..self.entries.len() {
            if now + 0.5 >= self.entries[i].t_created + SAME_MS && self.entries[i].same.take().is_some() {
                self.save(i);
            }
        }
    }

    /// The card for a request the user asks about or repeats, by what became of it.
    fn show_open(&mut self, now: f64, reference: &str, out: &mut Vec<DOut>) {
        let Some(i) = self.at(reference) else { return };
        let kind = match (self.entries[i].channel, self.entries[i].state) {
            (Channel::Codex, State::Queued | State::Sent) => return out.push(DOut::Jobs(jobs::Hook::Status)),
            (_, State::WaitingForOk | State::Queued) => Kind::Ask,
            (_, State::Sending) => return out.push(plain("I\u{2019}m putting it in your dot\u{2019}s message box now.", false)),
            (_, State::NotSent) => Kind::Kept,
            (_, State::Unknown) => Kind::Unsure,
            (_, State::Drafted) if self.confirmed => Kind::Press,
            (_, State::Drafted) => Kind::There,
            _ => Kind::Status,
        };
        self.show(now, reference, kind, out);
    }

    fn status(&mut self, now: f64, out: &mut Vec<DOut>) {
        let Some(e) = self.newest() else { return out.push(DOut::Jobs(jobs::Hook::Status)) };
        let (r, drafted) = (e.reference.clone(), e.state == State::Drafted);
        out.push(self.audit(now, "status", &r, json!({"open": self.entries.iter().filter(|e| !e.state.over()).count()})));
        if drafted {
            self.show(now, &r, Kind::Status, out);
        } else {
            self.show_open(now, &r, out);
        }
    }

    fn cancel(&mut self, now: f64, out: &mut Vec<DOut>) {
        let Some(e) = self.newest() else { return out.push(DOut::Jobs(jobs::Hook::Cancel)) };
        let (r, left) = (e.reference.clone(), !matches!(e.state, State::Queued | State::WaitingForOk | State::NotSent));
        self.set(now, &r, State::Dropped, out);
        self.take_down(&r, out);
        out.push(plain(if left { "I stopped following it. Your dot may still be working." } else { "OK. Your dot got nothing." }, false));
    }

    fn take_down(&mut self, reference: &str, out: &mut Vec<DOut>) {
        if let Some(c) = self.card.take_if(|c| c.reference == reference) {
            out.push(DOut::Send(Outgoing::DismissChoice { id: c.id }));
        }
    }

    /// Shows the card that answers the user now, or once nothing else is on the screen when another part's card waits for
    /// its answer.
    fn show(&mut self, now: f64, reference: &str, kind: Kind, out: &mut Vec<DOut>) {
        if !self.free {
            return self.later(now, reference, kind, 0);
        }
        self.put(now, reference, kind, 0, 0, out);
    }

    /// A card the user did not just ask for. In the app it takes away an answer and its ink, so it waits until nothing is
    /// there to read. It may take the place of the card about the same request.
    fn show_unasked(&mut self, now: f64, reference: &str, kind: Kind, out: &mut Vec<DOut>) {
        if self.quiet && self.card.as_ref().is_none_or(|c| c.reference == reference || now >= c.until) {
            return self.put(now, reference, kind, 0, 0, out);
        }
        self.later(now, reference, kind, 0);
    }

    fn later(&mut self, now: f64, reference: &str, kind: Kind, n: u8) {
        self.due.retain(|d| d.0 != reference);
        self.due.push((reference.into(), kind, n));
        self.look_at = now + RETRY_MS;
    }

    fn put(&mut self, now: f64, reference: &str, kind: Kind, n: u8, part: usize, out: &mut Vec<DOut>) {
        let Some(i) = self.at(reference) else { return };
        self.due.retain(|d| d.0 != reference);
        if let Some(c) = self.card.take() {
            out.push(DOut::Send(Outgoing::DismissChoice { id: c.id }));
            // The card of another request comes back after this one.
            if c.reference != reference {
                self.later(now, &c.reference, c.kind, 0);
            }
        }
        if matches!(kind, Kind::Unsure | Kind::Kept) {
            self.save(i);
        }
        let e = &self.entries[i];
        let text = match kind {
            Kind::Ask => parts(&e.message()).swap_remove(part),
            Kind::There => "Is your text in your dot\u{2019}s message box?".into(),
            Kind::Press => "It\u{2019}s in your dot\u{2019}s message box. Press Return there to send it.".into(),
            Kind::Unsure => "I\u{2019}m not sure ChatGPT opened.".into(),
            Kind::Kept if e.why == NOT_SAVED => e.why.into(),
            Kind::Kept => {
                let kept = if e.words.is_empty() { "I don\u{2019}t have your words any more. Please say it again." } else { "I kept your request." };
                format!("{} {kept}", if e.why.is_empty() { NOTHING_RAN } else { e.why })
            }
            Kind::Copied => format!("{} I copied your request and opened your dot\u{2019}s page. Paste it there.", e.why),
            Kind::Status => format!("I put this in your dot\u{2019}s message box {}. I can\u{2019}t see what happened after that.{}", self.when(now, e.t_sent.unwrap_or(e.t_created)), quoted(&e.words)),
        };
        // Without the words there is nothing to copy or to ask: they went from the disk before a restart.
        let options: Vec<String> = shown(kind, e, part).map(|b| b.label(kind, e.channel).into()).collect();
        let (no, ttl_ms) = if kind == Kind::Ask { ("Cancel", ASK_TTL_MS) } else { ("Close", LATER_TTL_MS) };
        self.next += 1;
        let id = format!("dot.c{}", self.next);
        self.card = Some(Card { id: id.clone(), reference: reference.into(), kind, part, until: now + ttl_ms as f64 + 2000.0, n });
        out.push(DOut::Send(Outgoing::ChoiceCard { id, text, yes: String::new(), no: no.into(), ttl_ms, options, click_only: true }));
    }

    pub fn on_choice(&mut self, now: f64, id: &str, ok: bool, option: Option<usize>, why: Option<&str>) -> Vec<DOut> {
        let mut out = vec![];
        let Some(c) = self.card.take_if(|c| c.id == id) else { return out };
        let r = c.reference;
        let Some(i) = self.at(&r) else { return out };
        if why == Some("replaced") {
            if c.n < COMES_BACK {
                self.later(now, &r, c.kind, c.n + 1);
            }
            return out;
        }
        let Some(b) = option.filter(|_| ok).and_then(|o| shown(c.kind, &self.entries[i], c.part).nth(o)) else {
            // Cancel or Esc says no. Time that ran out says nothing: the request waits until the user asks for it.
            if c.kind == Kind::Ask && !ok && why.is_none() {
                self.set(now, &r, State::Dropped, &mut out);
            }
            return out;
        };
        out.push(self.audit(now, "button", &r, json!({"button": b.as_str()})));
        match b {
            Button::Open => self.send(now, &r, &mut out),
            Button::Here => {
                let goal = self.entries[i].words.clone();
                self.set(now, &r, State::Dropped, &mut out);
                out.push(DOut::Here { goal });
            }
            Button::Codex => self.codex(now, &r, &mut out),
            Button::Next | Button::First => self.put(now, &r, Kind::Ask, c.n, if b == Button::Next { c.part + 1 } else { 0 }, &mut out),
            Button::There => {
                self.confirmed = true;
                let day = crate::contacts::date(self.local(now));
                out.push(DOut::Send(Outgoing::SettingsSet { key: "dot_confirmed", value: day.into() }));
                self.set(now, &r, State::Drafted, &mut out);
                self.wipe_drafted();
                out.push(plain("Good. Press Return there to send it.", false));
            }
            Button::Copy => out.push(DOut::Copy { reference: r, text: self.entries[i].message(), page: false }),
            Button::Chat => {
                // The app finds ChatGPT and checks who signed it, as for a request. No text: only to the front.
                self.next += 1;
                let name = format!("chat{}", self.next);
                out.push(DOut::Send(Outgoing::DotDraft { reference: name.clone(), text: String::new() }));
                self.chat = Some(name);
                if c.kind == Kind::Unsure {
                    self.show(now, &r, Kind::There, &mut out);
                }
            }
            Button::Done => {
                self.set(now, &r, State::Dropped, &mut out);
            }
        }
        out
    }

    /// The user has a dot and the text is in its message box: the words go from the disk.
    fn wipe_drafted(&mut self) {
        for i in 0..self.entries.len() {
            if self.confirmed && self.entries[i].state == State::Drafted && !self.entries[i].wiped {
                self.entries[i].wipe();
                self.save(i);
            }
        }
    }

    /// Seconds since 1970 as the clock on the wall counts them.
    fn local(&self, ms: f64) -> i64 {
        let s = (ms / 1000.0) as i64;
        s + (self.offset)(s) as i64
    }

    /// "at 14:05", with the day unless it is today.
    fn when(&self, now: f64, ms: f64) -> String {
        let (t, today) = (self.local(ms), self.local(now));
        let m = t.rem_euclid(86_400) / 60;
        let day = if t.div_euclid(86_400) == today.div_euclid(86_400) { String::new() } else { format!("on {} ", crate::contacts::date(t)) };
        format!("{day}at {:02}:{:02}", m / 60, m % 60)
    }

    fn path(&self, reference: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{reference}.json")))
    }

    /// Writes the entry whole, then renames it. `sending` is on the disk itself before the link opens.
    fn save(&self, i: usize) -> bool {
        let e = &self.entries[i];
        let (Some(dir), Some(path)) = (&self.dir, self.path(&e.reference)) else { return true };
        let tmp = path.with_extension("tmp");
        let done = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .and_then(|_| std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp))
            .and_then(|mut f| f.write_all(e.to_json().to_string().as_bytes()).and_then(|_| if e.state == State::Sending { f.sync_all() } else { Ok(()) }))
            .and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = &done {
            eprintln!("robind: outbox not saved ({})", e.kind());
        }
        done.is_ok()
    }
}

/// The buttons of a card on this part of a long request, without those that need words which are gone.
fn shown(kind: Kind, e: &Entry, part: usize) -> impl Iterator<Item = Button> + use<> {
    let words = !e.words.is_empty();
    let last = if kind == Kind::Ask { parts(&e.message()).len() - 1 } else { 0 };
    kind.buttons().iter().copied().filter(move |b| match b {
        Button::Codex | Button::Copy => words,
        Button::Next => part < last,
        Button::First => last > 0 && part == last,
        _ => true,
    })
}

/// The text of the card that asks: the whole message, on as many cards as it takes. The app cuts a card that is too
/// long, and the user must be able to read all that leaves the Mac.
fn parts(message: &str) -> Vec<String> {
    let whole = format!("{FOR_DOT}\n\n{message}");
    if lines(&whole).len() <= CARD_LINES {
        return vec![whole];
    }
    // Two lines are for the heading.
    let texts: Vec<String> = lines(message).chunks(CARD_LINES - 2).map(|l| l.concat().trim().to_string()).filter(|t| !t.is_empty()).collect();
    let n = texts.len();
    texts.into_iter().enumerate().map(|(i, t)| if i == 0 { format!("{FOR_DOT} Part 1 of {n}.\n\n{t}") } else { format!("Part {} of {n}.\n\n{t}", i + 1) }).collect()
}

/// Cuts a text into lines that the app does not make longer: the widths are a little more than those of its letters.
fn lines(text: &str) -> Vec<&str> {
    let width = |c: char| match c {
        ' ' | 'i' | 'j' | 'l' | 't' | 'f' | 'r' | 'I' | '\'' | ',' | '.' | ':' | ';' | '!' | '|' | '/' | '\\' | '(' | ')' | '[' | ']' | '{' | '}' => 5.5,
        'm' | 'M' | 'W' | '@' | '%' => 14.0,
        'A'..='Z' | 'w' | '&' => 11.0,
        '!'..='~' => 9.5,
        '\t' => 28.0,
        _ => 24.0,
    };
    let (mut all, mut start, mut space, mut w) = (vec![], 0, None, 0.0);
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            all.push(&text[start..end]);
            (start, space, w) = (end, None, 0.0);
            continue;
        }
        if c == ' ' || c == '\t' {
            // Spaces at the end of a line hang over it.
            space = Some(end);
        } else if w + width(c) > LINE_PT {
            let cut = space.unwrap_or(i);
            all.push(&text[start..cut]);
            (start, space, w) = (cut, None, text[cut..i].chars().map(width).sum());
        }
        w += width(c);
    }
    if start < text.len() {
        all.push(&text[start..]);
    }
    all
}

fn quoted(words: &str) -> String {
    if words.is_empty() { String::new() } else { format!("\n\n\u{201c}{}\u{201d}", crate::agents::summary(words, 200)) }
}

/// Puts `text` on the clipboard with `program` (`/usr/bin/pbcopy`). It goes in through the pipe: an argument would show
/// in every process list.
pub fn copy(program: &Path, text: &str) -> bool {
    let child = std::process::Command::new(program)
        // Else it reads the text as Mac Roman.
        .env("LC_CTYPE", "UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let written = child.stdin.take().is_some_and(|mut p| p.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const T: f64 = 1_798_034_700_000.0; // 2026-12-23 14:05 UTC
    const WORDS: &str = "book a table for four";

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("robin-dot-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("outbox")
    }

    fn open(dir: &Path, now: f64) -> Dot {
        let mut d = Dot::open(Some(dir.into()), now);
        d.offset = |_| 0;
        d.set_screen(true, true);
        d
    }

    fn ask(d: &mut Dot, now: f64, words: &str, named: bool) -> Vec<DOut> {
        d.on_hook(now, Hook::Ask { words: words.into(), rule: 1, named })
    }

    fn drafts(o: &[DOut]) -> Vec<(String, String)> {
        o.iter().filter_map(|o| if let DOut::Send(Outgoing::DotDraft { reference, text }) = o { Some((reference.clone(), text.clone())) } else { None }).collect()
    }

    /// The newest card: its text and buttons.
    fn card(o: &[DOut]) -> Option<(String, Vec<String>)> {
        o.iter().rev().find_map(|o| match o {
            DOut::Send(Outgoing::ChoiceCard { text, options, yes, click_only, .. }) => {
                assert!(*click_only && yes.is_empty(), "no key and no spoken yes answers it");
                Some((text.clone(), options.clone()))
            }
            _ => None,
        })
    }

    fn said(o: &[DOut]) -> Vec<&str> {
        o.iter().filter_map(|o| if let DOut::Send(Outgoing::Card { text, .. }) = o { Some(text.as_str()) } else { None }).collect()
    }

    /// Clicks the button with this label on the card that is up.
    fn click(d: &mut Dot, now: f64, label: &str) -> Vec<DOut> {
        let c = d.card.as_ref().expect("a card is up");
        let e = &d.entries[d.at(&c.reference).unwrap()];
        let i = shown(c.kind, e, c.part).position(|b| b.label(c.kind, e.channel) == label).expect("the card has that button");
        let id = c.id.clone();
        d.on_choice(now, &id, true, Some(i), None)
    }

    fn file(dir: &Path, reference: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{reference}.json"))).unwrap()).unwrap()
    }

    #[test]
    fn asked_by_name_the_dot_gets_the_words_and_nothing_else() {
        let dir = folder("named");
        let mut d = open(&dir, T);
        let o = ask(&mut d, T, WORDS, true);
        let (r, text) = drafts(&o).remove(0);
        assert_eq!(text, format!("{WORDS}\n\nReply in this thread. [{r}]"));
        assert!(is_reference(&r) && card(&o).is_none(), "no card before it: {r}");
        assert_eq!(file(&dir, &r), json!({"ref": r, "words": WORDS, "channel": "link", "rule": 1, "state": "sending", "t_created": T, "t_sent": T}));
        let mode = |p: PathBuf| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(dir.join(format!("{r}.json"))), mode(dir.clone())), (0o600, 0o700));

        let o = d.on_drafted(T + 300.0, &r, true, None);
        assert_eq!(card(&o).unwrap(), ("Is your text in your dot\u{2019}s message box?".into(), vec!["It\u{2019}s there".into(), "Ask Codex".into(), "Copy text".into()]));
        assert_eq!(file(&dir, &r)["words"], WORDS, "kept until the user has seen it arrive once");

        // Heard twice, or said again because nothing seemed to happen.
        let o = ask(&mut d, T + 100_000.0, "Book a table for four.", true);
        assert!(drafts(&o).is_empty() && card(&o).is_some(), "the card about the first one, no second link");
        assert_eq!(drafts(&ask(&mut d, T + 130_000.0, WORDS, true)).len(), 1, "later it is a new request");
    }

    #[test]
    fn a_corrected_request_is_a_new_one() {
        let mut d = open(&folder("corrected"), T);
        for (first, then) in [("send Dana 1.50 euros", "send Dana 150 euros"), ("meet Dana at 1:30", "meet Dana at 13:0")] {
            assert_eq!(drafts(&ask(&mut d, T, first, true)).len(), 1);
            assert_eq!(drafts(&ask(&mut d, T + 5_000.0, then, true)).len(), 1, "{then}");
            assert!(drafts(&ask(&mut d, T + 6_000.0, &format!(" {}  ", then.to_uppercase()), true)).is_empty(), "{then} again");
        }
    }

    #[test]
    fn the_same_words_open_one_link_also_when_they_left_the_disk_before_a_restart() {
        let dir = folder("again");
        let mut d = open(&dir, T);
        d.set_settings(DotChannel::Link, Some("2026-12-22"));
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &r, true, None);
        let text = file(&dir, &r).to_string();
        assert!(WORDS.split(' ').filter(|w| w.len() > 3).all(|w| !text.contains(w)), "{text}");

        let mut d = open(&dir, T + 60_000.0);
        d.set_settings(DotChannel::Link, Some("2026-12-22"));
        let o = ask(&mut d, T + 60_000.0, "Book a table for four.", true);
        assert!(drafts(&o).is_empty() && card(&o).unwrap().0.contains("Press Return there"));
        assert_eq!(drafts(&ask(&mut d, T + 61_000.0, "book a table for five", true)).len(), 1);
        // After two minutes nothing on the disk tells what it was.
        assert_eq!(d.next_deadline(), Some(T + 71_000.0));
        d.tick(T + SAME_MS);
        assert_eq!(file(&dir, &r).get("same"), None);
        d.on_disconnect(T + SAME_MS);
        assert_eq!(drafts(&ask(&mut d, T + SAME_MS, WORDS, true)).len(), 1, "a new request by then");
    }

    /// The cards for long requests. The app's tests show each of them on its card and find nothing cut (DotTests.swift).
    #[test]
    fn a_long_request_can_be_read_to_its_end_before_it_leaves() {
        let fixture: Value = serde_json::from_str(include_str!("../tests/fixtures/dot_cards.json")).unwrap();
        for c in fixture.as_array().unwrap() {
            let words = c["words"].as_str().unwrap();
            let mut d = open(&folder("long"), T);
            let mut o = ask(&mut d, T, words, false);
            let r = d.entries[0].reference.clone();
            let (mut cards, mut read) = (vec![], String::new());
            loop {
                let (text, buttons) = card(&o).unwrap();
                read += text.split_once("\n\n").unwrap().1;
                cards.push(text.replace(&r, "R-7K2Q"));
                let end = buttons.last().unwrap() == "First part";
                assert_eq!(buttons[..3], ["Open in ChatGPT", "Do it here", "Ask Codex"]);
                o = click(&mut d, T, if end { "First part" } else { "Next part" });
                assert!(drafts(&o).is_empty());
                if end {
                    break;
                }
            }
            assert_eq!(card(&o).unwrap().0.replace(&r, "R-7K2Q"), cards[0]);
            assert_eq!(json!(cards), c["cards"]);
            let bare = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(bare(&read), bare(&d.entries[0].message()), "every word was on a card");
            assert_eq!(drafts(&click(&mut d, T, "Open in ChatGPT"))[0].1, d.entries[0].message(), "and it goes as it was asked");
        }
    }

    #[test]
    fn a_dot_that_robin_chose_waits_for_a_click_on_the_whole_message() {
        let dir = folder("chosen");
        let mut d = open(&dir, T);
        let o = ask(&mut d, T, WORDS, false);
        let r = d.entries[0].reference.clone();
        assert!(drafts(&o).is_empty());
        assert_eq!(card(&o).unwrap(), (format!("This sounds like work for your dot.\n\n{WORDS}\n\nReply in this thread. [{r}]"), vec!["Open in ChatGPT".into(), "Do it here".into(), "Ask Codex".into()]));
        // Nobody answered: it waits, and the user can come back to it.
        let id = d.card().unwrap().to_string();
        assert!(d.on_choice(T + 60_000.0, &id, false, None, Some("timeout")).is_empty());
        let o = d.on_hook(T + 70_000.0, Hook::Status);
        assert!(card(&o).unwrap().0.contains(WORDS));
        assert_eq!(drafts(&click(&mut d, T + 71_000.0, "Open in ChatGPT")).len(), 1);

        ask(&mut d, T, "find a plumber", false);
        assert!(click(&mut d, T, "Do it here").contains(&DOut::Here { goal: "find a plumber".into() }));

        ask(&mut d, T, "order more ink", false);
        let (id, r) = (d.card().unwrap().to_string(), d.entries[2].reference.clone());
        d.on_choice(T, &id, false, None, None);
        assert_eq!((file(&dir, &r)["state"].as_str(), file(&dir, &r)["words"].as_str()), (Some("dropped"), Some("")), "Cancel ends it");
    }

    #[test]
    fn a_key_pressed_just_before_brings_the_card_first() {
        let mut d = open(&folder("typing"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        let o = d.on_drafted(T + 100.0, &r, false, Some("typing"));
        assert!(drafts(&o).is_empty() && card(&o).unwrap().1[0] == "Open in ChatGPT");
        assert!(d.tick(T + 30_000.0).is_empty(), "nothing opens by itself");
        assert_eq!(drafts(&click(&mut d, T + 31_000.0, "Open in ChatGPT"))[0].0, r);
    }

    #[test]
    fn without_an_answer_nobody_knows_and_nothing_opens_again() {
        let dir = folder("silent");
        let mut d = open(&dir, T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        assert_eq!(d.next_deadline(), Some(T + 10_000.0));
        assert!(d.tick(T + 9_000.0).is_empty());
        let o = d.tick(T + 10_000.0);
        assert_eq!(card(&o).unwrap(), ("I\u{2019}m not sure ChatGPT opened.".into(), vec!["Open ChatGPT".into(), "Copy text".into(), "Ask Codex".into()]));
        assert!(drafts(&o).is_empty() && file(&dir, &r)["state"] == "unknown");
        // ChatGPT comes to the front with no text, and the question is whether the first one arrived.
        let o = click(&mut d, T + 12_000.0, "Open ChatGPT");
        let (chat, text) = drafts(&o).remove(0);
        assert!(text.is_empty() && chat != r, "the app brings it to the front: {chat}");
        assert_eq!(card(&o).unwrap().1[0], "It\u{2019}s there");
        assert!(d.on_drafted(T + 12_100.0, &chat, true, None).is_empty(), "that says nothing about the request");
        assert_eq!(d.entries[0].state, State::Unknown);
        // Without OpenAI's app the page opens instead, for the newest click and once.
        let id = d.card().unwrap().to_string();
        d.on_choice(T, &id, false, None, None);
        d.on_hook(T + 12_200.0, Hook::Status);
        let chat = drafts(&click(&mut d, T + 12_300.0, "Open ChatGPT")).remove(0).0;
        let o = d.on_drafted(T + 12_400.0, &chat, false, Some("not_openai"));
        assert!(matches!(&o[..], [DOut::Send(Outgoing::Action { action: crate::ipc::Action::OpenUrl { url }, .. })] if url == WEB_PAGE), "{o:?}");
        assert!(d.on_drafted(T + 12_500.0, &chat, false, Some("no_app")).is_empty());
        // The answer came late.
        d.on_drafted(T + 13_000.0, &r, true, None);
        assert_eq!(file(&dir, &r)["state"], "drafted");
    }

    #[test]
    fn no_restart_opens_a_link() {
        for (state, channel, after, text) in [
            ("queued", "codex", "not_sent", Some("Nothing has run. I kept your request.")),
            ("waiting_for_ok", "link", "waiting_for_ok", Some("This sounds like work for your dot.")),
            ("sending", "link", "unknown", Some("I\u{2019}m not sure ChatGPT opened.")),
            ("sent", "codex", "not_sent", Some("Codex gave no answer. I kept your request.")),
            ("drafted", "link", "drafted", None),
            ("not_sent", "link", "not_sent", None),
            ("unknown", "link", "unknown", None),
            ("dropped", "link", "dropped", None),
        ] {
            let dir = folder("restart");
            std::fs::create_dir_all(&dir).unwrap();
            let e = json!({"ref": "R-7K2Q", "words": WORDS, "channel": channel, "rule": 1, "state": state, "t_created": T, "t_sent": T});
            std::fs::write(dir.join("R-7K2Q.json"), e.to_string()).unwrap();
            // Two restarts: the first one ended before its card was up.
            drop(open(&dir, T + 4_000.0));
            let mut d = open(&dir, T + 5_000.0);
            let o: Vec<DOut> = (6..40).flat_map(|s| d.tick(T + s as f64 * 1000.0)).collect();
            assert!(drafts(&o).is_empty(), "{state}");
            assert_eq!(d.entries[0].state.as_str(), after, "{state}");
            assert_eq!(card(&o).map(|c| c.0.starts_with(text.unwrap_or("-"))), text.map(|_| true), "{state}: {:?}", card(&o));
        }
    }

    #[test]
    fn the_app_going_away_in_between_is_not_a_reason_to_open_it_again() {
        let mut d = open(&folder("app"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        assert!(card(&d.on_disconnect(T + 200.0)).is_none(), "nobody would see it");
        assert!(d.tick(T + 3_000.0).is_empty());
        d.set_screen(true, true);
        let o = d.tick(T + 5_000.0);
        assert!(card(&o).unwrap().0.starts_with("I\u{2019}m not sure") && drafts(&o).is_empty());
        assert_eq!(d.entries[0].reference, r);
    }

    #[test]
    fn once_the_text_was_seen_to_arrive_the_words_leave_the_disk() {
        let dir = folder("confirmed");
        let mut d = open(&dir, T);
        d.set_settings(DotChannel::Link, None);
        let first = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &first, true, None);
        let o = click(&mut d, T, "It\u{2019}s there");
        assert!(o.contains(&DOut::Send(Outgoing::SettingsSet { key: "dot_confirmed", value: "2026-12-23".into() })), "{o:?}");
        assert_eq!(file(&dir, &first)["words"], "");

        // Before the setting came back from the app, and after.
        for (words, day) in [("find a plumber", None), ("order more ink", Some("2026-12-23"))] {
            d.set_settings(DotChannel::Link, day);
            let r = drafts(&ask(&mut d, T, words, true)).remove(0).0;
            assert_eq!(file(&dir, &r)["words"], words, "not before it was opened");
            let o = d.on_drafted(T, &r, true, None);
            assert_eq!(card(&o).unwrap(), ("It\u{2019}s in your dot\u{2019}s message box. Press Return there to send it.".into(), vec!["Ask Codex".into()]));
            assert_eq!(file(&dir, &r)["words"], "");
            assert!(click(&mut d, T, "Ask Codex").iter().any(|o| matches!(o, DOut::Codex { words: w, .. } if w == words)), "still known to Robin");
        }
        // The user took it back in the settings.
        d.set_settings(DotChannel::Link, None);
        let r = drafts(&ask(&mut d, T, "water the plants", true)).remove(0).0;
        assert_eq!(card(&d.on_drafted(T, &r, true, None)).unwrap().1[0], "It\u{2019}s there");
    }

    #[test]
    fn codex_asked_after_the_dot_keeps_the_words_over_a_restart() {
        let dir = folder("codexlater");
        let mut d = open(&dir, T);
        d.set_settings(DotChannel::Link, Some("2026-12-22"));
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &r, true, None);
        click(&mut d, T, "Ask Codex");
        d.on_codex(T, &r, jobs::DotJob::Started);

        let mut d = open(&dir, T + 5_000.0);
        let o = d.tick(T + 6_000.0);
        assert_eq!(card(&o).unwrap(), ("Codex gave no answer. I kept your request.".into(), vec!["Try again".into(), "Copy text".into()]));
        assert!(click(&mut d, T + 7_000.0, "Try again").contains(&DOut::Codex { reference: r.clone(), words: WORDS.into() }));

        // A file whose words are gone: the card does not say that they are kept.
        std::fs::write(dir.join(format!("{r}.json")), json!({"ref": r, "words": "", "channel": "codex", "rule": 1, "state": "sent", "t_created": T, "t_sent": T}).to_string()).unwrap();
        let o = open(&dir, T + 5_000.0).tick(T + 6_000.0);
        assert_eq!(card(&o).unwrap(), ("Codex gave no answer. I don\u{2019}t have your words any more. Please say it again.".into(), vec![]));
    }

    #[test]
    fn a_card_that_comes_by_itself_leaves_an_answer_on_the_screen() {
        let mut d = open(&folder("reading"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.set_screen(true, false);
        assert!(card(&d.tick(T + 10_000.0)).is_none(), "the user reads an answer");
        assert!(card(&d.on_drafted(T + 11_000.0, &r, true, None)).is_none(), "the app's answer came late");
        assert!(card(&d.on_hook(T + 11_500.0, Hook::Status)).is_some(), "but the user who asks sees it at once");
        let id = d.card().unwrap().to_string();
        d.on_choice(T + 11_600.0, &id, false, None, Some("replaced"));
        assert!(card(&d.tick(T + 13_000.0)).is_none());
        d.set_screen(true, true);
        assert!(card(&d.tick(T + 15_000.0)).is_some());
    }

    #[test]
    fn without_the_app_the_words_go_to_the_clipboard_and_never_into_an_address() {
        for (code, why) in [("no_app", "I can\u{2019}t find the ChatGPT app."), ("not_openai", "The ChatGPT app here is not signed by OpenAI"), ("refused", "ChatGPT did not open.")] {
            let mut d = open(&folder(code), T);
            let (r, text) = drafts(&ask(&mut d, T, WORDS, true)).remove(0);
            let o = d.on_drafted(T, &r, false, Some(code));
            assert!(o.contains(&DOut::Copy { reference: r.clone(), text, page: true }) && card(&o).is_none());
            let o = d.on_copied(T, &r, true, true);
            assert!(o.iter().any(|o| matches!(o, DOut::Send(Outgoing::Action { action: crate::ipc::Action::OpenUrl { url }, .. }) if url == "https://chatgpt.com/dots")));
            let (text, buttons) = card(&o).unwrap();
            assert!(text.starts_with(why) && text.ends_with("I copied your request and opened your dot\u{2019}s page. Paste it there."), "{text}");
            assert_eq!(buttons, ["Ask Codex"]);
            assert_eq!(d.entries[0].state, State::NotSent);
        }
        // Nothing on the clipboard: a page to paste into would be no help.
        let mut d = open(&folder("nocopy"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &r, false, Some("no_app"));
        let o = d.on_copied(T, &r, false, true);
        assert!(!o.iter().any(|o| matches!(o, DOut::Send(Outgoing::Action { .. }))));
        assert_eq!(card(&o).unwrap(), ("I can\u{2019}t find the ChatGPT app. I kept your request.".into(), vec!["Ask Codex".into(), "Copy text".into()]));
        // A minute later the user is somewhere else: no page comes up.
        let mut d = open(&folder("late"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.tick(T + 10_000.0);
        let o = d.on_drafted(T + 60_000.0, &r, false, Some("refused"));
        assert!(!o.iter().any(|o| matches!(o, DOut::Copy { .. })) && card(&o).is_some());
    }

    #[test]
    fn a_request_that_cannot_be_written_down_is_not_sent() {
        let dir = folder("full");
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::write(&dir, "a file where the folder should be").unwrap();
        for named in [true, false] {
            let mut d = open(&dir, T);
            let o = ask(&mut d, T, WORDS, named);
            assert!(drafts(&o).is_empty());
            assert_eq!(card(&o).unwrap(), ("I couldn\u{2019}t save your request, so I sent nothing.".into(), vec!["Ask Codex".into(), "Copy text".into()]));
            assert!(click(&mut d, T, "Ask Codex").iter().any(|o| matches!(o, DOut::Codex { .. })), "Codex only reads");
        }
    }

    #[test]
    fn with_the_dot_off_codex_answers_and_a_failure_keeps_the_request() {
        let dir = folder("codex");
        let mut d = open(&dir, T);
        d.set_settings(DotChannel::Off, None);
        let o = ask(&mut d, T, WORDS, true);
        let r = d.entries[0].reference.clone();
        assert!(o.contains(&DOut::Codex { reference: r.clone(), words: WORDS.into() }) && drafts(&o).is_empty() && card(&o).is_none());
        assert_eq!(d.on_hook(T, Hook::Status), [DOut::Jobs(jobs::Hook::Status)], "it is a job here now");
        d.on_codex(T, &r, jobs::DotJob::Started);
        assert!(card(&d.on_codex(T, &r, jobs::DotJob::Failed)).is_none(), "the job says first what happened");
        let o = d.tick(T + 1_000.0);
        assert_eq!(card(&o).unwrap(), ("Codex gave no answer. I kept your request.".into(), vec!["Try again".into(), "Copy text".into()]));
        assert!(click(&mut d, T + 2_000.0, "Try again").contains(&DOut::Codex { reference: r.clone(), words: WORDS.into() }));
        d.on_codex(T, &r, jobs::DotJob::Refused);
        assert_eq!(card(&d.tick(T + 3_000.0)).unwrap().0, "Nothing has run. I kept your request.");
        click(&mut d, T + 4_000.0, "Try again");
        d.on_codex(T, &r, jobs::DotJob::Answered);
        assert_eq!((file(&dir, &r)["state"].as_str(), file(&dir, &r)["words"].as_str()), (Some("answered"), Some("")));
    }

    #[test]
    fn a_card_waits_for_a_free_screen_and_comes_back_twice() {
        let mut d = open(&folder("screen"), T);
        d.set_screen(false, false);
        assert!(card(&ask(&mut d, T, WORDS, false)).is_none());
        assert!(d.tick(T + 1_000.0).is_empty());
        d.set_screen(true, true);
        let mut shown = 0;
        for s in 2..20 {
            if card(&d.tick(T + s as f64 * 1_000.0)).is_some() {
                shown += 1;
                let id = d.card().unwrap().to_string();
                d.on_choice(T + s as f64 * 1_000.0, &id, false, None, Some("replaced"));
            }
        }
        assert_eq!(shown, 3);
        assert_eq!(d.entries[0].state, State::WaitingForOk, "another card is no answer");
    }

    #[test]
    fn asked_how_it_goes_robin_says_what_it_can_know() {
        let mut d = open(&folder("status"), T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &r, true, None);
        assert!(d.asked_about(T + 60_000.0) && !d.asked_about(T + 7_200_000.0));
        let (text, buttons) = card(&d.on_hook(T + 60_000.0, Hook::Status)).unwrap();
        assert!(text.starts_with("I put this in your dot\u{2019}s message box at 14:05. I can\u{2019}t see what happened after that."), "{text}");
        assert_eq!(buttons, ["Open dot", "Done", "Ask Codex"]);
        assert!(card(&d.on_hook(T + 86_400_000.0, Hook::Status)).unwrap().0.contains("message box on 2026-12-23 at 14:05."));
        let o = d.on_hook(T + 86_400_000.0, Hook::Cancel);
        assert_eq!(said(&o), ["I stopped following it. Your dot may still be working."]);
        assert!(o.iter().any(|o| matches!(o, DOut::Send(Outgoing::DismissChoice { .. }))));
        assert_eq!(d.on_hook(T, Hook::Cancel), [DOut::Jobs(jobs::Hook::Cancel)], "nothing is left with the dot");

        ask(&mut d, T, "find a plumber", false);
        assert_eq!(said(&d.on_hook(T, Hook::Cancel)), ["OK. Your dot got nothing."]);
    }

    #[test]
    fn a_request_is_gone_after_a_week_and_other_files_stay() {
        let dir = folder("week");
        let mut d = open(&dir, T);
        let r = drafts(&ask(&mut d, T, WORDS, true)).remove(0).0;
        d.on_drafted(T, &r, true, None);
        let old = dir.join("R-2222.json");
        std::fs::write(&old, "{\"ref\": ").unwrap();
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        std::fs::write(dir.join("notes.json"), "mine").unwrap();
        std::fs::File::options().write(true).open(dir.join("notes.json")).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        d.tick(T + KEEP_MS - 1_000.0);
        assert!(dir.join(format!("{r}.json")).exists());
        d.tick(T + KEEP_MS);
        assert!(!dir.join(format!("{r}.json")).exists() && d.entries.is_empty());
        open(&dir, T);
        assert!(!old.exists() && dir.join("notes.json").exists());
    }

    #[test]
    fn an_eval_hands_nothing_over() {
        let mut d = open(&folder("eval"), T);
        d.set_eval(true);
        assert!(ask(&mut d, T, WORDS, true).is_empty() && d.entries.is_empty());
    }
}
