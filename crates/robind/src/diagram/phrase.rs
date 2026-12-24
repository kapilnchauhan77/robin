//! How people say an order to Robin in the middle of talk: with fillers and polite words around it, with other words for
//! "stop drawing" and "start a diagram", and where a new clause shows that the talk goes on. Words are normalised.
//! Only what is clear is decided here, so that it is quick. The rest goes to the model (`asks_end` checks its answer).

use super::graph::{label_words, same_thing, same_words, telling_words};
use crate::apps::normalize;

/// Sounds that are no words.
pub fn is_um(w: &str) -> bool {
    matches!(w, "um" | "umm" | "uh" | "uhh" | "uhm" | "er" | "erm" | "hmm" | "mm" | "ah")
}

/// What people say before an order that adds nothing to it.
const LEADS: &[&str] = &[
    "please", "kindly", "just", "now", "ok", "okay", "yeah", "yes", "yep", "so", "and", "also", "then", "next", "alright", "all right", "right", "well",
    "oh", "hey", "hi", "thanks", "thank you", "great", "perfect", "good", "no", "wait", "no wait", "sorry", "actually", "maybe", "can you", "could you",
    "would you", "will you", "can we", "could we", "you can", "you could", "you may", "you should", "we can", "we should", "lets", "let us",
    "go ahead and", "help me", "help us", "shall we", "i want to", "we want to", "id like to", "i would like to", "i want you to", "i would like you to", "id like you to", "i need you to", "i think", "i guess", "i believe", "thats enough",
    "that is enough", "thats all", "that is all", "thats it", "that is it",
];

fn starts(w: &[String], p: &str) -> Option<usize> {
    let n = p.split(' ').count();
    (w.len() >= n && p.split(' ').zip(w).all(|(a, b)| a == b)).then_some(n)
}

/// A thing must follow `w`: "next to", "the box for".
pub fn takes(w: &str) -> bool {
    TAKES.contains(&w)
}

/// How many words before the order itself add nothing to it. At least one word stays.
pub fn leads(w: &[String]) -> usize {
    let mut k = 0;
    // "That's it for the drawing" is all of the order.
    let whole = |p: &str, next: Option<&String>| p.starts_with("that") && next.is_some_and(|x| matches!(x.as_str(), "for" | "with" | "of" | "drawing"));
    while let Some(n) = LEADS.iter().filter_map(|p| starts(&w[k..], p).filter(|n| !whole(p, w.get(k + n)))).max().filter(|n| k + n < w.len()) {
        k += n;
    }
    k
}

/// `w` are only words people say before a name: "um so", "okay". The name after them is a call.
pub fn is_lead(w: &[String]) -> bool {
    const CALLS: &[&str] = &[
        "um", "ok", "okay", "yeah", "yes", "yep", "so", "and", "alright", "all", "right", "well", "oh", "hey", "hi", "thanks", "thank", "you", "great",
        "perfect", "good", "now", "then", "please", "but", "sorry", "wait", "no",
    ];
    w.iter().all(|x| is_um(x) || CALLS.contains(&x.as_str()))
}

/// How sure it is that the words end the drawing. "Finish the diagram" can also mean "complete it".
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stop {
    Plain,
    Weak,
}

/// All of `w` says that the drawing is over.
pub fn stop(w: &[String]) -> Option<Stop> {
    const THINGS: &[&str] = &[
        "drawing", "drawing mode", "the drawing", "the drawing mode", "diagram", "the diagram", "this diagram", "this drawing", "diagramming", "the board",
        "the whiteboard", "sketching",
    ];
    let c = w[leads(w)..].join(" ");
    let off = ["turn ", "switch "].iter().find_map(|p| c.strip_prefix(p)?.strip_suffix(" off"));
    if matches!(c.as_str(), "no more drawing" | "enough drawing" | "thats enough drawing" | "drawing off" | "drawing mode off") || off.is_some_and(|t| THINGS.contains(&t)) {
        return Some(Stop::Plain);
    }
    let thing = |r: &str| THINGS.contains(&r.trim());
    let after = |list: &[&str]| list.iter().any(|v| c.strip_prefix(v).and_then(|r| r.strip_prefix(' ')).is_some_and(thing));
    if after(&["finish", "end", "close", "wrap up"]) {
        return Some(if c.ends_with("drawing") && !c.ends_with("the drawing") { Stop::Plain } else { Stop::Weak });
    }
    if after(&[
        "stop", "stop with", "exit", "quit", "leave", "get out of", "turn off", "switch off", "thats it for", "that is it for", "thats it with", "thats all for",
        "that is all for", "thats enough of", "thats enough for", "enough of",
    ]) {
        return Some(Stop::Plain);
    }
    // "We're all done with the diagram".
    let mut r = ["we are ", "were ", "i am ", "im ", "you are ", "youre ", "we have ", "weve ", "i have ", "ive "].iter().find_map(|p| c.strip_prefix(p)).unwrap_or(&c);
    while let Some(x) = ["now ", "all ", "just ", "already ", "pretty much "].iter().find_map(|p| r.strip_prefix(p)) {
        r = x;
    }
    let done = ["done with ", "finished with ", "through with "].iter().any(|p| r.strip_prefix(p).is_some_and(thing))
        || matches!(r, "done drawing" | "finished drawing" | "done diagramming" | "done sketching" | "stopping the drawing");
    done.then_some(Stop::Plain)
}

