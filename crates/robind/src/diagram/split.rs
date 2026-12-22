//! One utterance of the app can hold minutes of talk with orders to Robin in it: the app closes it only on a long
//! pause. The engine and the drawing take an utterance as all talk or one order, so this cuts it while it is said: up to
//! the end of an order is one utterance for them, what follows is the next. Only while drawing, or for an order that
//! starts it. Everything else goes on as it came, except for its number: utterances are numbered anew, from 1, and the
//! numbers never start again.
use super::point::{self, Names};
use super::trigger::{self, DiagramCmd};
use super::{align, ends_open};
use crate::apps::normalize;
use crate::attention::find_wake;
use crate::ipc::Transcript;

/// Quiet after an order that ends it, and how long its text must have stood.
const ORDER_QUIET_MS: f64 = 1200.0;
const ORDER_STABLE_MS: f64 = 500.0;
/// Words a final lost come again in the next utterance within this time.
pub const AGAIN_MS: f64 = 5000.0;
/// Without a full stop: this many words after an order that is clear are talk.
const TALK_WORDS: usize = 6;
/// Without a full stop, an order that never became clear ends here, once it is this long.
const ORDER_WORDS: usize = 25;
const LONG_ORDER: usize = 30;
/// An order inside a sentence is clear within this many words after the name.
const INSIDE_WORDS: usize = 10;
/// Talk held back because an order may begin in it goes on after this much quiet.
const HELD_MS: f64 = 1500.0;

/// What the engine knows that decides where an utterance is cut.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub drawing: bool,
    /// The follow-up window is open: pointing needs no wake word.
    pub follow: bool,
    /// The window a bare "Robin." opened: the next sentence is for Robin.
    pub window: bool,
    pub names: Names,
}

/// An utterance for the engine and the drawing. `cut`: it is a piece of one of the app's, which may start less.
pub struct Part {
    pub t: Transcript,
    pub cut: bool,
}

/// The utterance of the app that is being said.
struct Open {
    id: i64,
    /// Its number for the engine now, and whether anything went out under it.
    number: i64,
    seen: bool,
    cut: bool,
    /// The words of it that went out in earlier parts.
    used: Vec<String>,
    /// Words that may come again at its start.
    again: Vec<String>,
    window: bool,
    /// Heard while Robin speaks: never cut. `spoken`: its text when Robin was last heard speaking.
    speaking: bool,
    spoken: String,
    /// The orders cut out of it so far.
    ran: Vec<String>,
    last: Transcript,
    changed: f64,
    view: View,
    due: Option<f64>,
    /// Words after "robin" inside a sentence are held back. They go on as talk at `release`, and then stay `free`.
    held: bool,
    release: Option<f64>,
    free: bool,
    done: bool,
}

#[derive(Default)]
pub struct Splitter {
    open: Option<Open>,
    number: i64,
    /// Words used that the last final did not have, and when it came.
    left: Option<(Vec<String>, f64)>,
    /// The utterance that was open when the connection went away, and its words used.
    resume: Option<(i64, Vec<String>)>,
}

/// An order in a text: where it is, whether the talk before it is cut off too, and whether it is over.
#[derive(Debug, PartialEq)]
struct Order {
    start: usize,
    end: usize,
    apart: bool,
    /// "robin" inside a sentence: talk, unless it becomes a clear order.
    inside: bool,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// Plainly unfinished ("Robin, point at the").
    Growing,
    /// May be over: a pause decides.
    Whole,
    /// Something else follows it.
    Over,
}

fn sentences(text: &str) -> Vec<(usize, usize)> {
    let (mut out, mut from) = (Vec::new(), 0);
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '.' | '?' | '!') && it.peek().is_none_or(|(_, n)| n.is_whitespace()) {
            out.push((from, i + 1));
            from = i + 1;
        }
    }
    out.push((from, text.len()));
    out.retain(|&(a, b)| !normalize(&text[a..b]).is_empty());
    out
}

/// The words of `text`, each with where it ends.
fn spans(text: &str) -> Vec<(usize, usize)> {
    text.split_whitespace().map(|w| w.as_ptr() as usize - text.as_ptr() as usize).zip(text.split_whitespace()).map(|(a, w)| (a, a + w.len())).collect()
}

/// More must follow: "point at the", "add a box called".
fn unfinished(text: &str) -> bool {
    ends_open(text) || normalize(text).split_whitespace().last().is_some_and(|w| matches!(w, "called" | "named" | "titled" | "labelled" | "labeled" | "saying"))
}

/// `next` begins a new clause after an order ("… so this one checks", "… and then it calls").
fn new_clause(next: &str, then: &str, topic: bool) -> bool {
    match next {
        "so" | "then" | "because" => true,
        "and" => matches!(then, "then" | "it" | "i" | "ill" | "im" | "we" | "well" | "let" | "lets"),
        // A topic can go on with these: "a diagram of how this works".
        "which" | "this" | "it" | "now" | "when" => !topic,
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Said to Robin.
    Named,
    /// "robin" inside a sentence: only a clear order to point or to stop.
    Inside,
    /// Pointing without the wake word, in the follow-up window.
    Unnamed,
}

/// A clear order.
enum Clear {
    /// `full`: it can mean nothing else, whatever follows. `topic`: what to draw is named, and may go on.
    Start { full: bool, topic: bool },
    Stop,
    Point(Vec<usize>),
}

/// The first word that is not only polite.
fn first_word(cmd: &str) -> Option<&str> {
    cmd.split_whitespace().find(|w| !matches!(*w, "please" | "now" | "can" | "could" | "would" | "you" | "just" | "ok" | "okay"))
}

/// `cmd` is a clear order by itself.
fn clear(cmd: &str, kind: Kind, v: &View) -> Option<Clear> {
    match trigger::parse(cmd) {
        Some(DiagramCmd::Start { topic }) if kind == Kind::Named => {
            return Some(Clear::Start { full: trigger::is_full_start(cmd), topic: topic.is_some() });
        }
        _ if !v.drawing => {
            return (kind == Kind::Named && trigger::first_order(cmd).is_some()).then_some(Clear::Start { full: false, topic: true });
        }
        // "We are done drawing" about Robin is no order.
        Some(DiagramCmd::Stop) if kind == Kind::Named || matches!(first_word(cmd), Some("stop" | "end" | "finish")) => return Some(Clear::Stop),
        _ => {}
    }
    let meant = (kind == Kind::Named).then(|| point::misheard(cmd, &v.names)).flatten();
    point::asked(meant.as_deref().unwrap_or(cmd), &v.names).map(Clear::Point)
}

/// "robin" after `before` and followed by `rest` may begin an order. "Did Robin stop", "we asked robin about": talk.
fn may_order(before: &str, rest: &str) -> bool {
    const ABOUT: &[&str] = &[
        "did", "does", "do", "is", "was", "has", "had", "have", "will", "would", "can", "could", "should", "make", "makes", "made", "let",
        "lets", "when", "if", "why", "how", "what", "who", "that", "whether", "until", "after", "before", "see", "saw", "watch", "hear", "heard", "help",
        "tell", "told", "ask", "asked", "want", "wants",
    ];
    const FIRST: &[&str] = &["point", "highlight", "circle", "select", "show", "find", "where", "wheres", "stop", "end", "finish"];
    !ABOUT.contains(&before) && first_word(rest).is_none_or(|w| FIRST.contains(&w))
}

/// What comes after a clear order in its sentence.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    /// Nothing, or words that may belong to it.
    Open,
    /// "and" or a comma: more shapes or a new clause.
    Maybe,
    /// Something else.
    Other,
}

/// The words of an order: `w` where they are in `text`, the first `skip` before the order itself.
struct Said<'a> {
    text: &'a str,
    w: Vec<(usize, usize)>,
    skip: usize,
    kind: Kind,
    v: &'a View,
}

