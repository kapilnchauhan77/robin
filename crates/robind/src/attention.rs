//! Wake words and the follow-up window.
use crate::apps::normalize;

pub const FOLLOW_MS: f64 = 8000.0;
/// After Robin answers a question, a conversation: for this long, questions and commands need no wake word. Each
/// answer opens it again.
pub const TALK_MS: f64 = 20_000.0;

/// "Robin," with a comma after the name: spoken to Robin ("Robin, the mic is at the top"), unlike talk that has the
/// name in it ("Robin and I went", "Robin Williams was funny").
pub fn wake_with_comma(text: &str) -> bool {
    // The name opens the first or the last sentence (where a wake word counts), and a comma follows it.
    let t = text.to_lowercase();
    let sentences: Vec<&str> = t.split(['.', '?', '!']).map(str::trim).filter(|s| !s.is_empty()).collect();
    let opens = |s: &str| {
        let mut s = s;
        for p in ["hey ", "hey, ", "ok ", "ok, ", "okay ", "okay, "] {
            if let Some(r) = s.strip_prefix(p) {
                s = r.trim_start();
            }
        }
        ["robin", "robyn"].iter().any(|w| s.strip_prefix(w).is_some_and(|r| r.trim_start().starts_with(',')))
    };
    sentences.first().is_some_and(|s| opens(s)) || sentences.last().is_some_and(|s| opens(s))
}

/// Spellings of "Robin" the recogniser produces for the name. Only spellings seen in recordings of the name, and
/// that are not ordinary words ("robbing", "Ruben" stay out).
fn is_robin(w: &str) -> bool {
    matches!(w, "robin" | "robyn")
}

/// `norm` is normalised text. If it starts with a wake word, returns the remainder.
pub fn strip_wake(norm: &str) -> Option<String> {
    let t: Vec<&str> = norm.split(' ').filter(|s| !s.is_empty()).collect();
    let n = match t.as_slice() {
        [w, ..] if is_robin(w) => 1,
        ["hey" | "ok" | "okay", w, ..] if is_robin(w) => 2,
        _ => return None,
    };
    Some(t[n..].join(" "))
}

pub fn strip_wake_raw(text: &str) -> Option<String> {
    strip_wake(&normalize(text))
}

/// Verbs that tell about Robin instead of asking it ("Robin said the API is slow", "Robin started drawing the new
/// flow yesterday"). With more words after them the utterance is room talk, never a request or a command.
const TELLS: &[&str] = &[
    "said", "says", "started", "stopped", "was", "were", "did", "told", "tells", "went", "made", "had", "asked",
    "wanted", "thought", "knew", "mentioned", "drew", "showed", "wrote", "came", "got", "gave", "took", "used",
    "built", "tried", "added", "missed", "forgot", "heard", "saw", "looked", "opened", "closed", "finished", "ended",
];

/// `rest` (normalised, after the wake word) tells about Robin: a past-tense verb followed by more words, and not one
/// of the exact misheard commands ("started a diagram", "stopped drawing").
pub fn is_room_talk(rest: &str) -> bool {
    let mut words = rest.split_whitespace();
    let Some(first) = words.next() else { return false };
    (TELLS.contains(&first) || DESCRIBES.contains(&first))
        && words.next().is_some()
        && crate::diagram::trigger::parse(rest).is_none()
}

/// Present-tense words that describe Robin ("Robin keeps mishearing me", "Robin can't hear me").
const DESCRIBES: &[&str] = &[
    "keeps", "cant", "cannot", "isnt", "doesnt", "didnt", "wont", "always", "sucks", "needs", "seems", "hates",
    "likes",
];

/// The wake word counts at the start of the utterance or at the start of its LAST sentence only: the recogniser
/// sometimes joins the tail of room talk ("By the way.") onto a command. Returns the raw text before the wake
/// sentence ("" when the wake word starts the utterance) and the normalised words after the wake word. Room talk
/// about Robin ("Robin said the API is slow") is not a wake.
pub fn split_wake(text: &str) -> Option<(String, String)> {
    split_any(text).filter(|(_, rest, wake)| !tells(rest, wake)).map(|(pre, rest, _)| (pre, rest))
}