/// Set phrases for a new drawing that name no picture ("turn the drawing on", "put this into a diagram"). `ready`: after
/// "it's time to" or "we're ready to".
fn start_phrase(w: &[String], ready: bool) -> Option<&'static str> {
    const TAILS: &[&str] = &[" please", " now", " here", " for us", " for me"];
    const INTO: &[&str] = &["put", "turn", "capture", "show", "make", "get", "map", "draw", "drawing", "sketch"];
    let c = w.join(" ");
    let mut c = c.as_str();
    while let Some(x) = TAILS.iter().find_map(|t| c.strip_suffix(t)) {
        c = x;
    }
    if ["turn", "switch"].iter().any(|v| c.strip_prefix(v).is_some_and(|r| matches!(r, " the drawing on" | " drawing on" | " on the drawing"))) || ready && c == "draw" {
        return Some("start a diagram");
    }
    if let Some(r) = c.strip_prefix("get the drawing ").or_else(|| c.strip_prefix("get the diagram ")) {
        return matches!(r, "going" | "started").then_some("start a diagram");
    }
    // "Draw along while I explain", "sketch as we talk".
    if let Some(r) = ["draw ", "drawing ", "sketch ", "sketching ", "draw this ", "sketch this ", "sketch this out "].iter().filter_map(|v| c.strip_prefix(v)).next_back() {
        let r = r.strip_prefix("along ").unwrap_or(r);
        let (how, talk) = r.rsplit_once(' ').unwrap_or((r, ""));
        let talks = matches!(talk, "talk" | "explain" | "speak" | "say" | "saying" | "explaining" | "discuss" | "discussing");
        if r == "along" || talks && matches!(how, "while i" | "while we" | "as i" | "as we" | "what i" | "what we" | "what im" | "what i am" | "what we are" | "what were") {
            return Some("start a diagram");
        }
    }
    if matches!(c, "drawing on" | "switch to drawing" | "go to drawing") {
        return Some("start a diagram");
    }
    if matches!(c, "drawing this" | "drawing that" | "sketching this" | "visualise this" | "visualize this" | "map this") {
        return Some("draw this");
    }
    // "Turn this into a flowchart", "put it on the whiteboard".
    let mut x = c.split(' ');
    let verb = x.next().is_some_and(|v| INTO.contains(&v));
    let into = verb && matches!(x.next(), Some("this" | "that" | "it")) && matches!(x.next(), Some("into" | "in" | "as" | "on")) && matches!(x.next(), Some("a" | "the" | "one"));
    let what = x.collect::<Vec<_>>().join(" ");
    (into && matches!(what.as_str(), "diagram" | "flowchart" | "flow chart" | "sketch" | "mind map" | "whiteboard" | "drawing")).then_some("draw this")
}