impl Said<'_> {
    fn word(&self, k: usize) -> String {
        self.w.get(k).map_or(String::new(), |x| normalize(&self.text[x.0..x.1]))
    }

    /// The first `k` words as an order.
    fn clear(&self, k: usize) -> Option<Clear> {
        // "The gateway the": the last word belongs to what follows.
        if k <= self.skip || k > self.w.len() || ends_open(&self.word(k - 1)) {
            return None;
        }
        clear(&normalize(&self.text[self.w[self.skip].0..self.w[k - 1].1]), self.kind, self.v)
    }

    fn comma(&self, k: usize) -> bool {
        self.text[..self.w[k - 1].1].ends_with([',', ';', ':'])
    }

    fn joins(&self, k: usize) -> bool {
        matches!(self.word(k).as_str(), "in" | "and" | "with" | "as" | "to" | "on" | "or" | "from")
    }

    /// After how many words the order is clear, and what follows it. `over`: the sentence ended and more was said.
    /// `last`: nothing more comes.
    fn end(&self, over: bool, last: bool) -> Option<(usize, Next, Clear)> {
        let n = self.w.len();
        let most = n.min(if self.kind == Kind::Inside { self.skip + INSIDE_WORDS } else { LONG_ORDER });
        let (first, order) = (self.skip + 1..=most).find_map(|k| Some((k, self.clear(k)?)))?;
        match order {
            Clear::Start { .. } => self.start_end(first, most, over),
            Clear::Stop => {
                let k = self.grow(first);
                let ends = self.clause(k) || self.word(k) == "and" || self.comma(k) || n >= k + TALK_WORDS && !self.joins(k);
                let next = if k == n || !ends { Next::Open } else if n > k + 1 || over || last { Next::Other } else { Next::Maybe };
                Some((k, next, order))
            }
            Clear::Point(_) => {
                let k = self.grow(first);
                let Some(Clear::Point(at)) = self.clear(k) else { return None };
                let (k, next) = self.point_end(k, at.len(), over, last);
                Some((k, next, Clear::Point(at)))
            }
        }
    }

    fn clause(&self, k: usize) -> bool {
        k + 1 < self.w.len() && new_clause(&self.word(k), &self.word(k + 1), false)
    }

    /// The order with the words that still belong to it: "the orders" + "database", + "for me".
    fn grow(&self, mut k: usize) -> usize {
        while !self.clause(k) {
            let next = self.word(k);
            let new = !(self.skip..k).any(|i| self.word(i) == next);
            let end = |j: usize| point::is_end(&(k..k + j).map(|i| self.word(i)).collect::<Vec<_>>().join(" "));
            let Some(j) = (1..=3).rev().find(|&j| k + j <= self.w.len() && (j == 1 && new || end(j)) && self.clear(k + j).is_some()) else { break };
            k += j;
        }
        k
    }

    fn start_end(&self, first: usize, most: usize, over: bool) -> Option<(usize, Next, Clear)> {
        let n = self.w.len();
        let mut found = None;
        for k in first..=most {
            let Some(Clear::Start { full, topic }) = self.clear(k) else { continue };
            let (next, then) = (self.word(k), self.word(k + 1));
            let on = self.comma(k) && !topic && !matches!(next.as_str(), "of" | "about" | "for" | "on") && self.clear(k + 1).is_none();
            let other = full && k + 1 < n && (new_clause(&next, &then, topic) || next == "while" || !topic && matches!(next.as_str(), "we" | "i") || on);
            found = Some((k, if other { Next::Other } else { Next::Open }, Clear::Start { full, topic }));
            if other {
                return found;
            }
        }
        let (k, _, order) = found?;
        let other = matches!(order, Clear::Start { full: true, .. }) && k < n && (over || n >= k + TALK_WORDS && !self.joins(k));
        Some((k, if other { Next::Other } else { Next::Open }, order))
    }

    /// The end of an order to point at `shapes` shapes that is clear after `k` words.
    fn point_end(&self, k: usize, shapes: usize, over: bool, last: bool) -> (usize, Next) {
        let n = self.w.len();
        let (next, then) = (self.word(k), self.word(k + 1));
        if k == n {
            return (k, Next::Open);
        }
        if self.clause(k) {
            return (k, Next::Other);
        }
        let told = |from: usize| (from..n).filter(|&i| !matches!(self.word(i).as_str(), "the" | "a" | "an" | "our" | "")).count();
        if next == "and" {
            // Two orders in one: the model carries them out.
            if self.kind == Kind::Named
                && matches!(then.as_str(), "add" | "connect" | "remove" | "delete" | "rename" | "highlight" | "circle" | "draw" | "link" | "label" | "select")
            {
                return (k, Next::Open);
            }
            // "The gateway and the orders database": as many of the words as name other shapes.
            let more = |m: &usize| match self.clear(*m) {
                Some(Clear::Point(at)) => at.len() > shapes && (1..at.len()).all(|i| !at[..i].contains(&at[i])),
                _ => false,
            };
            let list = (k + 2..=n.min(LONG_ORDER)).rev().find(more);
            return match list {
                Some(m) if m == n => (m, Next::Open),
                Some(m) if self.comma(m) || self.clause(m) => (m, Next::Other),
                _ if over || last || told(list.unwrap_or(k + 1)) >= 2 => (k, Next::Other),
                _ => (k, Next::Maybe),
            };
        }
        if self.comma(k) {
            // "The gateway, the orders and the queue": the model finds them. A shape and then more words is a clause.
            let from = self.w[k].0;
            let first = self.clear(k);
            let more = |m: &usize| {
                let at = point::asked(&format!("point at {}", normalize(&self.text[from..self.w[*m - 1].1])), &self.v.names);
                matches!((&first, at), (Some(Clear::Point(f)), Some(at)) if at.iter().all(|x| !f.contains(x)))
            };
            let list = (k + 1..=n.min(LONG_ORDER)).rev().find(more);
            if list.is_some_and(|m| m == n || told(m) < 2 && (self.word(m) == "and" || self.comma(m))) {
                return (k, Next::Open);
            }
            return (k, if over || last || told(k) >= 2 { Next::Other } else { Next::Maybe });
        }
        let short = over && n >= k + 2 && !self.joins(k);
        (k, if short || n >= k + TALK_WORDS { Next::Other } else { Next::Open })
    }
}

