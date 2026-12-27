//! Voice language (docs/PROTOCOL.md, "Voice language"). Robin listens in one language. English is the default and stays in
//! the English code. Every other language has its own short path (`Engine::on_other_language`) that reads words from
//! `tongues.json` and never sees an English list.
//!
//! Three languages are told apart, and the difference is what keeps a wrong yes from approving anything:
//! - **selected**: what `voice_language` says in settings.json (`System`, a language, or absent for English);
//! - **wanted**: what the app turned the selection into (`System` becomes the Mac's language, or English when Robin has
//!   no checked table for it);
//! - **active**: the language the recogniser really runs in. After a failed download it may still be the old one.
//!
//! A spoken yes counts only while all three agree, and agreed when the OK card came up ([`Voice::spoken_yes`]).
use crate::apps::normalize;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The table that ships with the daemon.
const TABLE: &str = include_str!("tongues.json");

pub const ENGLISH_LOCALES: [&str; 2] = ["en-US", "en-GB"];

/// The canonical spelling of an explicit English choice.
pub fn english_locale(locale: &str) -> Option<&'static str> {
    let locale = key(locale);
    ENGLISH_LOCALES.into_iter().find(|tag| tag.eq_ignore_ascii_case(&locale))
}

/// What a sentence says in one language ([`read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// No name and nothing a table understands without it.
    NotForRobin,
    /// Only the name.
    NameOnly,
    Stop,
    No,
    Wait,
    GoOn,
    /// The whole sentence is in the language's yes list. `counts`: the name came first, or the sentence is one of the
    /// phrases that count alone. A yes that does not count does nothing.
    Yes { counts: bool },
    /// "öffne Notizen": the name of an app, normalised. Only with the name.
    Open(String),
    /// A question, as the user said it, after the name.
    Question(String),
    /// Anything else with the name, as the user said it: a task.
    Order(String),
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    version: u32,
    languages: BTreeMap<String, RawLang>,
}

#[derive(Deserialize)]
struct RawLang {
    checked: bool,
    locales: Vec<String>,
    english_name: String,
    own_name: String,
    spaced: bool,
    names: Vec<String>,
    say_yes: String,
    stop: Vec<String>,
    no: Vec<String>,
    wait: Vec<String>,
    go_on: Vec<String>,
    yes: Vec<String>,
    yes_alone: Vec<String>,
    open: Vec<String>,
    question_words: Vec<String>,
    question_end: Vec<String>,
}

/// An "open X" pattern: what stands before the app's name and after it, both normalised.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    before: String,
    after: String,
}

/// One language of the table, every word already normalised.
#[derive(Debug, Clone)]
pub struct Lang {
    pub code: String,
    /// A speaker has read the table and recordings showed that the recogniser hears the name. Only then is the language
    /// offered, and only then can a spoken yes count in it.
    pub checked: bool,
    pub locales: Vec<String>,
    pub english_name: String,
    pub own_name: String,
    spaced: bool,
    names: Vec<String>,
    say_yes: String,
    stop: Vec<String>,
    no: Vec<String>,
    wait: Vec<String>,
    go_on: Vec<String>,
    yes: Vec<String>,
    yes_alone: Vec<String>,
    open: Vec<Pattern>,
    question_words: Vec<String>,
    question_end: Vec<String>,
}

/// What a card says to the user about a spoken yes (the last line of the OK card, hands.rs).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CardWords {
    /// English as ever: `Click “Send” or say “yes”.`
    #[default]
    English,
    /// A spoken yes counts and these are the words: `Click “Send” or say “Robin, ja”.`
    Say(String),
    /// A spoken yes cannot count here: the card says to click.
    ClickOnly,
}

/// English refusals count in every session: a stop in the wrong language still stops.
const ENGLISH_STOP: &[&str] = &["stop", "stop it", "stop that", "cancel", "cancel that", "cancel it"];
/// What opens a sentence that never approves, in English.
const ENGLISH_REFUSE: &[&str] = &["no", "nope", "nah", "stop", "cancel", "wait", "hold on", "not", "dont", "never mind", "nevermind"];
/// English yes words: in no table's yes list.
const ENGLISH_YES: &[&str] = &["yes", "yeah", "yep", "ok", "okay", "sure", "do it", "go ahead", "send it", "confirm", "approve"];

fn norm(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    // `normalize` composes too: a decomposed "sí" must not turn into "si".
    normalize(&s.nfc().collect::<String>())
}

fn norm_all(list: &[String]) -> Vec<String> {
    list.iter().map(|s| norm(s)).filter(|s| !s.is_empty()).collect()
}

/// `rest` is `phrase`, or starts with it as whole words, or (for scripts without spaces) with its characters.
fn leads(rest: &str, phrase: &str, spaced: bool) -> bool {
    rest == phrase || (spaced && rest.strip_prefix(phrase).is_some_and(|r| r.starts_with(' '))) || (!spaced && rest.starts_with(phrase))
}

impl Lang {
    fn in_list(list: &[String], r: &str) -> bool {
        list.iter().any(|p| p == r)
    }

    /// Whether `r` (normalised, after the name) begins with one of this language's stops, nos or waits.
    fn refuses(&self, r: &str) -> bool {
        [&self.stop, &self.no, &self.wait].into_iter().flatten().any(|p| leads(r, p, true) || (!self.spaced && r.starts_with(p.as_str())))
    }