/// "Make us one new flow diagram of the shop": the words for a new drawing as the engine knows them ("start a diagram of
/// the shop"). `None`: it does not ask for one, or for something that only has a diagram in it.
pub fn start(w: &[String]) -> Option<String> {
    const VERBS: &[&str] = &[
        "start", "start with", "make", "create", "draw", "sketch", "begin", "do", "build", "get", "give", "have", "set up", "put together", "kick off", "need",
        "want", "i need", "we need", "i want", "we want", "id like", "i would like", "how about", "time for", "drawing", "making", "creating", "sketching",
        "open", "open up", "pull up", "bring up", "launch", "id love", "i would love",
    ];
    const NOUNS: &[&str] = &["diagram", "flowchart", "flow chart", "drawing", "sketch", "picture", "mind map", "whiteboard", "drawing board", "canvas", "new board", "blank board", "fresh board", "empty board"];
    // Another thing, or one that is there already.
    const OTHER: &[&str] = &[
        "slide", "slides", "page", "deck", "presentation", "keynote", "figma", "app", "doc", "document", "file", "folder", "email", "mail", "note", "notes",
        "old", "last", "previous", "same", "saved", "first",
    ];
    const ON: &[&str] = &["of", "about", "for", "on", "showing", "with", "to show", "that shows", "which shows", "explaining", "describing"];
    const DOING: &[&str] = &["drawing", "sketching", "diagramming"];
    const READY: &[&str] = &["its time to", "it is time to", "time to", "we are ready to", "were ready to", "im ready to", "i am ready to", "mind"];
    let w = &w[leads(w)..];
    let ready = READY.iter().filter_map(|p| starts(w, p)).max().filter(|n| *n < w.len()).unwrap_or(0);
    let w = &w[ready..];
    if let Some(known) = start_phrase(w, ready > 0) {
        return Some(known.into());
    }
    let word = |i: usize| w.get(i).map_or("", String::as_str);
    let mut k = VERBS.iter().filter_map(|v| starts(w, v)).max()?;
    // "Start making a …".
    if matches!(word(0), "start" | "begin") && k == 1 {
        k += VERBS.iter().filter_map(|v| starts(&w[1..], v)).max().unwrap_or(0);
    }
    let rest = |k: usize| -> Option<String> {
        if k == w.len() {
            return Some("start a diagram".into());
        }
        if w[k..].iter().take(6).any(|x| OTHER.contains(&x.as_str())) {
            return None;
        }
        // "For us": not what to draw.
        const WHOM: &[&str] = &["for us", "for me", "for this", "for that", "for everyone", "for everybody", "for the team", "for the room"];
        if let Some(n) = WHOM.iter().filter_map(|p| starts(&w[k..], p)).max() {
            return (k + n == w.len()).then(|| "start a diagram".into());
        }
        if let Some(n) = ON.iter().filter_map(|p| starts(&w[k..], p)).max().filter(|n| k + n < w.len()) {
            return Some(format!("start a diagram of {}", w[k + n..].join(" ")));
        }
        w[k..].iter().all(|x| matches!(x.as_str(), "please" | "now" | "then" | "here" | "together" | "going" | "started" | "quickly" | "us" | "me")).then(|| "start a diagram".into())
    };
    // "Turn the drawing on", "start sketching".
    if matches!(word(0), "start" | "begin") && DOING.contains(&word(k - 1)) && k == w.len() {
        return rest(k);
    }
    if matches!(word(k), "me" | "us") {
        k += 1;
    }
    let board = |i: usize| starts(w.get(i..).unwrap_or(&[]), "drawing board").is_some() || word(i) == "whiteboard";
    let the = word(k) == "the";
    if !matches!(word(k), "a" | "an" | "one" | "new" | "another" | "the") || the && !matches!(word(0), "start" | "begin" | "draw") && !board(k + 1) {
        return None;
    }
    k += 1;
    // "A quick flow diagram": a few words that say which.
    let (at, n) = (k..=k + 3).find_map(|at| Some((at, NOUNS.iter().filter_map(|n| starts(w.get(at..)?, n)).max()?)))?;
    if w[k..at].iter().any(|x| takes(x) || OTHER.contains(&x.as_str()) || is_speaker(x)) {
        return None;
    }
    // "Open a drawing", "get a picture of the menu": one that is there.
    let shows = matches!(word(0), "open" | "pull" | "bring" | "launch") && !w[k - 1..at + n].iter().any(|x| matches!(x.as_str(), "new" | "blank" | "fresh" | "empty"));
    let drawn = ["make", "making", "create", "creating", "draw", "drawing", "sketch", "sketching", "start", "begin", "build", "do", "put"].contains(&word(0));
    if shows && !board(at) && word(at) != "canvas" || word(at) == "picture" && !drawn {
        return None;
    }
    rest(at + n)
}

/// `text`, said to Robin or maybe to Robin, can end the drawing: a word for an end is in it and nothing takes it back.
/// The model decides what was meant, and this keeps a wrong answer from ending a drawing nobody spoke of ending.
/// `named`: only the words near the name count, or a plain end of the drawing ("you can stop drawing now") anywhere.
pub fn asks_end(text: &str, named: bool) -> bool {
    const NEAR: usize = 12;
    const ENDS: &[&str] = &[
        "stop", "stopping", "stopped", "end", "ending", "finish", "finished", "finishing", "done", "enough", "close", "closing", "quit", "exit", "over", "off",
        "wrap", "wrapping", "wrapped", "halt", "cease", "conclude", "complete", "completed", "through", "leave", "pack", "shut", "kill", "cancel", "break", "pause",
    ];
    const PHRASES: &[&str] = &["thats it", "that is it", "thats all", "that is all", "that will be all", "thatll be all", "no more", "call it", "all set", "good for now", "all good", "will do", "were good", "we are good", "call that", "put the pen down"];
    let w: Vec<String> = text.split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect();
    let near = |i: usize| !named || w.iter().enumerate().any(|(n, x)| is_name(x) && n.abs_diff(i) <= NEAR);
    let end = |i: usize| ENDS.contains(&w[i].as_str()) || PHRASES.iter().any(|p| starts(&w[i..], p).is_some());
    let near_end = |i: usize| near(i) && end(i);
    // "Don't stop", "we are not done yet". Not "we don't need any more, stop".
    let taken_back = |i: usize, ends: &dyn Fn(usize) -> bool| {
        let more = (i + 1..w.len().min(i + 6)).take_while(|&j| !ends(j)).any(|j| matches!(w[j].as_str(), "more" | "anymore" | "anything" | "else"));
        // "We are done here, aren't we", "don't you think": a question at the end. "Finish this before lunch": when.
        let asked = w[i].ends_with("nt") && w.get(i + 1).is_some_and(|x| matches!(x.as_str(), "we" | "you" | "it" | "they" | "i")) && w.len() <= i + 3 && !(i..w.len()).any(ends);
        let when = w[i] == "before" && (0..i).any(ends) && !(i..w.len()).any(ends);
        takes_back(&w[i]) && !more && !((asked || when) && (0..i).any(ends))
    };
    // The last plain end of the drawing. "Please do not stop drawing": its clause takes it back.
    let plain = (0..w.len()).rev().find(|&i| named && ends_drawing(&w, i));
    let kept = plain.is_some_and(|i| {
        let clause = (i + 1..w.len()).take(8).take_while(|&j| !matches!(w[j].as_str(), "because" | "since" | "as" | "so" | "and"));
        (i.saturating_sub(5)..i).chain(clause).any(|j| taken_back(j, &end))
    });
    match plain {
        Some(i) if near(i) && kept => false,
        Some(i) if !near(i) && !kept => true,
        _ => (0..w.len()).any(near_end) && !(0..w.len()).any(|i| near(i) && taken_back(i, &near_end)),
    }
}