/// The first order in `text`. `window`: its first sentence is for Robin. `last`: nothing more comes.
fn next_order(text: &str, v: &View, window: bool, last: bool) -> Option<Order> {
    let all = sentences(text);
    for (i, &(a, b)) in all.iter().enumerate() {
        let s = &text[a..b];
        let a = a + (s.len() - s.trim_start().len());
        let s = &text[a..b];
        let sp = spans(s);
        let word = |w: &(usize, usize)| normalize(&s[w.0..w.1]);
        let robin = |w: &(usize, usize)| matches!(word(w).as_str(), "robin" | "robyn");
        let inside = |p: &usize| robin(&sp[*p]) && may_order(&word(&sp[*p - 1]), &normalize(&s[sp[*p].1..]));
        // Where it starts, and how many of its words come before the order itself.
        let (kind, start, skip) = if find_wake(s).is_some() {
            (Kind::Named, a, sp.iter().position(robin).map_or(0, |p| p + 1))
        } else if window && i == 0 {
            (Kind::Named, a, 0)
        } else if let Some(p) = (1..sp.len()).find(inside).filter(|_| v.drawing) {
            (Kind::Inside, a + sp[p].0, 1)
        } else if v.drawing && v.follow && point::asked(&normalize(s), &v.names).is_some() {
            (Kind::Unnamed, a, 0)
        } else {
            continue;
        };
        // "Robin." and "Robin, add a box called." go on in the next sentence.
        let mut e = i;
        let goes_on = |e: usize| spans(&text[start..all[e].1]).len() <= skip || unfinished(&text[start..all[e].1]);
        while goes_on(e) && e + 1 < all.len() {
            e += 1;
        }
        let end = all[e].1;
        let said = Said { text: &text[start..end], w: spans(&text[start..end]), skip, kind, v };
        let n = said.w.len();
        let follows = text[end..].split_whitespace().count();
        let over = follows >= 2 || last && follows >= 1;
        let newest = e + 1 == all.len();
        let found = said.end(over, last);
        let apart = start > 0 && (kind != Kind::Named || e > i);
        let at = |end: usize, state: State| Some(Order { start, end, apart, inside: kind == Kind::Inside, state });
        // How it stands when only a pause can end it.
        let open = if goes_on(e) { State::Growing } else { State::Whole };
        match &found {
            Some((k, Next::Other, _)) => return at(start + said.w[k - 1].1, State::Over),
            Some((k, Next::Maybe, _)) => return at(start + said.w[k - 1].1, open),
            None if !v.drawing => continue,
            Some((k, ..)) if !v.drawing && *k < n => continue,
            // It may still become another command: only what is said after it ends it.
            Some((_, _, Clear::Start { full: false, .. })) if !v.drawing => return at(end, if over { State::Over } else { State::Growing }),
            None if kind == Kind::Inside && (last || !newest || n > INSIDE_WORDS) => continue,
            None if kind == Kind::Inside => return at(end, State::Growing),
            Some((k, ..)) if kind == Kind::Inside && *k < n => return at(start + said.w[k - 1].1, if over || last { State::Over } else { open }),
            _ => {}
        }
        if !last && newest && n >= LONG_ORDER {
            return at(start + said.w[ORDER_WORDS - 1].1, State::Over);
        }
        return at(end, if over { State::Over } else { open });
    }
    None
}

impl Splitter {
    fn new_number(&mut self) -> i64 {
        self.number += 1;
        self.number
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript, view: View) -> Vec<Part> {
        if self.open.as_ref().is_some_and(|o| t.utterance < o.id) {
            return Vec::new();
        }
        let mut parts = Vec::new();
        if self.open.as_ref().is_none_or(|o| o.id != t.utterance) {
            // The one before got no final: what was held back of it was talk.
            parts.extend(self.open.as_mut().and_then(Self::free));
            // An app that was started again counts from 1 too: only a text with all the words used is the same one.
            let same = |used: &Vec<String>| align::again(&t.text, used, t.is_final) == align::Again::All;
            let resumed = self.resume.take().filter(|r| r.0 == t.utterance && same(&r.1)).map(|r| r.1);
            // Not outside drawing: there every utterance goes on as it came.
            let left = self.left.take().filter(|l| view.drawing && now - l.1 <= AGAIN_MS).map(|l| l.0);
            let number = self.new_number();
            self.open = Some(Open {
                id: t.utterance, number, seen: false, cut: false, used: Vec::new(), again: resumed.or(left).unwrap_or_default(), window: view.window,
                speaking: false, spoken: String::new(), ran: Vec::new(), last: t.clone(), changed: now, view: View::default(), due: None,
                held: false, release: None, free: false, done: false,
            });
        }
        let Some(mut o) = self.open.take() else { return parts };
        parts.extend(self.hear(now, t, view, &mut o));
        self.open = Some(o);
        parts
    }

    fn hear(&mut self, now: f64, t: &Transcript, view: View, o: &mut Open) -> Vec<Part> {
        if o.done {
            // Said after its end: the engine drops it, as it always did.
            return if o.cut { Vec::new() } else { vec![Part { t: Transcript { utterance: o.number, ..t.clone() }, cut: false }] };
        }
        if t.text != o.last.text {
            o.changed = now;
        }
        if t.speaking {
            (o.speaking, o.spoken) = (true, t.text.clone());
        } else if o.speaking && view.drawing && !t.is_final && !Self::over_voice(o, t, &view) {
            // Robin is quiet again: what was heard with its voice is done with, and the talk goes on.
            (o.used, o.speaking, o.cut, o.seen) = (align::words(&o.spoken), false, true, false);
            o.number = self.new_number();
        }
        o.done = t.is_final;
        (o.last, o.view) = (t.clone(), view);
        if !o.again.is_empty() {
            let is = align::again(&t.text, &o.again, t.is_final);
            o.cut = is != align::Again::No;
            o.used = if o.cut { o.again.clone() } else { Vec::new() };
            if is == align::Again::All {
                o.again.clear();
            }
        }
        let mut parts = Vec::new();
        while let Some(order) = self.order(o).filter(|x| x.state == State::Over || t.is_final && x.apart) {
            self.cut(o, &order, &mut parts);
        }
        let pending = self.order(o);
        // What may be an order inside a sentence is not talk until that is known.
        let hold = pending.as_ref().filter(|x| x.apart && !t.is_final && !(o.free && x.state == State::Growing)).map(|x| x.start);
        o.held = hold.is_some() && pending.as_ref().is_some_and(|x| x.inside && x.state == State::Growing);
        o.release = t.t_speech_end.filter(|_| o.held).map(|se| (se + HELD_MS).max(o.changed + ORDER_STABLE_MS));
        o.due = pending
            .filter(|x| x.state == State::Whole && !t.is_final)
            .and(t.t_speech_end)
            .map(|se| (se + ORDER_QUIET_MS).max(o.changed + ORDER_STABLE_MS));
        let rest = Self::rest(o);
        let rest = &rest[..hold.unwrap_or(rest.len())];
        if o.cut || hold.is_some() {
            if !rest.trim().is_empty() || o.seen {
                parts.push(Part { t: Transcript { utterance: o.number, text: rest.trim().to_string(), ..t.clone() }, cut: o.cut });
                o.seen = true;
            }
        } else {
            parts.push(Part { t: Transcript { utterance: o.number, ..t.clone() }, cut: false });
            o.seen = true;
        }
        if t.is_final && !o.used.is_empty() {
            self.left = Some((align::left_over(&o.used, &t.text), now)).filter(|l| !l.0.is_empty());
        }
        parts
    }

    /// An order that is not over was begun while Robin spoke ("Robin, stop"): it is judged whole, at the end.
    /// Once talk follows it, nobody can tell whose order it was.
    fn over_voice(o: &Open, t: &Transcript, v: &View) -> bool {
        [&o.spoken, &t.text].iter().all(|text| {
            next_order(&text[align::after(text, &o.used)..], v, false, false).is_some_and(|x| x.state != State::Over)
        })
    }

    /// The talk with what was held back of it.
    fn free(o: &mut Open) -> Option<Part> {
        o.release = None;
        if !std::mem::take(&mut o.held) {
            return None;
        }
        (o.free, o.seen) = (true, true);
        Some(Part { t: Transcript { utterance: o.number, text: Self::rest(o).trim().to_string(), ..o.last.clone() }, cut: o.cut })
    }

    /// The text not used yet.
    fn rest(o: &Open) -> &str {
        &o.last.text[align::after(&o.last.text, &o.used)..]
    }

    fn order(&self, o: &Open) -> Option<Order> {
        if o.speaking {
            return None;
        }
        next_order(Self::rest(o), &o.view, o.window && !o.cut, o.last.is_final)
    }