/// The utterance names Robin where a wake word would be, but tells about it ("Robin said the API is slow").
pub fn tells_about_robin(text: &str) -> bool {
    split_any(text).is_some_and(|(_, rest, wake)| tells(&rest, wake))
}

pub(crate) enum Wake {
    None,
    Addressed(String),
    Tells,
    AboutPerson,
}

/// Classify the wake sentence once. A stronger room-talk match also rules out a trailing wake.
pub(crate) fn classify_wake(text: &str, drawing: bool) -> Wake {
    let Some((_, rest, wake)) = split_any(text) else { return Wake::None };
    if tells(&rest, wake) {
        Wake::Tells
    } else if drawing && about_person_at_wake(&rest, wake) {
        Wake::AboutPerson
    } else {
        Wake::Addressed(rest)
    }
}

/// Words that also open a question to Robin ("Robin, did I miss anything?", "Robin, was that the right file?").
const AUXILIARIES: &[&str] = &["did", "was", "were", "had", "cant", "isnt", "doesnt", "didnt", "wont"];

/// The sentence ends in a tag question ("…, right", "… wasn't he"): its "?" asks a person about Robin, not Robin.
fn ends_in_tag(sentence: &str) -> bool {
    let tag = |s: &str| {
        let s = normalize(s);
        let w: Vec<&str> = s.split_whitespace().collect();
        let person = |p: &str| matches!(p, "he" | "she" | "it" | "they" | "you" | "we" | "i");
        match w.as_slice() {
            [.., a, p] if person(p) => matches!(
                *a, "wasnt" | "werent" | "didnt" | "isnt" | "arent" | "hasnt" | "hadnt" | "doesnt" | "dont" | "wont" | "cant" | "couldnt" | "wouldnt"
            ),
            _ => false,
        }
    };
    let short = |s: &str| {
        matches!(
            normalize(s).as_str(),
            "right" | "correct" | "yeah" | "huh" | "eh" | "no" | "dont you think" | "was he" | "was it" | "did he" | "did it" | "can he" | "can it"
                | "will he" | "will it" | "does he" | "does it" | "is he" | "is it"
        )
    };
    tag(sentence) || sentence.rsplit_once(',').is_some_and(|(_, last)| short(last))
}

/// `is_room_talk`, unless it is asked of Robin: an auxiliary after "Robin," or in a sentence that ends with "?" and
/// not with a tag.
/// `wake`: the raw text from the wake sentence on.
fn tells(rest: &str, wake: &str) -> bool {
    let asked = || {
        let end = wake.find(['.', '?', '!']).unwrap_or(wake.len());
        wake_with_comma(&wake[..end]) || (wake[end..].starts_with('?') && !ends_in_tag(&wake[..end]))
    };
    // "Robin we're done": not "Robin were".
    let we_are = rest.starts_with("were ") && wake.to_lowercase().replace('\u{2019}', "'").contains(" we're ");
    is_room_talk(rest) && !we_are && !(rest.split_whitespace().next().is_some_and(|w| AUXILIARIES.contains(&w)) && asked())
}

/// The raw text before the wake sentence, the normalised words after the wake word, and the raw text from the wake
/// sentence on.
fn split_any(text: &str) -> Option<(String, String, &str)> {
    // The wake word must sit inside the first sentence: "Okay. Robin said ..." is not "okay Robin".
    let first = text.split(['.', '?', '!']).next().unwrap_or("");
    if first.len() == text.len() {
        return strip_wake_raw(text).map(|rest| (String::new(), rest, text));
    }
    Some(if strip_wake_raw(first).is_some() {
        (String::new(), strip_wake_raw(text)?, text)
    } else {
        let mut last = 0;
        let mut start = 0;
        for (i, c) in text.char_indices() {
            if matches!(c, '.' | '?' | '!') {
                if !normalize(&text[start..i]).is_empty() {
                    last = start;
                }
                start = i + c.len_utf8();
            }
        }
        if !normalize(&text[start..]).is_empty() {
            last = start;
        }
        (text[..last].trim().to_string(), strip_wake_raw(&text[last..])?, &text[last..])
    })
}