    /// The name at the start of `raw`, and what follows it. The name stands first: Japanese and Chinese have no spaces
    /// and the name counts when the sentence starts with it. "Robinson" is not the name.
    fn after_name<'a>(&self, raw: &'a str) -> Option<&'a str> {
        let raw = raw.trim_start_matches(|c: char| !c.is_alphanumeric());
        let mut seen = String::new();
        for (i, c) in raw.char_indices() {
            seen.push(c);
            let n = norm(&seen);
            if self.names.contains(&n) {
                let rest = &raw[i + c.len_utf8()..];
                // A longer word that only begins like the name is another word. (Not for scripts without spaces.)
                let glued = c.is_ascii_alphanumeric() && rest.chars().next().is_some_and(|x| x.is_ascii_alphanumeric());
                if !glued {
                    return Some(rest.trim_start_matches(|c: char| !c.is_alphanumeric()));
                }
            }
            if n.chars().count() > self.names.iter().map(|x| x.chars().count()).max().unwrap_or(0) {
                return None;
            }
        }
        None
    }

    fn open_target(&self, r: &str) -> Option<String> {
        self.open.iter().find_map(|p| {
            let mid = r.strip_prefix(p.before.as_str())?.strip_suffix(p.after.as_str())?;
            // Words must be whole: "öffne" is not the start of "öffnen".
            let apart = |at_start: bool, part: &str, rest: &str| part.is_empty() || !self.spaced || if at_start { rest.starts_with(' ') } else { rest.ends_with(' ') };
            (apart(true, &p.before, mid) && apart(false, &p.after, mid)).then(|| mid.trim().to_string()).filter(|m| !m.is_empty())
        })
    }

    fn asks(&self, raw: &str, r: &str) -> bool {
        // Without spaces a question word may stand anywhere ("这个按钮在哪里").
        let word = |w: &String| if self.spaced { leads(r, w, true) } else { r.contains(w.as_str()) };
        raw.contains('?')
            || raw.contains('\u{FF1F}')
            || self.question_words.iter().any(word)
            || self.question_end.iter().any(|e| r.ends_with(e.as_str()))
    }

    /// Whether the text starts with the name.
    pub fn is_named(&self, text: &str) -> bool {
        self.after_name(text).is_some()
    }

    /// The words after the name, as said, or the whole text when it has no name.
    pub fn words<'a>(&self, text: &'a str) -> &'a str {
        self.after_name(text).unwrap_or(text).trim()
    }

    /// The words that count as a yes with the name: the example the card shows.
    pub fn say_yes(&self) -> &str {
        &self.say_yes
    }
}