/// The word at `i` ends the drawing with the next few words: "stop drawing", "finish the diagram", "wrap this up".
fn ends_drawing(w: &[String], i: usize) -> bool {
    const WHAT: &[&str] = &["drawing", "diagram", "sketching", "sketch", "picture", "whiteboard"];
    let next = &w[i + 1..w.len().min(i + 4)];
    match w[i].as_str() {
        "stop" | "end" | "finish" | "close" | "quit" | "exit" | "leave" | "done" => next.iter().any(|x| WHAT.contains(&x.as_str())),
        "wrap" => next.iter().any(|x| x == "up"),
        _ => false,
    }
}

/// Words that end a conversation: thanks, a compliment, a goodbye.
const CLOSING: &[&str] = &[
    "thanks", "thank", "cheers", "bye", "goodbye", "great", "perfect", "awesome", "brilliant", "excellent", "lovely", "wonderful", "amazing", "nice", "cool", "helpful", "useful",
];

/// `said` to Robin begins with a thank-you, a compliment, a goodbye or a dismissal, whatever follows.
pub fn is_closing(said: &str) -> bool {
    const BEFORE: &[&str] = &["so", "very", "many", "a", "big", "that", "thats", "this", "was", "is", "its", "it", "really", "ok", "okay", "well", "alright", "and", "all", "yeah", "right", "oh", "robin"];
    crate::look::is_dismissal(said) || said.split_whitespace().find(|w| !BEFORE.contains(w)).is_some_and(|w| CLOSING.contains(&w))
}

/// `said` to Robin is nothing but a goodbye, a compliment or a thank-you ("many thanks for the diagram", "bye"). Strict:
/// with any other word in it the model tells whether it asks for more ("great, can we make it red", "thanks, I have to go").
pub fn closes(said: &str) -> bool {
    const WITH: &[&str] = &[
        "so", "very", "much", "many", "a", "lot", "for", "the", "that", "thats", "this", "it", "its", "is", "was", "all", "really", "ok", "okay", "alright", "and", "yeah", "oh",
        "robin", "you", "your", "help", "helping", "good", "fine", "super", "diagram", "drawing", "picture", "today", "everyone", "everybody", "see", "tomorrow", "later",
    ];
    let mut w = said.split_whitespace();
    let only = said.split_whitespace().all(|x| CLOSING.contains(&x) || WITH.contains(&x));
    only && w.any(|x| CLOSING.contains(&x)) || matches!(said, "never mind" | "nevermind" | "forget it")
}

/// Said after an end was asked for, these words may take it back: "wait, not yet".
pub fn goes_on(text: &str) -> bool {
    text.split_whitespace().map(normalize).any(|w| takes_back(&w) || matches!(w.as_str(), "wait" | "hold" | "continue" | "sorry"))
}

fn takes_back(w: &str) -> bool {
    matches!(
        w,
        "not" | "never" | "without" | "before" | "until" | "till" | "unless" | "cannot" | "yet" | "keep" | "nobody" | "dont" | "doesnt" | "didnt" | "isnt" | "arent"
            | "wasnt" | "werent" | "wont" | "cant" | "shouldnt" | "havent" | "hasnt" | "wouldnt" | "mustnt"
    )
}

/// What words said to Robin, or maybe to Robin, ask about a box.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BoxOrder {
    /// "Draw a box for the checkout service", "so Robin, add the checkout service to the diagram".
    Yes,
    /// Nothing tells: "we need the checkout service on there too".
    Perhaps,
    /// They name the picture ("draw the checkout flow", "make that the title") or take something away.
    No,
}

/// `opens`: these are the first words of the drawing. "Draw our bakery" names the picture then, and orders a box later.
pub fn box_order(text: &str, opens: bool) -> BoxOrder {
    // One order may follow another, or a "no": each clause is read by itself, and so is what follows the name.
    let clauses = text.split(['.', ',', ';', ':', '!', '?']).map(|c| c.split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect::<Vec<_>>());
    let all: Vec<BoxOrder> = clauses.flat_map(|c| c.split(|w| is_name(w)).map(|c| clause_order(c, opens)).collect::<Vec<_>>()).collect();
    if all.contains(&BoxOrder::Yes) {
        BoxOrder::Yes
    } else if opens || all.contains(&BoxOrder::No) {
        BoxOrder::No
    } else {
        BoxOrder::Perhaps
    }
}

