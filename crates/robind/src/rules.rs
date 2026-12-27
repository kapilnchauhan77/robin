//! P6: `~/Robin/rules.md` and `~/Robin/me.md`.
//!
//! `rules.md` is Markdown with the sections `## Never`, `## Ask first`, `## Allowed`, `## Quiet hours`,
//! `## Ignore apps` and `## When`. It is parsed into [`Rules`] and reloaded when the file changes
//! (mtime polling every 2 s, no extra dependencies). `Never` and `Ask first` lines tighten the safety
//! policy through [`Rules::tightens`]. Nothing here creates either file. A missing file is an empty rule set.
//! [`Live`] also reads settings.json and mcp.json (settings.rs). Nothing here logs the content of a file.
use crate::apps::{normalize, AppIndex};
use crate::listing::one_line;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

/// How a rule line changes the verdict on an action. `Refuse` beats `Ask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A `## Never` line matched: the action is refused outright.
    Refuse,
    /// An `## Ask first` line matched: the action needs the user's OK whatever its risk class.
    Ask,
}

/// Minutes since local midnight.
pub type Minutes = u16;

/// A line under `## Never` or `## Ask first`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rule {
    /// As the user wrote it.
    pub text: String,
    /// The words that take part in the match, in lower case. None: the line can never match.
    pub words: Vec<String>,
    /// The one app the line is for: "send in `Mail`".
    pub app: Option<String>,
}

/// A line under `## Quiet hours`. `start > end` wraps past midnight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quiet {
    pub text: String,
    pub start: Minutes,
    pub end: Minutes,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    pub never: Vec<Rule>,
    pub ask_first: Vec<Rule>,
    /// Read, but nothing uses it: rules only make Robin stricter.
    pub allowed: Vec<String>,
    pub quiet: Vec<Quiet>,
    pub ignore_apps: Vec<String>,
    /// `(trigger, action)` as written by the user, for example `("a meeting starts", "open the notes doc")`.
    pub when: Vec<(String, String)>,
    /// Lines under `## Quiet hours` and `## When` that Robin cannot follow. The daemon tells the user ([`Rules::problem`]).
    pub unread: (usize, usize),
    /// rules.md is there and cannot be read, so what it says is not known. Any app may be one to ignore: what the user did
    /// not ask for reads none, and no name is saved.
    pub unknown: bool,
    /// Lines under a heading Robin does not know, also when they still count for the section around it, and list items
    /// above the first heading.
    pub unplaced: usize,
    /// What `ignore_apps` means on this Mac.
    found: Found,
}

/// The apps that the lines under `## Ignore apps` mean, by every name to compare, and how many of those lines name no app
/// Robin can find. None: not looked up yet ([`Rules::find_apps`]). No part of what the file says, so any two are equal.
#[derive(Debug, Clone, Default)]
struct Found(Arc<RwLock<Option<Lookup>>>);

/// The names, and the count of lines without an app.
type Lookup = (Vec<String>, usize);

/// Which apps are ignored at one time ([`Rules::ignored`]).
#[derive(Debug, Default)]
pub struct Ignored {
    names: Vec<String>,
    /// The list has a line.
    any: bool,
    /// Every app may be one.
    unknown: bool,
}

impl Ignored {
    /// An app may be ignored now that was not in `old`.
    pub fn more_than(&self, old: &Ignored) -> bool {
        self.unknown && !old.unknown || self.any && !old.any || self.names.iter().any(|n| !old.names.contains(n))
    }
}

impl PartialEq for Found {
    fn eq(&self, _: &Found) -> bool {
        true
    }
}
impl Eq for Found {}

pub fn default_rules_path() -> PathBuf {
    home().join("Robin").join("rules.md")
}

pub fn default_me_path() -> PathBuf {
    home().join("Robin").join("me.md")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Words too common to decide a match.
const STOP: &[&str] = &[
    "the", "and", "any", "all", "for", "with", "without", "ask", "asking", "ever", "never", "always", "first", "without", "my", "me",
    "to", "of", "a", "an", "on", "in", "at", "or", "is", "it", "do", "not", "dont", "don", "t", "unless", "before", "without", "robin",
    "anything", "anyone", "everyone", "someone", "please", "that", "this", "thing", "things", "stuff", "something", "everything",
];

fn raw_words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

fn words(s: &str) -> Vec<String> {
    raw_words(s).iter().map(|w| stem(w)).collect()
}

/// Simple stems (-s, -ing, -ed, trailing -e) and one canonical word per group of synonyms for the risk verbs, so a rule
/// written as "reading my mail" still matches the action `mail.unread`. Used on both sides of a match, so the exact
/// form does not matter, only that the two agree. Matching on this is deliberately loose: it can only refuse or ask more.
fn stem(w: &str) -> String {
    let mut w = w.to_string();
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
        w.pop();
    }
    let mut cut = false;
    for suf in ["ing", "ed"] {
        if !cut && w.len() > suf.len() + 2 && w.ends_with(suf) {
            w.truncate(w.len() - suf.len());
            cut = true;
        }
    }
    if cut {
        let b = w.as_bytes();
        if b.len() > 3 && b[b.len() - 1] == b[b.len() - 2] && !matches!(b[b.len() - 1], b'l' | b's' | b'a' | b'e' | b'i' | b'o' | b'u') {
            w.pop();
        }
    }
    if w.len() > 3 && w.ends_with('e') {
        w.pop();
    }
    match w.as_str() {
        "unread" => "read",
        "email" | "messag" | "msg" => "mail",
        "sent" => "send",
        "remov" | "trash" | "eras" | "discard" => "delet",
        "paid" | "purchas" | "buy" | "bought" => "pay",
        _ => return w,
    }
    .to_string()
}

/// What a line of these words is about when it is written with more of them than the action needs: "make payments" and
/// "move files to trash" are `pay` and `delet` with files.
fn core(words: &[String]) -> Vec<String> {
    const ACTS: &[&str] = &["pay", "order", "delet", "send", "sign", "post", "publish", "shar", "submit"];
    let light = |w: &String| matches!(w.as_str(), "mak" | "plac" | "mov" | "put");
    let moves = words.iter().any(light);
    let words = words.iter().map(|w| match w.as_str() {
        "payment" => "pay".into(),
        "bin" if moves => "delet".into(),
        _ => w.clone(),
    }).collect::<Vec<String>>();
    if words.iter().any(|w| ACTS.contains(&w.as_str())) { words.into_iter().filter(|w| !light(w)).collect() } else { words }
}

impl Rule {
    fn parse(line: &str) -> Rule {
        // " in `Mail`" at the end is the app, not two more words: "Mail" and "Messages" have the same stem, so as a
        // word either would stop the other.
        let for_app = line.strip_suffix('`').and_then(|l| l.rsplit_once('`')).and_then(|(head, app)| Some((head.trim_end().strip_suffix(" in")?, app.trim())));
        let (what, app) = match for_app.filter(|(_, app)| !app.is_empty()) {
            Some((what, app)) => (what, Some(app.to_string())),
            None => (line, None),
        };
        Rule { text: line.to_string(), words: keywords(what), app }
    }