/// While drawing: the sentence that begins with the name tells about somebody ("Robin is on leave", "Robin from support
/// reads it", "Robin owns the queue"). With a comma after the name, or a "?", it is said to Robin.
pub fn about_person(text: &str) -> bool {
    let Some((_, rest, wake)) = split_any(text) else { return false };
    about_person_at_wake(&rest, wake)
}

fn about_person_at_wake(rest: &str, wake: &str) -> bool {
    let end = wake.find(['.', '?', '!']).unwrap_or(wake.len());
    if wake_with_comma(&wake[..end]) || wake[end..].starts_with('?') || crate::diagram::trigger::parse(rest).is_some() {
        return false;
    }
    let mut w = rest.split_whitespace();
    let (Some(first), Some(next)) = (w.next(), w.next()) else { return false };
    // "Robin can you", "robin did we": asked.
    let asks = matches!(next, "you" | "we" | "i" | "it" | "this" | "that" | "the");
    let is = matches!(
        first,
        "is" | "was" | "has" | "had" | "will" | "would" | "does" | "did" | "can" | "could" | "should" | "might" | "may" | "must" | "from" | "and" | "or" | "who"
            | "with" | "never" | "himself" | "herself"
    );
    let asks = asks && !matches!(first, "from" | "and" | "or" | "who" | "with" | "never");
    // "Robin owns the queue": a verb, as nothing Robin is told to do begins with one that ends like this.
    let does = first.len() > 3 && first.ends_with('s') && !first.ends_with("ss") && !crate::diagram::trigger::is_known_s(first);
    is && !asks || does
}

/// The raw text from the wake sentence on, when the utterance is for Robin.
pub fn from_wake(text: &str) -> Option<&str> {
    split_any(text).filter(|(_, rest, wake)| !tells(rest, wake)).map(|(_, _, wake)| wake.trim_start())
}

/// The name at the end, or a restart after it: "open his chat, Robin" gives "open his chat", "open his chat Robin, open
/// his chat" gives "open his chat". The recogniser must show a break next to the name: a comma or a full stop before a
/// final "Robin" (and at most 6 words before it), or a comma right after a "Robin" that the command follows. The caller
/// accepts the rest only when it is a command or a correction.
pub fn trailing_wake(text: &str) -> Option<String> {
    let raw: Vec<&str> = text.split_whitespace().collect();
    let i = raw.iter().rposition(|w| is_robin(&normalize(w))).filter(|&i| i > 0)?;
    let join = |ws: &[&str]| ws.iter().map(|w| normalize(w)).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let last = raw[i + 1..].iter().all(|w| normalize(w).is_empty());
    let rest = if last {
        let before = join(&raw[..i]);
        let pause = raw[i - 1].ends_with([',', '.', ';', '\u{2014}']);
        (pause && before.split_whitespace().count() <= 6).then_some(before)?
    } else {
        raw[i].ends_with(',').then(|| join(&raw[i + 1..]))?
    };
    (!rest.is_empty()).then_some(rest)
}

/// The talk before a command that follows "Robin," inside a sentence ("the queue feeds the workers, Robin, rename the
/// queue"). Not when it is the command itself, said again after the name.
pub fn talk_before_name(text: &str) -> Option<String> {
    let rest = trailing_wake(text).filter(|r| r.split_whitespace().count() >= 2)?;
    let raw: Vec<&str> = text.split_whitespace().collect();
    let i = raw.iter().rposition(|w| is_robin(&normalize(w)))?;
    let before = raw[..i].join(" ");
    let last = raw[i + 1..].iter().all(|w| normalize(w).is_empty());
    (!last && !rest.contains(&normalize(&before))).then_some(before)
}

