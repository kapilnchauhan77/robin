//! One utterance of the app can hold minutes of talk with orders to Robin in it: the app closes it only on a long
//! pause. The engine and the drawing take an utterance as all talk or one order, so this cuts it while it is said: up to
//! the end of an order is one utterance for them, what follows is the next. Only while drawing, or for an order that
//! starts it. Everything else goes on as it came, except for its number: utterances are numbered anew, from 1, and the
//! numbers never start again.
use super::phrase::{self, is_speaker, is_um};
use super::point::{self, Names};
use super::trigger::{self, DiagramCmd};
use super::{align, ends_open, is_filler};
use crate::apps::normalize;
use crate::attention::{about_person, find_wake};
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
/// At most this many words after a list of shapes still say how: "in red", "with a thick line".
const LIST_MORE: usize = 4;
/// A reason of this many words after an order to point belongs to it.
const PURPOSE_WORDS: usize = 8;
/// The only words such a reason is made of. Any other word may be something to draw.
const WHY: &[&str] = &[
    "for", "so", "that", "the", "a", "an", "all", "everybody", "everyone", "people", "team", "room", "others", "new", "they", "we", "you", "i", "us", "me", "them", "can",
    "could", "see", "sees", "look", "know", "knows", "follow", "it", "this", "where", "is", "are", "second", "moment", "minute", "now", "please", "here", "again", "better", "",
];
/// Talk held back because an order may begin in it goes on after this much quiet.
const HELD_MS: f64 = 1500.0;
/// Quiet after an order that is plainly not complete ("connect the gateway", "add a box") before it runs as it is.
const SLOW_MS: f64 = 4000.0;

/// What the engine knows that decides where an utterance is cut.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub drawing: bool,
    /// The follow-up window is open: pointing needs no wake word.
    pub follow: bool,
    /// The window a bare "Robin." opened: the next sentence is for Robin.
    pub window: bool,
    /// The utterance of which a command already ran, on a pause ("Robin, open Notes").
    pub ran: Option<i64>,
    pub names: Names,
}

/// An utterance for the engine and the drawing. `cut`: it is a piece of one of the app's, which may start less.
/// `goes_on`: the first words of an order that nothing ended (ORDER_WORDS). The next part may belong to it.
pub struct Part {
    pub t: Transcript,
    pub cut: bool,
    pub goes_on: bool,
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
    /// Words that may be an order were held back of the last text.
    holds: bool,
    release: Option<f64>,
    free: bool,
    done: bool,
}

#[derive(Default)]
pub struct Splitter {
    open: Option<Open>,
    number: i64,
    /// A held final consumes its app id even if it is refused.
    held_id: Option<i64>,
    held_end: Option<f64>,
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
    /// Not complete: a pause must be longer to end it.
    slow: bool,
    /// Only its first words: nothing ended it.
    long: bool,
    state: State,
    /// How the engine hears it, when it was said in a way only this file knows: "uh Robin, um stop the drawing".
    say: Option<String>,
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

/// The words of `text` as they are compared, without "um".
fn words_of(text: &str) -> Vec<String> {
    text.split_whitespace().map(normalize).filter(|w| !w.is_empty() && !is_um(w)).collect()
}

/// More must follow: "point at the", "add a box called".
fn unfinished(text: &str) -> bool {
    // "Show me where the gateway is."
    let whole = normalize(text).split_once(" where ").is_some_and(|(_, r)| r.split(' ').count() > 2 && (r.ends_with(" is") || r.ends_with(" are")));
    ends_open(text) && !whole && !normalize(text).ends_with("thank you") || normalize(text).split_whitespace().last().is_some_and(|w| matches!(w, "called" | "named" | "titled" | "labelled" | "labeled" | "saying"))
}

/// `next` begins a new clause after an order to point, or after the topic of a new drawing ("… and then it calls").
fn new_clause(next: &str, then: &str, topic: bool) -> bool {
    match next {
        "so" | "then" | "because" => true,
        "and" => matches!(then, "then" | "it") || is_speaker(then),
        // A topic can go on with these: "a diagram of how this works".
        "which" | "this" | "it" | "now" | "when" => !topic,
        _ => false,
    }
}

/// What an order to Robin about the drawing begins with, also the second one in a sentence ("… and make it red").
const ORDER_VERBS: &[&str] = &[
    "add", "attach", "bold", "call", "center", "change", "circle", "clear", "color", "colour", "connect", "create", "delete", "describe",
    "disconnect", "draw", "enlarge", "erase", "explain", "fill", "group", "hide", "highlight", "insert", "join", "keep", "label", "link", "make",
    "mark", "merge", "move", "name", "paint", "place", "point", "put", "remove", "rename", "replace", "resize", "select", "set", "shade", "shift",
    "show", "shrink", "split", "swap", "switch", "tell", "turn", "underline", "undo", "unhighlight", "unlink", "write", "zoom",
];
/// Words between two orders in one sentence.
const BETWEEN: &[&str] = &["and", "then", "also", "please", "just", "now", "next", "kindly"];

/// `cmd` misses what it needs: "connect the gateway" (to what), "add a box" (which).
fn wants_more(cmd: &str) -> bool {
    let w: Vec<&str> = cmd.split_whitespace().skip_while(|w| matches!(*w, "please" | "can" | "could" | "you" | "now") || BETWEEN.contains(w)).collect();
    let Some((verb, rest)) = w.split_first() else { return false };
    let has = |x: &[&str]| rest.iter().any(|w| x.contains(w));
    match *verb {
        "connect" | "link" | "join" | "attach" => !has(&["to", "with", "and", "into", "together", "them", "both", "these", "those", "all", "everything"]),
        "rename" => !has(&["to", "as", "it"]),
        "add" | "create" | "insert" | "put" | "draw" | "make" => rest.split_last().is_some_and(|(noun, before)| {
            matches!(*noun, "box" | "node" | "shape" | "arrow" | "line" | "circle" | "group" | "step" | "square" | "rectangle")
                && before.iter().all(|w| matches!(*w, "a" | "an" | "another" | "one" | "new" | "the"))
        }),
        _ => false,
    }
}

/// The recogniser put a full stop into an order: "Add a box. Called Payments."
fn adds_to(next: &str) -> bool {
    matches!(normalize(next).split_whitespace().next(), Some("called" | "named" | "titled" | "labelled" | "labeled" | "to" | "with" | "from" | "between"))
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
    Stop(phrase::Stop),
    Point(Vec<usize>),
}

/// `w` is a clear order by itself.
fn clear(w: &[String], kind: Kind, v: &View) -> Option<Clear> {
    let cmd = w.join(" ");
    let cmd = cmd.trim();
    if !v.drawing {
        let known = phrase::start(w);
        let plain = w[phrase::leads(w)..].join(" ");
        let order = known.as_deref().unwrap_or(&plain);
        return match trigger::parse(order) {
            Some(DiagramCmd::Start { topic }) => {
                let full = trigger::is_full_start(order);
                (full || kind == Kind::Named).then_some(Clear::Start { full, topic: topic.is_some() })
            }
            _ => (kind == Kind::Named && trigger::first_order(&plain).is_some()).then_some(Clear::Start { full: false, topic: true }),
        };
    }
    if let Some(s) = phrase::stop(w) {
        return Some(Clear::Stop(s));
    }
    match trigger::parse(cmd) {
        Some(DiagramCmd::Start { topic }) if kind == Kind::Named => {
            return Some(Clear::Start { full: trigger::is_full_start(cmd), topic: topic.is_some() });
        }
        Some(DiagramCmd::Stop) if kind == Kind::Named => return Some(Clear::Stop(phrase::Stop::Plain)),
        _ => {}
    }
    let meant = (kind == Kind::Named).then(|| point::misheard(cmd, &v.names)).flatten();
    let plain = w[phrase::leads(w)..].join(" ");
    point::asked(meant.as_deref().unwrap_or(&plain), &v.names).map(Clear::Point)
}

/// The words begin an order to point at a shape or to stop. Which one, and whether it is one, the next words say.
fn may_begin(w: &[String]) -> bool {
    let first = w.get(phrase::leads(w)).map_or("", String::as_str);
    matches!(first, "point" | "highlight" | "circle" | "select" | "show" | "find" | "where" | "wheres" | "which" | "put" | "draw") || stops(w)
}

/// The words begin with a way to end the drawing.
fn stops(w: &[String]) -> bool {
    (1..=w.len().min(phrase::leads(w) + 7)).any(|k| phrase::stop(&w[..k]).is_some())
        || matches!(w.get(phrase::leads(w)).map(String::as_str), Some("stop" | "end" | "finish"))
}

/// "robin" at `w[p]`, inside a sentence, may be spoken to. Not when it is a person in the sentence ("Dana and Robin
/// finish it", "did Robin stop"), or the words are only quoted ("just say Robin, stop drawing").
fn may_order(text: &str, w: &[(usize, usize)], p: usize, v: &View) -> bool {
    const QUOTES: &[&str] = &[
        "say", "says", "said", "saying", "tell", "tells", "told", "telling", "ask", "asks", "asked", "asking", "shout", "type", "mention",
        "word", "words", "phrase", "command", "sentence",
    ];
    // Words between "say" and the name.
    const QUOTED: &[&str] = &["hey", "ok", "okay", "please", "just", "something", "like", "the", "to", "him", "her", "them", "me", "us", "out", "loud", "simply", "then"];
    // The name after one of these is a part of the sentence.
    const PART: &[&str] = &[
        "did", "does", "do", "is", "are", "was", "has", "had", "have", "having", "will", "would", "can", "could", "should", "might", "may", "must",
        "make", "makes", "made", "let", "lets", "when", "whenever", "if", "unless", "once", "while", "why", "how", "what", "who", "where", "which",
        "that", "whether", "until", "after", "before", "because", "see", "saw", "watch", "hear", "heard", "help",
        "think", "thinks", "hope", "hopes", "wish", "guess", "believe", "maybe", "to", "for", "with", "without", "by", "from",
        "of", "about", "like", "than", "via", "through", "the", "a", "an", "our", "my", "your", "their", "his", "her", "this", "or",
    ];
    let word = |k: usize| normalize(&text[w[k].0..w[k].1]);
    let raw = |k: usize| &text[w[k].0..w[k].1];
    let rest = words_of(&text[w[p].1..]);
    if v.drawing && !rest.is_empty() && !may_begin(&rest) {
        return false;
    }
    // Only a shape that lights up does no harm when it was talk.
    let strict = !v.drawing || stops(&rest);
    let quote = (0..p).rev().map(word).find(|x| !QUOTED.contains(&x.as_str()));
    if quote.is_some_and(|x| QUOTES.contains(&x.as_str())) {
        return false;
    }
    let before = word(p - 1);
    if raw(p - 1).ends_with([',', ';', ':']) {
        return true;
    }
    if before == "and" {
        // "Dana and Robin finish it" against "… every day and robin point at the gateway".
        let person = p < 3 || {
            let x = raw(p - 2);
            x.starts_with(char::is_uppercase) && x.chars().any(char::is_lowercase) || matches!(word(p - 2).as_str(), "he" | "she" | "you" | "me" | "him" | "her" | "i")
        };
        return !person && (!strict || raw(p).ends_with(','));
    }
    !PART.contains(&before.as_str())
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
    /// A second order: the whole sentence is one request.
    One,
}

/// The words of an order: `w` where they are in `text`, `n` as they are compared, the first `skip` before the order
/// itself. "Um" is left out.
struct Said<'a> {
    text: &'a str,
    w: Vec<(usize, usize)>,
    n: Vec<String>,
    skip: usize,
    kind: Kind,
    v: &'a View,
}