    /// A line matches an action description when every keyword of the line, or of its [`core`], is in the description. A
    /// line for one app also needs that app among `apps`, the ones the action concerns: "" is one Robin does not know,
    /// which may be it.
    ///
    /// A name in backticks that is no installed app is most likely a folder, a channel or a typo ("delete files in
    /// `Downloads`"). Such a line also matches by all its words, as one without backticks does, so it never stops
    /// counting in silence.
    fn matches(&self, desc_words: &HashSet<String>, apps: &[String], installed: &AppIndex) -> bool {
        let all = |words: &[String]| {
            let stems: Vec<String> = words.iter().map(|w| stem(w)).collect();
            !stems.is_empty() && [&core(&stems), &stems].iter().any(|l| l.iter().all(|w| desc_words.contains(w)))
        };
        let Some(app) = &self.app else { return all(&self.words) };
        let concerned = apps.iter().map(|a| a.trim()).any(|a| a.is_empty() || installed.same(a, app));
        concerned && all(&self.words) || !installed.has(app) && all(&keywords(&self.text))
    }

    /// The line as the settings window shows it: without an app when the name is none Robin knows, and then with every
    /// word that has to match.
    pub fn shown(&self, installed: &AppIndex) -> Rule {
        match &self.app {
            Some(app) if !installed.has(app) => Rule { text: self.text.clone(), words: keywords(&self.text), app: None },
            _ => self.clone(),
        }
    }
}

/// An app's name to compare: without its case and the invisible format characters some have (WhatsApp starts with one).
fn plain_name(s: &str) -> String {
    let shown = |c: &char| !matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    s.chars().filter(shown).collect::<String>().trim().to_lowercase()
}

/// An app's name to compare: "Bücher" in either Unicode form and "zoom.us" as "Zoom.us.app".
fn name_key(s: &str) -> String {
    Some(normalize(s)).filter(|n| !n.is_empty()).unwrap_or_else(|| plain_name(s))
}

/// A line under `## Ignore apps` without what people put around a name: "\"Mail\".", "1Password.app".
fn app_name(line: &str) -> &str {
    let around = |c: char| c.is_whitespace() || "\"'`*_.,;:\u{201c}\u{201d}\u{201e}\u{2018}\u{2019}\u{ab}\u{bb}".contains(c);
    let name = line.trim_matches(around);
    let cut = name.len().saturating_sub(4);
    if name.get(cut..).is_some_and(|end| end.eq_ignore_ascii_case(".app")) { name[..cut].trim_matches(around) } else { name }
}

/// Some of Apple's own apps are outside the folders Robin opens apps from.
fn system_app(name: &str) -> bool {
    ["/System/Library/CoreServices", "/System/Library/CoreServices/Applications"].iter().any(|d| Path::new(d).join(format!("{name}.app")).exists())
}

/// The section a heading starts, also when it is written a little differently: "Never:", "Never do", "Ignored apps".
fn section_of(heading: &str) -> Option<&'static str> {
    Some(match raw_words(heading).join(" ").as_str() {
        "never" | "never do" | "never do this" | "never do these" => "never",
        "ask first" | "ask me first" | "always ask" | "always ask first" => "ask first",
        "allowed" | "allow" => "allowed",
        "quiet hours" | "quiet hour" | "quiet times" | "quiet time" => "quiet hours",
        "ignore apps" | "ignore app" | "ignored apps" | "ignored app" | "apps to ignore" | "ignore these apps" => "ignore apps",
        "when" => "when",
        _ => return None,
    })
}

/// The words of a line that take part in a match, as the user wrote them.
fn keywords(line: &str) -> Vec<String> {
    raw_words(line).into_iter().filter(|w| w.len() > 1 && !STOP.contains(&w.as_str())).collect()
}

/// What robind makes of one rule line, read as rules.md itself is.
pub fn check(line: &str, installed: &AppIndex) -> Rule {
    Rules::parse(&format!("## Never\n- {line}")).never.first().map(|r| r.shown(installed)).unwrap_or_default()
}