    /// Cuts `order` out of the utterance. When it is `apart` the talk before it is a part of its own.
    fn cut(&mut self, o: &mut Open, order: &Order, parts: &mut Vec<Part>) {
        let rest = Self::rest(o).to_string();
        let said = &rest[order.start..order.end];
        // The recogniser wrote the words so differently that the ones used were not found: the order ran all the same.
        let key: String = align::words(said).concat();
        let times = align::words(&o.last.text).concat().matches(&key).count();
        let over = order.state != State::Growing && (order.state == State::Over || !o.last.is_final);
        let ran = over && !align::found(&o.last.text, &o.used) && o.ran.iter().filter(|r| **r == key).count() >= times;
        let mut give = |o: &mut Open, text: &str| {
            if !text.trim().is_empty() {
                parts.push(Part { t: Transcript { utterance: o.number, text: text.trim().to_string(), is_final: true, ..o.last.clone() }, cut: true });
                o.number = self.new_number();
                o.seen = false;
            }
        };
        if order.apart || ran {
            give(o, &rest[..order.start]);
        }
        let mut to = order.start;
        if over {
            if !ran {
                give(o, &rest[if order.apart { order.start } else { 0 }..order.end]);
                o.ran.push(key);
            }
            to = order.end;
            // What the order changed counts for the words after it.
            let first = said.split_once(char::is_whitespace).map_or("", |x| x.1);
            match find_wake(said).as_deref().or(Some(normalize(first).as_str())).and_then(trigger::parse) {
                Some(DiagramCmd::Stop) => o.view.drawing = false,
                Some(DiagramCmd::Start { .. }) => o.view.drawing = true,
                _ => o.view.drawing = true,
            }
            o.view.follow = true;
        }
        (o.cut, o.free) = (true, false);
        o.again.clear();
        let from = o.last.text.len() - rest.len();
        o.used = align::words(&o.last.text[..from + to]);
    }

    /// When an order that nothing followed so far is taken as finished, or talk held back goes on.
    pub fn deadline(&self) -> Option<f64> {
        let o = self.open.as_ref()?;
        o.due.into_iter().chain(o.release).reduce(f64::min)
    }

    /// `takes`: the engine would carry the order out as a part. If not, it waits for the end of the utterance.
    pub fn tick(&mut self, now: f64, mut takes: impl FnMut(&Transcript) -> bool) -> Vec<Part> {
        let mut parts = Vec::new();
        let Some(mut o) = self.open.take() else { return parts };
        if o.due.is_some_and(|d| now + 0.5 >= d) {
            o.due = None;
            if let Some(order) = self.order(&o).filter(|x| x.state == State::Whole) {
                let from = if order.apart { order.start } else { 0 };
                let text = Self::rest(&o)[from..order.end].trim().to_string();
                if takes(&Transcript { utterance: if order.apart { o.number + 1 } else { o.number }, text, is_final: true, ..o.last.clone() }) {
                    self.cut(&mut o, &order, &mut parts);
                }
            }
        }
        if o.release.is_some_and(|d| now + 0.5 >= d) {
            parts.extend(Self::free(&mut o));
        }
        self.open = Some(o);
        parts
    }

    /// The app connected again or went away. The drawing takes all it heard so far, so if the app goes on with the same
    /// utterance only what comes after counts. An order that was not over is heard again. What was held back of the talk
    /// is given now.
    pub fn reset(&mut self) -> Vec<Part> {
        self.left = None;
        let Some(mut o) = self.open.take() else { return Vec::new() };
        let held = Self::free(&mut o);
        self.resume = ((o.view.drawing || !o.used.is_empty()) && !o.done).then(|| {
            let from = o.last.text.len() - Self::rest(&o).len();
            let to = self.order(&o).filter(|_| held.is_none()).map_or(o.last.text.len(), |x| from + x.start);
            (o.id, align::words(&o.last.text[..to]))
        });
        held.into_iter().collect()
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppEntry, AppIndex};
    use crate::diagram::{point, DiagramCmd, Piece, Tracker};
    use crate::engine::{Engine, Out};
    use crate::hands::{Hook, Mode};
    use crate::ipc::Outgoing;

    /// The splitter, the engine and the tracker wired as in main.rs, and the part of the drawing that takes orders.
    struct Rig {
        split: Splitter,
        engine: Engine,
        tracker: Tracker,
        names: Names,
        drawing: bool,
        /// Talk handed to the model, and orders carried out ("ring <label>" or the request), in order.
        talk: Vec<String>,
        orders: Vec<String>,
        outs: Vec<Out>,
    }

    impl Rig {
        fn new(shapes: &[&str]) -> Rig {
            let engine = Engine::new(AppIndex::from_entries(vec![
                AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
            ]));
            let names = Names { shapes: shapes.iter().map(|s| s.to_string()).collect(), others: vec![] };
            Rig { split: Splitter::default(), engine, tracker: Tracker::new(), names, drawing: true, talk: vec![], orders: vec![], outs: vec![] }
        }

        fn pieces(&mut self, p: Vec<Piece>) {
            for p in p {
                if p.request { self.orders.push(p.text) } else { self.talk.push(p.text) }
            }
        }

        fn parts(&mut self, now: f64, parts: Vec<Part>) {
            for p in parts {
                self.engine.set_drawing(self.drawing);
                self.engine.set_board(&self.names);
                let (outs, heard) = self.engine.hear(now, &p);
                if let (Some((t, robin)), true) = (heard, self.drawing) {
                    let p = self.tracker.on_transcript(now, &t, robin);
                    self.pieces(p);
                }
                for o in outs {
                    match &o {
                        Out::Diagram(DiagramCmd::Start { topic }) => {
                            self.drawing = true;
                            self.orders.push(format!("start {}", topic.as_deref().unwrap_or("")).trim().into());
                        }
                        Out::Diagram(DiagramCmd::Stop) => {
                            let p = self.tracker.drain(now);
                            self.pieces(p);
                            self.drawing = false;
                            self.orders.push("stop".into());
                        }
                        Out::DiagramRequest { text, speech_end } => match point::asked(text, &self.names) {
                            Some(at) => self.orders.push(format!("ring {}", self.names.shapes[at[0]])),
                            None => {
                                let p = self.tracker.request(text, *speech_end);
                                self.pieces(p);
                            }
                        },
                        _ => {}
                    }
                    self.outs.push(o);
                }
            }
        }

        fn say(&mut self, now: f64, u: i64, text: &str, fin: bool, se: Option<f64>) {
            self.wait(now);
            self.engine.set_drawing(self.drawing);
            self.engine.set_board(&self.names);
            let t = Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: now, speaking: false };
            let parts = self.split.on_transcript(now, &t, self.engine.view(now));
            self.parts(now, parts);
        }

        /// Time passes: whatever is due by `now` runs.
        fn wait(&mut self, now: f64) {
            for _ in 0..20 {
                let due = [self.split.deadline(), self.engine.next_deadline(), self.tracker.deadline()].into_iter().flatten().reduce(f64::min);
                let Some(at) = due.filter(|d| *d <= now) else { break };
                let engine = &mut self.engine;
                let parts = self.split.tick(at, |t| engine.takes_part(at, t));
                self.parts(at, parts);
                let outs = self.engine.tick(at);
                self.outs.extend(outs);
                let p = self.tracker.tick(at);
                self.pieces(p);
            }
        }

        fn reconnect(&mut self, now: f64) {
            for _ in 0..2 {
                let parts = self.split.reset();
                self.parts(now, parts);
                self.engine.on_disconnect(now);
                let p = self.tracker.reset(now);
                self.pieces(p);
            }
        }

        fn talk(&self) -> String {
            self.talk.join(" ")
        }