/// Words that point at the target on screen, which a correction must have.
const POINTS: &[&str] = &["its", "it is", "right there", "right here", "on the screen", "that one", "the other", "not that", "the one"];

/// "No, it's the one at the top", "it's right there": the user corrects what Robin just did. At least 4 words, an
/// opening "no", "nope", "wrong" or "it's right there", and a word pointing at the target ("it's", "right there", "on
/// the screen", "that one", "the other", "not that", "the one"). "No thanks, that's all" and "no I don't think so" are
/// not corrections.
pub fn is_correction(norm: &str) -> bool {
    let w: Vec<&str> = norm.split_whitespace().collect();
    let padded = format!(" {norm} ");
    w.len() >= 4
        && (matches!(w[0], "no" | "nope" | "wrong") || norm.starts_with("its right there") || norm.starts_with("it is right there"))
        && POINTS.iter().any(|p| padded.contains(&format!(" {p} ")))
}

/// Everything after the wake word, when the utterance is for Robin (see `split_wake`).
pub fn find_wake(text: &str) -> Option<String> {
    split_wake(text).map(|(_, rest)| rest)
}

/// Tracks the end of the last utterance that was for Robin and ran a command.
#[derive(Debug, Default, Clone)]
pub struct Follow {
    last_end: Option<f64>,
    talk_until: Option<f64>,
    /// The `last_end` that a question or its answer set.
    answer_end: Option<f64>,
}