fn clause_order(w: &[String], opens: bool) -> BoxOrder {
    const PICTURE: &[&str] = &["diagram", "drawing", "flowchart", "map", "chart", "picture", "whiteboard", "title"];
    const SUBJECT: &[&str] = &["flow", "process", "architecture", "overview"];
    const AWAY: &[&str] = &["remove", "delete", "drop", "erase", "hide", "take", "undo", "without", "dont", "not", "never"];
    const PLACES: &[&str] = &["to", "in", "into", "on", "onto", "under", "below", "above", "beside", "near", "at", "from", "over", "inside"];
    const OTHERS: &[&str] = &["of", "for", "as", "with", "about", "showing"];
    let is = |list: &[&str], i: usize| w.get(i).is_some_and(|x| list.contains(&x.as_str()));
    let first = leads(w);
    let adds = is(ADDS, first);
    let boxed = (0..w.len()).find(|&i| is(BOXES, i));
    let end = boxed.unwrap_or(w.len());
    // "Add it to the diagram", "below the title": where it goes.
    let place = |i: usize| (first..i).rev().find(|&k| is(PLACES, k) || is(OTHERS, k)).is_some_and(|k| is(PLACES, k));
    let subject = !adds && is(DRAWS, first) && boxed.is_none();
    // "The title box" is a box.
    if (first..end).any(|i| (is(PICTURE, i) && boxed != Some(i + 1) || subject && is(SUBJECT, i)) && !place(i)) {
        return BoxOrder::No;
    }
    // After the box or the verb it says how to draw: "add a checkout box, but do not connect it". "No box for the shop"
    // takes one away, and the "no" of "no, draw a box" does not.
    let no_box = |i: usize| w[i] == "no" && is(BOXES, i + 1);
    let verb = if adds || is(DRAWS, first) { first } else { end };
    match (0..verb).find(|&i| is(AWAY, i) || no_box(i)) {
        Some(i) if i <= first => return BoxOrder::No,
        Some(_) => return BoxOrder::Perhaps,
        None => {}
    }
    let two = w.iter().any(|x| x == "and");
    if verb < w.len() && (boxed.is_some() || adds || !opens || two) {
        BoxOrder::Yes
    } else {
        BoxOrder::Perhaps
    }
}

/// These words ask for the box `label`, which the model draws in its answer to them. `request`: they were said to Robin
/// for sure.
pub fn asks_for(text: &str, opens: bool, request: bool, label: &str) -> bool {
    match box_order(text, opens) {
        BoxOrder::Yes => orders(text, label) || clauses(text).iter().any(|w| for_it(w)),
        BoxOrder::Perhaps => request && clauses(text).iter().any(|w| names_box(w, label)),
        BoxOrder::No => false,
    }
}

const BOXES: &[&str] = &["box", "boxes", "shape", "shapes", "node", "nodes", "block", "bubble"];
const DRAWS: &[&str] = &["draw", "create", "make", "sketch", "show", "bring", "restore"];
/// These put a part into the picture, so the thing after them is no picture: "add the payment process".
const ADDS: &[&str] = &["add", "include", "insert", "put", "place"];

fn clauses(text: &str) -> Vec<Vec<&str>> {
    text.split(['.', ',', ';', ':', '!', '?']).map(|c| c.split_whitespace().filter(|w| !normalize(w).is_empty()).collect()).collect()
}

/// The word at `i` can stand beside the name of a box and is no part of it: "there", "please", "connected".
fn beside(w: &[&str], i: usize) -> bool {
    const BESIDE: &[&str] = &[
        "there", "here", "too", "again", "now", "please", "first", "then", "so", "back", "today", "right", "left", "top", "bottom", "side", "middle", "corner", "once", "twice",
        "up", "down", "somewhere", "instead", "thanks", "thank", "connected", "linked", "joined", "attached", "colored", "coloured", "placed", "marked", "yes", "exactly",
        "one", "new", "another", "second", "third", "extra", "additional", "more", "big", "small", "need", "want", "have", "get", "could", "should", "must", "us", "me",
        "diagram", "drawing", "picture", "board", "whiteboard", "connect", "using",
    ];
    let x = normalize(w[i]);
    let x = x.as_str();
    // "The checkout service calls Stripe" goes on, and "order returns" is a name. So is "order message".
    let does = DOES.contains(&x) && w.get(i + 1).is_some_and(|n| !BOXES.contains(&normalize(n).as_str()));
    let known = [BESIDE, BOXES, DRAWS, ADDS, TAKES, THE, WHO, IS, LEADS].iter().any(|l| l.contains(&x)) && !matches!(x, "message" | "note" | "text");
    known || does || is_um(x) || is_name(x) || is_speaker(x) || takes_back(x)
}