impl Rules {
    pub fn parse(text: &str) -> Rules {
        let mut r = Rules::default();
        // The section and how much the last heading weighs, 0 before the first one: "Never:" 1, "**Never**" 2, "# Never" 3,
        // "## Never" 4.
        let (mut section, mut headed) = (None, 0);
        // Below a lighter heading in that section, which Robin does not know.
        let mut below = false;
        let mut in_comment = false;
        // An editor may start the file with a byte order mark.
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let mut line = raw.trim().to_string();
            if in_comment {
                if let Some(i) = line.find("-->") {
                    in_comment = false;
                    line = line[i + 3..].trim().to_string();
                } else {
                    continue;
                }
            }
            while let Some(i) = line.find("<!--") {
                match line[i..].find("-->") {
                    Some(j) => line.replace_range(i..i + j + 3, ""),
                    None => {
                        line.truncate(i);
                        in_comment = true;
                        break;
                    }
                }
            }
            let line = line.trim();
            // Nothing, or a line drawn across the page.
            if line.chars().all(|c| matches!(c, '-' | '=' | '*' | '_')) {
                continue;
            }
            let item = strip_bullet(line);
            // "# Never", "**Never**" and "Never:" start a section too. A heading that names none ends the section of one
            // that weighs no more: a `#` title does not end what `##` started.
            let known = if item == line { section_of(line) } else { None };
            let bold = line.len() > 4 && ["**", "__"].iter().any(|m| line.starts_with(m) && line.trim_end_matches(':').ends_with(m));
            let weight = if line.starts_with("##") { 4 } else if line.starts_with('#') { 3 } else if bold { 2 } else { 1 };
            let heading = item == line && (weight > 1 || line.ends_with(':'));
            if known.is_some() || weight == 4 || heading && headed > 0 && weight >= headed {
                (section, headed, below) = (known, weight, false);
                continue;
            }
            if weight == 3 || item.is_empty() {
                continue;
            }
            // Nobody can say whether these lines are still the section's. They count for it, and the card tells.
            r.unplaced += (below && !heading) as usize;
            below |= heading && section.is_some();
            match section.unwrap_or("") {
                "never" => r.never.push(Rule::parse(item)),
                "ask first" => r.ask_first.push(Rule::parse(item)),
                "allowed" => r.allowed.push(item.to_string()),
                "quiet hours" => match parse_quiet(item) {
                    Some((start, end)) => r.quiet.push(Quiet { text: item.to_string(), start, end }),
                    None => r.unread.0 += 1,
                },
                "ignore apps" => r.ignore_apps.push(item.trim_matches('`').trim().to_string()),
                "when" => {
                    use crate::proactive::TriggerSpec::{AppOpened, Time};
                    let w = parse_when(item);
                    // Nothing reports meetings or builds yet, so those rules never run either.
                    if !w.as_ref().is_some_and(|(t, _)| matches!(crate::proactive::parse_trigger(t), Some(AppOpened(_) | Time(_)))) {
                        r.unread.1 += 1;
                    }
                    r.when.extend(w);
                }
                _ => r.unplaced += (headed > 0 || item != line) as usize,
            }
        }
        r
    }

    /// The card for a file Robin cannot read, or for lines it cannot follow: how many and where, never what they say.
    pub fn problem(&self) -> Option<String> {
        if self.unknown {
            return Some("I can\u{2019}t read rules.md. Until you fix it, I ask before every step, save no names, skip notifications and look at apps only when you ask, ignored ones too. Quiet hours don\u{2019}t apply.".into());
        }
        let wordless = |rules: &[Rule]| rules.iter().filter(|r| r.words.is_empty()).count();
        let places = [
            (wordless(&self.never), "Never"),
            (wordless(&self.ask_first), "Ask first"),
            (self.unread.0, "Quiet hours"),
            (self.unread.1, "When"),
            (self.unplaced, "a heading I don\u{2019}t know"),
        ];
        let parts: Vec<String> = places.iter().filter(|(n, _)| *n > 0).map(|(n, at)| format!("{n} {} under {at}", if *n == 1 { "line" } else { "lines" })).collect();
        let listed = match parts.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => parts.concat(),
        };
        let mut said = vec![];
        if !listed.is_empty() {
            said.push(format!("I can\u{2019}t follow {listed} in rules.md."));
        }
        let lost = self.found.0.read().unwrap().as_ref().map_or(0, |f| f.1);
        if lost > 0 {
            said.push(format!("I can\u{2019}t find {lost} {} under Ignore apps in rules.md.", if lost == 1 { "app" } else { "apps" }));
        }
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// Looks up the apps that the lines under `## Ignore apps` mean, so that "Chrome" is Google Chrome and "Zoom" is
    /// zoom.us. Until then a line counts as written. Returns how many lines name no app Robin can find.
    pub fn find_apps(&self, installed: &AppIndex) -> usize {
        let (mut names, mut lost) = (vec![], 0);
        for line in &self.ignore_apps {
            let whole = app_name(line);
            // "Zoom, Slack" on one line.
            let parts = if installed.meant(whole).is_empty() { whole.split([',', ';']).map(app_name).collect() } else { vec![whole] };
            let mut all = true;
            for name in parts.into_iter().filter(|n| !n.is_empty()) {
                let meant = installed.meant(name);
                all &= !meant.is_empty() || system_app(name);
                names.push(name.to_string());
                names.extend(meant);
            }
            lost += !all as usize;
        }
        *self.found.0.write().unwrap() = Some((names, lost));
        lost
    }

    /// Every name under which an app is ignored: as written, and the apps found for it.
    pub fn ignored_names(&self) -> Vec<String> {
        match &*self.found.0.read().unwrap() {
            Some((names, _)) => names.clone(),
            None => self.ignore_apps.iter().map(|l| app_name(l).to_string()).collect(),
        }
    }

    /// What [`Rules::ignores_app`] goes by now. It grows without a change of the file when an app of the list is installed.
    pub fn ignored(&self) -> Ignored {
        Ignored { names: self.ignored_names(), any: !self.ignore_apps.is_empty(), unknown: self.unknown }
    }

    /// The tightest verdict the user's rules give on a described action ("send an email to Dana") that concerns `apps`:
    /// the front app and the one it acts on. `None` means the rules say nothing, so the normal risk policy applies.
    /// This only tightens. While the rules are unknown, every action that has words needs the OK.
    pub fn tightens(&self, action_desc: &str, apps: &[String], installed: &AppIndex) -> Option<Decision> {
        let dw: HashSet<String> = words(action_desc).into_iter().collect();
        let any = |lines: &[Rule]| lines.iter().any(|l| l.matches(&dw, apps, installed));
        if any(&self.never) {
            return Some(Decision::Refuse);
        }
        (any(&self.ask_first) || self.unknown && !dw.is_empty()).then_some(Decision::Ask)
    }

    /// An app on the ignore list, by any of the names in [`Rules::ignored_names`]. Used to extend the capture denylist.
    pub fn ignores_app(&self, app: &str) -> bool {
        let key = name_key(app);
        !key.is_empty() && self.ignored_names().iter().any(|a| name_key(a) == key)
    }

    /// What Robin calls the app that runs as `name` and has all of `names`: the one on the ignore list, so that
    /// [`Rules::ignores_app`] holds for it, else `name`.
    pub fn name_of(&self, name: &str, names: &[String]) -> String {
        names.iter().map(String::as_str).find(|n| self.ignores_app(n)).unwrap_or(name).to_string()
    }

    /// True when `minute_of_day` falls inside any quiet-hours window.
    pub fn is_quiet(&self, minute_of_day: Minutes) -> bool {
        self.quiet.iter().any(|q| in_window(q.start, q.end, minute_of_day))
    }
}

pub fn in_window(start: Minutes, end: Minutes, m: Minutes) -> bool {
    if start == end {
        false
    } else if start < end {
        m >= start && m < end
    } else {
        m >= start || m < end
    }
}

fn strip_bullet(line: &str) -> &str {
    let l = line.trim();
    for p in ["- ", "* ", "+ "] {
        if let Some(rest) = l.strip_prefix(p) {
            return rest.trim();
        }
    }
    // Numbered list: "1. text"
    if let Some(i) = l.find(". ") {
        if i > 0 && i <= 3 && l[..i].chars().all(|c| c.is_ascii_digit()) {
            return l[i + 2..].trim();
        }
    }
    l
}

/// "22:00-07:00", "from 22:00 to 07:00", "between 10pm and 7am", "22:00 – 24:00".
fn parse_quiet(item: &str) -> Option<(Minutes, Minutes)> {
    let norm = item.to_lowercase().replace(" to ", "-").replace(" and ", "-").replace(['–', '—'], "-");
    let s = norm.strip_prefix("from ").or_else(|| norm.strip_prefix("between ")).unwrap_or(&norm);
    let (a, b) = s.split_once('-')?;
    // Midnight as an end is the end of the day, so 00:00-24:00 is all of it.
    let end = if matches!(b.trim(), "24:00" | "24") { 24 * 60 } else { parse_clock(b)? };
    Some((parse_clock(a)?, end))
}

pub fn parse_clock(s: &str) -> Option<Minutes> {
    let s = s.trim().to_lowercase();
    let (body, pm) = if let Some(b) = s.strip_suffix("pm") {
        (b.trim(), Some(true))
    } else if let Some(b) = s.strip_suffix("am") {
        (b.trim(), Some(false))
    } else {
        (s.as_str(), None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u16>().ok()?, m.trim().parse::<u16>().ok()?),
        None => (body.parse::<u16>().ok()?, 0),
    };
    let h = match pm {
        Some(true) if (1..=12).contains(&h) => h % 12 + 12,
        Some(false) if (1..=12).contains(&h) => h % 12,
        Some(_) => return None,
        None => h,
    };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// "when a meeting starts, open the notes doc" | "a meeting starts -> open the notes doc" | "app opened Zoom: mute Slack".
fn parse_when(item: &str) -> Option<(String, String)> {
    let mut s = item.trim();
    let lower = s.to_lowercase();
    if lower.starts_with("when ") {
        s = &s[5..];
    }
    for sep in ["->", "=>", "→", ", then ", ", do ", ", "] {
        if let Some((t, a)) = s.split_once(sep) {
            let a = a.trim();
            let a = a.strip_prefix("do ").or_else(|| a.strip_prefix("Do ")).unwrap_or(a);
            let (t, a) = (t.trim(), a.trim());
            if !t.is_empty() && !a.is_empty() {
                return Some((t.to_string(), a.to_string()));
            }
        }
    }
    // "trigger: action" only when the colon is not part of a clock time.
    if let Some((t, a)) = s.split_once(": ") {
        let (t, a) = (t.trim(), a.trim());
        if !t.is_empty() && !a.is_empty() {
            return Some((t.to_string(), a.to_string()));
        }
    }
    None
}

/// What Robin knows about the user, as plain text for the planner. Capped so it cannot flood a prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Me {
    pub text: String,
    /// The length of the whole text, before the cap.
    pub bytes: usize,
    /// Instructions stay out of general prompts. A repeated name has no unambiguous instruction.
    shortcuts: HashMap<String, Option<String>>,
}