/// What `text`, said in `lang`, is. `addressed`: it was typed, or said inside the window the microphone button or a bare
/// name opened, so no name is needed. Only the table of this language is read: no list is searched as a fallback, the
/// English one least of all (W1).
pub fn read(text: &str, lang: &Lang, addressed: bool) -> Said {
    let (rest_raw, named_by_text) = match lang.after_name(text) {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let named = named_by_text || addressed;
    let r = norm(rest_raw);
    if r.is_empty() {
        return if named_by_text { Said::NameOnly } else { Said::NotForRobin };
    }
    if ENGLISH_STOP.contains(&r.as_str()) || Lang::in_list(&lang.stop, &r) {
        return Said::Stop;
    }
    if Lang::in_list(&lang.no, &r) {
        return Said::No;
    }
    if Lang::in_list(&lang.wait, &r) {
        return Said::Wait;
    }
    if Lang::in_list(&lang.go_on, &r) {
        return Said::GoOn;
    }
    // W1: the whole sentence is in this language's list. W5 holds because no entry of a list begins with a no or a stop of
    // any table: `Tables::parse` refuses the table otherwise.
    if Lang::in_list(&lang.yes, &r) {
        return Said::Yes { counts: named || Lang::in_list(&lang.yes_alone, &r) };
    }
    if !named {
        return Said::NotForRobin;
    }
    if let Some(app) = lang.open_target(&r) {
        return Said::Open(app);
    }
    let own = rest_raw.trim().to_string();
    if lang.asks(rest_raw, &r) {
        Said::Question(own)
    } else {
        Said::Order(own)
    }
}

/// The units of a text that echo is judged by: words, or characters where a text has no spaces to cut it by.
pub fn units(text: &str) -> Vec<String> {
    let n = norm(text);
    let cjk = n.chars().any(|c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'));
    if cjk {
        n.chars().filter(|c| !c.is_whitespace()).map(String::from).collect()
    } else {
        n.split_whitespace().map(String::from).collect()
    }
}

/// The word table.
#[derive(Debug, Clone, Default)]
pub struct Tables {
    langs: BTreeMap<String, Lang>,
}

impl Tables {
    /// Reads and checks a table. Any fault refuses the whole table: a language is never half known.
    pub fn parse(json: &str) -> Result<Tables, String> {
        let raw: RawFile = serde_json::from_str(json).map_err(|e| format!("malformed: {}", e.classify_name()))?;
        if raw.version != 1 {
            return Err("unknown version".into());
        }
        let mut langs = BTreeMap::new();
        for (code, r) in raw.languages {
            let fail = |why: &str| format!("{code}: {why}");
            if code.len() != 2 || !code.chars().all(|c| c.is_ascii_lowercase()) || code == "en" {
                return Err(fail("not a language code of another language"));
            }
            if r.locales.is_empty() || r.locales.iter().any(|l| !l.starts_with(&format!("{code}-")) || l.len() < 5) {
                return Err(fail("locales"));
            }
            let open = r
                .open
                .iter()
                .map(|p| {
                    let (b, a) = p.split_once("{}").ok_or_else(|| fail("open pattern without {}"))?;
                    Ok(Pattern { before: norm(b), after: norm(a) })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let lang = Lang {
                code: code.clone(),
                checked: r.checked,
                locales: r.locales,
                english_name: r.english_name,
                own_name: r.own_name,
                spaced: r.spaced,
                names: norm_all(&r.names),
                say_yes: r.say_yes,
                stop: norm_all(&r.stop),
                no: norm_all(&r.no),
                wait: norm_all(&r.wait),
                go_on: norm_all(&r.go_on),
                yes: norm_all(&r.yes),
                yes_alone: norm_all(&r.yes_alone),
                open,
                question_words: norm_all(&r.question_words),
                question_end: norm_all(&r.question_end),
            };
            if [&lang.names, &lang.stop, &lang.no, &lang.wait, &lang.go_on, &lang.yes, &lang.yes_alone].iter().any(|l| l.is_empty())
                || lang.open.is_empty()
                || lang.open.iter().any(|p| p.before.is_empty() && p.after.is_empty())
                || lang.english_name.is_empty()
                || lang.own_name.is_empty()
            {
                return Err(fail("an empty list"));
            }
            langs.insert(code, lang);
        }
        let t = Tables { langs };
        t.check()?;
        Ok(t)
    }

    fn check(&self) -> Result<(), String> {
        for l in self.langs.values() {
            let fail = |why: &str| format!("{}: {why}", l.code);
            for y in &l.yes {
                // A yes is never a no, a stop, a wait or a go-on in any language, and never an English yes word.
                let clash = self.langs.values().any(|o| [&o.stop, &o.no, &o.wait, &o.go_on].into_iter().flatten().any(|p| p == y));
                if clash || ENGLISH_STOP.contains(&y.as_str()) || ENGLISH_YES.contains(&y.as_str()) || self.refuses(y) {
                    return Err(fail("a yes that is also a no, a stop or an English word"));
                }
            }
            for a in &l.yes_alone {
                let listed = l.yes.contains(a);
                // Two words or more, or a yes word with an action behind it where there are no spaces.
                let long = if l.spaced { a.split_whitespace().count() >= 2 } else { l.yes.iter().any(|y| a.starts_with(y.as_str()) && a.chars().count() > y.chars().count()) };
                if !listed || !long {
                    return Err(fail("a yes that counts alone must be listed and have an action in it"));
                }
            }
            let probe = Said::Yes { counts: true };
            if read(&l.say_yes, l, false) != probe {
                return Err(fail("the example does not read as a yes with the name"));
            }
        }
        Ok(())
    }

    /// The table of `code` (`de`), checked or not.
    pub fn get(&self, code: &str) -> Option<&Lang> {
        self.langs.get(code)
    }

    /// The table of `code` when a speaker has checked it.
    pub fn offered(&self, code: &str) -> Option<&Lang> {
        self.get(code).filter(|l| l.checked)
    }

    /// The checked language that has `locale` (`de-DE`) in its list.
    pub fn locale(&self, locale: &str) -> Option<&Lang> {
        self.langs.values().filter(|l| l.checked).find(|l| l.locales.iter().any(|x| x.eq_ignore_ascii_case(locale)))
    }

    /// Whether `r` (normalised) starts with a no, a stop or a wait of any table, or an English one (W5).
    pub fn refuses(&self, r: &str) -> bool {
        ENGLISH_REFUSE.iter().any(|p| leads(r, p, true)) || self.langs.values().any(|l| l.refuses(r))
    }

    /// The languages that can be picked, as locales, in table order.
    pub fn offered_locales(&self) -> Vec<String> {
        self.langs.values().filter(|l| l.checked).flat_map(|l| l.locales.clone()).collect()
    }

    /// [`Tables::shipped`] as a shared value, for an engine that can be handed another table in a test.
    pub fn shipped_arc() -> std::sync::Arc<Tables> {
        static T: OnceLock<std::sync::Arc<Tables>> = OnceLock::new();
        T.get_or_init(|| std::sync::Arc::new(Tables::shipped().clone())).clone()
    }

    /// The table that ships. A fault in it leaves no language known at all (W6), and the daemon says so once, by kind.
    pub fn shipped() -> &'static Tables {
        static T: OnceLock<Tables> = OnceLock::new();
        T.get_or_init(|| match Tables::parse(TABLE) {
            Ok(t) => t,
            Err(why) => {
                crate::eprintln!("robind: tongues table refused ({why})");
                Tables::default()
            }
        })
    }
}

trait Kind {
    fn classify_name(&self) -> &'static str;
}

impl Kind for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        use serde_json::error::Category::*;
        match self.classify() {
            Io => "io",
            Syntax => "syntax",
            Data => "data",
            Eof => "eof",
        }
    }
}

/// The base of a language code or locale: `de-DE` and `de_DE` are `de`. Empty when there is none.
pub fn base(code: &str) -> String {
    code.split(['-', '_']).next().unwrap_or("").trim().to_ascii_lowercase()
}

/// What `voice_language` of settings.json asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selected {
    /// Absent, or a value that cannot be used: English, as ever.
    #[default]
    English,
    /// A specific English recogniser, which must report this exact locale.
    EnglishLocale(&'static str),
    /// "Same as this Mac": the app decides, and says so in `speech.wanted`.
    System,
    /// A language that is offered, by its base (`de`).
    Code(String),
}

impl Selected {
    /// The value of the file as written. A code that is not offered (unchecked, unknown, malformed) is no choice at all:
    /// no preference and no edit of the file can switch a language on (W6).
    pub fn from_setting(value: Option<&str>, tables: &Tables) -> (Selected, bool) {
        match value {
            None => (Selected::English, true),
            Some("system") => (Selected::System, true),
            Some(code) => {
                if let Some(locale) = english_locale(code) {
                    (Selected::EnglishLocale(locale), true)
                } else if let Some(l) = tables.locale(code) {
                    (Selected::Code(l.code.clone()), true)
                } else {
                    (Selected::English, false)
                }
            }
        }
    }
}

/// What a card remembers of the voice when it came up. A spoken yes needs the same stamp later (W3, W4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    epoch: u64,
    speech: Option<(String, String)>,
    selected: Selected,
}