/// Which words of the clause `w` are of the name `label`. "Payment" in "payment gateway" is not of "Payment Service":
/// the name there goes on to another thing.
fn of_name(w: &[&str], label: &str) -> Vec<bool> {
    let name = label_words(label);
    let mut is: Vec<bool> = w.iter().map(|x| label_words(x)).map(|x| !x.is_empty() && x.iter().all(|x| name.contains(x))).collect();
    let mut i = 0;
    while i < w.len() {
        let end = (i..w.len()).find(|&k| !is[k]).unwrap_or(w.len());
        if end > i && end < w.len() && !beside(w, end) && !same_thing(&w[i..=end].join(" "), label) {
            is[i..end].fill(false);
        }
        i = end + 1;
    }
    is
}

fn said(w: &[&str], is: &[bool]) -> Vec<String> {
    w.iter().zip(is).filter(|(_, is)| **is).flat_map(|(x, _)| label_words(x)).collect()
}

/// The clause names the box `label`: all of its name is there, but for the generic words, and not a longer name.
fn names_box(w: &[&str], label: &str) -> bool {
    let (said, name) = (said(w, &of_name(w, label)), telling_words(label));
    !name.is_empty() && name.iter().all(|x| said.contains(x))
}

/// The order `text` can mean the box `label`: it names it, or it says a word of the name and nothing else that tells
/// ("add a checkout box" for "Checkout Flow", and not "add a checkout database").
pub fn orders(text: &str, label: &str) -> bool {
    clauses(text).iter().any(|w| {
        let is = of_name(w, label);
        let said = said(w, &is);
        let part = || telling_words(label).iter().any(|x| said.contains(x)) && (0..w.len()).all(|i| is[i] || beside(w, i));
        names_box(w, label) || part()
    })
}

/// "Draw a box for it", "put that on the board": the model knows what is meant. Not "add a queue to this".
fn for_it(c: &[&str]) -> bool {
    let w: Vec<String> = c.iter().map(|x| normalize(x)).collect();
    let is = |list: &[&str], i: Option<usize>| i.and_then(|i| w.get(i)).is_some_and(|x| list.contains(&x.as_str()));
    (1..w.len()).filter(|&i| is(&["it", "that", "this"], Some(i))).any(|i| {
        let object = is(DRAWS, Some(i - 1)) || is(ADDS, Some(i - 1));
        let whose = is(&["for", "of"], Some(i - 1)) && (is(BOXES, i.checked_sub(2)) || is(&["one"], i.checked_sub(2)));
        (object || whose) && (i + 1 == w.len() || beside(c, i + 1))
    })
}

/// The order `text` asks for one more box with the name `label`, though the box `there` has a name like it: "add another
/// box called Redis", "a second worker box". Also by an exact name of its own: "add a box called Redis" beside "Redis Cache".
pub fn orders_another(text: &str, label: &str, there: &str) -> bool {
    const MORE: &[&str] = &["another", "second", "third", "fourth", "extra", "additional"];
    clauses(text).iter().any(|c| {
        let w: Vec<String> = c.iter().map(|x| normalize(x)).collect();
        let is = of_name(c, label);
        // The name begins at `j`, with all of its words that tell.
        let name = |j: usize| {
            let end = (j..w.len()).find(|&k| !is[k]).unwrap_or(w.len());
            let words = said(&c[j..end], &is[j..end]);
            (telling_words(label).iter().all(|x| words.contains(x))).then(|| c[j..end].join(" "))
        };
        (0..w.len()).any(|i| {
            let before = i.checked_sub(1).map_or("", |k| w[k].as_str());
            let more = MORE.contains(&w[i].as_str()) || w[i] == "more" && before == "one" || w[i] == "new" && !matches!(before, "the" | "our" | "this" | "that");
            let from = (i + 1..w.len()).find(|&k| !BOXES.contains(&w[k].as_str()) && !matches!(w[k].as_str(), "called" | "named" | "for" | "the")).unwrap_or(w.len());
            let called = matches!(w[i].as_str(), "called" | "named") && !same_words(label, there);
            more && name(from).is_some() || called && name(i + 1).is_some_and(|n| same_words(&n, label))
        })
    })
}

/// `text` gives the box `now` the name `new`: "rename sign in to welcome", "sign in should say welcome". Not "connect
/// login to redis", when the model sends the old name along.
pub fn renames(text: &str, now: &str, new: &str) -> bool {
    const RENAMES: &[&str] = &["rename", "renamed", "relabel"];
    const CHANGES: &[&str] = &["change", "make", "should", "now", "say", "says", "be", "replace", "instead", "call", "called", "name", "named", "label", "labelled", "labeled"];
    let w: Vec<String> = text.split_whitespace().map(normalize).collect();
    let words = label_words(text);
    let all = |l: &str| !label_words(l).is_empty() && label_words(l).iter().all(|x| words.contains(x));
    let any = |list: &[&str]| w.iter().any(|x| list.contains(&x.as_str()));
    // "Change it to welcome", "it should be called welcome".
    let it = w.windows(2).any(|p| match p[0].as_str() {
        "change" | "call" | "name" | "label" => matches!(p[1].as_str(), "it" | "that" | "this"),
        "be" | "is" | "its" => matches!(p[1].as_str(), "called" | "named" | "labelled" | "labeled"),
        _ => false,
    });
    all(new) && (any(RENAMES) || it || any(CHANGES) && all(now))
}