pub const ME_CAP_BYTES: usize = 16 * 1024;
const MAX_SHORTCUTS: usize = 40;
const MAX_SHORTCUT_NAME: usize = 40;
const MAX_SHORTCUT_TEXT: usize = 400;

/// Words as a name is compared: one space between them, lower case.
fn fold(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A name and instruction must both fit. A truncated instruction could lose a restriction.
fn shortcut_line(line: &str) -> Option<(String, String)> {
    let item = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))?;
    let (name, said) = item.split_once(':')?;
    let name = fold(name);
    let said = one_line(said, MAX_SHORTCUT_TEXT + 1);
    let plain = name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\'' | '_'));
    if name.is_empty() || name.chars().count() > MAX_SHORTCUT_NAME || !plain || said.is_empty() || said.chars().count() > MAX_SHORTCUT_TEXT {
        return None;
    }
    Some((name, said))
}

impl Me {
    pub fn parse(text: &str) -> Me {
        let text = text.trim();
        let bytes = text.len();
        let mut cut = bytes.min(ME_CAP_BYTES);
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut me = Me { bytes, ..Me::default() };
        let mut inside = false;
        let mut definitions = 0;
        for raw in text[..cut].split_inclusive('\n') {
            let line = raw.trim();
            if line.starts_with('#') {
                inside = line.strip_prefix("## ").is_some_and(|h| h.trim().eq_ignore_ascii_case("shortcuts"));
            }
            if !inside {
                me.text.push_str(raw);
                continue;
            }
            if !raw.ends_with('\n') && cut < bytes {
                break;
            }
            let Some((name, said)) = shortcut_line(line) else { continue };
            // Beyond the limit a repeated definition still makes an earlier one ambiguous.
            if let Some(old) = me.shortcuts.get_mut(&name) {
                *old = None;
            } else if definitions < MAX_SHORTCUTS {
                me.shortcuts.insert(name, Some(said));
            }
            definitions += 1;
        }
        me.text.truncate(me.text.trim_end().len());
        me
    }

    /// What the saved shortcut stands for when `goal`, all of it, is its name, with or without "Robin," before it
    /// ("Robin, standup."). Any other words, a part of a name or an unknown name give nothing. What it stands for is not
    /// looked up again: a shortcut cannot start another.
    pub fn shortcut(&self, goal: &str) -> Option<String> {
        let said = fold(goal.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?')));
        let bare = said.strip_prefix("robin").filter(|r| r.starts_with([',', ' '])).map(|r| r.trim_start_matches([',', ' ']));
        self.shortcuts.get(&said).or_else(|| bare.and_then(|s| self.shortcuts.get(s))).cloned().flatten()
    }
}

/// What reading a file came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Ok,
    #[default]
    Missing,
    /// No permission, a link to nothing, any read error.
    Unreadable,
    NotText,
    NotJson,
    TooBig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InUse {
    File,
    /// A version read earlier.
    Older,
    #[default]
    None,
}

/// The state of a file and of the version in use (docs/PROTOCOL.md).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct FileState {
    pub state: FileStatus,
    pub in_use: InUse,
    /// Of the version in use: the first 16 characters of the hex SHA-256 of its bytes, "" for none.
    pub rev: String,
}

type Stamp = (SystemTime, u64);

fn rev(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The file's time and size, None when there is no file. A link to nothing is there but cannot be read. Opens the file:
/// one that may no longer be read keeps its time and size.
fn stat(path: &Path) -> Result<Option<Stamp>, FileStatus> {
    match std::fs::File::open(path).and_then(|f| f.metadata()) {
        Ok(m) => m.modified().map(|t| Some((t, m.len()))).map_err(|_| FileStatus::Unreadable),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(path).is_err() => Ok(None),
        Err(_) => Err(FileStatus::Unreadable),
    }
}

/// How a [`Live`] file is read.
pub struct Format<T> {
    /// The value of the whole text. An error keeps the version in use.
    pub parse: fn(&str) -> Result<T, FileStatus>,
    /// The text a missing file stands for.
    pub empty: &'static str,
    /// Larger files are not read.
    pub max_bytes: u64,
    /// Makes the value of `empty` the careful one, for a file that is there and cannot be read: what it says is unknown.
    pub unread: fn(&mut T),
}

/// A value parsed from a file that is reloaded when the file changes. A file that cannot be used changes nothing: the
/// last good value stays.
pub struct Live<T> {
    path: PathBuf,
    format: Format<T>,
    cur: RwLock<Arc<T>>,
    /// The file's time and size when it was last read, and what came of it.
    last: RwLock<(Option<Stamp>, FileState)>,
}

impl<T: Send + Sync + 'static> Live<T> {
    /// Loads once now. A missing file gives the value of `format.empty`, an unusable one that of `format.unread`. Nothing
    /// is created on disk.
    pub fn open(path: &Path, format: Format<T>) -> Arc<Live<T>> {
        let first = Self::nothing(&format);
        let live = Arc::new(Live { path: path.to_path_buf(), format, cur: RwLock::new(Arc::new(first)), last: RwLock::default() });
        live.poll_now();
        live
    }

    fn nothing(format: &Format<T>) -> T {
        (format.parse)(format.empty).unwrap_or_else(|_| unreachable!("the empty text parses"))
    }

    pub fn get(&self) -> Arc<T> {
        self.cur.read().unwrap().clone()
    }

    pub fn state(&self) -> FileState {
        self.last.read().unwrap().1.clone()
    }

    /// The file is there and cannot be used, and there is no earlier version to go on with.
    pub fn unread(&self) -> bool {
        let s = self.state();
        s.in_use == InUse::None && s.state != FileStatus::Missing
    }

    /// Checks the file's mtime and size and reparses on change. Returns true when the value was replaced.
    pub fn poll_now(&self) -> bool {
        self.refresh(false)
    }

    /// Reads the file now, also when its mtime and size are the same. Returns true when the value was replaced.
    pub fn reload(&self) -> bool {
        self.refresh(true)
    }

    fn refresh(&self, force: bool) -> bool {
        let mut last = self.last.write().unwrap();
        let found = stat(&self.path);
        if !force && found.is_ok_and(|s| s.is_some() && s == last.0) {
            return false;
        }
        let (stamp, read) = match found {
            Ok(None) => {
                let had = last.1.state != FileStatus::Missing;
                *last = Default::default();
                if had {
                    *self.cur.write().unwrap() = Arc::new(Self::nothing(&self.format));
                }
                return had;
            }
            Ok(s) => (s, self.read()),
            Err(e) => (None, Err(e)),
        };
        match read {
            Ok((value, rev)) => {
                // A file that could not be used and is as before again counts as new, and so does one written again with
                // the same text: what was changed meanwhile without it ("Robin, quiet") gives way to it.
                let same = last.1.state == FileStatus::Ok && last.1.rev == rev && last.0 == stamp;
                *last = (stamp, FileState { state: FileStatus::Ok, in_use: InUse::File, rev });
                if !same {
                    *self.cur.write().unwrap() = Arc::new(value);
                }
                !same
            }
            Err(e) => {
                let in_use = if last.1.in_use == InUse::None { InUse::None } else { InUse::Older };
                // One log line per run of failures, no contents.
                if last.1.state != e {
                    let file = self.path.file_name().unwrap_or_default().to_string_lossy();
                    let code = serde_json::to_value(e).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    eprintln!("robind: {file} not usable ({code}), {}", if in_use == InUse::None { "using the defaults" } else { "keeping the previous version" });
                }
                // A read error may pass without the file changing: tried again on the next poll. Its text will not.
                last.0 = stamp.filter(|_| e != FileStatus::Unreadable);
                // Once per damage: another error of the same file is no news.
                let news = in_use == InUse::None && last.1.state == FileStatus::Missing;
                last.1.state = e;
                last.1.in_use = in_use;
                if news {
                    let mut v = Self::nothing(&self.format);
                    (self.format.unread)(&mut v);
                    *self.cur.write().unwrap() = Arc::new(v);
                }
                news
            }
        }
    }

    /// The file's value and its `rev`.
    fn read(&self) -> Result<(T, String), FileStatus> {
        let mut bytes = vec![];
        let file = std::fs::File::open(&self.path).map_err(|_| FileStatus::Unreadable)?;
        file.take(self.format.max_bytes.saturating_add(1)).read_to_end(&mut bytes).map_err(|_| FileStatus::Unreadable)?;
        if bytes.len() as u64 > self.format.max_bytes {
            return Err(FileStatus::TooBig);
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| FileStatus::NotText)?;
        Ok(((self.format.parse)(text)?, rev(&bytes)))
    }

    /// Polls every `every` (2 s in the daemon) until the returned handle is aborted or dropped with the runtime.
    /// `changed` is called when the value was replaced.
    pub fn spawn_poller(self: &Arc<Self>, every: Duration, changed: impl Fn() + Send + 'static) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                if me.poll_now() {
                    changed();
                }
            }
        })
    }
}