        /// App actions, tasks, approvals and questions about the screen.
        fn effects(&self) -> Vec<&Out> {
            self.outs.iter().filter(|o| match o {
                Out::Send(Outgoing::Action { .. }) | Out::Hands(_) | Out::Teach(_) | Out::Agents(_) | Out::Jobs(_) => true,
                Out::Look(h) => matches!(h, crate::look::Hook::Ask { question: Some(_), .. }),
                _ => false,
            }).collect()
        }
    }

    #[test]
    fn an_order_in_the_middle_of_talk_runs_once_and_the_talk_goes_on() {
        for order in ["Robin, point at the gateway.", "Robin point at the gateway."] {
            let mut r = Rig::new(&["API Gateway", "Orders"]);
            let a = "The web app calls the gateway.";
            let b = "It then writes every order to the orders service and waits.";
            r.say(0.0, 1, a, false, None);
            r.say(500.0, 1, &format!("{a} Robin, point"), false, None);
            r.say(1000.0, 1, &format!("{a} {order}"), false, None);
            assert!(r.orders.is_empty(), "it may still grow");
            r.say(1500.0, 1, &format!("{a} {order} It then"), false, None);
            assert_eq!(r.orders, ["ring API Gateway"]);
            r.say(4000.0, 1, &format!("{a} {order} {b}"), true, Some(3900.0));
            r.wait(20_000.0);
            assert_eq!(r.orders, ["ring API Gateway"]);
            assert_eq!(r.talk(), format!("{a} {b}"));
        }
    }

    #[test]
    fn stop_drawing_in_the_middle_of_talk_stops_it() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "The web app calls the gateway. Robin, stop drawing. Now to something else.", true, Some(0.0));
        r.wait(9000.0);
        assert_eq!((r.orders, r.talk), (vec!["stop".to_string()], vec!["The web app calls the gateway.".to_string()]));
    }

    #[test]
    fn an_order_without_punctuation_ends_where_the_talk_goes_on() {
        for (said, talk) in [
            ("the web app calls it robin point at the gateway so this one checks the token", "the web app calls it so this one checks the token"),
            ("the web app calls it robin point at the gateway the token is checked there first of all", "the web app calls it the token is checked there first of all"),
            ("Robin point at the gateway and then it calls orders", "and then it calls orders"),
        ] {
            let mut r = Rig::new(&["API Gateway", "Orders"]);
            let w: Vec<&str> = said.split(' ').collect();
            for n in 1..=w.len() {
                r.say(n as f64 * 300.0, 1, &w[..n].join(" "), false, None);
            }
            r.say(9000.0, 1, said, true, Some(8800.0));
            r.wait(20_000.0);
            assert_eq!(r.orders, ["ring API Gateway"], "{said}");
            assert_eq!(r.talk(), talk);
        }
    }

    #[test]
    fn an_order_runs_on_a_pause_and_not_again_on_the_final() {
        let mut r = Rig::new(&["API Gateway"]);
        let a = "The web app sends every order to the gateway. Robin, highlight the gateway.";
        r.say(0.0, 1, a, false, Some(0.0));
        r.wait(1000.0);
        assert!(r.orders.is_empty());
        r.wait(1500.0);
        assert_eq!(r.orders, ["ring API Gateway"]);
        r.say(3000.0, 1, &format!("{a} Then the gateway checks"), false, None);
        r.say(5000.0, 1, &format!("{a} Then the gateway checks the stock."), true, Some(4900.0));
        r.wait(20_000.0);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert_eq!(r.talk(), "The web app sends every order to the gateway. Then the gateway checks the stock.");
    }

    #[test]
    fn an_order_still_being_said_waits() {
        for (start, whole) in [("Robin, point at the", "Robin, point at the gateway."), ("Robin, add a box called.", "Robin, add a box called. Payments.")] {
            let mut r = Rig::new(&["API Gateway"]);
            r.say(0.0, 1, start, false, Some(0.0));
            r.wait(4000.0);
            assert!(r.orders.is_empty(), "{start}");
            r.say(4100.0, 1, whole, true, Some(4000.0));
            assert_eq!(r.orders.len(), 1, "{whole}");
        }
    }

    #[test]
    fn talk_after_an_opening_order_is_drawn_without_a_final() {
        let long = "First the web app sends every order to the gateway. Then the gateway checks the stock with the inventory service. After that it writes the order to the database.";
        // "Robin." alone, then the order and the explanation in one utterance, too.
        for (bare, order) in [(false, "Robin, draw the checkout flow."), (true, "Draw the checkout flow.")] {
            let mut r = Rig::new(&[]);
            if bare {
                r.say(0.0, 1, "Robin.", true, Some(0.0));
            }
            let said = format!("{order} {long}");
            let w: Vec<&str> = said.split(' ').collect();
            for n in 1..=w.len() {
                r.say(1000.0 + n as f64 * 300.0, 2, &w[..n].join(" "), false, None);
            }
            r.say(12_000.0, 2, &said, false, Some(11_900.0));
            r.wait(20_000.0);
            assert_eq!(r.orders, ["draw the checkout flow"]);
            assert_eq!(r.talk(), long);
        }
    }

    #[test]
    fn a_drawing_starts_in_one_breath_with_the_explanation() {
        for (order, kind) in [
            ("Robin, start a diagram.", "start"), ("Robin, drawing mode.", "start"), ("Okay everyone. Robin, start a diagram.", "start"),
            ("Robin, start a diagram of our checkout.", "start our checkout"),
        ] {
            let mut r = Rig::new(&[]);
            r.drawing = false;
            let talk = "So the web app calls the gateway and the gateway calls orders.";
            r.say(0.0, 1, order, false, None);
            r.say(500.0, 1, &format!("{order} So the"), false, None);
            assert_eq!(r.orders, [kind], "{order}");
            r.say(4000.0, 1, &format!("{order} {talk}"), true, Some(3900.0));
            r.wait(9000.0);
            assert_eq!((r.orders.len(), r.talk()), (1, talk.to_string()));
            assert!(r.effects().is_empty(), "{:?}", r.effects());
        }
        // With the final late, it starts on the pause.
        let mut r = Rig::new(&[]);
        r.drawing = false;
        r.say(0.0, 1, "Robin, start a diagram", false, Some(0.0));
        r.wait(1500.0);
        assert_eq!(r.orders, ["start"]);
    }

    #[test]
    fn an_order_in_the_follow_up_window_needs_no_wake_word() {
        let mut r = Rig::new(&["API Gateway", "Orders Database"]);
        r.say(0.0, 1, "Robin, point at the gateway.", true, Some(0.0));
        r.say(3000.0, 2, "It is slow. Now point at the database. It keeps every order.", true, Some(2900.0));
        r.wait(9000.0);
        assert_eq!(r.orders, ["ring API Gateway", "ring Orders Database"]);
        assert_eq!(r.talk(), "It is slow. It keeps every order.");
        // Long after it, the same words are talk.
        r.say(60_000.0, 3, "Now point at the database.", true, Some(59_900.0));
        r.wait(70_000.0);
        assert_eq!(r.orders.len(), 2);
    }

    #[test]
    fn a_reconnect_in_the_middle_of_an_utterance_repeats_nothing() {
        let mut r = Rig::new(&["API Gateway"]);
        let a = "The web app calls the gateway. Robin, point at the gateway. The gateway checks the stock.";
        r.say(0.0, 9, a, false, Some(0.0));
        r.reconnect(500.0);
        r.say(1000.0, 9, &format!("{a} Then it writes the order."), true, Some(900.0));
        r.wait(9000.0);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert_eq!(r.talk(), "The web app calls the gateway. The gateway checks the stock. Then it writes the order.");
        // A relaunched app counts from 1 again.
        r.reconnect(10_000.0);
        r.say(11_000.0, 1, "The queue feeds the workers.", true, Some(10_900.0));
        r.wait(20_000.0);
        assert_eq!(r.talk.last().unwrap(), "The queue feeds the workers.");
    }

    #[test]
    fn words_a_final_leaves_out_are_not_taken_again_from_the_next_utterance() {
        let mut r = Rig::new(&["API Gateway"]);
        let a = "The web app sends every order to the gateway.";
        let b = "then the gateway checks the stock with the inventory service.";
        r.say(0.0, 1, &format!("{a} {b} After that it writes the order"), false, None);
        r.say(100.0, 1, a, true, Some(50.0));
        r.say(400.0, 2, "then the gateway", false, None);
        r.say(900.0, 2, &format!("{b} After that it writes the order to disk."), true, Some(800.0));
        r.wait(9000.0);
        assert_eq!(r.talk(), format!("{a} {b} After that it writes the order to disk."));
        // The same for an order that already ran.
        let o = "Robin, point at the gateway.";
        r.say(10_000.0, 3, &format!("{a} {o}"), false, Some(10_000.0));
        r.wait(12_000.0);
        r.say(12_100.0, 3, a, true, Some(10_000.0));
        r.say(12_300.0, 4, "Robin, point", false, None);
        r.say(12_600.0, 4, &format!("{o} It is slow today."), true, Some(12_500.0));
        r.wait(20_000.0);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert!(r.talk().ends_with(&format!("{a} It is slow today.")), "{}", r.talk());
        // Said again later, it runs again.
        r.say(30_000.0, 5, o, true, Some(29_900.0));
        assert_eq!(r.orders.len(), 2);
    }

    #[test]
    fn words_cut_out_of_a_long_utterance_never_run_an_app_or_approve() {
        for mode in [Mode::Idle, Mode::Waiting, Mode::Asking, Mode::Paused] {
            for said in [
                "Robin, point at the gateway. Yes.", "Robin, point at the gateway. Robin, yes. Then it goes on.", "Robin, point at the gateway. Robin, quit Notes.",
                "The app is slow. Robin, open Notes. Then it calls orders.", "Robin, send it. Then the gateway calls orders.",
                "Robin, point at the gateway. Open Notes.", "Robin, restart. Then the gateway calls orders.",
            ] {
                let mut r = Rig::new(&["API Gateway"]);
                r.engine.set_hands(0.0, mode);
                r.say(5000.0, 1, said, false, None);
                r.say(6000.0, 1, said, false, Some(6000.0));
                r.wait(12_000.0);
                r.say(12_100.0, 1, said, true, Some(6000.0));
                r.wait(30_000.0);
                assert!(r.effects().is_empty(), "{mode:?} {said}: {:?}", r.effects());
            }
        }
        // One that could not run says so.
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "The app is slow. Robin, open Notes. Then it calls orders.", true, Some(0.0));
        assert!(r.outs.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text == crate::engine::SAY_AGAIN)));
    }

    #[test]
    fn numbers_and_names_written_another_way_are_drawn_once() {
        for (heard, whole, rest) in [
            ("the plan costs one thousand two hundred and fifty dollars per month", "The plan costs $1,250 per month and the billing service charges the card with Stripe.", "and the billing service charges the card with Stripe."),
            ("the a p i runs on a w s and stores files in s three", "The API runs on AWS and stores files in S3 then Lambda resizes the images.", "then Lambda resizes the images."),
        ] {
            let mut r = Rig::new(&[]);
            r.say(0.0, 1, heard, false, Some(0.0));
            r.wait(3000.0);
            assert_eq!(r.talk(), heard);
            r.say(6000.0, 1, whole, true, Some(5900.0));
            r.wait(20_000.0);
            assert_eq!(r.talk(), format!("{heard} {rest}"));
        }
        // An order that ran is not run again when the final writes the talk before it another way.
        let mut r = Rig::new(&["API Gateway"]);
        r.say(0.0, 1, "it costs one thousand two hundred and fifty dollars. Robin, point at the gateway. It is slow", false, None);
        r.say(4000.0, 1, "It costs $1,250. Robin, point at the gateway. It is slow today.", true, Some(3900.0));
        r.wait(20_000.0);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert!(r.talk().ends_with("dollars. It is slow today."), "{}", r.talk());
    }

    #[test]
    fn with_drawing_off_words_after_a_start_can_not_approve_or_open() {
        for rest in ["Yes.", "Robin, yes. Go on.", "Robin, open Notes. Then more.", "Robin, quit Notes.", "Robin, restart."] {
            let mut r = Rig::new(&[]);
            r.drawing = false;
            r.engine.set_hands(0.0, Mode::Waiting);
            r.say(5000.0, 1, &format!("Robin, start a diagram. {rest}"), true, Some(4900.0));
            r.wait(20_000.0);
            assert_eq!(r.orders[0], "start", "{rest}");
            assert!(r.effects().is_empty(), "{rest}: {:?}", r.effects());
        }
    }

    #[test]
    fn whole_utterances_and_words_outside_drawing_are_passed_on_as_they_are() {
        // The clear yes of an utterance of its own still approves, also after an order was cut out of the one before.
        let mut r = Rig::new(&["API Gateway"]);
        r.engine.set_hands(0.0, Mode::Waiting);
        r.say(5000.0, 1, "Robin, point at the gateway. It is slow.", true, Some(4900.0));
        r.say(9000.0, 2, "Yes.", true, Some(8900.0));
        assert!(matches!(r.effects()[..], [Out::Hands(Hook::Approve)]));
        // Outside drawing nothing is cut.
        let mut r = Rig::new(&[]);
        r.drawing = false;
        for (u, said) in [(4, "Robin, open Notes. And then something."), (5, "It is slow. Robin, open Notes.")] {
            let t = Transcript { utterance: u, text: said.into(), is_final: true, t_speech_end: Some(0.0), t_heard: 0.0, speaking: false };
            let p = r.split.on_transcript(0.0, &t, r.engine.view(0.0));
            assert_eq!((p.len(), p[0].t.text.as_str(), p[0].cut), (1, said, false));
        }
    }

    #[test]
    fn an_app_opened_on_a_pause_while_drawing_is_opened_once() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin, open Notes", false, Some(0.0));
        r.wait(5000.0);
        r.say(5100.0, 1, "Robin, open Notes.", true, Some(0.0));
        assert_eq!(r.effects().len(), 1);
    }

    #[test]
    fn the_counts_show_talk_that_was_lost() {
        let mut r = Rig::new(&["API Gateway"]);
        r.say(0.0, 1, "The web app calls the gateway. Robin, point at the gateway. It checks the stock.", true, Some(0.0));
        r.wait(9000.0);
        let k = &r.tracker;
        assert_eq!((k.heard_words, k.sent_words, k.robin_words), (10, 10, 5));
    }

    /// Minutes of talk in one utterance: a partial every 300 ms, words revised as they settle, two orders in the
    /// middle, no final until the end.
    #[test]
    fn minutes_of_talk_with_two_orders_reach_the_drawing_once() {
        let mut r = Rig::new(&["API Gateway", "Orders Database"]);
        let block = |from: usize, to: usize| {
            (from..=to).map(|i| if i % 11 == 0 { format!("item{i}.") } else { format!("item{i}") }).collect::<Vec<_>>().join(" ")
        };
        let (a, b, c) = (block(1, 253), block(254, 506), block(507, 902));
        let said = format!("{a} Robin, point at the gateway. {b} Robin, highlight the orders database. {c}");
        let w: Vec<&str> = said.split(' ').collect();
        let (mut now, mut ran) = (0.0, vec![]);
        for n in 1..=w.len() {
            now += 300.0;
            // The newest two words are heard wrong at first, without the full stop, and older ones in lower case.
            let text: Vec<String> = w[..n].iter().enumerate().map(|(i, x)| match n - i {
                1 if x.starts_with("item") => format!("{}x", x.trim_end_matches('.')),
                1 | 2 => x.trim_end_matches('.').to_string(),
                3..=40 if i % 7 == 0 => x.to_lowercase(),
                _ => x.to_string(),
            }).collect();
            r.say(now, 1, &text.join(" "), false, (n % 50 == 0).then_some(now));
            if r.orders.len() > ran.len() {
                ran.push(n);
            }
        }
        r.say(now + 900.0, 1, &said, true, Some(now));
        r.wait(now + 20_000.0);
        assert_eq!(r.orders, ["ring API Gateway", "ring Orders Database"]);
        // Each ran within 5 words of its last one: 1.5 s.
        for (n, last) in ran.iter().zip([253 + 5, 253 + 5 + 253 + 5]) {
            assert!(*n <= last + 5, "ran at word {n}, said by {last}");
        }
        let sent = r.talk().replace('.', "");
        let want = format!("{a} {b} {c}").replace('.', "");
        assert_eq!(sent.split(' ').collect::<Vec<_>>(), want.split(' ').collect::<Vec<_>>());
    }

    impl Rig {
        /// One partial for every word, 300 ms apart, from `at`. `end`: the final comes 900 ms after the last word.
        fn stream(&mut self, at: f64, u: i64, said: &str, end: bool) -> f64 {
            let w: Vec<&str> = said.split(' ').collect();
            for n in 1..=w.len() {
                self.say(at + n as f64 * 300.0, u, &w[..n].join(" "), false, None);
            }
            let last = at + w.len() as f64 * 300.0;
            if end {
                self.say(last + 900.0, u, said, true, Some(last));
                self.wait(last + 20_000.0);
            }
            last
        }

        fn off() -> Rig {
            Rig { drawing: false, ..Rig::new(&[]) }
        }
    }

    #[test]
    fn with_drawing_off_ordinary_commands_do_what_they_do_without_the_splitter() {
        for said in [
            "Robin, draw up a contract for the new vendor in Pages.", "Robin, draw attention to the deadline in this email.",
            "Robin, open the board meeting notes from last week in Notion.", "Robin, show the board meeting notes from last week please.",
            "Robin, draw a comparison of these two plans for the deck.", "Robin, draw this box bigger than the other ones please.",
            "Robin, draw a circle around the save button in the top right corner.", "Robin, start a board meeting invite for Tuesday at three with everyone.",
            "Robin started a diagram yesterday for the whole sales team here.", "Robin, draw the checkout flow with the gateway and the orders service.",
        ] {
            // The speaker stops for a moment after every word, once.
            for stop in [None, Some(2), Some(3), Some(4)] {
                let w: Vec<&str> = said.split(' ').collect();
                let mut messages = vec![];
                let mut now = 0.0;
                for n in 1..=w.len() {
                    now += 300.0;
                    messages.push((now, w[..n].join(" "), false, None));
                    if stop == Some(n) {
                        messages.push((now + 100.0, w[..n].join(" "), false, Some(now)));
                        now += 1400.0;
                    }
                }
                messages.push((now + 900.0, said.to_string(), true, Some(now)));
                let mut alone = Rig::off().engine;
                let mut want = vec![];
                let mut r = Rig::off();
                for (at, text, fin, se) in messages {
                    while let Some(d) = alone.next_deadline().filter(|d| *d <= at) {
                        want.extend(alone.tick(d));
                    }
                    want.extend(alone.on_transcript(at, &Transcript { utterance: 1, text: text.clone(), is_final: fin, t_speech_end: se, t_heard: at, speaking: false }));
                    r.say(at, 1, &text, fin, se);
                }
                assert_eq!(format!("{:?}", r.outs), format!("{want:?}"), "{said} {stop:?}");
            }
        }
    }

    #[test]
    fn a_dismissal_before_an_order_does_not_let_a_cut_piece_run_it() {
        for order in [
            "Robin, never mind, restart.", "Robin, thanks, teach me photosynthesis.", "Robin, never mind, cancel the job.",
            "Robin, thanks, what does the returns guide say about refunds?", "Robin, how does pinecone work?", "Robin, what should I review?",
            "Robin, thanks, forget my progress on algebra.",
        ] {
            let mut r = Rig::new(&["API Gateway"]);
            r.engine.set_project_names(vec!["pinecone".into()]);
            r.stream(0.0, 1, &format!("Robin, point at the gateway. {order} Then it goes on."), true);
            assert_eq!(r.orders, ["ring API Gateway"], "{order}");
            assert!(r.effects().is_empty(), "{order}: {:?}", r.effects());
        }
    }

    #[test]
    fn talk_about_robin_does_not_stop_the_drawing() {
        for said in [
            "The web app is slow. Why did Robin stop drawing? The gateway calls orders every night.",
            "The gateway calls orders. Is Robin done drawing? The queue feeds the workers.",
            "I think Robin stopped drawing. The queue feeds the workers every night.",
            "We can make Robin stop drawing. The queue feeds the workers every night.",
        ] {
            let mut r = Rig::new(&[]);
            r.stream(0.0, 1, said, true);
            assert!(r.orders.is_empty(), "{said}: {:?}", r.orders);
            assert_eq!(r.talk(), said);
        }
        // An order to stop inside a sentence still does.
        let mut r = Rig::new(&[]);
        r.stream(0.0, 1, "that is all we need robin stop drawing and now the budget is next", true);
        assert_eq!((r.orders, r.talk.join(" ")), (vec!["stop".to_string()], "that is all we need".to_string()));
    }

    #[test]
    fn a_drawing_starts_when_the_order_runs_on_into_the_explanation() {
        for (order, rest) in [
            ("Robin, start a diagram", "and I'll explain how the web app works. The web app calls the gateway. The gateway calls orders."),
            ("Robin, start a diagram,", "we have a web app. The web app calls the gateway. The gateway calls orders."),
            ("Robin, can you start a diagram", "while I explain the checkout? The web app calls the gateway."),
            ("Robin, start a diagram of our checkout", "and I'll explain it. The web app calls the gateway."),
            ("Robin start drawing", "we have a web app and it calls the gateway all day long"),
            ("Robin, start a diagram", "everyone listens. The web app calls the gateway."),
        ] {
            let mut r = Rig::off();
            r.stream(0.0, 1, &format!("{order} {rest}"), true);
            assert_eq!(r.orders.len(), 1, "{order}: {:?}", r.orders);
            assert!(r.orders[0].starts_with("start"));
            assert_eq!(r.talk(), rest);
            assert!(r.effects().is_empty(), "{:?}", r.effects());
        }
    }

    #[test]
    fn an_order_ends_where_a_clause_follows_it() {
        let shapes = ["Orders Database", "API Gateway", "Audit Log"];
        for (said, orders, talk) in [
            // as the recogniser wrote it in a recording
            ("after that the audit service writes every payment to the audit log Robin, point at the orders database and every night a report job reads the orders database and send the number to finance.",
             vec!["ring Orders Database"], "after that the audit service writes every payment to the audit log and every night a report job reads the orders database and send the number to finance."),
            ("Robin, stop drawing and we go on to the budget for next year which is large.", vec!["stop"], ""),
            ("The web app calls orders. Robin, stop drawing, thanks everyone. Now the budget is next.", vec!["stop"], "The web app calls orders."),
            ("The web app calls orders. Robin, you can stop drawing. Now the budget is next.", vec!["stop"], "The web app calls orders."),
            ("Robin, point at the gateway, and the gateway calls orders. Then it waits.", vec!["ring API Gateway"], "and the gateway calls orders. Then it waits."),
            ("Robin, point at the gateway, and the gateway then calls orders for every single customer.", vec!["ring API Gateway"], "and the gateway then calls orders for every single customer."),
            ("Robin, point at the gateway and the orders database keeps every order.", vec!["ring API Gateway"], "and the orders database keeps every order."),
            ("Robin, point at the gateway we keep tokens there. Then it waits.", vec!["ring API Gateway"], "we keep tokens there. Then it waits."),
            ("Robin, point at the gateway, the orders database keeps every order. Then it waits.", vec!["ring API Gateway"], "the orders database keeps every order. Then it waits."),
            // two orders in one stay whole
            ("Robin, highlight the gateway and add a box called Billing. Then it waits.", vec!["highlight the gateway and add a box called billing"], "Then it waits."),
        ] {
            let mut r = Rig::new(&shapes);
            r.stream(0.0, 1, said, true);
            assert_eq!(r.orders, orders, "{said}");
            assert_eq!(r.talk(), talk, "{said}");
        }
        // A list is one order.
        for (list, asked) in [
            ("the gateway and the orders database", "point at the gateway and the orders database"),
            ("the gateway, the orders database and the audit log", "point at the gateway the orders database and the audit log"),
        ] {
            let mut r = Rig::new(&shapes);
            r.stream(0.0, 1, &format!("Robin, point at {list}. Then it waits."), true);
            let sent: Vec<&String> = r.outs.iter().filter_map(|o| if let Out::DiagramRequest { text, .. } = o { Some(text) } else { None }).collect();
            assert_eq!(sent, [asked]);
            assert_eq!(r.talk(), "Then it waits.");
        }
        // Long talk after an order inside a sentence is drawn before any final.
        let mut r = Rig::new(&shapes);
        let rest = "and we store the token there in the table next to the user and the session so that every call after it can be checked without asking the user to sign in again";
        r.stream(0.0, 1, &format!("the web app calls it robin point at the gateway {rest}"), false);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert!(r.talk().starts_with("the web app calls it and we store the token there"), "{}", r.talk());
    }

    #[test]
    fn a_reconnect_after_stop_drawing_does_not_start_it_again() {
        let mut r = Rig::off();
        let said = "Robin, start a diagram. The web app calls the gateway every day. Robin, stop drawing. Now the budget is next.";
        let at = r.stream(0.0, 1, said, false);
        assert_eq!(r.orders, ["start", "stop"]);
        r.reconnect(at + 100.0);
        r.say(at + 600.0, 1, &format!("{said} It is large."), false, None);
        r.say(at + 1200.0, 1, &format!("{said} It is large."), true, Some(at + 1100.0));
        r.wait(at + 9000.0);
        assert_eq!(r.orders, ["start", "stop"]);
        assert_eq!(r.talk(), "The web app calls the gateway every day.");
        // An app that was started again and says the first of it anew is heard.
        let mut r = Rig::off();
        let at = r.stream(0.0, 1, said, false);
        r.reconnect(at + 100.0);
        r.stream(at + 9000.0, 1, "Robin, start a diagram.", true);
        assert_eq!(r.orders, ["start", "stop", "start"]);
    }

    #[test]
    fn misheard_pointing_ends_where_the_talk_goes_on() {
        let mut r = Rig::new(&["API Gateway"]);
        r.stream(0.0, 1, "The web app calls it. Robin coins at the gateway the token is checked there first of all by the auth service", true);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert_eq!(r.talk(), "The web app calls it. the token is checked there first of all by the auth service");
    }

    #[test]
    fn talk_after_robin_spoke_in_the_same_utterance_is_drawn_and_orders_in_it_run() {
        let mut r = Rig::new(&["API Gateway"]);
        r.stream(0.0, 1, "The web app calls the gateway every day.", false);
        // Robin's voice, with the words of an order in it.
        let echo = "The web app calls the gateway every day. Drew three shapes for you. Robin, point at the gateway. It is done now.";
        r.wait(2600.0);
        let t = Transcript { utterance: 1, text: echo.into(), is_final: false, t_speech_end: None, t_heard: 2600.0, speaking: true };
        let parts = r.split.on_transcript(2600.0, &t, r.engine.view(2600.0));
        r.parts(2600.0, parts);
        let after = "The queue feeds the workers every single night. Robin, stop drawing. Now the budget for next year is large.";
        let w: Vec<&str> = after.split(' ').collect();
        for n in 1..=w.len() {
            r.say(10_000.0 + n as f64 * 300.0, 1, &format!("{echo} {}", w[..n].join(" ")), false, None);
        }
        assert_eq!(r.orders, ["stop"]);
        assert_eq!(r.talk(), "The web app calls the gateway every day. The queue feeds the workers every single night.");
        // The last thing heard with its voice is an order: the talk after it is drawn all the same.
        let mut r = Rig::new(&["API Gateway"]);
        let echo = "Drew three shapes. Robin, point at the gateway.";
        let t = Transcript { utterance: 1, text: echo.into(), is_final: false, t_speech_end: None, t_heard: 0.0, speaking: true };
        let parts = r.split.on_transcript(0.0, &t, r.engine.view(0.0));
        r.parts(0.0, parts);
        for n in 1..=w.len() {
            r.say(8000.0 + n as f64 * 300.0, 1, &format!("{echo} {}", w[..n].join(" ")), false, None);
        }
        assert_eq!(r.orders, ["stop"]);
        assert_eq!(r.talk(), "The queue feeds the workers every single night.");
    }

    #[test]
    fn an_order_begun_while_robin_spoke_still_runs_at_the_end() {
        let mut r = Rig::new(&["API Gateway"]);
        let said = "Robin, point at the gateway.";
        let t = Transcript { utterance: 1, text: said.into(), is_final: false, t_speech_end: None, t_heard: 0.0, speaking: true };
        let parts = r.split.on_transcript(0.0, &t, r.engine.view(0.0));
        r.parts(0.0, parts);
        r.say(600.0, 1, said, false, None);
        r.say(1500.0, 1, said, true, Some(500.0));
        assert_eq!(r.orders, ["ring API Gateway"]);
    }

    #[test]
    fn an_order_given_again_runs_again_when_the_first_was_rewritten() {
        let mut r = Rig::new(&["API Gateway"]);
        r.say(0.0, 1, "It calls orders. Robin, point at the gateway. It is slow", false, None);
        r.say(3000.0, 1, "It calls orders. Robin, pointed at the gateway. It is slow today. Robin, point at the gateway. It is", false, None);
        assert_eq!(r.orders, ["ring API Gateway", "ring API Gateway"]);
    }

    #[test]
    fn talk_held_for_an_order_that_never_came_is_drawn_without_a_final() {
        for said in ["The web app calls the gateway every day. We asked robin about the orders and the queue", "The web app calls the gateway every day. We hope robin highlight comes soon"] {
            for how in ["reconnect", "next", "pause"] {
                let mut r = Rig::new(&[]);
                let at = r.stream(0.0, 1, said, false);
                match how {
                    "reconnect" => r.reconnect(at + 100.0),
                    "next" => r.say(at + 100.0, 2, "", false, None),
                    _ => r.say(at + 100.0, 1, said, false, Some(at)),
                }
                r.wait(at + 9000.0);
                assert_eq!(r.talk(), said, "{how}");
            }
        }
    }

    #[test]
    fn dates_and_numbers_the_final_writes_in_digits_repeat_and_lose_nothing() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "We launch on the twenty third of march", false, Some(0.0));
        r.wait(3000.0);
        r.say(3100.0, 1, "We launch on March 23rd.", true, Some(0.0));
        r.wait(9000.0);
        assert_eq!(r.talk(), "We launch on the twenty third of march");
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin, add a box called one thousand two hundred", false, Some(0.0));
        r.wait(3000.0);
        r.say(3100.0, 1, "Robin, add a box called 1200. Then it goes on.", true, Some(3000.0));
        r.wait(9000.0);
        assert_eq!((r.orders.len(), r.talk()), (1, "Then it goes on.".to_string()));
    }

    #[test]
    fn a_word_or_two_a_final_left_out_take_nothing_from_the_next_utterance() {
        let mut r = Rig::new(&["API Gateway"]);
        r.say(0.0, 1, "Robin, point at the gateway. The orders go out the", false, Some(0.0));
        r.wait(3000.0);
        r.say(3100.0, 1, "Robin, point at the gateway. The orders go out", true, Some(0.0));
        r.say(5000.0, 2, "The queue feeds the workers.", true, Some(4900.0));
        r.wait(12_000.0);
        assert!(r.talk().ends_with("The queue feeds the workers."), "{}", r.talk());
    }
}