/// Robin's name, a normalised word.
pub fn is_name(w: &str) -> bool {
    matches!(w, "robin" | "robyn")
}

/// Words that need a thing after them, so a "the …" there still belongs to the order.
const TAKES: &[&str] = &[
    "to", "of", "for", "with", "from", "in", "on", "at", "into", "by", "under", "over", "above", "below", "behind", "beside", "near", "around", "between",
    "before", "after", "next", "inside", "outside", "across", "through", "past", "and", "or", "that", "which", "who", "where", "when", "while", "if", "until",
    "unless", "because", "since", "as", "than", "how", "what", "why", "like", "about", "called", "named", "titled", "labelled", "labeled", "saying", "says",
    "say", "note", "text", "message", "sure", "is", "are", "not", "only", "also", "just", "the", "a", "an", "our", "my", "their", "its", "this", "these",
    "those", "each", "every", "all", "both", "but", "towards", "without", "within", "per", "via", "off", "out", "along", "against", "showing", "show",
];
const THE: &[&str] = &["the", "a", "an", "our", "my", "their", "each", "every", "all", "these", "those", "this", "some", "no", "its", "his", "her", "your"];
const IS: &[&str] = &[
    "is", "are", "was", "were", "has", "have", "had", "does", "did", "do", "will", "can", "could", "would", "may", "might", "isnt", "arent", "wasnt", "cant",
    "wont", "doesnt", "never", "always",
];
const DOES: &[&str] = &[
    "sends", "goes", "calls", "runs", "reads", "writes", "stores", "checks", "gets", "takes", "works", "opens", "finds", "comes", "keeps", "uses", "talks",
    "handles", "feeds", "holds", "pulls", "pushes", "returns", "creates", "makes", "owns", "picks", "puts", "gives", "asks", "tells", "waits", "starts", "ends",
    "shows", "moves", "looks", "needs", "wants", "says", "sits", "happens", "means",
];
const WHO: &[&str] = &["it", "we", "i", "they", "he", "she", "there", "you"];

/// A clause of its own begins at `k`: "the balancer is managed by …", "and then the queue sends it", "it never writes".
/// The words so far then end there. In doubt they stay together.
pub fn clause(w: &[String], k: usize) -> bool {
    // A relative clause, or something else begins.
    const BREAKS: &[&str] = &["that", "which", "who", "where", "and", "or", "to", "from", "with", "called", "named", "the", "a", "an", "so", "if", "when", "while"];
    let word = |i: usize| w.get(i).map_or("", String::as_str);
    let j = (k..w.len()).find(|&i| !matches!(word(i), "and" | "then" | "so" | "but" | "now" | "ok" | "okay" | "yeah")).unwrap_or(w.len());
    if j == k && (k == 0 || TAKES.contains(&word(k - 1))) || j + 1 >= w.len() {
        return false;
    }
    let (first, next) = (word(j), word(j + 1));
    // "And it should be blue" is about what is asked for.
    let wish = |x: &str| matches!(x, "should" | "must" | "shall" | "needs" | "has" | "goes");
    // "The box we added" is one thing, "and we added it" goes on.
    if j == k && (is_speaker(first) && first != "lets" || matches!(first, "you" | "they" | "he" | "she")) {
        return false;
    }
    if WHO.contains(&first) {
        return !(TAKES.contains(&next) && !IS.contains(&next)) && !(matches!(first, "it" | "they" | "there" | "you") && wish(next));
    }
    if matches!(first, "here" | "heres" | "thats" | "theres" | "that") {
        return first != "that" || IS.contains(&next);
    }
    if is_speaker(first) {
        return true;
    }
    if !THE.contains(&first) {
        return false;
    }
    for i in j + 1..w.len().min(j + 7) {
        let x = word(i);
        if IS.contains(&x) {
            return true;
        }
        if i > j + 1 && DOES.contains(&x) && i + 1 < w.len() {
            return true;
        }
        if BREAKS.contains(&x) {
            return false;
        }
    }
    false
}

/// The people talking, as the subject of a clause: "we go on", "let's look".
pub fn is_speaker(w: &str) -> bool {
    matches!(w, "we" | "i" | "ill" | "im" | "ive" | "id" | "well" | "were" | "weve" | "wed" | "let" | "lets")
}

/// The words name a part of a drawing.
fn names_part(w: &[String]) -> bool {
    const PARTS: &[&str] = &[
        "box", "boxes", "node", "nodes", "arrow", "arrows", "shape", "shapes", "circle", "circles", "square", "rectangle", "line", "lines", "label", "labels", "title",
        "group", "diagram", "step", "steps",
    ];
    w.iter().any(|x| PARTS.contains(&x.as_str()))
}