/// Why a spoken yes was refused. Kinds only: they go to the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The language, the recogniser or the card changed since the card came up (W3, W4).
    Changed,
    /// The app has not said which language it listens in (W6).
    Unidentified,
    /// No recogniser runs, or it is not the language that was asked for or said (W3).
    Mismatch,
    /// What the settings select and what the app wants are not the same language (W3).
    Selection,
    /// No checked table (W6).
    Unchecked,
}

/// The voice language of a session: what is selected, what the app says it listens in, and how many times that changed.
#[derive(Debug, Clone, Default)]
pub struct Voice {
    selected: Selected,
    /// `(active, wanted)` as the app said it, as lower-case keys (`de-de`). None until it does, on every connection.
    speech: Option<(String, String)>,
    /// The active locale as the app wrote it (`de-DE`), for the voice that speaks answers.
    active_sent: String,
    epoch: u64,
}

/// `de_DE`, `DE-de` and ` de-DE ` are one locale.
fn key(s: &str) -> String {
    s.trim().replace('_', "-").to_ascii_lowercase()
}

impl Voice {
    pub fn selected(&self) -> &Selected {
        &self.selected
    }

    /// The settings changed. A change counts as a change of language for every card that is up.
    pub fn set_selected(&mut self, s: Selected) {
        if s != self.selected {
            self.selected = s;
            self.epoch += 1;
        }
    }

    /// `speech {lang, wanted}`: the language the recogniser runs in (empty: none) and the one asked for. The same words
    /// again change nothing. A switch away and back is two changes.
    pub fn on_speech(&mut self, active: &str, wanted: &str) {
        let now = Some((key(active), key(wanted)));
        if self.speech != now {
            self.speech = now;
            self.active_sent = active.trim().to_string();
            self.epoch += 1;
        }
    }

    /// A new connection: nothing is known of its recogniser until it says (W6).
    pub fn reset(&mut self) {
        self.speech = None;
        self.active_sent.clear();
        self.epoch += 1;
    }