pub const POLL_EVERY: Duration = Duration::from_secs(2);

pub fn watch_rules(path: &Path) -> Arc<Live<Rules>> {
    Live::open(path, Format { parse: |t| Ok(Rules::parse(t)), empty: "", max_bytes: u64::MAX, unread: |r| r.unknown = true })
}

pub fn watch_me(path: &Path) -> Arc<Live<Me>> {
    Live::open(path, Format { parse: |t| Ok(Me::parse(t)), empty: "", max_bytes: u64::MAX, unread: |_| {} })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppEntry;

    const SAMPLE: &str = "# Rules\n\n<!-- comment\nspanning lines -->\n## Never\n- send money\n- delete files outside Downloads\n\n## Ask first\n* email anyone\n1. post on Slack\n\n## Allowed\n- open apps\n\n## Quiet hours\n- 22:00-07:00\n- 1pm to 2:30pm\n\n## Ignore apps\n- 1Password\n- `Keychain Access`\n\n## When\n- when a meeting starts, open the notes doc\n- app opened Zoom -> mute Slack\n- at 09:00: open Mail\n";

    fn texts(rules: &[Rule]) -> Vec<&str> {
        rules.iter().map(|r| r.text.as_str()).collect()
    }

    fn installed() -> AppIndex {
        AppIndex::from_entries(["Mail", "Messages", "Slack"].map(|n| AppEntry::new(format!("/Applications/{n}.app").into(), None)).into())
    }

    /// What the rules say about an action in `front_app`.
    fn verdict(r: &Rules, action_desc: &str, front_app: &str) -> Option<Decision> {
        r.tightens(action_desc, &[front_app.into()], &installed())
    }

    #[test]
    fn an_ignored_app_counts_under_each_of_its_names() {
        let r = Rules::parse("## Ignore apps\n- iTerm\n- \u{200e}WhatsApp\n- \u{c4}pfel\n");
        assert_eq!(r.name_of("iTerm2", &["iTerm2".into(), "iTerm".into()]), "iTerm");
        assert_eq!(r.name_of("Notes", &["Notes".into(), "Notizen".into()]), "Notes", "not on the list: the name it runs with");
        assert_eq!(r.name_of("Notes", &[]), "Notes", "an app that sends no names");
        assert!(["whatsapp", "\u{200e}WhatsApp", "\u{e4}pfel"].iter().all(|a| r.ignores_app(a)));
        assert!(!r.ignores_app("iTerm2") && !r.ignores_app(""));
    }

    #[test]
    fn parses_sections() {
        let r = Rules::parse(SAMPLE);
        assert_eq!(texts(&r.never), vec!["send money", "delete files outside Downloads"]);
        assert_eq!(texts(&r.ask_first), vec!["email anyone", "post on Slack"]);
        assert_eq!(r.allowed, vec!["open apps"]);
        let quiet = |text: &str, start, end| Quiet { text: text.into(), start, end };
        assert_eq!(r.quiet, vec![quiet("22:00-07:00", 22 * 60, 7 * 60), quiet("1pm to 2:30pm", 13 * 60, 14 * 60 + 30)]);
        assert_eq!(r.ignore_apps, vec!["1Password", "Keychain Access"]);
        assert_eq!(
            r.when,
            vec![
                ("a meeting starts".to_string(), "open the notes doc".to_string()),
                ("app opened Zoom".to_string(), "mute Slack".to_string()),
                ("at 09:00".to_string(), "open Mail".to_string()),
            ]
        );
    }

    #[test]
    fn a_heading_counts_as_people_write_it_and_an_unknown_one_is_reported() {
        for heading in ["## NEVER", "## Never:", "## Never do", "# Never", "### Never", "**Never**", "Never:", "\u{feff}## Never"] {
            let r = Rules::parse(&format!("{heading}\n- buy things\n"));
            assert_eq!((texts(&r.never), r.problem()), (vec!["buy things"], None), "{heading}");
        }
        for heading in ["## Ignored apps", "## Ignore app", "## Apps to ignore"] {
            assert!(Rules::parse(&format!("{heading}\n- Mail\n")).ignores_app("Mail"), "{heading}");
        }
        let said = |text: &str| Rules::parse(text).problem();
        assert_eq!(said("## Nver\n- send\n- pay\n").as_deref(), Some("I can\u{2019}t follow 2 lines under a heading I don\u{2019}t know in rules.md."));
        assert!(said("- send\n").is_some(), "no heading at all");
        assert!(said("## Never\n- it\n").is_some(), "a line without a word to go by");
        let r = Rules::parse("Some notes for myself.\n\n## Never\n- send\n\n---\n# More\n- pay\n");
        assert_eq!((texts(&r.never), r.problem()), (vec!["send", "pay"], None), "a title does not end a section");
    }

    #[test]
    fn lines_under_an_unknown_heading_are_never_mixed_into_a_section_in_silence() {
        let card = |n: usize| Some(format!("I can\u{2019}t follow {n} {} under a heading I don\u{2019}t know in rules.md.", if n == 1 { "line" } else { "lines" }));
        for (text, never, ask) in [
            ("# Never\n- pay\n# Programs to skip\n- Mail\n", vec!["pay"], vec![]),
            ("# Allowed\n- open notes\n# Do not do\n- send mail\n", vec![], vec![]),
            ("# Ask first\n- pay\n# Don't\n- delete\n", vec![], vec!["pay"]),
            ("**Never**\n- pay\n**Programs to skip**\n- Mail\n", vec!["pay"], vec![]),
            ("Never:\n- pay\nPrograms to skip:\n- Mail\n", vec!["pay"], vec![]),
        ] {
            let r = Rules::parse(text);
            assert_eq!((texts(&r.never), texts(&r.ask_first), r.problem()), (never, ask, card(1)), "{text}");
        }
        // Inside a section it may be a group of its lines: they still refuse, and the card tells.
        for heading in ["Money:", "**Money**"] {
            let r = Rules::parse(&format!("## Never\n- send\n{heading}\n- pay\n- buy\n"));
            assert_eq!((verdict(&r, "press Pay now", "Shop"), r.problem()), (Some(Decision::Refuse), card(2)), "{heading}");
        }
        let r = Rules::parse("## Never\n**send money**\n**delete files**\n");
        assert_eq!((texts(&r.never), r.problem()), (vec!["**send money**", "**delete files**"], None), "lines that are only bold");
    }

    #[test]
    fn an_ignored_app_is_found_by_the_name_a_person_writes() {
        // The file system gives "\u{fc}" as two characters.
        let names = ["Mail", "Proton Mail", "zoom.us", "Microsoft Outlook", "Microsoft Teams", "Google Chrome", "Visual Studio Code", "1Password", "Adobe Photoshop 2026", "Bu\u{308}cher"];
        let apps = AppIndex::from_entries(names.map(|n| AppEntry::new(format!("/Applications/{n}.app").into(), None)).into());
        let read = |line: &str| {
            let r = Rules::parse(&format!("## Ignore apps\n- {line}\n"));
            r.find_apps(&apps);
            r
        };
        for (line, app) in [
            ("Zoom", "zoom.us"), ("Outlook", "Microsoft Outlook"), ("Chrome", "Google Chrome"), ("VS Code", "Visual Studio Code"), ("1Password.app", "1Password"), ("\"Mail\"", "Mail"),
            ("Mail.", "Mail"), ("the Mail app", "Mail"), ("MS Teams", "Microsoft Teams"), ("Photoshop", "Adobe Photoshop 2026"), ("B\u{fc}cher", "Bu\u{308}cher"), ("Slack, Zoom", "zoom.us"),
        ] {
            assert!(read(line).ignores_app(app) && read(line).ignored_names().contains(&app.to_string()), "{line}");
        }
        assert!(!read("Mail").ignores_app("Proton Mail") && !read("Chrome").ignores_app("Mail"));
        assert_eq!(read("Chrome").problem(), None);
        assert_eq!(read("Zomo").problem().as_deref(), Some("I can\u{2019}t find 1 app under Ignore apps in rules.md."));
        assert!(read("Zomo").ignores_app("Zomo"), "it still counts as written");
    }

    #[test]
    fn more_apps_are_ignored_after_a_new_line_a_new_app_or_a_file_that_cannot_be_read() {
        let apps = |names: &[&str]| AppIndex::from_entries(names.iter().map(|n| AppEntry::new(format!("/Applications/{n}.app").into(), None)).collect());
        let read = |lines: &str| {
            let r = Rules::parse(&format!("## Ignore apps\n{lines}"));
            r.find_apps(&apps(&["Mail"]));
            r
        };
        let before = read("- Zoom\n- Mail\n");
        let old = before.ignored();
        for (now, more) in [(read("- Mail\n- Zoom\n"), false), (read("- Mail\n"), false), (read("- Zoom\n- Signal\n"), true), (Rules { unknown: true, ..read("") }, true)] {
            assert_eq!(now.ignored().more_than(&old), more, "{:?}", now.ignore_apps);
            assert!(!now.ignored().more_than(&now.ignored()));
        }
        // The file is the same. Zoom was installed since.
        before.find_apps(&apps(&["Mail", "zoom.us"]));
        assert!(before.ignored().more_than(&old));
    }

    #[test]
    fn tightens_refuse_beats_ask() {
        let r = Rules::parse(SAMPLE);
        assert_eq!(verdict(&r, "Send money to Dana", ""), Some(Decision::Refuse));
        // "anyone" is a stop word, so the line asks first before any email.
        assert_eq!(verdict(&r, "send an email to Dana", ""), Some(Decision::Ask));
        assert_eq!(verdict(&r, "email", ""), Some(Decision::Ask));
        assert_eq!(verdict(&r, "open Calculator", ""), None);
        assert_eq!(verdict(&r, "Post this on Slack", ""), Some(Decision::Ask));
        assert_eq!(verdict(&r, "delete the files outside Downloads", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "delete files in Downloads", ""), None);
        let both = Rules::parse("## Never\n- email boss\n## Ask first\n- email\n");
        assert_eq!(verdict(&both, "email boss", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&both, "email Dana", ""), Some(Decision::Ask));
    }

    #[test]
    fn plural_and_empty_lines() {
        let r = Rules::parse("## Never\n- delete emails\n- the\n");
        assert_eq!(verdict(&r, "delete an email", ""), Some(Decision::Refuse));
        // A line of only stop words never matches everything.
        assert_eq!(verdict(&r, "anything at all", ""), None);
    }

    #[test]
    fn stems_and_synonyms_fail_safe() {
        let r = Rules::parse("## Ask first\n- Ask first before reading my mail\n## Never\n- paying anyone\n- deleting messages\n");
        assert_eq!(verdict(&r, "mail.unread", ""), Some(Decision::Ask));
        assert_eq!(verdict(&r, "read unread email", ""), Some(Decision::Ask));
        assert_eq!(verdict(&r, "purchase a ticket", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "buy shoes", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "remove the email", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "trash message", ""), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "I deleted a message", ""), Some(Decision::Refuse));
        let s = Rules::parse("## Ask first\n- sending email\n");
        assert_eq!(verdict(&s, "send_message to Dana", ""), Some(Decision::Ask));
        assert_eq!(verdict(&s, "sent an email", ""), Some(Decision::Ask));
        assert_eq!(verdict(&s, "open Calendar", ""), None);
        assert_eq!(verdict(&s, "read the news", ""), None);
    }

    #[test]
    fn a_bad_read_keeps_the_last_good_rules() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rules.md");
        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        let live = watch_rules(&p);
        assert_eq!(texts(&live.get().never), vec!["buy things"]);
        std::fs::write(&p, [0xff, 0xfe, 0xfd, 0xfc, 0xfb, 0xfa, 0xf9, 0xf8, 0xf7, 0xf6, 0xf5, 0xf4, 0xf3]).unwrap();
        assert!(!live.poll_now(), "invalid UTF-8 is not applied");
        assert_eq!(texts(&live.get().never), vec!["buy things"]);
        assert!(!live.poll_now());
        std::fs::write(&p, "## Never\n- sell things, then more text\n").unwrap();
        assert!(live.poll_now());
        assert_eq!(texts(&live.get().never), vec!["sell things, then more text"]);
    }

    #[test]
    fn quiet_windows_wrap_midnight() {
        let r = Rules::parse(SAMPLE);
        assert!(r.is_quiet(23 * 60));
        assert!(r.is_quiet(3 * 60));
        assert!(!r.is_quiet(12 * 60));
        assert!(r.is_quiet(13 * 60 + 30));
        assert!(!r.is_quiet(14 * 60 + 30));
        assert!(!in_window(60, 60, 60));
    }

    #[test]
    fn lines_robin_cannot_follow_are_counted_for_the_card() {
        let r = Rules::parse("## Quiet hours\n- from 22:00 to 07:00\n- between 1pm and 2pm\n- 12:00-24:00\n");
        let times: Vec<_> = r.quiet.iter().map(|q| (q.start, q.end)).collect();
        assert_eq!((times, r.problem()), (vec![(1320, 420), (780, 840), (720, 1440)], None));
        assert!(r.is_quiet(23 * 60 + 59));
        let r = Rules::parse("## Quiet hours\n- 22:00-07:00 on weekdays\n## When\n- at 09:00 on Mondays, open Mail\n- when a meeting starts, open the notes doc\n- when I open Zoom, mute Slack\n");
        assert_eq!(r.problem().as_deref(), Some("I can\u{2019}t follow 1 line under Quiet hours and 2 lines under When in rules.md."));
    }

    #[test]
    fn clock_formats() {
        assert_eq!(parse_clock("7:05"), Some(7 * 60 + 5));
        assert_eq!(parse_clock("12am"), Some(0));
        assert_eq!(parse_clock("12pm"), Some(12 * 60));
        assert_eq!(parse_clock("11:30 PM"), Some(23 * 60 + 30));
        assert_eq!(parse_clock("25:00"), None);
        assert_eq!(parse_clock("13pm"), None);
        assert_eq!(parse_clock("soon"), None);
    }

    #[test]
    fn ignores_app_case_insensitive() {
        let r = Rules::parse(SAMPLE);
        assert!(r.ignores_app("1password"));
        assert!(!r.ignores_app("Mail"));
    }

    #[test]
    fn me_is_capped_on_a_char_boundary() {
        let big = "é".repeat(ME_CAP_BYTES);
        let me = Me::parse(&big);
        assert!(me.text.len() <= ME_CAP_BYTES);
        assert!(me.text.chars().all(|c| c == 'é'));
    }

    #[test]
    fn reload_follows_the_file_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rules.md");
        let live = watch_rules(&p);
        assert!(live.get().never.is_empty());
        assert!(!p.exists(), "opening must not create the file");
        assert!(!live.poll_now());
        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        assert!(live.poll_now());
        assert_eq!(texts(&live.get().never), vec!["buy things"]);
        assert!(!live.poll_now(), "unchanged file is not reparsed");
        // Same length, newer mtime.
        std::fs::write(&p, "## Never\n- sell things\n").unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        assert!(live.poll_now());
        assert_eq!(texts(&live.get().never), vec!["sell things"]);
        std::fs::remove_file(&p).unwrap();
        assert!(live.poll_now());
        assert!(live.get().never.is_empty());
    }

    fn state(live: &Live<Rules>) -> (FileStatus, InUse) {
        (live.state().state, live.state().in_use)
    }

    #[test]
    fn the_state_says_what_is_wrong_with_the_file_and_what_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rules.md");
        std::fs::write(&p, [0xff]).unwrap();
        let live = watch_rules(&p);
        assert_eq!(state(&live), (FileStatus::NotText, InUse::None), "nothing to fall back to at start");
        assert_eq!(live.state().rev, "");

        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        assert!(live.poll_now());
        let good = live.state();
        assert_eq!((good.state, good.in_use), (FileStatus::Ok, InUse::File));
        // printf '## Never\n- buy things\n' | shasum -a 256
        assert_eq!(good.rev, "221f2f67f3f365b1");

        std::fs::write(&p, [0xff, 0xff]).unwrap();
        assert!(!live.poll_now());
        assert_eq!(live.state(), FileState { state: FileStatus::NotText, in_use: InUse::Older, rev: good.rev.clone() });
        assert_eq!(texts(&live.get().never), ["buy things"]);

        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        assert!(live.poll_now(), "the file counts again, also with the same text");
        assert_eq!(live.state(), good);

        std::fs::remove_file(&p).unwrap();
        assert!(live.poll_now());
        assert_eq!(live.state(), FileState::default());
        assert_eq!(state(&live), (FileStatus::Missing, InUse::None));
        assert!(live.get().never.is_empty());
    }

    #[test]
    fn a_link_to_nothing_and_a_closed_folder_are_unreadable_and_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real.md"), dir.path().join("rules.md"));
        std::fs::write(&real, "## Never\n- buy things\n").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let live = watch_rules(&link);
        assert_eq!(state(&live), (FileStatus::Ok, InUse::File));
        std::fs::remove_file(&real).unwrap();
        assert!(!live.poll_now());
        assert_eq!(state(&live), (FileStatus::Unreadable, InUse::Older));
        assert_eq!(texts(&live.get().never), ["buy things"], "the rules stay in force");

        let folder = dir.path().join("closed");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("rules.md"), "## Never\n- buy things\n").unwrap();
        let mode = |m| std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
        mode(0o000);
        let live = watch_rules(&folder.join("rules.md"));
        let closed = state(&live);
        mode(0o700);
        assert_eq!(closed, (FileStatus::Unreadable, InUse::None));
        assert!(live.poll_now(), "and read once the folder opens");

        // The mode of the file alone changes neither its time nor its size.
        let p = dir.path().join("me.md");
        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        let mode = |m| std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
        mode(0o000);
        let live = watch_rules(&p);
        assert_eq!(state(&live), (FileStatus::Unreadable, InUse::None));
        mode(0o600);
        assert!(live.poll_now(), "tried again without an edit");
        mode(0o000);
        assert!(!live.poll_now());
        assert_eq!(state(&live), (FileStatus::Unreadable, InUse::Older), "closed while it is in use");
        mode(0o600);
        assert!(live.poll_now());
        assert_eq!(state(&live), (FileStatus::Ok, InUse::File));
    }

    #[test]
    fn reload_sees_an_edit_that_keeps_the_size_and_the_time() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rules.md");
        let at = SystemTime::now() - Duration::from_secs(60);
        let write = |text: &str| {
            std::fs::write(&p, text).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(at).unwrap();
        };
        write("## Never\n- buy things\n");
        let live = watch_rules(&p);
        write("## Never\n- buy stocks\n");
        assert!(!live.poll_now(), "a poll looks at the time and size only");
        assert!(live.reload());
        assert_eq!(texts(&live.get().never), ["buy stocks"]);
        assert!(!live.reload(), "the same text is not a change");
    }

    #[test]
    fn a_line_can_be_for_one_app() {
        let r = Rules::parse("## Never\n- send in `Mail`\n## Ask first\n- post in `Slack`\n- write in the log\n");
        assert_eq!(r.never[0], Rule { text: "send in `Mail`".into(), words: vec!["send".into()], app: Some("Mail".into()) });
        assert_eq!(verdict(&r, "press Send Mail", "mail"), Some(Decision::Refuse), "the app's name in any letter case");
        assert_eq!(verdict(&r, "press Send Messages", "Messages"), None, "Mail and Messages share a stem");
        assert_eq!(verdict(&r, "press Send", ""), Some(Decision::Refuse), "it may be Mail that is in front");
        assert_eq!(verdict(&r, "press Post", "Slack"), Some(Decision::Ask));
        assert_eq!(verdict(&r, "press Post", "Safari"), None);
        assert_eq!(verdict(&r, "write log", "Safari"), Some(Decision::Ask), "no backticks: a line for every app");
        let both = |a: &str, b: &str| r.tightens("send", &[a.into(), b.into()], &installed());
        assert_eq!((both("Safari", "Mail"), both("Safari", "Messages")), (Some(Decision::Refuse), None), "the app acted on counts as the front app does");
    }

    #[test]
    fn a_name_in_backticks_that_is_no_app_counts_as_words() {
        let r = Rules::parse("## Never\n- delete files in `Downloads`\n- post in `Sketchpad`\n");
        assert_eq!(verdict(&r, "delete files ~/Downloads/a.txt", "Finder"), Some(Decision::Refuse));
        assert_eq!(verdict(&r, "delete files ~/Desktop/a.txt", "Finder"), None);
        assert_eq!(verdict(&r, "press Post", "Sketchpad"), Some(Decision::Refuse), "an app in front that is not in the usual folders");
    }

    #[test]
    fn the_words_that_count_are_shown_as_the_user_wrote_them() {
        let check = |line: &str| check(line, &installed());
        assert_eq!(check("Email all the Messages in `Mail`"), Rule { text: "Email all the Messages in `Mail`".into(), words: vec!["email".into(), "messages".into()], app: Some("Mail".into()) });
        assert_eq!(check("send in Mail"), Rule { text: "send in Mail".into(), words: vec!["send".into(), "mail".into()], app: None });
        let folder = "delete files in `Downloads`";
        assert_eq!(check(folder), Rule { text: folder.into(), words: vec!["delete".into(), "files".into(), "downloads".into()], app: None }, "no app");
        assert_eq!(check("a the of").words, Vec::<String>::new(), "it can never match");
        assert!(check("  ").words.is_empty());
    }

    #[test]
    fn me_counts_the_text_it_cannot_use() {
        let me = Me::parse(&format!("  {}\n", "é".repeat(ME_CAP_BYTES)));
        assert_eq!((me.bytes, me.text.len()), (2 * ME_CAP_BYTES, ME_CAP_BYTES));
    }

    #[tokio::test]
    async fn poller_picks_up_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("me.md");
        let live = watch_me(&p);
        let changes = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let h = live.spawn_poller(Duration::from_millis(20), {
            let changes = changes.clone();
            move || {
                changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        std::fs::write(&p, "Dana is my manager.\n").unwrap();
        for _ in 0..100 {
            if live.get().text.contains("Dana") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        h.abort();
        assert_eq!(live.get().text, "Dana is my manager.");
        assert_eq!(changes.load(std::sync::atomic::Ordering::SeqCst), 1, "told once per change");
    }

    #[test]
    fn the_shipped_examples_parse() {
        let r = Rules::parse(include_str!("../../../docs/rules.example.md"));
        assert_eq!((r.never.len(), r.ask_first.len(), r.quiet.len(), r.ignore_apps.len(), r.when.len()), (3, 3, 2, 2, 2));
        assert_eq!(r.never[2].app.as_deref(), Some("Mail"));
        assert_eq!(r.when[0], ("I open Zoom".to_string(), "mute Slack".to_string()));
        assert_eq!(r.problem(), None, "every shipped line does something");
        assert!(!Me::parse(include_str!("../../../docs/me.example.md")).text.is_empty());
    }

    #[test]
    fn shortcuts_come_only_from_complete_lines_within_the_file_cap() {
        let lines = "\n## Shortcuts\n- today: list tasks\n- invoice: prepare a bill";
        let text = format!("{}{lines}, but do not send", "x".repeat(ME_CAP_BYTES - lines.len()));
        let me = Me::parse(&text);
        assert_eq!(me.shortcut("today").as_deref(), Some("list tasks"));
        assert_eq!(me.shortcut("invoice"), None, "a cut-off restriction must not become a different instruction");
        assert_eq!(Me::parse(&text[..ME_CAP_BYTES]).shortcut("invoice").as_deref(), Some("prepare a bill"));
    }

    #[test]
    fn shortcuts_come_only_from_unambiguous_names_even_at_the_limit() {
        let mut text = "## Shortcuts\n- inbox: list mail\n".to_string();
        for i in 1..MAX_SHORTCUTS {
            text += &format!("- name{i}: list notes\n");
        }
        text += "- INBOX: send mail\n";
        assert_eq!(Me::parse(&text).shortcut("inbox"), None);
    }

    #[test]
    fn shortcuts_come_only_from_bulleted_name_lines_under_their_own_heading_and_what_does_not_fit_is_left_out() {
        let (long_name, long_text) = ("n".repeat(41), "t".repeat(401));
        let many: String = (0..50).map(|i| format!("- name{i}: text {i}\n")).collect();
        let me = Me::parse(&format!(
            "- before: not yet\n## Shortcuts\n- Good  Name: do <b>it</b> \"now\"\nno bullet: x\n- no colon here\n- : no name\n- no text:\n- {long_name}: x\n- long text: {long_text}\n- bad \"name\": x\n- twice: one\n* twice: two\n{many}### Sub\n- after: the heading ended it\n"
        ));
        assert_eq!(me.shortcut("good name").as_deref(), Some("do \u{2039}b>it\u{2039}/b> 'now'"));
        for none in ["before", "no bullet", "no colon here", "no name", "no text", &long_name, "long text", "bad \"name\"", "twice", "after", "name37", "name49"] {
            assert_eq!(me.shortcut(none), None, "{none}");
        }
        // 40 lines at most, the two "twice" among them: Good Name, twice, twice and name0 to name36.
        assert_eq!((me.shortcut("name0").as_deref(), me.shortcut("name36").as_deref()), (Some("text 0"), Some("text 36")));
        // A name may have a hyphen, an underscore, an apostrophe and letters of any language.
        let named = Me::parse("## Shortcuts\n- stand-up: a\n- to_do: b\n- it's mine: c\n- caf\u{e9} ma\u{f1}ana: d\n");
        assert_eq!(["Stand-Up", "to_do", "IT'S mine!", "CAF\u{c9} MA\u{d1}ANA"].map(|g| named.shortcut(g).unwrap_or_default()), ["a", "b", "c", "d"].map(String::from));
        assert_eq!(Me::parse("# Shortcuts\n- a: b\n").shortcut("a"), None, "only a heading of the second level");
        assert_eq!(Me::parse("## SHORTCUTS\r\n* standup: x\r\n").shortcut("Robin, standup.").as_deref(), Some("x"));
        // The part of a file that is cut off holds no shortcut.
        let late = format!("{}\n## Shortcuts\n- standup: x\n", "a".repeat(ME_CAP_BYTES));
        assert_eq!(Me::parse(&late).shortcut("standup"), None);
    }
}