/// Words after "stop drawing" that say it is about how to draw, not that it is over.
pub fn about_drawing(w: &[String]) -> bool {
    let later = w.iter().any(|x| matches!(x.as_str(), "later" | "tomorrow" | "monday" | "tuesday" | "wednesday" | "thursday" | "friday"))
        || w.windows(2).any(|p| p[0] == "next" && p[1] != "to" || p[0] == "another");
    !later && (names_part(w) || w.iter().any(|x| matches!(x.as_str(), "instead" | "draw" | "drawing" | "drawn" | "only")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn an_end_the_model_asks_for_needs_a_word_for_it() {
        for t in ["we can wrap this up", "ok thats it for the picture", "no more drawing please", "we dont need anything more so stop", "leave it there"] {
            assert!(asks_end(t, false), "{t}");
        }
        for t in ["i think we are done here dont you think", "we are finished here arent we", "lets finish this before lunch"] {
            assert!(asks_end(t, false), "{t}");
        }
        for t in ["arent we done", "before we finish add a cache", "we are done but dont you stop", "add a box called refunds", "dont stop yet", "we are not done", "keep going until we finish", "never finish it", "are we done yet"] {
            assert!(!asks_end(t, false), "{t}");
        }
        // In talk only what is said near the name.
        assert!(asks_end("the queue feeds the workers, and Robin, I guess we are finished here", true));
        assert!(!asks_end("Robin likes this part. The shop takes the order, then it asks the bank for the money, and the job is done", true));
        for t in [
            "we can stop drawing here can't we Robin",
            "Robin I think we finish the drawing before lunch",
            "please do not stop drawing the trucks because the people in the back want to see where they all go in the evening okay now we are done here Robin",
        ] {
            assert!(asks_end(t, true), "{t}");
        }
    }

    #[test]
    fn a_clause_begins_at_its_subject_and_not_inside_the_order() {
        for (order, rest, is) in [
            ("add a cache before the gateway", "the cache is run by another team", true),
            ("paint the shop green", "and the queue holds ten orders", true),
            ("add a box called refunds", "and then the shop sends the money back", true),
            ("add a cache for the shop", "it never writes", true),
            ("add a cache and connect it to", "the box that is on the left", false),
            ("add a box for the shop", "and a box for the bank", false),
            ("add a box", "and it should be blue", false),
            ("add a note saying", "the queue is full", false),
        ] {
            let (order, rest) = (words(order), words(rest));
            assert_eq!(clause(&[&order[..], &rest[..]].concat(), order.len()), is, "{order:?} {rest:?}");
        }
    }

    #[test]
    fn an_order_for_a_box_is_told_from_the_name_of_the_picture() {
        use BoxOrder::*;
        for (want, opens, said) in [
            (Yes, false, &[
                "draw a box for the checkout service", "Please add a checkout box.", "add the checkout service", "can we have a box for the checkout service",
                "so Robin, add a checkout box there", "we need the stock too, Robin, please put the checkout service next to it",
                // Where it goes, a "no" before the order, and how to draw it.
                "add the checkout service to the diagram", "put the checkout service in our diagram", "draw the checkout service on the whiteboard",
                "add the checkout service below the title", "no, draw a box for the checkout service", "no draw a box for the checkout service",
                "No, add the checkout service.", "that is wrong, add the checkout service", "so Robin please add the checkout service", "add a checkout box, not connected to anything", "add a checkout box not connected to anything",
                "draw the checkout service but dont connect it", "add the payment process", "draw the payment process box", "add a map box", "restore the checkout service", "draw it",
            ][..]),
            (Perhaps, false, &[
                "we need the checkout service on there too", "there is no box for the checkout service", "publish the invoice event and let the mailer pick it up",
                "Robin likes the checkout service",
            ][..]),
            (No, false, &[
                "start a diagram of the checkout service. Make that the title.", "draw the checkout flow", "draw a diagram of the shop with a box for each part",
                "add the checkout service as the title", "remove the checkout box", "don't add a box for the checkout service", "no box for the checkout service",
                "please remove the checkout box", "the shops add the orders, Robin, undo that",
            ][..]),
            // The first words of the drawing say what it is about.
            (No, true, &["draw our checkout service", "sketch our bakery", "we need the checkout service"][..]),
            (Yes, true, &["draw a box for the checkout service", "add the checkout service", "draw the checkout service and the bank"][..]),
        ] {
            for t in said {
                assert_eq!(box_order(t, opens), want, "{t}");
            }
        }
    }

    #[test]
    fn words_to_robin_ask_for_the_box_they_name() {
        let asks = |text: &str, request: bool| asks_for(text, false, request, "Checkout Service");
        for yes in ["we need the checkout service on there too", "yes exactly add the checkout service", "add a box for it", "put it on the board"] {
            assert!(asks(yes, true), "{yes}");
        }
        // Another box, no box, and talk with the name in it.
        for (no, request) in [
            ("add a box for the bank", true), ("we need the bank on there too", true), ("undo that", true), ("make the checkout service the title", true),
            ("Robin likes the checkout service", false),
        ] {
            assert!(!asks(no, request), "{no}");
        }
        assert!(asks("so Robin, draw a box for it", false));
    }
}