impl<'a> Said<'a> {
    fn new(text: &'a str, skip: usize, kind: Kind, v: &'a View) -> Said<'a> {
        let all = spans(text).into_iter().enumerate().map(|(i, x)| (i, x, normalize(&text[x.0..x.1])));
        let (w, n) = all.filter(|(i, _, n)| *i < skip || !is_um(n)).map(|(_, x, n)| (x, n)).unzip();
        Said { text, w, n, skip, kind, v }
    }

    fn word(&self, k: usize) -> &str {
        self.n.get(k).map_or("", String::as_str)
    }

    /// The words of the order, up to the first `k` of all.
    fn cmd(&self, k: usize) -> &[String] {
        &self.n[self.skip.min(k)..k]
    }

    /// The first `k` words as an order.
    fn clear(&self, k: usize) -> Option<Clear> {
        // "The gateway the": the last word belongs to what follows.
        if k <= self.skip || k > self.w.len() || ends_open(self.word(k - 1)) && !(self.word(k - 1) == "on" && self.word(k - 2) == "drawing") {
            return None;
        }
        clear(self.cmd(k), self.kind, self.v)
    }

    /// The words from `k` on name a shape on the board.
    fn names_shape(&self, from: usize) -> bool {
        let said = format!(" {} ", self.n[from.min(self.n.len())..].join(" "));
        self.v.names.shapes.iter().map(|l| normalize(l)).any(|l| l.len() >= 3 && said.contains(&format!(" {l} ")))
    }

    fn comma(&self, k: usize) -> bool {
        self.text[..self.w[k - 1].1].ends_with([',', ';', ':'])
    }

    fn joins(&self, k: usize) -> bool {
        matches!(self.word(k), "in" | "and" | "with" | "as" | "to" | "on" | "or" | "from")
    }

    /// After how many words the order is clear, and what follows it. `over`: the sentence ended and more was said.
    /// `last`: nothing more comes.
    fn end(&self, over: bool, last: bool) -> Option<(usize, Next, Clear)> {
        let n = self.w.len();
        let most = n.min(if self.kind == Kind::Inside { self.skip + INSIDE_WORDS } else { LONG_ORDER });
        let (first, order) = (self.skip + 1..=most).find_map(|k| Some((k, self.clear(k)?)))?;
        match order {
            Clear::Start { .. } => self.start_end(first, most, over || last),
            Clear::Stop(sure) => {
                // "That's it" + "for the drawing".
                let first = (first..=most.min(first + 4)).rev().find(|&k| matches!(self.clear(k), Some(Clear::Stop(_)))).unwrap_or(first);
                let (k, next) = self.stop_end(first, sure, over || last);
                Some((k, next, order))
            }
            Clear::Point(_) => {
                let mut k = self.grow(first);
                // "The job, sorry, the worker": the model sorts it out.
                if matches!(self.word(k), "sorry" | "no" | "actually" | "rather" | "wait") || self.word(k) == "i" && self.word(k + 1) == "mean" {
                    return Some((k, Next::One, order));
                }
                // "Show me where the gateway is".
                if matches!(self.word(k), "is" | "are") && self.cmd(k).iter().skip(1).any(|w| w == "where") {
                    k += 1;
                    return Some((k, if over || last || n >= k + 2 { Next::Other } else { Next::Open }, order));
                }
                let Some(Clear::Point(at)) = self.clear(k) else { return None };
                // "Going to have the gateway" is "point at the gateway" only when nothing goes with it.
                let weak = self.n[self.skip..].join(" ").starts_with("going to have ");
                if weak && k < n && !self.comma(k) && self.word(k) != "and" && !self.clause(k) {
                    return None;
                }
                let (k, next) = self.point_end(k, at.len(), over, last);
                Some((k, next, Clear::Point(at)))
            }
        }
    }

    fn clause(&self, k: usize) -> bool {
        k + 1 < self.w.len() && new_clause(self.word(k), self.word(k + 1), false)
    }

    /// A second order begins at `k`: "and make it red", "then rename it". `None`: not known yet ("and then").
    fn second(&self, k: usize) -> Option<bool> {
        let j = (k..self.w.len()).find(|&j| !BETWEEN.contains(&self.word(j)))?;
        // "And tell me if you can see it" is said to the room.
        if self.word(j) == "tell" {
            if j + 2 >= self.w.len() {
                return None;
            }
            if matches!(self.word(j + 1), "me" | "us") && matches!(self.word(j + 2), "if" | "whether" | "when") {
                return Some(false);
            }
        }
        // "And Mark checks it" is about a person.
        let name = self.text[self.w[j].0..].starts_with(char::is_uppercase);
        Some(!name && ORDER_VERBS.contains(&self.word(j)))
    }

    /// The people talking go on about themselves at `k`: "and we", "so I", "now let's".
    fn speakers(&self, k: usize) -> bool {
        let j = (k..self.w.len()).find(|&j| !matches!(self.word(j), "and" | "so" | "then" | "now")).unwrap_or(k);
        j > k && is_speaker(self.word(j))
    }

    /// A clause can begin at `k`: "the web app calls", "first we", "here is".
    fn opens(&self, k: usize) -> bool {
        const OPENERS: &[&str] = &[
            "the", "a", "an", "it", "its", "this", "these", "those", "here", "heres", "there", "theres", "now", "so", "then", "and", "but", "while",
            "because", "first", "next", "today", "ok", "okay", "when", "if", "our", "my", "each", "every", "he", "she", "they", "what", "let",
        ];
        let w = self.word(k);
        k + 1 < self.w.len() && (is_speaker(w) || OPENERS.contains(&w))
    }

    /// Where words that only close the talk end: "thank you everyone", "that's all for today". `plain`: they are a clause
    /// of their own, whatever comes after.
    fn closing(&self, mut k: usize) -> (usize, bool) {
        const PLAIN: &[&str] = &["thats all", "that is all", "thats it", "that is it", "thats enough", "that will be all", "we are done", "were done", "i am done", "im done"];
        const WORDS: &[&str] = &[
            "thank you very much", "thank you so much", "thanks so much", "thanks a lot", "thank you all", "thanks all", "thank you", "thanks", "everyone",
            "everybody", "guys", "folks", "team", "please", "now", "ok", "okay", "robin", "for now", "for today", "for the day", "here for today", "here",
            "yeah", "yes", "yep", "right", "alright", "bye", "goodbye", "cheers", "great", "perfect", "for a moment", "for a minute", "for a bit",
        ];
        let mut plain = false;
        loop {
            // "Please and thank you".
            let and = (self.word(k) == "and") as usize;
            let says = |p: &&&str| p.split(' ').enumerate().all(|(i, x)| self.word(k + and + i) == x);
            let own = PLAIN.iter().find(says);
            let Some(p) = own.or_else(|| WORDS.iter().find(says).filter(|p| and == 0 || p.starts_with("thank") || p.ends_with("bye"))) else { return (k, plain) };
            plain |= own.is_some() || p.starts_with("thank") || matches!(*p, "bye" | "goodbye" | "cheers");
            k += and + p.split(' ').count();
        }
    }

    /// Where "stop drawing", clear after `first` words, ends. A false stop loses the talk after it, a late one only
    /// waits: whatever is not plainly a break makes the whole sentence one order, judged at its end ("stop drawing so
    /// many boxes"). `ends`: nothing more comes in the sentence.
    fn stop_end(&self, first: usize, sure: phrase::Stop, ends: bool) -> (usize, Next) {
        let n = self.w.len();
        // "Robin stopped drawing" is an order only as a whole.
        let told = (self.skip..first).any(|i| matches!(self.word(i), "stopped" | "stops" | "stopping"));
        if first == n || told {
            return (first, Next::Open);
        }
        // "Stop drawing, I want boxes instead" is about how to draw: that shows only when the clause is known.
        let about = |k: usize| phrase::about_drawing(&self.n[k..]) || self.names_shape(k);
        let next = if ends || n >= first + TALK_WORDS { Next::Other } else { Next::Maybe };
        let plain = sure == phrase::Stop::Plain;
        // "Stop drawing, we have enough". "Finish the diagram, we need the queue in it" is for the model to tell.
        let goes_on = self.speakers(first)
            || plain && n > first + 1 && is_speaker(self.word(first))
            || plain && (matches!(self.word(first), "because" | "since") || self.comma(first) && phrase::clause(&self.n, first));
        if goes_on {
            return (first, if about(first) { Next::Open } else { next });
        }
        let (m, closed) = self.closing(first);
        if m == first {
            return (first, Next::Open);
        }
        let k = (first..=m).rev().find(|&k| matches!(self.clear(k), Some(Clear::Stop(_)))).unwrap_or(first);
        let clause = self.comma(m) || self.speakers(m) || m + 1 < n && is_speaker(self.word(m)) || phrase::clause(&self.n, m);
        let more = m < n && self.second(m) != Some(true) && (closed || clause && !about(m));
        (k, if more || m == n && ends { Next::Other } else if m == n { Next::Maybe } else { Next::Open })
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

    /// Where an order to start a drawing ends. "A diagram slide" is something else, so only words that can not belong to
    /// it end it. `ends`: nothing more comes in the sentence.
    fn start_end(&self, first: usize, most: usize, ends: bool) -> Option<(usize, Next, Clear)> {
        let n = self.w.len();
        let mut found = None;
        for k in first..=most {
            let Some(Clear::Start { full, topic }) = self.clear(k) else { continue };
            let next = if full && k < n { self.after_start(k, topic, ends) } else { Next::Open };
            found = Some((k, next, Clear::Start { full, topic }));
            if next != Next::Open {
                return found;
            }
        }
        // Nobody gives a command this long: it is the explanation.
        let (k, _, order) = found?;
        let long = n >= LONG_ORDER && k < n && matches!(order, Clear::Start { full: true, .. }) && self.word(k - 1) != "it";
        let start = (self.skip..k).any(|i| matches!(self.word(i), "start" | "mode"));
        Some((k, if long && start { Next::Other } else { Next::Open }, order))
    }

    /// What follows a full start phrase of `k` words. `topic`: it names what to draw.
    fn after_start(&self, k: usize, topic: bool, ends: bool) -> Next {
        let n = self.w.len();
        let (next, then) = (self.word(k), self.word(k + 1));
        let more = k + 1 < n;
        if topic {
            return if more && (new_clause(next, then, true) || next == "while" || phrase::clause(&self.n, k)) { Next::Other } else { Next::Open };
        }
        // "Draw along" + "while I explain".
        if matches!(next, "while" | "as") && (n < k + 3 && !ends || (k + 2..=k + 3).any(|j| self.clear(j).is_some())) {
            return Next::Open;
        }
        // "Please", or a topic: the phrase goes on.
        if matches!(self.clear(k + 1), Some(Clear::Start { full: true, .. })) || matches!(next, "of" | "about" | "for" | "on") {
            return Next::Open;
        }
        // "Start drawing the checkout" names what to draw.
        let bare = self.word(k - 1) == "drawing" && matches!(next, "the" | "a" | "an" | "our" | "my" | "this" | "these" | "those" | "each" | "every");
        if self.comma(k) || !bare && self.opens(k) {
            return if more { Next::Other } else { Next::Open };
        }
        match self.closing(k).0 {
            m if m == k => Next::Open,
            m if m < n || ends => Next::Other,
            _ => Next::Maybe,
        }
    }

    /// The end of an order to point at `shapes` shapes that is clear after `k` words.
    fn point_end(&self, k: usize, shapes: usize, over: bool, last: bool) -> (usize, Next) {
        let n = self.w.len();
        let next = self.word(k);
        if k == n {
            return (k, Next::Open);
        }
        match self.second(k) {
            Some(true) => return (k, Next::One),
            None if !over && !last => return (k, Next::Maybe),
            _ => {}
        }
        if self.clause(k) && next != "so" {
            return (k, Next::Other);
        }
        let told = |from: usize| (from..n).filter(|&i| !matches!(self.word(i), "the" | "a" | "an" | "our" | "")).count();
        if next == "and" {
            // "The gateway and the orders database": as many of the words as name other shapes.
            let more = |m: &usize| match self.clear(*m) {
                Some(Clear::Point(at)) => at.len() > shapes && (1..at.len()).all(|i| !at[..i].contains(&at[i])),
                _ => false,
            };
            let list = (k + 2..=n.min(LONG_ORDER)).rev().find(more);
            return match list {
                Some(m) if m == n => (m, Next::Open),
                Some(m) if self.second(m) == Some(true) => (m, Next::One),
                Some(m) if self.comma(m) || self.clause(m) => (m, Next::Other),
                // "… and the orders database in red": known at the end of the sentence.
                Some(m) if self.joins(m) && n <= m + LIST_MORE => (m, if over || last { Next::One } else { Next::Open }),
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
        // "For the new people", "so everybody sees it": why, which belongs to it. "So it calls the ledger" is talk.
        if matches!(next, "for" | "so") && (over || last) {
            let why = n <= k + PURPOSE_WORDS && (k..n).all(|i| WHY.contains(&self.word(i)));
            return (if why { n } else { k }, Next::Other);
        }
        let short = over && n >= k + 2 && !self.joins(k);
        (k, if short || n >= k + TALK_WORDS { Next::Other } else { Next::Open })
    }
}

/// The first order in `text`. `window`: its first sentence is for Robin. `last`: nothing more comes.
fn next_order(text: &str, v: &View, window: bool, last: bool) -> Option<Order> {
    let all = sentences(text);
    all.iter().enumerate().find_map(|(i, &(a, b))| {
        let s = &text[a..b];
        // Most sentences of a long talk do not name Robin: they are passed over without a closer look.
        let has_name = s.as_bytes().windows(5).any(|w| w.eq_ignore_ascii_case(b"robin") || w.eq_ignore_ascii_case(b"robyn"));
        if !has_name && !(window && i == 0) && !v.follow {
            return None;
        }
        let a = a + (s.len() - s.trim_start().len());
        let s = &text[a..b];
        let sp = spans(s);
        let robin = |w: &(usize, usize)| matches!(normalize(&s[w.0..w.1]).as_str(), "robin" | "robyn");
        // Where it starts, and how many of its words come before the order itself.
        let person = v.drawing && about_person(s);
        if find_wake(s).is_some() && !person {
            return order_from(text, &all, i, (Kind::Named, a, sp.iter().position(robin).map_or(0, |p| p + 1)), v, last);
        }
        if window && i == 0 {
            return order_from(text, &all, i, (Kind::Named, a, 0), v, last);
        }
        let inside = |p: usize| {
            // "Um so Robin": the words before the name are no talk.
            let lead = phrase::is_lead(&words_of(&s[..sp[p].0])) && (!v.drawing || may_begin(&words_of(&s[sp[p].1..])));
            let at = if lead { (if v.drawing { Kind::Inside } else { Kind::Named }, a, p + 1) } else { (Kind::Inside, a + sp[p].0, 1) };
            (lead || may_order(s, &sp, p, v)).then(|| order_from(text, &all, i, at, v, last))?
        };
        let named = (1..sp.len()).filter(|&p| robin(&sp[p])).find_map(|p| name_last(text, a, b, &sp, p, v, last).or_else(|| inside(p)));
        named.or_else(|| {
            (v.drawing && v.follow && point::asked(&normalize(s), &v.names).is_some()).then(|| order_from(text, &all, i, (Kind::Unnamed, a, 0), v, last))?
        })
    })
}

/// "Stop drawing, Robin.": the sentence `text[a..b]` is an order that ends with the name, the word `sp[p]`.
fn name_last(text: &str, a: usize, b: usize, sp: &[(usize, usize)], p: usize, v: &View, last: bool) -> Option<Order> {
    let s = &text[a..b];
    let raw = |k: usize| &s[sp[k].0..sp[k].1];
    let rest = words_of(&s[sp[p].1..]);
    let ends = rest.is_empty() || raw(p).ends_with([',', ';', ':']);
    // "For Robin", "Mara and Robin": a part of the sentence. "… robin point at": the name belongs to what follows.
    if phrase::takes(&normalize(raw(p - 1))) && !raw(p - 1).ends_with(',') || !ends && may_begin(&rest) {
        return None;
    }
    // From the start of the sentence, or after a comma: "the team will stop drawing Robin" is for the model to tell.
    let from = (p.saturating_sub(INSIDE_WORDS)..p).filter(|&k| k == 0 || raw(k - 1).ends_with([',', ';', ':']));
    let after = Said::new(&s[sp[p].1..], 0, Kind::Named, v);
    let goes_on = ends || after.closing(0).0 > 0 || after.speakers(0) || after.n.len() > 1 && is_speaker(after.word(0)) || phrase::clause(&words_of(&s[sp[p].0..]), 1);
    let (k, said) = from.into_iter().find_map(|k| {
        let mut w = words_of(&s[sp[k].0..sp[p - 1].1]);
        while w.len() > 2 && matches!(w[w.len() - 1].as_str(), "please" | "now" | "here" | "thanks") {
            w.pop();
        }
        let quoted = k > 0 && words_of(&s[sp[k.saturating_sub(3)].0..sp[k - 1].1]).iter().any(|x| matches!(x.as_str(), "say" | "says" | "said" | "saying" | "tell" | "told"));
        let order = clear(&w, if v.drawing { Kind::Inside } else { Kind::Named }, v).filter(|_| !quoted && w.len() > 1)?;
        let ok = match order {
            Clear::Start { full, .. } => k == 0 && (ends || full && goes_on),
            _ => goes_on,
        };
        ok.then(|| Some((k, in_known_words(&order, &w, v)?)))?
    })?;
    let follows = !rest.is_empty() || !text[b..].trim().is_empty();
    let state = if follows || last { State::Over } else { State::Whole };
    Some(Order { start: a + sp[k].0, end: a + sp[p].1, apart: a + sp[k].0 > 0, inside: false, slow: false, long: false, state, say: Some(said) })
}

/// The order `w` as the engine knows it.
fn in_known_words(order: &Clear, w: &[String], v: &View) -> Option<String> {
    let said = match order {
        Clear::Stop(_) => "stop drawing.".into(),
        Clear::Start { .. } => phrase::start(w).unwrap_or_else(|| w[phrase::leads(w)..].join(" ")),
        Clear::Point(at) => format!("point at the {}", at.iter().map(|&i| v.names.shapes[i].as_str()).collect::<Vec<_>>().join(" and the ")),
    };
    Some(format!("Robin, {said}")).filter(|s| !matches!(order, Clear::Point(at) if point::asked(&normalize(&s[7..]), &v.names).as_ref() != Some(at)))
}

/// The order `said[..k]` in words the engine knows, when it does not know them as they are.
fn known(said: &Said, k: usize, v: &View) -> Option<String> {
    if said.kind == Kind::Unnamed || said.skip == 0 {
        return None;
    }
    let raw = &said.text[..said.w[k - 1].1];
    let heard = find_wake(raw);
    // With what may follow it: "point at the gateway so everybody sees it".
    let (order, w) = (said.skip + 1..=k).rev().find_map(|m| Some((said.clear(m)?, said.cmd(m))))?;
    let same = heard.is_some_and(|h| match &order {
        Clear::Stop(_) => trigger::parse(&h) == Some(DiagramCmd::Stop),
        Clear::Start { .. } => trigger::parse(&h).is_some() || trigger::first_order(&h).is_some(),
        Clear::Point(at) => point::asked(point::misheard(&h, &v.names).as_deref().unwrap_or(&h), &v.names).as_ref() == Some(at),
    });
    if same { None } else { in_known_words(&order, w, v) }
}

/// The order that starts in the sentence `all[i]`, if it is one.
fn order_from(text: &str, all: &[(usize, usize)], i: usize, (kind, start, skip): (Kind, usize, usize), v: &View, last: bool) -> Option<Order> {
    // "Robin." and "Robin, add a box called." go on in the next sentence.
    let mut e = i;
    let goes_on = |e: usize| spans(&text[start..all[e].1]).len() <= skip || unfinished(&text[start..all[e].1]);
    let cmd = |e: usize| spans(&text[start..all[e].1]).get(skip).map_or(String::new(), |w| normalize(&text[start + w.0..all[e].1]));
    while e + 1 < all.len() && (goes_on(e) || v.drawing && wants_more(&cmd(e)) && adds_to(&text[all[e + 1].0..all[e + 1].1])) {
        e += 1;
    }
    let end = all[e].1;
    let said = Said::new(&text[start..end], skip, kind, v);
    let n = said.w.len();
    let follows = text[end..].split_whitespace().count();
    let over = follows >= 2 || last && follows >= 1;
    let newest = e + 1 == all.len();
    let found = said.end(over, last);
    // What names Robin before it is talk about somebody.
    let apart = start > 0 && (kind != Kind::Named || e > i || find_wake(&text[..start]).is_some());
    let slow = v.drawing && wants_more(&cmd(e));
    // Only words that are nothing but the order are said in another way: "stop drawing so many boxes" stays as it is.
    let whole = |k: usize| found.as_ref().is_some_and(|f| f.0 == k && f.1 != Next::One);
    let at = |end: usize, state: State| {
        let k = said.w.iter().take_while(|w| start + w.1 <= end).count();
        let say = if state == State::Growing && !last || k <= skip || !whole(k) { None } else { known(&said, k, v) };
        // Nothing more comes, and the engine would not know the words as they are.
        let state = if last && say.is_some() { State::Over } else { state };
        // "The queue is slow, Robin, uh stop drawing": in other words the order goes alone, so the talk is a part of its own.
        let talk = say.is_some() && skip > 1 && !phrase::is_lead(&said.n[..skip - 1]);
        let start = if talk { start + said.w[skip - 1].0 } else { start };
        Some(Order { start, end, apart: apart || talk, inside: kind == Kind::Inside, slow, long: false, state, say })
    };
    // How it stands when only a pause can end it.
    let open = if goes_on(e) { State::Growing } else { State::Whole };
    match &found {
        Some((k, Next::Other, _)) => return at(start + said.w[k - 1].1, State::Over),
        Some((k, Next::Maybe, _)) => return at(start + said.w[k - 1].1, open),
        None if !v.drawing => return None,
        Some((k, ..)) if !v.drawing && *k < n => return None,
        // It may still become another command: only what is said after it ends it.
        Some((_, _, Clear::Start { full: false, .. })) if !v.drawing => return at(end, if over { State::Over } else { State::Growing }),
        None if kind == Kind::Inside && (last || !newest || n > INSIDE_WORDS) => return None,
        None if kind == Kind::Inside => return at(end, State::Growing),
        // "Robin finish the diagram by Friday": about somebody.
        Some((k, _, Clear::Stop(_))) if kind == Kind::Inside && *k < n => return None,
        Some((k, Next::Open, _)) if kind == Kind::Inside && *k < n => return at(start + said.w[k - 1].1, if over || last { State::Over } else { open }),
        _ => {}
    }
    if !last && newest && n >= LONG_ORDER {
        return at(start + said.w[ORDER_WORDS - 1].1, State::Over).map(|o| Order { long: true, ..o });
    }
    at(end, if over { State::Over } else { open })
}

const HELD_FRESH_MS: f64 = 3000.0;

impl Splitter {
    fn new_number(&mut self) -> i64 {
        self.number += 1;
        self.number
    }

    /// One final from the physical talk key. It shares app ordering with normal speech but never splits.
    pub fn held_final(&mut self, now: f64, after: f64, t: Transcript) -> Option<Part> {
        if !t.is_final || t.utterance <= 0 || self.held_id.is_some_and(|id| t.utterance <= id)
            || self.open.as_ref().is_some_and(|o| t.utterance <= o.id)
        {
            return None;
        }
        self.held_id = Some(t.utterance);
        let end = t.t_speech_end?;
        // Like the echo check, use milliseconds since the Unix epoch. Both timestamps must be current.
        if !(end > after && end <= t.t_heard && t.t_heard <= now && now - end <= HELD_FRESH_MS)
            || self.held_end.is_some_and(|previous| end <= previous)
            || t.speaking || !t.text.chars().any(char::is_alphanumeric)
        {
            return None;
        }
        self.held_end = Some(end);
        self.open = None;
        self.left = None;
        self.resume = None;
        Some(Part { t: Transcript { utterance: self.new_number(), ..t }, cut: false, goes_on: false })
    }

    pub fn on_transcript(&mut self, now: f64, t: &Transcript, view: View) -> Vec<Part> {
        if self.held_id.is_some_and(|id| t.utterance <= id) || self.open.as_ref().is_some_and(|o| t.utterance < o.id) {
            return Vec::new();
        }
        let mut parts = Vec::new();
        if self.open.as_ref().is_none_or(|o| o.id != t.utterance) {
            // The one before got no final. A complete order at its end runs, and what else was held back of it was talk.
            if let Some(mut o) = self.open.take().filter(|o| !o.done) {
                if let Some(order) = self.order(&o).filter(|x| x.state == State::Whole) {
                    self.cut(&mut o, &order, &mut parts);
                }
                let held = Self::free(&mut o);
                let rest = Self::rest(&o).trim();
                if o.view.drawing && !rest.is_empty() {
                    parts.push(Self::ended(&o, rest));
                } else {
                    parts.extend(held);
                }
            }
            // An app that was started again counts from 1 too: only a text with all the words used is the same one.
            let same = |used: &Vec<String>| align::again(&t.text, used, t.is_final) == align::Again::All;
            let resumed = self.resume.take().filter(|r| r.0 == t.utterance && same(&r.1)).map(|r| r.1);
            // Not outside drawing: there every utterance goes on as it came.
            let left = self.left.take().filter(|l| view.drawing && now - l.1 <= AGAIN_MS).map(|l| l.0);
            let number = self.new_number();
            // The end of the one before, sent just now, was the sentence the window was open for.
            self.open = Some(Open {
                id: t.utterance, number, seen: false, cut: false, used: Vec::new(), again: resumed.or(left).unwrap_or_default(), window: view.window && parts.is_empty(),
                speaking: false, spoken: String::new(), ran: Vec::new(), last: t.clone(), changed: now, view: View::default(), due: None,
                held: false, holds: false, release: None, free: false, done: false,
            });
        }
        let Some(mut o) = self.open.take() else { return parts };
        parts.extend(self.hear(now, t, view, &mut o));
        self.open = Some(o);
        parts
    }

    /// The final kept its whole text and has one unambiguous engine number.
    pub fn refining_part(&self, raw: &Transcript, parts: &[Part]) -> bool {
        let ([part], Some(open)) = (parts, &self.open) else { return false };
        raw.is_final && !raw.speaking && open.id == raw.utterance && open.done
            && !open.window && !open.view.window && !open.speaking && open.ran.is_empty()
            && open.view.ran != Some(open.number) && open.used.is_empty()
            && !part.cut && !part.goes_on && part.t.is_final && part.t.utterance == open.number
            && part.t.text == raw.text && part.t.t_heard == raw.t_heard
    }

    fn hear(&mut self, now: f64, t: &Transcript, view: View, o: &mut Open) -> Vec<Part> {
        if o.done {
            // Said after its end: the engine drops it, as it always did.
            return if o.cut { Vec::new() } else { vec![Part { t: Transcript { utterance: o.number, ..t.clone() }, cut: false, goes_on: false }] };
        }
        if t.text != o.last.text {
            o.changed = now;
        }
        let mut parts = Vec::new();
        if view.drawing && view.ran == Some(o.number) && align::words(&t.text).len() > align::words(&o.last.text).len() {
            // A command in it ran on a pause: it ends there, and what is said now is talk.
            parts.push(Part { t: Transcript { utterance: o.number, text: Self::rest(o).trim().to_string(), is_final: true, ..o.last.clone() }, cut: true, goes_on: false });
            (o.used, o.cut, o.seen) = (align::words(&o.last.text), true, false);
            o.number = self.new_number();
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
        let pending = loop {
            let Some(order) = self.order(o) else { break None };
            if order.state != State::Over && !(t.is_final && order.apart) {
                break Some(order);
            }
            let from = Self::rest(o).len();
            self.cut(o, &order, &mut parts);
            // Each pass uses up a word, whatever was said. If one does not ("Robin. Add a box called" at the very end has
            // nothing before it to cut off), the words go on as they are.
            if Self::rest(o).len() >= from {
                break Some(order);
            }
        };
        // What may be an order inside a sentence is not talk until that is known.
        let hold = pending.as_ref().filter(|x| x.apart && !t.is_final && !(o.free && x.state == State::Growing)).map(|x| x.start);
        o.holds = hold.is_some();
        o.held = hold.is_some() && pending.as_ref().is_some_and(|x| x.inside && x.state == State::Growing);
        o.release = t.t_speech_end.filter(|_| o.held).map(|se| (se + HELD_MS).max(o.changed + ORDER_STABLE_MS));
        let quiet = pending.filter(|x| x.state == State::Whole && !t.is_final).map(|x| if x.slow { SLOW_MS } else { ORDER_QUIET_MS });
        o.due = quiet.zip(t.t_speech_end).map(|(q, se)| (se + q).max(o.changed + ORDER_STABLE_MS));
        let rest = Self::rest(o);
        let rest = &rest[..hold.unwrap_or(rest.len())];
        if o.cut || hold.is_some() {
            if !rest.trim().is_empty() || o.seen {
                parts.push(Part { t: Transcript { utterance: o.number, text: rest.trim().to_string(), ..t.clone() }, cut: o.cut, goes_on: false });
                o.seen = true;
            }
        } else {
            parts.push(Part { t: Transcript { utterance: o.number, ..t.clone() }, cut: false, goes_on: false });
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
        Some(Part { t: Transcript { utterance: o.number, text: Self::rest(o).trim().to_string(), ..o.last.clone() }, cut: o.cut, goes_on: false })
    }

    /// An utterance that gets no final ends with `text`, so that words said after a bare "Robin." are not lost.
    fn ended(o: &Open, text: &str) -> Part {
        // Nothing left is not a command that was not understood.
        Part { t: Transcript { utterance: o.number, text: text.to_string(), is_final: !text.is_empty(), ..o.last.clone() }, cut: true, goes_on: false }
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
                parts.push(Part { t: Transcript { utterance: o.number, text: text.trim().to_string(), is_final: true, ..o.last.clone() }, cut: true, goes_on: false });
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
                let own = &rest[if order.apart { order.start } else { 0 }..order.end];
                match &order.say {
                    // The talk before it in the same part goes with it.
                    Some(say) if !order.apart => give(o, &format!("{} {say}", &rest[..order.start])),
                    Some(say) => give(o, say),
                    None => give(o, own),
                }
                if let Some(p) = parts.last_mut() {
                    p.goes_on = order.long;
                }
                o.ran.push(key);
            }
            to = order.end;
            // What the order changed counts for the words after it.
            let said = order.say.as_deref().unwrap_or(said);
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

    /// Words that may be an order to Robin are being said, and wait here until they are whole.
    pub fn holds_order(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.holds && !o.done)
    }

    /// The words before the "the" or "a" that such an order stops on now. Its last word may come out as another one.
    pub fn held_the(&self) -> Option<String> {
        let o = self.open.as_ref().filter(|_| self.holds_order())?;
        let mut w = align::words(&o.last.text);
        w.pop().filter(|x| matches!(x.as_str(), "the" | "a" | "an")).map(|_| w.join(" "))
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
                let text = match &order.say {
                    Some(say) => format!("{} {say}", &Self::rest(&o)[from..order.start]),
                    None => Self::rest(&o)[from..order.end].to_string(),
                };
                let text = text.trim().to_string();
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
    /// utterance only what comes after counts. An order that was not over is heard again, and the talk before it is not.
    pub fn reset(&mut self) -> Vec<Part> {
        self.held_id = None;
        self.held_end = None;
        self.left = None;
        let Some(mut o) = self.open.take() else { return Vec::new() };
        let held = Self::free(&mut o);
        let order = self.order(&o).filter(|_| held.is_none());
        let rest = Self::rest(&o);
        let kept = match &order {
            Some(x) => x.start + talk_before(&rest[x.start..]),
            None => rest.len(),
        };
        self.resume = ((o.view.drawing || !o.used.is_empty()) && !o.done).then(|| {
            let mut used = o.used.clone();
            used.extend(align::words(&rest[..kept]));
            (o.id, used)
        });
        if !o.view.drawing || o.done {
            return held.into_iter().collect();
        }
        // It ends here for the drawing, with the words that do not come again.
        let text = rest[..kept].trim();
        if text.is_empty() && !o.seen { Vec::new() } else { vec![Self::ended(&o, text)] }
    }
}

/// How much of `order` is talk before the first "robin" in it.
fn talk_before(order: &str) -> usize {
    let name = spans(order).into_iter().find(|w| matches!(normalize(&order[w.0..w.1]).as_str(), "robin" | "robyn"));
    name.map(|w| w.0).filter(|&at| !is_filler(&order[..at])).unwrap_or(0)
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
        /// The talk that may hold a request.
        maybe: Vec<String>,
        /// All that was handed to the model.
        all: Vec<Piece>,
        /// How many words of it are new, by the tracker's own count.
        sent: usize,
        /// How often the person was asked for the name of what to remove.
        asked: usize,
        outs: Vec<Out>,
        /// The most parts that came of one text.
        most: usize,
    }

    impl Rig {
        fn new(shapes: &[&str]) -> Rig {
            let engine = Engine::new(AppIndex::from_entries(vec![
                AppEntry::new("/System/Applications/Notes.app".into(), Some("com.apple.Notes")),
            ]));
            let names = Names { shapes: shapes.iter().map(|s| s.to_string()).collect(), others: vec![] };
            Rig { split: Splitter::default(), engine, tracker: Tracker::new(), names, drawing: true, talk: vec![], orders: vec![], maybe: vec![], all: vec![], sent: 0, asked: 0, outs: vec![], most: 0 }
        }

        fn pieces(&mut self, p: Vec<Piece>) {
            // Words that a piece repeats, because the name came after them, are not talk again.
            let words: usize = p.iter().filter(|p| !p.request).map(|p| p.words).sum();
            let mut again = words.saturating_sub(self.tracker.sent_words - std::mem::replace(&mut self.sent, self.tracker.sent_words));
            for mut p in p {
                if p.no_name {
                    self.asked += 1;
                    continue;
                }
                self.all.push(p.clone());
                if p.maybe {
                    self.maybe.push(p.text.clone());
                }
                if p.note.is_some() {
                    p.text = p.text.split_whitespace().skip(std::mem::take(&mut again)).collect::<Vec<_>>().join(" ");
                }
                if p.request { self.orders.push(p.text) } else { self.talk.push(p.text) }
            }
        }

        fn parts(&mut self, now: f64, parts: Vec<Part>) {
            self.most = self.most.max(parts.len());
            for p in parts {
                self.engine.set_drawing(self.drawing);
                self.engine.set_board(&self.names);
                let (outs, heard) = self.engine.hear(now, &p);
                if let (Some((t, robin)), true) = (heard, self.drawing) {
                    let pieces = self.tracker.on_transcript(now, &t, robin);
                    self.pieces(pieces);
                    if p.goes_on {
                        self.tracker.order_goes_on(now);
                    }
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
                                let p = self.tracker.request(text, speech_end.or(Some(now)));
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
            if let Some(before) = self.split.held_the() {
                self.tracker.on_held_the(self.split.open.as_ref().unwrap().changed, before);
            }
            self.wait(now);
            self.engine.set_drawing(self.drawing);
            self.engine.set_board(&self.names);
            let t = Transcript { utterance: u, text: text.into(), is_final: fin, t_speech_end: se, t_heard: now, speaking: false, lang: None };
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
    fn an_order_held_back_behind_talk_is_known_while_it_is_said() {
        let mut r = Rig::new(&["Mail"]);
        r.say(0.0, 1, "And Dana sends the mail.", false, None);
        assert!(!r.split.holds_order(), "talk alone holds nothing");
        r.say(1000.0, 1, "And Dana sends the mail. Robin. Add a", false, None);
        assert!(r.split.holds_order());
        r.say(2000.0, 1, "And Dana sends the mail. Robin. Add a cache.", true, Some(1900.0));
        assert!(!r.split.holds_order());
        assert_eq!(r.orders, ["add a cache"]);
    }

    #[test]
    fn a_held_removal_that_stopped_on_the_does_not_become_remove_them() {
        let run = |last: &str, at: f64| {
            let mut r = Rig::new(&["Payments", "Orders"]);
            r.say(0.0, 1, "Payments calls Orders.", false, None);
            r.say(1000.0, 1, "Payments calls Orders. Robin. Remove the", false, Some(950.0));
            r.say(1400.0, 1, &format!("Payments calls Orders. Robin. {last}"), true, Some(950.0));
            r.wait(at);
            (r.orders, r.asked)
        };
        assert_eq!(run("Remove them.", 2400.0), (vec![], 0), "it waits for the word that was cut");
        assert_eq!(run("Remove them.", 20_000.0), (vec![], 1));
        assert_eq!(run("Remove the cache.", 2400.0), (vec!["remove the cache".to_string()], 0));
        // The app connects again, and the order is said once more in one go: nothing was cut from it.
        let mut r = Rig::new(&["Payments", "Orders"]);
        r.say(0.0, 1, "Payments calls Orders. Robin. Remove the", false, Some(950.0));
        r.wait(1000.0);
        let before = r.split.held_the().expect("held");
        r.tracker.on_held_the(1000.0, before);
        r.reconnect(1500.0);
        r.say(4000.0, 1, "Robin, remove them.", true, Some(3900.0));
        r.wait(20_000.0);
        assert_eq!(r.orders, ["remove them"]);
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
            let t = Transcript { utterance: u, text: said.into(), is_final: true, t_speech_end: Some(0.0), t_heard: 0.0, speaking: false, lang: None };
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
                    want.extend(alone.on_transcript(at, &Transcript { utterance: 1, text: text.clone(), is_final: fin, t_speech_end: se, t_heard: at, speaking: false, lang: None }));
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
        r.stream(0.0, 1, "that is all we need robin stop drawing and now we go to the budget", true);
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
        let t = Transcript { utterance: 1, text: echo.into(), is_final: false, t_speech_end: None, t_heard: 2600.0, speaking: true, lang: None };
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
        let t = Transcript { utterance: 1, text: echo.into(), is_final: false, t_speech_end: None, t_heard: 0.0, speaking: true, lang: None };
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
        let t = Transcript { utterance: 1, text: said.into(), is_final: false, t_speech_end: None, t_heard: 0.0, speaking: true, lang: None };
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

    /// What came of one streamed utterance: the orders carried out, and the talk drawn.
    fn heard(drawing: bool, said: &str) -> Rig {
        let mut r = Rig::new(&["Payment Gateway", "Orders Database", "Audit Log"]);
        r.drawing = drawing;
        r.stream(0.0, 1, said, true);
        r
    }

    fn said_again(r: &Rig) -> bool {
        r.outs.iter().any(|o| matches!(o, Out::Send(Outgoing::Card { text, .. }) if text == crate::engine::SAY_AGAIN))
    }

    /// Many ways to say it, one partial for every word. `|` is where an order ends and the talk goes on, `^` where it
    /// begins when that is not at the name. `Model`: talk that goes on marked as maybe a request. `Told`: so do the words to Robin alone.
    #[test]
    fn varied_sentences_do_what_was_meant() {
        enum Want { Stops, Starts, Rings, Asks, Told, Model, Talk, Nothing }
        use Want::*;
        let table: &[(bool, Want, &str)] = &[
            // The drawing ends.
            (true, Stops, "The queue feeds the workers. Robin, stop drawing.| Next is the hiring plan for spring."),
            (true, Stops, "Robin, stop drawing| and let's look at the hiring plan."),
            (true, Stops, "Robin, finish the diagram| so we can move on to hiring."),
            (true, Stops, "Robin, end the diagram| then I'll share my screen with you."),
            (true, Stops, "robin stop drawing| now we talk about hiring for a while"),
            (true, Stops, "Robin, stop drawing,| that's all for today."),
            (true, Stops, "Robin, stop drawing| thanks everybody the hiring plan is next"),
            (true, Stops, "Robin, please stop drawing now,| thank you so much. Next is hiring."),
            (true, Stops, "Robin, close the diagram| we are done with this part. Next is hiring."),
            (true, Stops, "Robin, stop drawing,| we have all we need for now."),
            (true, Stops, "the queue feeds the workers robin stop drawing| and then we go to lunch"),
            (true, Stops, "The queue feeds the workers, Robin, stop drawing.| Next is hiring this spring."),
            (true, Stops, "the queue feeds the workers robin stop drawing"),
            // It does not: a request about the drawing.
            (true, Asks, "Robin, stop drawing such tiny boxes.| The queue feeds the workers."),
            (true, Asks, "Robin, stop drawing every word I say.| The queue feeds the workers."),
            (true, Asks, "Robin, stop drawing so many lines across the page.| The queue feeds the workers."),
            (true, Asks, "Robin, stop drawing while Mara asks her question.| The queue feeds the workers."),
            (true, Asks, "Robin, finish the diagram with a box for shipping and one for returns.| The queue feeds the workers."),
            (true, Asks, "Robin, finish the diagram and connect shipping to returns.| The queue feeds the workers."),
            (true, Asks, "Robin, end the diagram with a node called Done.| The queue feeds the workers."),
            (true, Asks, "Robin, stop drawing and naming every tiny step we mention here."),
            (true, Asks, "Robin, we're done with the diagram for sign up, now draw the refund part."),
            // It does not: talk about Robin, or about somebody of that name.
            (true, Talk, "When you finish just say Robin stop drawing and the file is saved for you."),
            (true, Talk, "The magic words are robin stop drawing and that is all there is to it."),
            (true, Talk, "Mara and Robin finish the diagram by Tuesday. The queue feeds the workers."),
            (true, Talk, "Yesterday Mara and Robin stop drawing at noon. The queue feeds the workers."),
            (true, Talk, "You can tell Robin stop drawing at any time. The queue feeds the workers."),
            (true, Talk, "People say okay robin highlight the audit log and it lights up for them."),
            (true, Talk, "We gave it to Robin. The queue feeds the workers."),
            (true, Talk, "This works with Robin end to end. The queue feeds the workers."),
            // A drawing starts, and the rest is talk.
            (false, Starts, "robin start a diagram| and the shop sends orders to the queue and the queue feeds the workers and every night a job counts them"),
            (false, Starts, "Robin, start a diagram| so the shop sends orders to the queue."),
            (false, Starts, "robin start a diagram| the shop sends orders to the queue every night"),
            (false, Starts, "Robin, make a diagram,| first the shop sends orders to the queue."),
            (false, Starts, "robin make a diagram here| the shop sends orders to the queue"),
            (false, Starts, "Robin, start drawing| and customers place orders in the shop."),
            (false, Starts, "robin drawing mode| it all begins with the shop and the queue"),
            (false, Starts, "Robin, can you start a diagram please,| I want to show you the shop."),
            (false, Starts, "Robin, start a new diagram.| Customers place orders in the shop."),
            // None starts: another command.
            (false, Nothing, "Robin, make a diagram slide for the board review. It is on Tuesday."),
            (false, Nothing, "Robin, start the diagram export and mail it to Mara when it is done."),
            (false, Nothing, "Robin, make a diagram template in Pages. Mara needs it on Tuesday."),
            (false, Nothing, "Robin, start diagram converter and open the last file in it please."),
            (false, Nothing, "Mara said Robin start a diagram and everybody laughed at that."),
            // A shape lights up, and the talk goes on.
            (true, Rings, "robin point at the payment gateway| every card goes through it before anything else happens"),
            (true, Rings, "Robin, show me the payment gateway| and every card goes through it."),
            (true, Rings, "so it is charged there robin highlight the payment gateway| and then it comes back"),
            (true, Rings, "It is charged there every night and robin point at the payment gateway.| It is slow today."),
            (true, Rings, "Robin, just point at the payment gateway.| It is slow today."),
            (true, Rings, "Robin going to have the payment gateway.| It is slow today."),
            (true, Rings, "Robin going to the payment gateway| and every card goes through it."),
            // One request, however long.
            (true, Asks, "Robin, highlight the payment gateway and paint it green.| It is slow today."),
            (true, Asks, "Robin, highlight the payment gateway and then move it to the top.| It is slow today."),
            (true, Asks, "Robin, highlight the payment gateway, then connect it to the audit log.| It is slow today."),
            (true, Asks, "Robin, highlight the payment gateway and the audit log in blue.| It is slow today."),
            (true, Asks, "Robin, highlight the payment gateway and explain what it does.| It is slow today."),
            (true, Asks, "Robin, point at the payment gateway and also rename it to Cards.| It is slow today."),
            (true, Asks, "Robin, also add a box for shipping.| It is slow today."),
            (true, Asks, "Robin, next connect the shop to shipping.| It is slow today."),
            (true, Asks, "Robin, kindly remove the audit log.| It is slow today."),
            (true, Asks, "Robin, there should be an arrow from the shop to shipping.| It is slow today."),
            (true, Asks, "Robin, we also need a node called Shipping.| It is slow today."),
            // Politeness and fillers before a stop, and a goodbye, a reason or the name after it.
            (true, Stops, "The queue feeds the workers. ^uh Robin, um stop the drawing.| Next is hiring."),
            (true, Stops, "^okay so robin please stop the diagram"),
            (true, Stops, "^Robin, I think we are done with the drawing,| yeah. Next is hiring."),
            (true, Stops, "^robin alright that's enough you can end the diagram now"),
            (true, Stops, "^Robin, would you kindly finish the diagram| and thanks to everyone who came."),
            (true, Stops, "^robin stop drawing| i will send the picture around tonight"),
            (true, Stops, "^Robin, stop drawing| because we are out of time for today."),
            (true, Stops, "^robin we're done with the diagram| we'll go on after the break"),
            (true, Asks, "Robin, finish the diagram, we will pick it up again on Monday."),
            (true, Stops, "the queue feeds the workers ^robin we are done drawing| thanks a lot everyone"),
            (true, Stops, "^Robin, you should stop drawing now.| Bye everybody, see you soon."),
            (true, Stops, "^Please stop the diagram, Robin.| Next is hiring."),
            (true, Model, "the queue feeds the workers stop drawing robin thank you"),
            (true, Stops, "^I think we're done with the diagram, Robin.| Next is hiring."),
            (true, Stops, "^Robin, that's it for the drawing.| Next is hiring."),
            // Near it, but not over.
            (true, Asks, "Robin, um stop drawing the arrows twice.| The queue feeds the workers."),
            (true, Asks, "Robin, please stop drawing, I want boxes instead of circles.| The queue feeds the workers."),
            (true, Asks, "Robin, finish the diagram, we need the refunds in it.| The queue feeds the workers."),
            (true, Asks, "robin stop drawing because the arrows point the wrong way"),
            (true, Talk, "I hope we never stop drawing, Robin is good at it. The queue feeds the workers."),
            (true, Talk, "so mara asked when we stop drawing robin and nobody knew the answer"),
            (true, Stops, "^Robin, switch the drawing off.| Next is hiring."),
            (true, Stops, "^End the diagram please, Robin,| we need the room."),
            (true, Stops, "^Robin, that's enough drawing.| Next is hiring."),
            // For the model to tell: an order in the middle of talk, or talk about somebody.
            (true, Model, "the shop takes the card first robin paint the audit log red and the queue is full by noon"),
            (true, Model, "and then there is the refund part robin add a box called refunds and then the shop sends the money back"),
            (true, Model, "The shop takes the card first Robin remove the audit log. It is slow today."),
            (true, Model, "I guess that will do for the picture, Robin, we have what we need."),
            (true, Asks, "^Connect the shop to the audit log, Robin. It is slow today."),
            (true, Model, "mara said robin add the numbers up and send them to me"),
            (true, Model, "yesterday mara and robin draw on the wall all day and it looks good"),
            (true, Model, "We asked Robin to rename the audit log. The queue feeds the workers."),
            (true, Model, "then robin put the kettle on and we all had tea"),
            (true, Asks, "robin rename the audit log to history the workers read it at night"),
            // The name last.
            (true, Rings, "^Highlight the payment gateway, Robin.| It is slow today."),
            (true, Rings, "^point at the payment gateway robin| it is slow today and nobody knows why"),
            (false, Starts, "^Start drawing, Robin.| The shop sends orders to the queue."),
            (false, Starts, "^please make a diagram robin| the shop sends orders to the queue"),
            (true, Asks, "^Add a box for Robin. The queue feeds the workers."),
            (true, Talk, "We should point at the problem with Robin. The queue feeds the workers."),
            // A start that goes straight on with the talk.
            (false, Starts, "^okay so robin can you make a diagram for us| the shop sends orders to the queue"),
            (false, Starts, "^Robin, please create a flowchart for this.| The shop sends orders to the queue."),
            (false, Starts, "^robin let's do a diagram| we have a shop and a queue and some workers"),
            (false, Starts, "^um robin draw one diagram| there are three shops and they share a queue"),
            (false, Starts, "^Robin, create a new diagram,| orders come in all day and the queue holds them."),
            (false, Nothing, "Robin, create a diagram export for Mara. She needs it on Tuesday."),
            (false, Nothing, "Mara and Robin make a diagram every Friday. It takes them an hour."),
            (false, Starts, "^Robin, could you maybe sketch us a small picture of the checkout.| The shop sends orders to the queue."),
            (false, Starts, "^robin we need a system diagram here"),
            (false, Starts, "^Robin, let's get a flowchart going.| The shop sends orders to the queue."),
            (false, Starts, "^Sketch the refund flow for us, Robin.| The shop sends orders to the queue."),
            (false, Nothing, "Robin, put a picture of the team on the last slide. It is for Tuesday."),
            (false, Nothing, "Robin, make a drawing file for Mara in the shared folder. She needs it."),
            (false, Nothing, "Robin, do not start a diagram yet. We wait for Mara."),
            (false, Nothing, "Did you make a diagram yesterday, Robin? Mara asked for it."),
            (false, Nothing, "We need to talk about the drawing with Robin. It is late."),
            (false, Starts, "^Robin, it's time to draw.| We have three regions."),
            (false, Starts, "^robin we're ready to start the diagram| we have three regions"),
            (false, Starts, "^Robin, pull up a blank canvas.| We have three regions."),
            (false, Starts, "^Robin, switch the drawing on please.| We have three regions."),
            (false, Starts, "^Robin, would you mind drawing this?| We have three regions."),
            (false, Starts, "^robin i need you to draw along while i explain| we have three regions"),
            (false, Starts, "^We want a diagram of this, Robin.| We have three regions."),
            (false, Starts, "^Robin, turn this into a flowchart.| We have three regions."),
            (false, Nothing, "Robin, get the diagram from Mara. She has it."),
            (false, Nothing, "Robin, open the drawing from Tuesday. Mara wants to see it."),
            (false, Nothing, "Robin, get a picture of the lunch menu. Mara is hungry."),
            (false, Nothing, "Robin, make the diagram bigger. Mara can not read it."),
            // Somebody called Robin.
            (true, Model, "Robin is on holiday until Monday. The queue feeds the workers."),
            (true, Model, "robin will add the numbers later and the queue feeds the workers"),
            (true, Model, "Robin from support reads the audit log every morning. The queue feeds the workers."),
            (true, Model, "Robin has a better picture of the shop than me. The queue feeds the workers."),
            (true, Model, "robin owns the audit log and mara owns the queue"),
            (true, Asks, "Robin, is the shop on the left?| It is slow today."),
            // A shape, with a filler in its name, or a word to the room after it.
            (true, Rings, "^Robin, highlight the um payment gateway.| It is slow today."),
            (true, Rings, "^robin point to the payment gateway| and tell me if that is the slow one"),
            (true, Rings, "It is charged there. ^Robin, show us where the payment gateway is.| It is slow today."),
            (true, Rings, "^so robin uh point at the uh payment gateway| this is where the card is charged"),
            (true, Asks, "Robin, highlight the payment gateway and tell us what it does.| It is slow today."),
            (true, Rings, "^Robin, put a ring around the audit log.| It is slow today."),
            (true, Rings, "^Robin, highlight the gateway so everybody can see it.| It is slow today."),
            (true, Rings, "^robin which one is the audit log| because we talked about it before"),
            // Only a plain reason belongs to the order. Anything else after "so" or "for" is there to be drawn.
            (true, Rings, "^Robin, highlight the payment gateway for the new people.| It is slow today."),
            (true, Rings, "^Robin, highlight the payment gateway| so it calls the ledger. Then the ledger mails the auditors."),
            (true, Rings, "^Robin, highlight the payment gateway| so the ledger is slow."),
            (true, Rings, "^robin point at the payment gateway| for money goes there first"),
            // Nothing Robin knows, with more talk after it: the model places it, as it does when nothing follows.
            (true, Asks, "The web app is slow. ^Robin, we're missing a cache.| Then a worker sends the mail."),
            (true, Asks, "Robin, there's also a message broker in between.| It takes the events first."),
            (true, Asks, "Robin, start with the mobile client.| It is slow today."),
            (true, Asks, "Robin, that's wrong.| It is slow today."),
            (true, Told, "Robin, thanks, the warehouse then sends the parcel to the courier.| The courier scans it."),
            (true, Told, "Robin, never mind, the warehouse then sends the parcel to the courier.| The courier scans it."),
            (true, Asks, "Robin, point at the audit log, sorry, the payment gateway.| It is slow today."),
            // Not the exact name of a shape.
            (true, Talk, "We are going to have the payment gateway checked. It is slow today."),
        ];
        let mut wrong = vec![];
        for (drawing, want, line) in table {
            let said = line.replace(['|', '^'], "");
            let r = heard(*drawing, &said);
            let (order, rest) = line.split_once('|').unwrap_or((line, ""));
            // What comes before "Robin" in it is talk too.
            let before = order.to_lowercase().rfind("robin").filter(|_| matches!(want, Stops | Rings | Asks)).map_or("", |p| order[..p].trim());
            let (before, order) = order.split_once('^').map_or((before, order), |(a, b)| (a.trim(), b));
            let talk = |rest: &str| format!("{before} {}", rest.trim()).trim().to_string();
            let orders: Vec<&str> = r.orders.iter().map(String::as_str).collect();
            let ok = match want {
                Stops => orders == ["stop"] && r.talk() == talk(""),
                Starts => orders.first().is_some_and(|o| o.starts_with("start")) && r.talk() == rest.trim() && r.drawing,
                Rings => matches!(orders[..], [o] if o.strip_prefix("ring ").is_some_and(|l| normalize(order).contains(normalize(l).split(' ').next_back().unwrap()))) && r.talk() == talk(rest),
                Asks => {
                    let whole = normalize(order);
                    orders == [whole.trim_start_matches("robin ")] && r.talk() == talk(rest) && r.drawing
                }
                Told => {
                    let whole = normalize(order);
                    let told = whole.trim_start_matches("robin ");
                    orders.is_empty() && r.maybe == [told] && r.talk() == format!("{told} {}", rest.trim())
                }
                Model => orders.is_empty() && r.talk() == said && r.maybe.iter().any(|m| normalize(m).contains("robin")),
                Talk => orders.is_empty() && r.talk() == said,
                Nothing => {
                    let mut alone = Rig::off().engine;
                    let t = Transcript { utterance: 1, text: said.clone(), is_final: true, t_speech_end: Some(0.0), t_heard: 0.0, speaking: false, lang: None };
                    let tasks = |o: &[Out]| o.iter().filter(|o| matches!(o, Out::Hands(_) | Out::Look(crate::look::Hook::Ask { question: Some(_), .. }))).count();
                    orders.is_empty() && !r.drawing && tasks(&r.outs) == tasks(&alone.on_transcript(0.0, &t))
                }
            };
            let quiet = !said_again(&r) && (matches!(want, Nothing) || r.effects().is_empty());
            if !ok || !quiet {
                wrong.push(format!("{said}\n    orders {orders:?} talk {:?} drawing {} card {}", r.talk(), r.drawing, said_again(&r)));
            }
        }
        assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), table.len(), wrong.join("\n"));
    }

    #[test]
    fn a_word_about_what_to_draw_does_not_end_the_drawing() {
        for said in [
            "Robin, stop drawing so many boxes.", "Robin, stop drawing this part.", "Robin, stop drawing when I am only talking.",
            "Robin, stop drawing and labelling every small thing.", "Robin, stop drawing arrows between every single box on the board.",
            "Robin, finish the diagram by adding a box for refunds and retries.", "Robin, finish the diagram and add the ledger to it.",
            "Robin, we're done with the board for the login part, now draw the payments part.", "Robin, close the board meeting notes tab in the browser please.",
        ] {
            let r = heard(true, &format!("{said} The queue feeds the workers."));
            assert!(r.drawing, "{said}");
            assert_eq!((r.orders.len(), r.talk().as_str(), said_again(&r)), (1, "The queue feeds the workers.", false), "{said}: {:?}", r.orders);
        }
    }

    #[test]
    fn words_to_robin_are_kept_however_they_arrive() {
        for (said, order, thanks) in [
            ("Robin, we're missing a cache.", "were missing a cache", false), ("Robin, thanks, a courier brings the parcel.", "thanks a courier brings the parcel", true),
        ] {
            // All at once, and with a pause before the talk goes on.
            let whole = format!("{said} Then a worker sends the mail.");
            for pause in [false, true] {
                let mut r = Rig::new(&[]);
                if pause {
                    r.say(0.0, 1, said, false, Some(0.0));
                    r.wait(2500.0);
                }
                r.say(3000.0, 1, &whole, true, Some(2900.0));
                r.wait(12_000.0);
                let handed: Vec<_> = r.all.iter().map(|p| (p.text.as_str(), p.request, p.maybe)).collect();
                assert_eq!((handed, said_again(&r)), (vec![(order, !thanks, thanks), ("Then a worker sends the mail.", false, false)], false), "{said} {pause}");
            }
        }
        // A thank-you alone asks nothing, and what opens or answers something still does not run in the middle of talk.
        let r = heard(true, "Robin, thanks for the help. Then a worker sends the mail.");
        assert_eq!((r.orders.len(), r.talk().as_str()), (0, "Then a worker sends the mail."));
        for said in [
            "Robin, open Notes.", "Robin, never mind, restart.", "Robin, please restart.",
        ] {
            let r = heard(true, &format!("{said} Then a worker sends the mail."));
            assert_eq!((r.orders.len(), r.effects().len(), said_again(&r)), (0, 0, true), "{said}");
        }
    }

    #[test]
    fn what_may_be_a_command_goes_to_the_model_and_an_approval_does_not() {
        for said in [
            "Robin, email goes to the worker.", "Robin, message queue feeds the worker.", "Robin, save the order to the database.", "Robin, open orders go to the ledger.",
            "Robin, email the summary to the team.", "Robin, just open Slack.", "Robin, close Slack.",
        ] {
            let r = heard(true, &format!("{said} Then a worker sends the mail."));
            assert_eq!((r.orders.len(), r.effects().len(), said_again(&r)), (1, 0, false), "{said}: {:?}", r.orders);
        }
        for (waits, orders) in [(true, 0), (false, 1)] {
            let mut r = Rig::new(&[]);
            if waits {
                r.engine.set_hands(0.0, crate::hands::Mode::Waiting);
            }
            r.say(0.0, 1, "Robin, yes, send it now. Then a worker sends the mail.", true, Some(0.0));
            r.wait(12_000.0);
            assert_eq!((r.orders.len(), said_again(&r)), (orders, waits), "{waits}: {:?}", r.orders);
        }
        // A task's question waits: nothing goes to the drawing, and an order after a thank-you is not dropped in silence.
        for (said, card) in [("Robin, thanks, send the report to Dana.", true), ("Robin, never mind, message Dana that we are late.", true), ("Robin, thanks.", false)] {
            let mut r = Rig::new(&[]);
            r.engine.set_hands(0.0, crate::hands::Mode::Asking);
            r.say(0.0, 1, &format!("{said} Then a worker sends the mail."), true, Some(0.0));
            r.wait(12_000.0);
            assert_eq!((r.orders.len(), said_again(&r)), (0, card), "{said}: {:?}", r.orders);
        }
    }

    #[test]
    fn an_order_with_a_pause_in_it_reaches_the_model_whole() {
        for (first, rest, order) in [
            ("The gateway is slow, Robin, remove the", "cache.", "remove the cache"), ("The gateway is slow, Robin, add a box called", "Refunds.", "add a box called refunds"),
            ("The gateway is slow, Robin, please", "delete the ledger.", "please delete the ledger"),
            ("The gateway is slow, Robin, undo", "the last change.", "undo the last change"),
        ] {
            let mut r = Rig::new(&[]);
            r.say(0.0, 1, first, false, Some(0.0));
            r.wait(2500.0);
            r.say(3000.0, 1, &format!("{first} {rest}"), true, Some(2900.0));
            r.wait(12_000.0);
            assert_eq!(r.all.iter().filter(|p| p.request).map(|p| p.text.as_str()).collect::<Vec<_>>(), [order], "{first} | {rest}: {:?}", r.all);
        }
        // Two orders, and the pause is in the second one: both go once, each in one piece.
        let mut r = Rig::new(&[]);
        let first = "The gateway is slow, Robin, undo that. Add a";
        r.say(0.0, 1, first, false, Some(0.0));
        r.wait(2500.0);
        r.say(3000.0, 1, &format!("{first} cache."), true, Some(2900.0));
        r.wait(12_000.0);
        let undo = r.all.iter().filter(|p| normalize(&p.text).contains("undo that")).count();
        assert_eq!((undo, r.all.last().map(|p| (p.text.as_str(), p.request || p.maybe))), (1, Some(("undo that add a cache", true))), "{:?}", r.all);
    }

    #[test]
    fn an_order_cut_short_by_a_pause_waits_for_its_end() {
        // The name is in the middle of a sentence, and no rule knows the order: it goes as one marked piece.
        for (first, rest) in [
            ("The gateway is slow, Robin, connect Payments to", "Orders."), ("The gateway is slow, Robin, connect the gateway", "to the ledger."), ("The gateway is slow, Robin, link", "Orders and Payments."),
            ("The gateway is slow, Robin, draw", "a cache."), ("The gateway is slow, Robin, put", "a cache before it."), ("The gateway is slow, Robin, we need a", "cache."),
        ] {
            let mut r = Rig::new(&[]);
            r.say(0.0, 1, first, false, Some(0.0));
            r.wait(2500.0);
            r.say(3000.0, 1, &format!("{first} {rest}"), true, Some(2900.0));
            r.wait(12_000.0);
            let order = normalize(&format!("{first} {rest}")).split_once("robin ").unwrap().1.to_string();
            let whole = r.all.iter().filter(|p| (p.request || p.maybe) && normalize(&p.text).ends_with(&order)).count();
            assert_eq!((whole, r.talk().matches("gateway is slow").count()), (1, 1), "{first} | {rest}: {:?}", r.all);
        }
        // Nothing follows: it goes after all.
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "The gateway is slow, Robin, connect Payments to", false, Some(0.0));
        r.wait(12_000.0);
        assert!(r.maybe.iter().any(|m| m.contains("connect Payments to")), "{:?}", r.all);
    }

    #[test]
    fn an_order_that_must_not_run_twice_is_not_sent_again() {
        for (first, rest) in [("undo that", "because it was wrong"), ("add another box", "next to the queue"), ("undo the last change", "so we see the old one")] {
            let mut r = Rig::new(&[]);
            let first = format!("The gateway is slow, Robin, {first}");
            r.say(0.0, 1, &first, false, Some(0.0));
            r.wait(3500.0);
            r.say(4000.0, 1, &format!("{first} {rest} then a worker sends the mail."), true, Some(3900.0));
            r.wait(12_000.0);
            let order = first.rsplit(", ").next().unwrap();
            assert_eq!(r.all.iter().filter(|p| normalize(&p.text).contains(order)).count(), 1, "{first} | {rest}: {:?}", r.all);
            assert!(r.all.last().is_some_and(|p| p.text.contains(rest)), "{:?}", r.all);
        }
        // Only the second order is still open.
        let mut r = Rig::new(&[]);
        let first = "The gateway is slow, Robin, undo that";
        r.say(0.0, 1, first, false, Some(0.0));
        r.wait(2900.0);
        r.say(3000.0, 1, &format!("{first} and add a"), false, Some(2900.0));
        r.wait(6400.0);
        r.say(6500.0, 1, &format!("{first} and add a cache."), true, Some(6400.0));
        r.wait(18_000.0);
        assert_eq!(r.all.iter().filter(|p| normalize(&p.text).contains("undo that")).count(), 1, "{:?}", r.all);
        assert_eq!(r.all.last().map(|p| (normalize(&p.text), p.request)), Some(("add a cache".into(), true)), "{:?}", r.all);
    }

    /// "Robin, remove the …" and two seconds later "cache": the recogniser ends the first part and calls it "remove them".
    #[test]
    fn an_order_the_recogniser_ended_too_early_gets_its_last_words() {
        let run = |heard: &[&str], last: &str, then: &str, at: f64| {
            let mut r = Rig::new(&[]);
            for (i, h) in heard.iter().enumerate() {
                r.say(i as f64 * 100.0, 1, h, false, None);
            }
            r.say(700.0, 1, last, true, Some(0.0));
            r.wait(at - 200.0);
            r.tracker.on_voice(at - 200.0);
            r.say(at, 2, then, true, Some(at));
            r.wait(at + 12_000.0);
            let name = (0..r.asked).map(|_| ("(asked for the name)".to_string(), false));
            name.chain(r.all.iter().map(|p| (p.text.clone(), p.request))).collect::<Vec<_>>()
        };
        let one = |t: &str, request| (t.to_string(), request);
        for (heard, last, then, first) in [
            ("Robin remove the", "Robin, remove them.", "cache", "remove the …"), ("Robin remove", "Robin, remove them.", "cache", "remove them …"),
            ("Robin remove the", "Robin, remove them.", "old payments cache box.", "remove the …"), ("Robin remove the", "Robin, remove that.", "cache", "remove that …"),
            ("Robin connect", "Robin, connect payments to the.", "Orders, and the ledger mails the auditors.", "connect payments to the …"),
            ("Robin add", "Robin, add another box to the", "ledger.", "add another box to the …"), ("Robin undo", "Robin, undo the", "last change.", "undo the …"),
        ] {
            assert_eq!(run(&[heard], last, then, 2500.0), [one(first, true), one(then, false)], "{heard} | {last}");
        }
        assert_eq!(run(&["Robin thanks"], "Robin, thanks, we need a", "cache.", 2500.0), [one("thanks we need a …", false), one("cache.", false)]);
        // Too late to be its last words, or a sentence of its own. "The" was heard, so a word is missing: "them" would
        // delete everything that was just named, and the order does not go at all.
        let no_name = one("(asked for the name)", false);
        assert_eq!(run(&["Robin remove the"], "Robin, remove them.", "cache", 9000.0), [no_name.clone(), one("cache", false)]);
        assert_eq!(run(&["Robin also get rid of the"], "Robin, also get rid of them.", "cache", 9000.0), [no_name.clone(), one("cache", false)]);
        let talk = "The ledger feeds the mailer.";
        assert_eq!(run(&["Robin remove the"], "Robin, remove them.", talk, 2500.0), [no_name, one(talk, false)]);
        assert_eq!(run(&["Robin remove"], "Robin, remove them.", "cache", 9000.0), [one("remove them", true), one("cache", false)]);
        // A sentence after it is talk: "them" stays whole.
        assert_eq!(run(&["Robin remove"], "Robin, remove them.", "The ledger feeds the mailer.", 2500.0)[0].0, "remove them");
        // Whole as they are: they do not wait.
        for order in ["remove that", "get rid of that", "also remove that", "connect them", "please connect everything", "link both", "we dont need that", "remove the one i asked for", "undo that", "undo", "zoom in"] {
            let mut r = Rig::new(&[]);
            r.say(700.0, 1, &format!("Robin, {order}."), true, Some(300.0));
            assert_eq!(r.all.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), [order]);
        }
        // The next words come with Robin's name, or are still being said when the order has waited long enough.
        let mut r = Rig::new(&[]);
        r.say(700.0, 1, "Robin, connect Payments to the", true, Some(300.0));
        r.say(1900.0, 2, "Orders.", false, None);
        r.say(2600.0, 2, "Orders. Robin, add a queue.", true, Some(2500.0));
        r.wait(12_000.0);
        assert_eq!(r.all.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["connect payments to the …", "Orders.", "add a queue"]);
        let mut r = Rig::new(&[]);
        r.say(700.0, 1, "Robin, connect Payments to the", true, Some(300.0));
        r.say(2400.0, 2, "Orders database and", false, None);
        r.wait(6500.0);
        assert_eq!(r.all.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["connect payments to the …", "Orders database and"]);
    }

    /// The recogniser showed "the" for a moment and then "that": the order is whole.
    #[test]
    fn a_whole_order_that_looked_cut_goes_soon_and_runs_once() {
        // One sentence said `times` times, 1.5 s apart, and what reached the model `after` ms.
        let run = |partial: &str, order: &str, times: i64, after: f64| {
            let mut r = Rig::new(&[]);
            for i in 0..times {
                let at = i as f64 * 1500.0;
                r.say(at, i + 1, &format!("Robin {partial}"), false, None);
                r.say(at + 400.0, i + 1, &format!("Robin, {order}."), true, Some(at));
            }
            r.wait(after);
            r.orders
        };
        assert_eq!(run("undo the", "undo that", 1, 400.0), ["undo that"]);
        for order in ["remove that", "delete it", "connect them", "make it like this"] {
            let partial = format!("{} the", order.rsplit_once(' ').unwrap().0);
            assert_eq!(run(&partial, order, 1, 2500.0), [order]);
            assert_eq!(run(&partial, order, 2, 12_000.0), [order], "said again while it was held");
        }
        // "Remove them", and again without a "the" in it: it was meant so.
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin remove the", false, None);
        r.say(400.0, 1, "Robin, remove them.", true, Some(0.0));
        r.say(3000.0, 2, "Robin, remove them.", true, Some(2900.0));
        r.wait(12_000.0);
        assert_eq!((r.orders, r.asked), (vec!["remove them".to_string()], 0));
        // The whole order comes after the part that was held.
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin, add another box to the", true, Some(0.0));
        r.say(1500.0, 2, "Robin, please add another box to the ledger.", true, Some(1400.0));
        r.wait(12_000.0);
        assert_eq!(r.orders, ["please add another box to the ledger"]);
        // In an utterance that goes on: it does not wait for the end of it.
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "The gateway is slow, Robin, undo the", false, None);
        r.say(100.0, 1, "The gateway is slow, Robin, undo that", false, Some(100.0));
        r.wait(2500.0);
        assert!(r.all.iter().any(|p| p.text.contains("undo that")), "{:?}", r.all);
    }

    /// "Remove them", heard so from the start, and then the removal of something else: both go, in one utterance or two.
    #[test]
    fn an_order_with_them_is_not_replaced_by_the_next_one() {
        for (partial, held, next) in [
            ("remove", "remove them", "remove the gateway too"), ("delete", "delete them", "delete the title of the board"), ("connect the", "connect them", "connect the gateway to the ledger"),
        ] {
            for apart in [false, true] {
                let mut r = Rig::new(&[]);
                let talk = "The kiosk and the scanner feed the hub.";
                r.say(0.0, 1, &format!("{talk} Robin, {partial}"), false, None);
                if apart {
                    r.say(500.0, 1, &format!("{talk} Robin, {held}."), true, Some(400.0));
                    r.say(2500.0, 2, &format!("Robin, {next}."), true, Some(2400.0));
                } else {
                    r.say(500.0, 1, &format!("{talk} Robin, {held}. Robin, {next}."), true, Some(400.0));
                }
                r.wait(12_000.0);
                let went: Vec<&str> = r.orders.iter().map(|o| o.trim_end_matches(" …")).collect();
                assert_eq!((went, r.asked), (vec![held, next], 0), "in two utterances: {apart}");
            }
        }
    }

    /// "Robin, remove the" is held. What comes next is its last word, the same order with the name, or another order.
    #[test]
    fn what_follows_a_cut_removal_is_taken_for_what_it_is() {
        // What went to the model, and how often the name was asked for.
        let run = |cut: &str, next: &str| {
            let mut r = Rig::new(&["Label Printer", "Queue"]);
            r.tracker.shapes = r.names.shapes.clone();
            r.say(0.0, 1, &format!("Robin, {cut}"), false, None);
            r.say(400.0, 1, &format!("Robin, {cut}m."), true, Some(0.0));
            r.say(2500.0, 2, next, true, Some(2400.0));
            r.wait(14_000.0);
            (r.all.iter().map(|p| (p.text.trim_end_matches('.').to_lowercase(), p.request)).collect::<Vec<_>>(), r.asked)
        };
        let sent = |t: &[&str], asked: usize| (t.iter().map(|t| (t.to_string(), true)).collect::<Vec<_>>(), asked);
        // The name is a word that also begins orders.
        for name in ["switch", "label", "set", "label printer"] {
            let want = (vec![("remove the …".to_string(), true), (name.to_string(), false)], 0);
            assert_eq!(run("remove the", &format!("{name}.")), want);
            assert_eq!(run("remove the", &format!("Robin, {name}.")), want);
        }
        assert_eq!(run("remove the", "Robin, zoom in."), sent(&["remove the …", "zoom in"], 0));
        // An order is no name, also when it names a shape.
        assert_eq!(run("remove the", "Robin, add a queue."), sent(&["add a queue"], 1));
        assert_eq!(run("remove the", "Robin, undo."), sent(&["undo"], 1));
        // The name comes with the order: nobody is asked for it.
        assert_eq!(run("remove the", "Robin, remove Payments."), sent(&["remove payments"], 0));
        assert_eq!(run("remove the", "Robin, delete Payments."), sent(&["delete payments"], 0));
        assert_eq!(run("add a cache and remove the", "Robin, remove Payments."), sent(&["add a cache", "remove payments"], 0));
        assert_eq!(run("remove the line between payments and the", "Robin, remove the line between Payments and Orders."), sent(&["remove the line between payments and orders"], 0));
        // One more removal, or another one: the first one still has no name.
        assert_eq!(run("remove the", "Robin, remove the gateway too."), sent(&["remove the gateway too"], 1));
        assert_eq!(run("remove the line between payments and the", "Robin, remove Refunds."), sent(&["remove refunds"], 1));
    }

    /// Whatever is said to Robin first, the words after it that name something reach the drawing, however they arrive.
    #[test]
    fn no_word_after_an_order_is_lost() {
        let first = [
            "Robin", "Robin, highlight the payment gateway", "Robin, point at the audit log", "Robin, thanks", "Robin, never mind", "Robin, forget it", "Robin, thank you",
            "Robin, we're missing a cache", "Robin, that's wrong", "Robin, great", "Robin, add a box called refunds", "Robin, no", "Robin, okay", "Robin, quiet", "Robin, help",
            "Thanks, Robin", "Highlight the payment gateway, Robin",
        ];
        let then = ["", ",", ".", " so", " for", " and", " because", " then", ", and", ", so"];
        let clause = ["the warehouse ships parcels to couriers", "it calls the warehouse", "warehouse staff scan parcels before couriers collect them every single evening of the week"];
        let mut lost = vec![];
        for (f, t, c) in (0..first.len() * then.len() * clause.len()).map(|i| (first[i / 30], then[i / 3 % 10], clause[i % 3])) {
            for (how, end) in [("words", ". The mailer tells customers."), ("burst", ". The mailer tells customers."), ("pause", ". The mailer tells customers."), ("words", ""), ("burst", "")] {
                let said = format!("{f}{t} {c}{end}");
                let mut r = Rig::new(&["Payment Gateway", "Orders Database", "Audit Log"]);
                match how {
                    "words" => { r.stream(0.0, 1, &said, true); }
                    _ => {
                        if how == "pause" {
                            r.say(0.0, 1, &format!("{f}{t}"), false, Some(0.0));
                            r.wait(2500.0);
                        }
                        r.say(3000.0, 1, &said, true, Some(2900.0));
                        r.wait(20_000.0);
                    }
                }
                let all = normalize(&format!("{} {}", r.orders.join(" "), r.talk()));
                let gone: Vec<&str> = ["warehouse", "parcels", "couriers", "calls", "scan", "evening", "mailer", "customers"].into_iter().filter(|w| said.contains(w) && !all.split(' ').any(|x| x == *w)).collect();
                if !gone.is_empty() {
                    lost.push(format!("{how}: {said}\n    lost {gone:?} orders {:?} talk {:?} card {} looks {}", r.orders, r.talk(), said_again(&r), r.effects().len()));
                }
            }
        }
        assert!(lost.is_empty(), "{}:\n{}", lost.len(), lost.join("\n"));
    }

    #[test]
    fn an_order_the_model_already_has_is_not_sent_again_at_the_end() {
        let rest = "We never used it for anything. The web app calls the payment service and that one calls the bank.";
        let mut r = Rig::new(&[]);
        r.stream(0.0, 1, &format!("The gateway is slow, Robin, undo the last change. {rest}"), true);
        let all = r.orders.iter().chain(&r.talk).map(|t| normalize(t)).collect::<Vec<_>>().join(" ");
        assert_eq!(all, normalize(&format!("The gateway is slow, Robin, undo the last change. {rest}")), "every word once: {:?} {:?}", r.orders, r.talk);
        assert_eq!(r.all.iter().filter(|p| p.text.contains("Robin")).count(), 1);
    }

    #[test]
    fn a_drawing_stops_on_a_thank_you_without_a_comma() {
        for said in ["stop drawing thank you.", "please stop drawing we are done.", "stop drawing that's all for today.", "stop drawing everyone."] {
            for after in ["", " Now the budget for next year is large."] {
                let r = heard(true, &format!("The gateway calls orders. Robin, {said}{after}"));
                assert_eq!((r.orders.join(","), r.talk()), ("stop".into(), "The gateway calls orders.".into()), "{said}{after}");
            }
        }
        // The same on a pause, with the final still to come.
        let mut r = Rig::new(&[]);
        let at = r.stream(0.0, 1, "Robin, stop drawing thank you", false);
        r.say(at + 100.0, 1, "Robin, stop drawing thank you", false, Some(at));
        r.wait(at + 1500.0);
        assert_eq!(r.orders, ["stop"]);
    }

    #[test]
    fn robin_named_as_the_words_to_say_or_as_a_person_is_talk() {
        for said in [
            "At the end you just say Robin stop drawing and it saves the file on the desktop.", "you can say Robin highlight the gateway and it lights up",
            "Dana and Robin finish the diagram by Friday. Then we ship it.", "Dana and Robin finish the diagram.",
        ] {
            let r = heard(true, said);
            assert_eq!((r.orders.len(), r.talk().as_str(), r.drawing), (0, said, true), "{said}: {:?}", r.orders);
        }
    }

    #[test]
    fn a_start_goes_on_with_and_but_not_with_a_noun() {
        // The first request comes in the same breath.
        let r = heard(false, "Robin, start a diagram and add a box called Payments.");
        assert_eq!(r.orders, ["start", "add a box called payments"]);
        assert!(r.effects().is_empty());
        // Minutes of talk without a full stop: it starts before the final, and all of it is drawn.
        let rest = "and the web app calls the gateway and the gateway writes to the orders database and every night a job reads it and sends mails";
        let mut r = Rig::off();
        r.stream(0.0, 1, "robin start a diagram and the", false);
        assert_eq!(r.orders, ["start"]);
        r.stream(0.0, 1, &format!("robin start a diagram {rest}"), true);
        assert_eq!((r.orders.len(), r.talk(), r.effects().len()), (1, rest.to_string(), 0));
        for said in [
            "Robin, make a diagram slide in Keynote for tomorrow's review.", "Robin, make a diagram slide in Keynote. It is for the review.",
            "Robin, start the diagram export. Then send it to Priya.",
        ] {
            let r = heard(false, said);
            assert!(!r.drawing && r.orders.is_empty(), "{said}");
            assert!(matches!(r.effects()[..], [Out::Hands(Hook::Start { .. })]), "{said}: {:?}", r.effects());
        }
    }

    #[test]
    fn a_second_order_in_the_same_sentence_stays_with_the_first() {
        for more in [
            "and make it red.", "and move it to the left.", "and change it to blue.", "and tell me what it does.", "and then rename it to Proxy.",
            "and the orders database in red.",
        ] {
            let r = heard(true, &format!("Robin, highlight the gateway {more} Then it waits."));
            let want = normalize(&format!("highlight the gateway {more}"));
            assert_eq!((r.orders, r.talk.join(" ")), (vec![want], "Then it waits.".into()));
        }
    }

    #[test]
    fn a_request_with_a_word_before_its_verb_runs_in_the_middle_of_talk() {
        for (said, want) in [
            ("also add a cache box.", "also add a cache box"), ("kindly add a box called Billing.", "kindly add a box called billing"),
            ("just add a box called Billing.", "just add a box called billing"), ("we need a box called Billing here.", "we need a box called billing here"),
        ] {
            let r = heard(true, &format!("The web app is slow. Robin, {said} Then it calls the database."));
            assert_eq!(r.orders, [want]);
            assert_eq!((r.talk().as_str(), said_again(&r)), ("The web app is slow. Then it calls the database.", false));
        }
    }

    #[test]
    fn a_request_that_is_not_complete_waits_longer() {
        for (first, rest) in [("Robin, connect the gateway", "to the orders database"), ("Robin, add a box", "called Payments")] {
            for stop in ["", "."] {
                let mut r = Rig::new(&["API Gateway", "Orders Database"]);
                r.say(0.0, 1, &format!("{first}{stop}"), false, Some(0.0));
                r.wait(1400.0);
                let whole = format!("{first}{stop} {rest}.");
                r.say(2000.0, 1, &whole, false, Some(2000.0));
                r.wait(8000.0);
                assert_eq!((r.orders.clone(), r.talk()), (vec![normalize(whole.trim_start_matches("Robin, "))], String::new()));
            }
            // Nothing more comes: it is not kept for ever.
            let mut r = Rig::new(&["API Gateway", "Orders Database"]);
            r.say(0.0, 1, first, false, Some(0.0));
            r.wait(4100.0);
            assert_eq!(r.orders.len(), 1, "{first}");
        }
    }

    #[test]
    fn talk_after_a_command_that_ran_on_a_pause_is_drawn() {
        let mut r = Rig::new(&[]);
        let rest = "and then the gateway sends the token to the ledger every night after the batch job is finished and the finance team gets a mail with all the totals";
        r.say(0.0, 1, "Robin, open Notes", false, Some(0.0));
        r.wait(1700.0);
        assert_eq!(r.effects().len(), 1);
        let w: Vec<&str> = rest.split(' ').collect();
        for n in 1..=w.len() {
            r.say(1700.0 + n as f64 * 300.0, 1, &format!("Robin, open Notes {}", w[..n].join(" ")), false, None);
        }
        r.say(12_000.0, 1, &format!("Robin, open Notes {rest}."), true, Some(11_500.0));
        r.wait(30_000.0);
        assert_eq!((r.effects().len(), r.orders.len(), r.talk()), (1, 0, format!("{rest}.")));
    }

    #[test]
    fn an_order_whose_utterance_got_no_final_runs_when_the_next_one_begins() {
        let mut r = Rig::new(&["API Gateway"]);
        let at = r.stream(0.0, 1, "the web app calls the gateway every day and robin point at the gateway", false);
        r.stream(at, 2, "and the ledger keeps every single order.", true);
        assert_eq!(r.orders, ["ring API Gateway"]);
        assert_eq!(r.talk(), "the web app calls the gateway every day and and the ledger keeps every single order.");
    }

    #[test]
    fn going_to_have_a_shape_is_point_at_it_only_with_its_whole_name() {
        for (said, rings) in [
            ("Robin going to have the payment gateway", 1), ("Robin going to have the gateway", 0), ("Robin going to have the payment gateway fixed by Tuesday", 0),
            ("We saw Robin going to have the payment gateway", 0),
        ] {
            let r = heard(true, said);
            assert_eq!(r.orders.iter().filter(|o| o.starts_with("ring")).count(), rings, "{said}: {:?}", r.orders);
        }
    }

    #[test]
    fn the_talk_before_a_request_in_the_same_sentence_is_drawn() {
        let r = heard(true, "The queue feeds the workers, Robin, rename the audit log to Trail.");
        assert_eq!((r.orders.clone(), r.talk()), (vec!["rename the audit log to trail".into()], "The queue feeds the workers,".into()));
    }

    #[test]
    fn a_final_that_ends_in_an_unfinished_order_is_heard_to_its_end() {
        for order in ["Robin. Add a box called", "Robin, rename the gateway to. The"] {
            let r = heard(true, &format!("The queue feeds the workers. {order}"));
            assert_eq!(r.talk(), "The queue feeds the workers.");
        }
    }

    /// A small seeded generator (xorshift), so every run hears the same talk.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as usize % n
        }
        fn one_in(&mut self, n: usize) -> bool {
            self.below(n) == 0
        }
        fn pick<'a>(&mut self, x: &[&'a str]) -> &'a str {
            x[self.below(x.len())]
        }
    }

    /// The words an utterance starts with: made up, so that they are found again in the talk.
    const PLAIN: &[&str] = &["zorvex", "quiltam", "brenniko", "fluvash", "dromelta", "skarnip", "wompuri", "jelthaz", "tibrond", "ghavisk"];

    /// Orders, parts of orders, names, talk and marks in any order, after the plain words.
    fn random_talk(d: &mut Dice, plain: &[String]) -> Vec<String> {
        const WAKE: &[&str] = &["Robin", "Robin,", "robin", "Robin.", "hey Robin", "okay robin,"];
        const ORDERS: &[&str] = &[
            "stop drawing", "finish the diagram", "point at the", "highlight", "point at the gateway", "show me the audit log", "going to have the",
            "start a diagram", "start a diagram of", "start drawing", "add a box", "add a box called", "connect the gateway", "rename the queue to",
            "make it red", "clear the board", "open Notes", "quit Notes", "yes", "approve it", "restart yourself", "send it", "stop", "undo that",
            "we can wrap this up", "we're done with the diagram", "show me where", "put a ring around the gateway", "make a diagram for us",
        ];
        const REST: &[&str] = &[
            "the gateway", "audit log", "orders database", "the", "and", "and then", "so", "then", "um", "uh", "please", "thank you", "we are done", "called",
            "to", "with", "it calls the queue", "now we", "that's all", "every day", "twenty three", "$1,250", "in red", "say", "Dana and", "because", "-", "...",
            "so everybody can see it", "is on leave", "from support", "here", "sorry",
        ];
        let mut out = plain.to_vec();
        for _ in 0..1 + d.below(4) {
            let again = out.len();
            for (list, often) in [(WAKE, 2), (ORDERS, 2), (REST, 1), (REST, 2)] {
                if often == 1 || !d.one_in(often + 1) {
                    out.extend(d.pick(list).split(' ').map(str::to_string));
                }
            }
            if d.one_in(6) {
                out.extend(out[again..].to_vec());
            }
            if let (true, Some(w)) = (d.one_in(2), out.last_mut()) {
                w.push_str(d.pick(&[".", ",", "?", " -"]));
            }
        }
        out
    }

    /// One utterance as the app sends it: a few more words each time, earlier ones rewritten, pauses, reconnects. Some
    /// get no final. Whether its last words are a command such as "Robin, open Notes".
    fn hear_random(d: &mut Dice, r: &mut Rig, now: &mut f64, u: i64, plain: &[String]) -> bool {
        let (mut said, drawing) = (random_talk(d, plain), r.drawing);
        let words = said.len();
        let (mut n, mut again) = (0, false);
        // A stop at the end of the utterance before may run only now. This one is said while drawing.
        r.say(*now, u, "", false, None);
        r.drawing = drawing;
        while n < words {
            n = (n + 1 + if d.one_in(3) { d.below(6) } else { 0 }).min(words);
            if d.one_in(8) {
                // The recogniser goes back over a word.
                let i = d.below(n);
                said[i] = match d.below(3) {
                    0 => format!("{},", said[i].trim_end_matches([',', '.'])),
                    1 => said[i].to_uppercase(),
                    // Not after a reconnect: with other words it is the talk of an app that was started again.
                    _ if i > plain.len() && !again => d.pick(&["queue", "Robin", "gate", "20"]).to_string(),
                    _ => said[i].clone(),
                };
            }
            *now += 200.0;
            let quiet = d.one_in(4).then_some(*now - 100.0);
            r.say(*now, u, &said[..n].join(" "), false, quiet);
            if d.one_in(5) {
                *now += d.below(5000) as f64;
                r.wait(*now);
            }
            if d.one_in(40) {
                r.reconnect(*now);
                again = true;
            }
        }
        if !d.one_in(6) {
            r.say(*now + 100.0, u, &said.join(" "), true, Some(*now));
        }
        *now += 100.0;
        let said = normalize(&said.join(" "));
        let said = said.trim_end_matches(" please");
        ["open notes", "quit notes", "restart yourself"].iter().any(|c| said.ends_with(&format!("robin {c}")))
    }

    /// Three utterances of one drawing, and what must hold for any text.
    fn random_drawing(seed: u64) -> Result<(), String> {
        let mut d = Dice(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9));
        let mut r = Rig::new(&["Payment Gateway", "Orders Database", "Audit Log"]);
        let off = d.one_in(8);
        let (mut now, mut plain, mut app) = (0.0, Vec::new(), false);
        for u in 1..=3 {
            r.drawing = u > 1 || !off;
            let start = d.below(PLAIN.len());
            let w: Vec<String> = (0..2 + d.below(6)).map(|i| format!("{}{u}", PLAIN[(start + i) % PLAIN.len()])).collect();
            app |= hear_random(&mut d, &mut r, &mut now, u, &w);
            // With drawing off nothing is drawn, and commands are the engine's own business.
            if r.most > 40 {
                return Err(format!("{} parts from one text", r.most));
            }
            if u > 1 || !off {
                plain.extend(w);
            }
        }
        r.wait(now + 30_000.0);
        // The last one may have got no final: the next one ends it.
        r.say(now + 30_000.0, 4, "", false, None);
        r.wait(now + 60_000.0);
        // Talk with a request in it goes as one ("… add a box called").
        let heard = normalize(&format!("{} {}", r.talk(), r.orders.join(" ")));
        let mut heard: Vec<&str> = heard.split(' ').filter(|w| PLAIN.iter().any(|p| w.starts_with(p)) && !(off && w.ends_with('1'))).collect();
        heard.sort();
        plain.sort();
        if heard != plain {
            return Err(format!("said {plain:?}, drawn {heard:?}"));
        }
        // A question about the screen may run in the middle of talk. An app opens, quits or restarts only when that was said last.
        let named = |o: &Out| app && matches!(o, Out::Send(Outgoing::Action { .. }));
        let acts: Vec<_> = r.effects().into_iter().filter(|o| !matches!(o, Out::Look(_)) && !named(o)).collect();
        if !off && !acts.is_empty() {
            return Err(format!("{acts:?}"));
        }
        Ok(())
    }

    /// Whatever is said, in whatever order: hearing it ends, runs nothing but the drawing, and keeps the talk before the
    /// first order, once. ROBIN_RANDOM_TALK: how many utterances.
    #[test]
    fn random_talk_is_heard_to_its_end_and_never_acts() {
        let count: u64 = std::env::var("ROBIN_RANDOM_TALK").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
        let drawings = count.div_ceil(3);
        let (tell, told) = std::sync::mpsc::channel();
        for first in 0..8 {
            let tell = tell.clone();
            std::thread::spawn(move || (first..drawings).step_by(8).all(|seed| tell.send(random_drawing(seed).map_err(|e| format!("{seed}: {e}"))).is_ok()));
        }
        drop(tell);
        let mut wrong = Vec::new();
        for n in 0..drawings {
            match told.recv_timeout(std::time::Duration::from_secs(20)) {
                Ok(found) => wrong.extend(found.err()),
                Err(_) => panic!("{n} of {drawings} drawings ended: one hangs or panicked"),
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong[..wrong.len().min(8)].join("\n"));
    }

    #[test]
    fn talk_before_the_name_is_kept_when_the_order_is_put_in_other_words() {
        for text in ["the ledger feeds the report, Robin, uh point at the gateway.", "the ledger feeds the report okay Robin, uh point at the gateway we go on ..., Robin uh uh Robin"] {
            let mut r = Rig::new(&["Payment Gateway"]);
            r.say(0.0, 1, text, true, Some(0.0));
            r.wait(20_000.0);
            assert_eq!(r.talk().matches("ledger feeds the report").count(), 1, "{text}: {}", r.talk());
            assert!(r.orders.contains(&"ring Payment Gateway".to_string()), "{text}: {:?}", r.orders);
        }
    }

    #[test]
    fn an_app_named_in_the_middle_of_talk_does_not_open_on_a_pause() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "The queue feeds the workers. Robin, open Notes", false, Some(0.0));
        r.wait(3000.0);
        r.say(3100.0, 1, "The queue feeds the workers. Robin, open Notes is what you say. Then it opens.", true, Some(3000.0));
        r.wait(20_000.0);
        assert!(r.effects().is_empty(), "{:?}", r.effects());
    }

    #[test]
    fn talk_after_a_bare_robin_is_kept_when_an_order_follows_it() {
        let mut r = Rig::new(&["Payment Gateway"]);
        r.say(0.0, 1, "Robin.", true, Some(0.0));
        r.stream(1000.0, 2, "the ledger feeds the report Robin. Robin, point at the payment gateway. The report goes out at noon.", true);
        r.wait(30_000.0);
        let kept = format!("{} {}", r.talk(), r.orders.join(" "));
        assert_eq!(kept.matches("ledger feeds").count(), 1, "{kept}");
        assert!(r.orders.contains(&"ring Payment Gateway".to_string()), "{:?}", r.orders);
    }

    #[test]
    fn talk_after_a_bare_robin_is_kept_when_no_final_comes() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin.", true, Some(0.0));
        r.say(1000.0, 2, "the ledger feeds the report and then", false, None);
        r.say(1400.0, 3, "the auditors read it", true, Some(1300.0));
        r.wait(30_000.0);
        let kept = normalize(&format!("{} {}", r.talk(), r.orders.join(" ")));
        for once in ["ledger feeds the report", "auditors read it"] {
            assert_eq!(kept.matches(once).count(), 1, "{once}: {kept}");
        }
    }

    #[test]
    fn the_window_of_a_bare_robin_is_for_one_utterance_only() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "Robin.", true, Some(0.0));
        r.say(1000.0, 2, "the ledger feeds the report and then", false, None);
        r.say(1400.0, 3, "the auditors read it", false, Some(1300.0));
        r.wait(6000.0);
        r.reconnect(6100.0);
        r.say(6300.0, 3, "the auditors read it on Monday", true, Some(6200.0));
        r.wait(30_000.0);
        assert_eq!(normalize(&r.talk()).matches("auditors read it").count(), 1, "{}", r.talk());
    }

    #[test]
    fn a_reconnect_during_a_request_does_not_draw_the_talk_before_it_twice() {
        let mut r = Rig::new(&[]);
        r.say(0.0, 1, "the queue feeds the workers and?, robin add a", false, None);
        r.reconnect(200.0);
        r.say(400.0, 1, "the queue feeds the workers and?, robin add a box called Billing", true, Some(300.0));
        r.wait(30_000.0);
        let kept = normalize(&format!("{} {}", r.talk(), r.orders.join(" ")));
        for once in ["queue feeds the workers", "add a box called billing"] {
            assert_eq!(kept.matches(once).count(), 1, "{once}: {kept}");
        }
    }

    /// The longest call for ten minutes of talk with an order every 150 words. Run it in release.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn longest_call_in_a_long_utterance() {
        let mut r = Rig::new(&["Payment Gateway", "Orders Database", "Audit Log"]);
        let mut w: Vec<String> = Vec::new();
        for i in 0..20 {
            w.extend((0..146).map(|k| format!("{}{}", ["the", "queue", "feeds", "worker", "and", "then", "it"][k % 7], if k % 7 == 3 { format!("{i}x{k}") } else { String::new() })));
            w.extend(["there.", "Robin,", if i % 2 == 0 { "highlight" } else { "circle" }, "the audit log."].map(String::from));
        }
        let mut longest = (0.0, 0);
        for n in 1..=w.len() {
            let text = w[..n].join(" ");
            let t = std::time::Instant::now();
            r.say(n as f64 * 300.0, 1, &text, n == w.len(), None);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if ms > longest.0 {
                longest = (ms, n);
            }
        }
        println!("words {} orders {} longest call {:.2} ms at word {}", w.join(" ").split(' ').count(), r.orders.len(), longest.0, longest.1);
    }

    /// Said word by word as speech recognition sends it, and what of it the drawing got.
    fn said_slowly(said: &str, turn_runs: bool) -> Rig {
        let mut r = Rig::new(&[]);
        r.tracker.turn_runs = turn_runs;
        let w: Vec<&str> = said.split(' ').collect();
        for n in 1..=w.len() {
            r.say(n as f64 * 330.0, 1, &w[..n].join(" "), false, None);
        }
        let end = w.len() as f64 * 330.0;
        r.say(end + 900.0, 1, said, true, Some(end));
        r.wait(end + 20_000.0);
        r
    }

    #[test]
    fn an_order_in_a_long_sentence_is_for_robin_wherever_the_name_is() {
        let ring = "highlight the payment service and the order service";
        let people = "the new people in the room";
        let monday = "who have not seen any of this before and who start on monday";
        let late = format!("it would be nice if you could for {people} {monday} {ring}");
        for (said, order) in [
            // the name last
            (format!("it would be nice if you could {ring} for {people} Robin"), ring),
            ("we talked about it for a long time and in the end the team wants you to put a cache between the gateway and the ledger because the ledger is slow when everybody orders at noon Robin".into(), "put a cache between the gateway and the ledger"),
            (format!("it would be nice if you could {ring} for {people} {monday} with the team in the north and with the team in the south of the country because they asked us for it twice last week Robin"), ring),
            // in the middle, with the order before it and after it
            (format!("it would be nice if you could {ring} Robin because {people} have not seen any of this before and they start on monday"), ring),
            (format!("so the gateway calls the ledger every night and Robin {late}"), &late),
            // first
            (format!("Robin {late}"), &late),
        ] {
            for turn_runs in [false, true] {
                let r = said_slowly(&said, turn_runs);
                let marked: Vec<&str> = r.all.iter().filter(|p| p.request || p.maybe).map(|p| p.text.as_str()).collect();
                // In one line: the model does not carry out an order that comes in halves.
                assert_eq!(marked.iter().filter(|t| t.contains(order)).count(), 1, "turn_runs={turn_runs} {:?}", r.all);
                // What it repeats comes with a word about that, and nothing is lost.
                let sent = crate::diagram::turn_message(&r.all, None, &[]);
                let lines = sent.lines().filter(|l| !l.starts_with('(')).filter_map(|l| l.split_once(": ")).map(|l| l.1).collect::<Vec<_>>().join(" ");
                let (body, once) = (said.trim_start_matches("Robin "), [r.orders.clone(), r.talk.clone()].concat().join(" "));
                assert_eq!(once.to_lowercase(), body.to_lowercase(), "turn_runs={turn_runs} {sent}");
                assert_eq!(sent.contains("(The next line begins with words you got "), lines.len() != body.len(), "turn_runs={turn_runs} {sent}");
                assert_eq!((r.tracker.sent_words, r.tracker.heard_words + r.tracker.robin_words), (r.tracker.heard_words, said.split(' ').count()));
            }
        }
    }

    #[test]
    fn an_end_in_a_long_sentence_counts_wherever_the_name_is() {
        for (said, ends) in [
            ("so I think that was everything and you can stop drawing now because we have to go on with the budget Robin", true),
            ("Robin I think that was everything for the day from my side and from the side of the team in the north so you can stop drawing now because we have to go on with the budget", true),
            ("so I think that was not everything and please do not stop drawing now because we have to go on with the budget Robin", false),
            // A "not" that says why it ends does not take the end back.
            ("I would say we stop drawing here we do not need more boxes Robin", true),
            ("that was all Robin finish the diagram I won't add anything else", true),
            ("so that was the last part of the shop for today and we can stop drawing now we do not need any more boxes Robin", true),
            ("please do not stop drawing here we need more boxes Robin", false),
        ] {
            for turn_runs in [false, true] {
                let r = said_slowly(said, turn_runs);
                assert_eq!(r.all.iter().any(|p| p.may_end), ends, "turn_runs={turn_runs} {:?}", r.all);
            }
        }
    }

    #[test]
    fn talk_near_the_name_stays_talk() {
        // About a person, and a sentence of its own.
        let r = said_slowly("Robin from support reads the log every morning and then the team in the north checks the stock and writes the order to the ledger and the ledger tells the mailer and the mailer writes to the customer", false);
        assert_eq!(r.maybe.len(), 1, "{:?}", r.maybe);
        let r = said_slowly("so could you put the ledger to the left of the gateway for us Robin. The web shop sends each order to the gateway and the gateway checks the stock and then it writes the order to the ledger", false);
        assert!(r.all.len() > 2 && r.all.iter().filter(|p| p.maybe).all(|p| p.text.contains("Robin")), "{:?}", r.all);
    }

    #[test]
    fn an_earlier_robin_in_the_sentence_does_not_cut_the_order_in_two() {
        let ring = "highlight the payment service and the order service";
        let shop = "the web shop sends the order to the stock service and the stock service checks the shelf and then it tells the packer and the packer packs it and hands it to the driver and the driver brings it to the customer and the customer signs for it and the driver goes back to the depot";
        let layout = "move the driver to the left of the packer because it is easier to read that way";
        for (said, order) in [
            // a person first
            (format!("Robin from support asked about it twice yesterday and the day before in the big meeting with the others so I think it would be nice if you could {ring} for the new people in the room Robin"), ring),
            ("Robin from support asked about it and I would like you to put a cache between the shop and the stock service for the evening rush Robin".into(), "put a cache between the shop and the stock service"),
            (format!("Robin from support asked about it yesterday and Robin could you for all of the people who have not seen any of this before and who start on monday with the team in the north {ring}"), ring),
            // called long before
            (format!("so listen Robin {shop} and it would be nice if you could for all of us {layout} Robin"), layout),
        ] {
            for turn_runs in [false, true] {
                let r = said_slowly(&said, turn_runs);
                assert_eq!(r.all.iter().filter(|p| (p.request || p.maybe) && p.text.contains(order)).count(), 1, "turn_runs={turn_runs} {:?}", r.all);
                assert_eq!(r.tracker.sent_words + r.tracker.robin_words, said.split(' ').count(), "{:?}", r.all);
            }
        }
        // "Undo" may be done already: only what comes after it goes a second time.
        let cache = "put a cache between the shop and the stock service";
        for turn_runs in [false, true] {
            let r = said_slowly(&format!("Robin from support said undo the last change and {cache} for the evening rush Robin"), turn_runs);
            let sent = crate::diagram::turn_message(&r.all, None, &[]);
            assert_eq!((sent.matches("undo").count(), sent.matches(cache).count()), (1, 1), "turn_runs={turn_runs} {sent}");
        }
    }

    #[test]
    fn a_long_order_is_repeated_only_when_it_was_cut_and_can_not_run_twice() {
        // The app ended it: it is whole, and the talk after it is talk.
        let mut r = Rig::new(&[]);
        r.say(1000.0, 1, "Robin please add a box called returns and a box called refunds and a box called complaints and connect all of them to the customer and to the depot", true, Some(900.0));
        r.say(3000.0, 2, "after that the customer sends a parcel back and the driver takes it to the depot", true, Some(2900.0));
        r.wait(20_000.0);
        assert_eq!((r.orders.len(), r.maybe.len()), (1, 0), "{:?}", r.all);
        assert_eq!(crate::diagram::turn_message(&r.all, None, &[]).matches("a box called returns").count(), 1);
        // Cut after 25 words. A box with a name comes again with the rest, "a second box" does not: that would be a third.
        for (what, times) in [("a box called depot", 2), ("a second box", 1), ("two more boxes", 1), ("three boxes", 1)] {
            let r = said_slowly(&format!("Robin please add {what} for the parcels next to the first one and connect it to the warehouse in the north and to the truck and to the driver"), false);
            let sent = crate::diagram::turn_message(&r.all, None, &[]);
            assert_eq!(sent.matches(what).count(), times, "{sent}");
            // The rest of the order is not taken for talk.
            assert!(r.all.last().is_some_and(|p| p.maybe && p.note.is_some() && p.text.ends_with("to the driver")), "{sent}");
        }
    }

    #[test]
    fn words_that_wait_for_the_name_go_once() {
        for (first, gone) in [
            ("I think you could undo that and", ""),
            // The model has the start of it, and not the end.
            ("we looked at the picture of the web shop again this morning and all of us think that it would help if you could undo that and", "we looked at the picture"),
        ] {
            let mut r = Rig::new(&[]);
            let (mut now, mut said) = (0.0, String::new());
            for w in first.split(' ') {
                now += 330.0;
                said = format!("{said} {w}").trim().into();
                r.say(now, 1, &said, false, Some(now));
            }
            // A pause that ends on "and", and the voice again before the words go.
            r.wait(now + 1550.0);
            r.tracker.on_voice(now + 1550.0);
            for w in "please also make the title bigger Robin".split(' ') {
                now += 330.0;
                said = format!("{said} {w}");
                r.say(now + 1550.0, 1, &said, false, None);
            }
            r.say(now + 2500.0, 1, &said, true, Some(now + 1550.0));
            r.wait(now + 20_000.0);
            let last = r.all.last().unwrap();
            assert_eq!((last.text.as_str(), last.maybe, last.note.is_some()), (said.as_str(), true, !gone.is_empty()), "{:?}", r.all);
            assert_eq!(r.all.len(), 1 + usize::from(!gone.is_empty()), "{:?}", r.all);
            assert_eq!(r.tracker.sent_words, said.split(' ').count());
        }
    }
}