    /// The second pass must match the full English locale on both recognisers.
    pub fn refining_locale(&self, locale: &str) -> bool {
        let Some((active, wanted)) = &self.speech else { return false };
        let Some(region) = locale.strip_prefix("en-") else { return false };
        let region_tag = region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase())
            || region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit());
        region_tag && locale == self.active_sent && active == wanted && match &self.selected {
            Selected::English | Selected::System => true,
            Selected::EnglishLocale(selected) => locale == *selected,
            Selected::Code(_) => false,
        }
    }

    pub fn stamp(&self) -> Stamp {
        Stamp { epoch: self.epoch, speech: self.speech.clone(), selected: self.selected.clone() }
    }

    /// The language that typed words are read in: the chosen one, which needs no recogniser (English when unsure).
    pub fn typed_lang(&self, tables: &Tables) -> String {
        match &self.selected {
            Selected::Code(c) if tables.offered(c).is_some() => c.clone(),
            Selected::System => match &self.speech {
                Some((_, wanted)) if tables.offered(&base(wanted)).is_some() => base(wanted),
                _ => "en".into(),
            },
            _ => "en".into(),
        }
    }

    /// Whether a yes said in `sentence` (the `lang` of the transcript, `en` when it has none) may approve the card that
    /// came up with `card`. All of these must hold:
    /// - nothing changed since the card came up, not even a switch away and back (W4);
    /// - the app has said which language it listens in, and it is the language of the sentence and the language wanted (W3);
    /// - the selection agrees with that language;
    /// - a language other than English has a checked table (W6).
    ///
    /// An older English app, which never says, is allowed only while English is selected.
    pub fn spoken_yes(&self, tables: &Tables, sentence: &str, card: &Stamp) -> Result<(), Refused> {
        if self.stamp() != *card {
            return Err(Refused::Changed);
        }
        if let Selected::EnglishLocale(locale) = self.selected {
            let (active, wanted) = self.speech.as_ref().ok_or(Refused::Unidentified)?;
            if !wanted.eq_ignore_ascii_case(locale) {
                return Err(Refused::Selection);
            }
            let sentence = key(sentence);
            return if active == wanted && (sentence == "en" || sentence == *active) {
                Ok(())
            } else {
                Err(Refused::Mismatch)
            };
        }
        let sentence = if sentence.is_empty() { "en".to_string() } else { base(sentence) };
        let Some((active, wanted)) = &self.speech else {
            return if sentence == "en" && self.selected == Selected::English { Ok(()) } else { Err(Refused::Unidentified) };
        };
        let (active, wanted) = (base(active), base(wanted));
        if active.is_empty() || active != sentence || active != wanted {
            return Err(Refused::Mismatch);
        }
        let agrees = match &self.selected {
            Selected::English => wanted == "en",
            Selected::EnglishLocale(_) => unreachable!("explicit English was checked by locale"),
            Selected::Code(c) => wanted == *c,
            Selected::System => true,
        };
        if !agrees {
            return Err(Refused::Selection);
        }
        if active != "en" && tables.offered(&active).is_none() {
            return Err(Refused::Unchecked);
        }
        Ok(())
    }

    /// The last line of an OK card that comes up now.
    pub fn card_words(&self, tables: &Tables) -> CardWords {
        let card = self.stamp();
        let lang = match &self.speech {
            Some((active, _)) if !base(active).is_empty() => base(active),
            _ => "en".into(),
        };
        match self.spoken_yes(tables, &lang, &card) {
            Ok(()) if lang == "en" => CardWords::English,
            Ok(()) => tables.offered(&lang).map_or(CardWords::ClickOnly, |l| CardWords::Say(l.say_yes().to_string())),
            Err(_) => CardWords::ClickOnly,
        }
    }

    /// The language the user speaks to Robin, for the language of its answers: not English, and sure. The table's code
    /// (`de`) and the locale the recogniser runs in (`de-DE`).
    pub fn answer_lang(&self, tables: &Tables) -> Option<(String, String)> {
        let (active, wanted) = self.speech.as_ref()?;
        let code = base(active);
        (code == base(wanted) && code != "en" && tables.offered(&code).is_some()).then(|| (code, self.active_sent.clone()))
    }
}