impl Follow {
    pub fn touch(&mut self, now: f64) {
        self.last_end = Some(now);
    }
    /// Robin answered: a conversation is open for TALK_MS.
    pub fn converse(&mut self, now: f64) {
        self.talk_until = Some(now + TALK_MS);
        self.answered(now);
    }
    /// A question was asked, or its answer came or was said to its end: the window runs from here.
    pub fn answered(&mut self, now: f64) {
        self.last_end = Some(now);
        self.answer_end = Some(now);
    }
    /// The user closed the answer: what it and its question opened is over. The window of a later command stays.
    pub fn close_answer(&mut self) {
        self.talk_until = None;
        if self.last_end == self.answer_end {
            self.last_end = None;
        }
    }
    pub fn is_open(&self, now: f64) -> bool {
        self.last_end.is_some_and(|e| now - e <= FOLLOW_MS) || self.is_talking(now)
    }
    /// "Robin, thanks", Esc, or a cleared question: the conversation is over.
    pub fn end_talk(&mut self) {
        self.talk_until = None;
    }
    pub fn is_talking(&self, now: f64) -> bool {
        self.talk_until.is_some_and(|t| now <= t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_name_at_the_end_or_before_a_restart() {
        assert_eq!(trailing_wake("open his chat Robin, open his chat").as_deref(), Some("open his chat"));
        assert_eq!(trailing_wake("No, Mexican is right there, Robin.").as_deref(), Some("no mexican is right there"));
        assert_eq!(trailing_wake("open the door, Robin").as_deref(), Some("open the door"));
        // No break before the name, more than 6 words, or the name alone: not a wake.
        assert_eq!(trailing_wake("I had lunch with Robin"), None);
        assert_eq!(trailing_wake("no Mexican is right there on the screen, Robin"), None);
        assert_eq!(trailing_wake("open his chat Robin open his chat"), None);
        assert_eq!(trailing_wake("Robin"), None);
        assert!(is_correction("no mexican is right there on the screen") && is_correction("its right there on the left") && is_correction("no the one at the top"));
        for not in ["no", "open notes", "no thanks thats all", "no i dont think so", "no its fine"] {
            assert!(!is_correction(not), "{not}");
        }
    }

    #[test]
    fn wake_words() {
        assert_eq!(strip_wake_raw("Robin, open Calculator."), Some("open calculator".into()));
        assert_eq!(strip_wake_raw("Hey Robin launch x"), Some("launch x".into()));
        assert_eq!(strip_wake_raw("OK, Robin! open x"), Some("open x".into()));
        assert_eq!(strip_wake_raw("okay robin quit x"), Some("quit x".into()));
        assert_eq!(strip_wake_raw("Robin"), Some("".into()));
        assert_eq!(strip_wake_raw("Robyn, quit Notes."), Some("quit notes".into()));
        assert_eq!(strip_wake_raw("Hey Robyn open x"), Some("open x".into()));
        assert_eq!(strip_wake_raw("robbing open x"), None);
        assert_eq!(strip_wake_raw("Ruben open x"), None);
        assert_eq!(strip_wake_raw("open calculator"), None);
        assert_eq!(strip_wake_raw("tell robin to open x"), None);
        assert_eq!(strip_wake_raw("robinson open x"), None);
        assert_eq!(find_wake("By the way. Okay, Robin, open calculator."), Some("open calculator".into()));
        assert_eq!(find_wake("Robin, open calculator."), Some("open calculator".into()));
        assert_eq!(find_wake("I said robin. open calculator."), None);
        // start of the utterance counts, whatever follows
        assert_eq!(find_wake("Robin, open x. And then something."), Some("open x and then something".into()));
        // only the last sentence otherwise
        assert_eq!(find_wake("Okay. Robin said open Music. Later."), None);
        assert_eq!(find_wake("We watched Batman last night. Robin, start Music."), Some("start music".into()));
        assert_eq!(find_wake("Okay. Then robin, open x. By the way."), None);
        assert_eq!(find_wake("Did you ask Robin? No."), None);
    }
    #[test]
    fn talk_about_robin_is_not_for_robin() {
        assert_eq!(find_wake("Robin said the API is slow."), None);
        assert_eq!(find_wake("Robin started drawing the new flow yesterday."), None);
        assert_eq!(find_wake("Robin was great today."), None);
        assert_eq!(find_wake("Robin stopped working again."), None);
        assert_eq!(find_wake("The API is slow. Robin said so."), None);
        // an auxiliary asks Robin only with a comma after the name or a question mark
        for (asked, rest) in [("Robin, did I miss anything?", "did i miss anything"), ("Robin did I miss anything?", "did i miss anything"), ("Okay then. Robin, was that the right file", "was that the right file")] {
            assert_eq!(find_wake(asked).as_deref(), Some(rest));
        }
        for told in ["Robin did the deck yesterday.", "Robin did the deck. Right?", "Robin, said the API is slow?"] {
            assert_eq!(find_wake(told), None, "{told}");
        }
        // a tag question is asked of a person; "right" without a comma before it is part of a question to Robin
        for told in ["Robin was great today, wasn't he?", "Robin was great today wasn\u{2019}t he?", "Robin did the deck, right?", "Robin can't hear me, can he?"] {
            assert_eq!(find_wake(told), None, "{told}");
        }
        assert_eq!(find_wake("Robin was that right?").as_deref(), Some("was that right"));
        assert_eq!(find_wake("Robin did Dana reply?").as_deref(), Some("did dana reply"));
        // the exact misheard commands still count
        assert_eq!(find_wake("Robin, started a diagram."), Some("started a diagram".into()));
        assert_eq!(find_wake("Robin stopped drawing."), Some("stopped drawing".into()));
        // a past-tense word alone is not talk, and present-tense commands are untouched
        assert_eq!(find_wake("Robin, started."), Some("started".into()));
        assert_eq!(find_wake("Robin, add a box called Payments."), Some("add a box called payments".into()));
    }
    #[test]
    fn text_before_the_wake_sentence() {
        assert_eq!(split_wake("The API writes to Postgres. Robin, add that."), Some(("The API writes to Postgres.".into(), "add that".into())));
        assert_eq!(split_wake("Robin, add that."), Some((String::new(), "add that".into())));
        assert_eq!(split_wake("The API writes to Postgres."), None);
    }
    #[test]
    fn follow_window() {
        let mut f = Follow::default();
        assert!(!f.is_open(0.0));
        f.touch(1000.0);
        assert!(f.is_open(9000.0));
        assert!(!f.is_open(9000.1));
    }
}