/// One line for Look and Hands when the user speaks another language. None for English: its prompts keep every byte.
pub fn answer_line(lang: &Lang) -> String {
    format!(
        "The user speaks {}. Write \"say\", \"ask\" and your answer in {}. Keep command names and field names as they are, and type in the language the user asks for.",
        lang.english_name, lang.english_name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped table with every language checked: the tests read the words, not the check.
    fn checked() -> Tables {
        let mut v: serde_json::Value = serde_json::from_str(TABLE).unwrap();
        for l in v["languages"].as_object_mut().unwrap().values_mut() {
            l["checked"] = true.into();
        }
        Tables::parse(&v.to_string()).unwrap()
    }

    #[test]
    fn the_shipped_table_is_valid_and_marks_no_language_as_checked() {
        let t = Tables::parse(TABLE).unwrap();
        let codes: Vec<&str> = t.langs.keys().map(String::as_str).collect();
        assert_eq!(codes, ["de", "es", "fr", "hi", "it", "ja", "ko", "pt", "zh"]);
        assert!(t.langs.values().all(|l| !l.checked), "no native speaker has read a row yet");
        assert!(t.offered_locales().is_empty() && t.locale("de-DE").is_none());
        assert!(!Tables::shipped().langs.is_empty());
    }

    #[test]
    fn a_table_with_a_fault_is_refused_whole() {
        let ok: serde_json::Value = serde_json::from_str(TABLE).unwrap();
        let broken = |f: &dyn Fn(&mut serde_json::Value)| {
            let mut v = ok.clone();
            f(&mut v);
            Tables::parse(&v.to_string()).is_err()
        };
        assert!(broken(&|v| v["languages"]["de"]["yes"].as_array_mut().unwrap().push("nein".into())), "a yes that is a no");
        assert!(broken(&|v| v["languages"]["de"]["yes"].as_array_mut().unwrap().push("ok".into())), "ok alone");
        assert!(broken(&|v| v["languages"]["fr"]["yes"].as_array_mut().unwrap().push("stop".into())), "an English stop");
        assert!(broken(&|v| v["languages"]["de"]["yes"].as_array_mut().unwrap().push("stopp".into())), "a stop of the same table");
        assert!(broken(&|v| v["languages"]["es"]["yes"].as_array_mut().unwrap().push("nein".into())), "a no of another table");
        assert!(broken(&|v| v["languages"]["de"]["yes_alone"].as_array_mut().unwrap().push("ja".into())), "one bare word alone");
        assert!(broken(&|v| v["languages"]["ja"]["yes_alone"].as_array_mut().unwrap().push("はい".into())), "no action behind it");
        assert!(broken(&|v| v["languages"]["de"]["yes_alone"].as_array_mut().unwrap().push("ja bitte".into())), "alone but not in yes");
        assert!(broken(&|v| v["languages"]["de"]["say_yes"] = "Robin, nein".into()), "an example that is no yes");
        assert!(broken(&|v| v["languages"]["de"]["stop"] = serde_json::json!([])), "an empty list");
        assert!(broken(&|v| v["languages"]["en"] = v["languages"]["de"].clone()), "English has no table");
        assert!(broken(&|v| v["version"] = 2.into()));
        assert!(Tables::parse("{").is_err() && Tables::parse("{}").is_err() && Tables::parse("[]").is_err());
    }

    #[test]
    fn no_yes_in_any_table_is_a_no_or_a_stop_in_another() {
        let t = checked();
        for l in t.langs.values() {
            for y in &l.yes {
                for o in t.langs.values() {
                    for p in o.stop.iter().chain(&o.no).chain(&o.wait).chain(&o.go_on) {
                        assert_ne!(y, p, "{} yes {y} is {} {p}", l.code, o.code);
                    }
                }
                assert!(!t.refuses(y), "{} yes {y} begins with a refusal", l.code);
            }
        }
    }

    #[test]
    fn the_name_and_a_yes_in_every_language() {
        let t = checked();
        for l in t.langs.values() {
            assert_eq!(read(l.say_yes(), l, false), Said::Yes { counts: true }, "{}", l.code);
            // Without the name only the listed phrases count.
            for y in &l.yes {
                let counts = l.yes_alone.contains(y);
                assert_eq!(read(y, l, false), Said::Yes { counts }, "{} {y}", l.code);
            }
        }
        let de = t.get("de").unwrap();
        assert_eq!(read("ja", de, false), Said::Yes { counts: false }, "a bare ja is said all the time");
        assert_eq!(read("Robin, ja.", de, false), Said::Yes { counts: true });
        assert_eq!(read("ja mach das", de, false), Said::Yes { counts: true });
        assert_eq!(read("Ja, mach das!", de, false), Said::Yes { counts: true });
        assert_eq!(read("ja", de, true), Said::Yes { counts: true }, "typed or in the window the microphone opened");
    }

    #[test]
    fn a_yes_needs_the_whole_sentence_in_the_table_of_its_own_language() {
        let t = checked();
        let (de, es) = (t.get("de").unwrap(), t.get("es").unwrap());
        // W1: the English list, another language's list and extra words are no yes.
        for said in ["Robin, yes", "Robin, ok", "Robin, okay", "Robin, sí", "Robin, ja ja", "Robin, ja aber nein", "Robin, ja mach das nicht", "ja ja"] {
            assert!(!matches!(read(said, de, false), Said::Yes { .. }), "{said}");
        }
        assert!(!matches!(read("Robin, ja", es, false), Said::Yes { .. }));
        // W5: nothing that starts with a no or a stop, in any table, is a yes.
        for said in ["Robin, nein, ja", "Robin, stop ja mach das", "Robin, no ja", "Robin, warte ja"] {
            assert!(!matches!(read(said, de, false), Said::Yes { .. }), "{said}");
        }
        // Korean 네 alone never; Chinese 好 never; Spanish and Italian "si" without the accent.
        let (ko, zh, it) = (t.get("ko").unwrap(), t.get("zh").unwrap(), t.get("it").unwrap());
        assert!(!matches!(read("로빈, 네", ko, false), Said::Yes { .. }) && !matches!(read("네", ko, true), Said::Yes { .. }));
        assert!(!matches!(read("罗宾，好", zh, false), Said::Yes { .. }));
        assert!(!matches!(read("Robin, si", es, false), Said::Yes { .. }) && !matches!(read("Robin, si", it, false), Said::Yes { .. }));
        assert_eq!(read("Robin, sí", es, false), Said::Yes { counts: true });
    }

    #[test]
    fn a_decomposed_accent_is_the_same_word() {
        let t = checked();
        let es = t.get("es").unwrap();
        let decomposed = "Robin, si\u{301}";
        assert_ne!(decomposed, "Robin, sí");
        assert_eq!(read(decomposed, es, false), Said::Yes { counts: true });
        assert!(!matches!(read("Robin, si", es, false), Said::Yes { .. }), "the accent is not dropped");
    }

    #[test]
    fn stop_no_wait_and_go_on_in_every_language_and_in_english_for_stop() {
        let t = checked();
        for l in t.langs.values() {
            for (list, want) in [(&l.stop, Said::Stop), (&l.no, Said::No), (&l.wait, Said::Wait), (&l.go_on, Said::GoOn)] {
                for w in list {
                    assert_eq!(read(w, l, false), want, "{} {w}", l.code);
                    assert_eq!(read(&format!("Robin, {w}"), l, false), want, "{} {w} with the name", l.code);
                }
            }
            assert_eq!(read("Robin, stop", l, false), Said::Stop);
            assert_eq!(read("cancel", l, false), Said::Stop);
        }
        // "nein, schick das nicht" with the name changes the task; it is no no, and no yes.
        let de = t.get("de").unwrap();
        assert_eq!(read("Robin, nein, schick das nicht", de, false), Said::Order("nein, schick das nicht".into()));
        assert_eq!(read("nein, schick das nicht", de, false), Said::NotForRobin);
    }

    #[test]
    fn the_name_stands_first_and_a_longer_word_is_not_the_name() {
        let t = checked();
        let (de, ja, zh) = (t.get("de").unwrap(), t.get("ja").unwrap(), t.get("zh").unwrap());
        assert_eq!(read("Robin", de, false), Said::NameOnly);
        assert_eq!(read("Robin.", de, false), Said::NameOnly);
        assert_eq!(read("ja mach das", de, false), Said::Yes { counts: true }, "a table phrase counts without a name");
        assert_eq!(read("Robinson, ja mach das", de, false), Said::NotForRobin, "a longer word that only begins like the name");
        assert_eq!(read("Robinson hat angerufen", de, false), Said::NotForRobin);
        assert_eq!(read("Dann sagte Robin ja", de, false), Said::NotForRobin, "the name in the middle is room talk");
        assert_eq!(read("ロビン、止めて", ja, false), Said::Stop);
        assert_eq!(read("ロビン", ja, false), Said::NameOnly);
        assert_eq!(read("罗宾，打开备忘录", zh, false), Said::Open("备忘录".into()));
    }

    #[test]
    fn open_needs_the_whole_pattern_and_an_app_name() {
        let t = checked();
        let (de, ja, ko) = (t.get("de").unwrap(), t.get("ja").unwrap(), t.get("ko").unwrap());
        assert_eq!(read("Robin, öffne Notes", de, false), Said::Open("notes".into()));
        assert_eq!(read("Robin, starte Google Chrome", de, false), Said::Open("google chrome".into()));
        assert_eq!(read("Robin, öffnen Notes", de, false), Said::Order("öffnen Notes".into()), "another word");
        assert_eq!(read("Robin, öffne", de, false), Said::Order("öffne".into()), "no app named");
        assert_eq!(read("Robin, Notesを開いて", ja, false), Said::Open("notes".into()));
        assert_eq!(read("Robin, notes 열어 줘", ko, false), Said::Open("notes".into()));
        assert_eq!(read("öffne Notes", de, false), Said::NotForRobin, "never without the name");
    }

    #[test]
    fn questions_and_orders_keep_the_users_own_words() {
        let t = checked();
        let (de, ja, zh) = (t.get("de").unwrap(), t.get("ja").unwrap(), t.get("zh").unwrap());
        assert_eq!(read("Robin, wo ist der Export-Knopf?", de, false), Said::Question("wo ist der Export-Knopf?".into()));
        assert_eq!(read("Robin, wo ist der Export-Knopf", de, false), Said::Question("wo ist der Export-Knopf".into()));
        assert_eq!(read("Robin, schreib Dana, dass ich später komme", de, false), Said::Order("schreib Dana, dass ich später komme".into()));
        assert_eq!(read("ロビン、これは何ですか", ja, false), Said::Question("これは何ですか".into()));
        assert_eq!(read("罗宾，这个按钮在哪里", zh, false), Said::Question("这个按钮在哪里".into()));
        assert_eq!(read("罗宾，把它发给他", zh, false), Said::Order("把它发给他".into()));
        assert_eq!(read("Also, komm schon", de, false), Said::NotForRobin, "German 'also' is no English command");
    }

    #[test]
    fn echo_units_cut_scripts_without_spaces_into_characters() {
        assert_eq!(units("Hello  there"), ["hello", "there"]);
        assert_eq!(units("メモを開きます。"), ["メ", "モ", "を", "開", "き", "ま", "す"]);
        assert_eq!(units("打开 备忘录"), ["打", "开", "备", "忘", "录"]);
        assert!(units("").is_empty());
    }

    #[test]
    fn selection_counts_only_languages_that_are_offered() {
        let (shipped, all) = (Tables::parse(TABLE).unwrap(), checked());
        assert_eq!(Selected::from_setting(None, &all), (Selected::English, true));
        assert_eq!(Selected::from_setting(Some("system"), &all), (Selected::System, true));
        assert_eq!(Selected::from_setting(Some("de-DE"), &all), (Selected::Code("de".into()), true));
        assert_eq!(Selected::from_setting(Some("de-DE"), &shipped), (Selected::English, false), "unchecked: not a choice");
        for bad in ["", "de", "de-AT", "xx-XX", "en", "en-AU", "DE-de-", "\u{0}"] {
            assert_eq!(Selected::from_setting(Some(bad), &all).0, Selected::English, "{bad}");
        }
        assert_eq!(Selected::from_setting(Some("DE-de"), &all).0, Selected::Code("de".into()), "case is no difference");
    }

    fn stamped(v: &Voice) -> Stamp {
        v.stamp()
    }

    #[test]
    fn a_spoken_yes_needs_three_languages_that_agree_and_that_agreed_when_the_card_came_up() {
        let t = checked();
        let mut v = Voice::default();
        v.set_selected(Selected::Code("de".into()));
        // A fresh connection says nothing: no spoken yes in German, and none in English either, because German is wanted.
        assert_eq!(v.spoken_yes(&t, "de", &stamped(&v)), Err(Refused::Unidentified));
        assert_eq!(v.spoken_yes(&t, "en", &stamped(&v)), Err(Refused::Unidentified));
        v.on_speech("de-DE", "de-DE");
        let card = stamped(&v);
        assert_eq!(v.spoken_yes(&t, "de", &card), Ok(()));
        assert_eq!(v.spoken_yes(&t, "de-DE", &card), Ok(()));
        // W3: the sentence's language, not the table's.
        assert_eq!(v.spoken_yes(&t, "", &card), Err(Refused::Mismatch), "a transcript without a language is English");
        assert_eq!(v.spoken_yes(&t, "fr", &card), Err(Refused::Mismatch));
        // W4: away and back while the card is up.
        v.on_speech("en-US", "en-US");
        assert_eq!(v.spoken_yes(&t, "en", &card), Err(Refused::Changed));
        v.on_speech("de-DE", "de-DE");
        assert_eq!(v.spoken_yes(&t, "de", &card), Err(Refused::Changed), "the same language again is not the same card");
        assert_eq!(v.spoken_yes(&t, "de", &stamped(&v)), Ok(()), "a card that comes up now is fine");
        // The same words again are no change.
        let card = stamped(&v);
        v.on_speech("de-DE", "de-DE");
        assert_eq!(v.spoken_yes(&t, "de", &card), Ok(()));
    }

    #[test]
    fn a_recogniser_that_fell_back_or_is_missing_forbids_a_spoken_yes() {
        let t = checked();
        let mut v = Voice::default();
        v.set_selected(Selected::Code("de".into()));
        for (active, wanted) in [("en-US", "de-DE"), ("", "de-DE"), ("de-DE", "en-US"), ("de-DE", "")] {
            v.on_speech(active, wanted);
            let sentence = if active.is_empty() { "en" } else { active };
            assert!(v.spoken_yes(&t, sentence, &stamped(&v)).is_err(), "{active} {wanted}");
            assert_eq!(v.card_words(&t), CardWords::ClickOnly, "{active} {wanted}");
        }
        // English selected, German wanted by the app: mismatch with the file.
        let mut e = Voice::default();
        e.on_speech("de-DE", "de-DE");
        assert_eq!(e.spoken_yes(&t, "de", &stamped(&e)), Err(Refused::Selection));
        e.on_speech("en-US", "de-DE");
        assert_eq!(e.spoken_yes(&t, "en", &stamped(&e)), Err(Refused::Mismatch));
    }

    #[test]
    fn a_language_that_is_not_checked_never_enables_a_spoken_yes() {
        let shipped = Tables::parse(TABLE).unwrap();
        let mut v = Voice::default();
        // However it got selected: the file edit is no choice, and the app saying so changes nothing.
        v.set_selected(Selected::Code("de".into()));
        v.on_speech("de-DE", "de-DE");
        assert_eq!(v.spoken_yes(&shipped, "de", &stamped(&v)), Err(Refused::Unchecked));
        v.set_selected(Selected::System);
        assert_eq!(v.spoken_yes(&shipped, "de", &stamped(&v)), Err(Refused::Unchecked));
        assert_eq!(v.card_words(&shipped), CardWords::ClickOnly);
        assert_eq!(v.typed_lang(&shipped), "en");
        assert_eq!(v.answer_lang(&shipped), None);
    }

    #[test]
    fn english_is_as_before_for_the_default_and_for_an_older_app() {
        let t = Tables::shipped();
        let mut v = Voice::default();
        assert_eq!(v.spoken_yes(t, "en", &stamped(&v)), Ok(()), "an app that never says, English selected");
        assert_eq!(v.spoken_yes(t, "", &stamped(&v)), Ok(()));
        assert_eq!(v.card_words(t), CardWords::English);
        v.on_speech("en-US", "en-US");
        assert_eq!(v.spoken_yes(t, "en", &stamped(&v)), Ok(()));
        assert_eq!(v.card_words(t), CardWords::English);
        v.on_speech("en-GB", "en-GB");
        assert_eq!(v.spoken_yes(t, "en-GB", &stamped(&v)), Ok(()));
        // The card that came up before the app said anything is not trusted once it does.
        let mut w = Voice::default();
        let card = stamped(&w);
        w.on_speech("en-US", "en-US");
        assert_eq!(w.spoken_yes(t, "en", &card), Err(Refused::Changed));
        // A new connection forgets what the old one said.
        w.reset();
        assert_eq!(w.spoken_yes(t, "en", &stamped(&w)), Ok(()));
        w.set_selected(Selected::System);
        assert_eq!(w.spoken_yes(t, "en", &stamped(&w)), Err(Refused::Unidentified));
    }

    #[test]
    fn a_changed_setting_changes_the_card() {
        let t = checked();
        let mut v = Voice::default();
        v.set_selected(Selected::Code("de".into()));
        v.on_speech("de-DE", "de-DE");
        let card = stamped(&v);
        v.set_selected(Selected::Code("de".into()));
        assert_eq!(v.spoken_yes(&t, "de", &card), Ok(()), "the same selection again");
        v.set_selected(Selected::English);
        assert_eq!(v.spoken_yes(&t, "de", &card), Err(Refused::Changed));
        v.set_selected(Selected::Code("de".into()));
        assert_eq!(v.spoken_yes(&t, "de", &card), Err(Refused::Changed), "away and back");
    }

    #[test]
    fn the_card_says_which_words_count() {
        let t = checked();
        let mut v = Voice::default();
        v.set_selected(Selected::System);
        v.on_speech("de-DE", "de-DE");
        assert_eq!(v.card_words(&t), CardWords::Say("Robin, ja".into()));
        assert_eq!(v.answer_lang(&t), Some(("de".into(), "de-DE".into())));
        assert_eq!(v.typed_lang(&t), "de");
        v.on_speech("en-US", "en-US");
        assert_eq!(v.card_words(&t), CardWords::English);
        assert_eq!(v.answer_lang(&t), None);
        assert_eq!(v.typed_lang(&t), "en");
        let line = answer_line(t.get("de").unwrap());
        assert!(line.contains("German") && line.contains("\"say\""));
    }
}
