//! P6: `~/Robin/rules.md` and `~/Robin/me.md`.
//!
//! `rules.md` is Markdown with the sections `## Never`, `## Ask first`, `## Allowed`, `## Quiet hours`,
//! `## Ignore apps` and `## When`. It is parsed into [`Rules`] and reloaded when the file changes
//! (mtime polling every 2 s, no extra dependencies). `Never` and `Ask first` lines tighten the safety
//! policy through [`Rules::tightens`]. Nothing here creates either file. A missing file is an empty rule set.
//! Nothing here logs the content of either file.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    pub never: Vec<String>,
    pub ask_first: Vec<String>,
    /// Read, but nothing uses it: rules only make Robin stricter.
    pub allowed: Vec<String>,
    /// `(start, end)` in minutes since midnight. `start > end` wraps past midnight.
    pub quiet: Vec<(Minutes, Minutes)>,
    pub ignore_apps: Vec<String>,
    /// `(trigger, action)` as written by the user, for example `("a meeting starts", "open the notes doc")`.
    pub when: Vec<(String, String)>,
    /// Lines under `## Quiet hours` and `## When` that Robin cannot follow. The daemon tells the user ([`Rules::problem`]).
    pub unread: (usize, usize),
}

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
    "anything", "anyone", "everyone", "someone", "please", "that", "this",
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
        "remov" | "trash" => "delet",
        "paid" | "purchas" | "buy" | "bought" => "pay",
        _ => return w,
    }
    .to_string()
}

fn keywords(s: &str) -> Vec<String> {
    raw_words(s).into_iter().filter(|w| w.len() > 1 && !STOP.contains(&w.as_str())).map(|w| stem(&w)).collect()
}

/// A rule line matches an action description when every keyword of the line is in the description.
fn line_matches(line: &str, desc_words: &HashSet<String>) -> bool {
    let kw = keywords(line);
    !kw.is_empty() && kw.iter().all(|k| desc_words.contains(k))
}

impl Rules {
    pub fn parse(text: &str) -> Rules {
        let mut r = Rules::default();
        let mut section = String::new();
        let mut in_comment = false;
        for raw in text.lines() {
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
            if line.is_empty() {
                continue;
            }
            if let Some(h) = line.strip_prefix('#') {
                let h = h.trim_start_matches('#').trim();
                // Only `##` headings start a section. A `#` title line does not.
                if line.starts_with("##") {
                    section = h.to_lowercase();
                }
                continue;
            }
            let item = strip_bullet(line);
            if item.is_empty() {
                continue;
            }
            match section.as_str() {
                "never" => r.never.push(item.to_string()),
                "ask first" => r.ask_first.push(item.to_string()),
                "allowed" => r.allowed.push(item.to_string()),
                "quiet hours" => match parse_quiet(item) {
                    Some(q) => r.quiet.push(q),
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
                _ => {}
            }
        }
        r
    }

    /// The card for lines Robin cannot follow: how many and where, never what they say.
    pub fn problem(&self) -> Option<String> {
        let part = |n: usize, section: &str| (n > 0).then(|| format!("{n} {} under {section}", if n == 1 { "line" } else { "lines" }));
        let parts: Vec<String> = [part(self.unread.0, "Quiet hours"), part(self.unread.1, "When")].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| format!("I can\u{2019}t follow {} in rules.md.", parts.join(" and ")))
    }

    /// The tightest verdict the user's rules give on a described action ("send an email to Dana").
    /// `None` means the rules say nothing, so the normal risk policy applies. This only tightens.
    pub fn tightens(&self, action_desc: &str) -> Option<Decision> {
        let dw: HashSet<String> = words(action_desc).into_iter().collect();
        if self.never.iter().any(|l| line_matches(l, &dw)) {
            return Some(Decision::Refuse);
        }
        if self.ask_first.iter().any(|l| line_matches(l, &dw)) {
            return Some(Decision::Ask);
        }
        None
    }

    /// App names are compared case-insensitively. Used to extend the capture denylist.
    pub fn ignores_app(&self, app: &str) -> bool {
        self.ignore_apps.iter().any(|a| a.eq_ignore_ascii_case(app))
    }

    /// True when `minute_of_day` falls inside any quiet-hours window.
    pub fn is_quiet(&self, minute_of_day: Minutes) -> bool {
        self.quiet.iter().any(|&(s, e)| in_window(s, e, minute_of_day))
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
}

pub const ME_CAP_BYTES: usize = 16 * 1024;

impl Me {
    pub fn parse(text: &str) -> Me {
        let mut t = text.trim().to_string();
        if t.len() > ME_CAP_BYTES {
            let mut cut = ME_CAP_BYTES;
            while !t.is_char_boundary(cut) {
                cut -= 1;
            }
            t.truncate(cut);
        }
        Me { text: t }
    }
}

/// A value parsed from a file that is reloaded when the file changes.
pub struct Live<T> {
    path: PathBuf,
    parse: fn(&str) -> T,
    cur: RwLock<Arc<T>>,
    stamp: RwLock<Option<(SystemTime, u64)>>,
    read_failed: AtomicBool,
}

impl<T: Send + Sync + 'static> Live<T> {
    /// Loads once now. A missing or unreadable file gives `parse("")`. Nothing is created on disk.
    pub fn open(path: &Path, parse: fn(&str) -> T) -> Arc<Live<T>> {
        let live = Arc::new(Live { path: path.to_path_buf(), parse, cur: RwLock::new(Arc::new(parse(""))), stamp: RwLock::new(None), read_failed: AtomicBool::new(false) });
        live.poll_now();
        live
    }

    pub fn get(&self) -> Arc<T> {
        self.cur.read().unwrap().clone()
    }

    /// Checks the file's mtime and size and reparses on change. Returns true when the value was replaced.
    pub fn poll_now(&self) -> bool {
        let now = std::fs::metadata(&self.path).ok().and_then(|m| m.modified().ok().map(|t| (t, m.len())));
        if *self.stamp.read().unwrap() == now && now.is_some() {
            return false;
        }
        if now.is_none() && self.stamp.read().unwrap().is_none() {
            return false;
        }
        let text = if now.is_some() {
            match std::fs::read_to_string(&self.path) {
                Ok(t) => {
                    self.read_failed.store(false, Ordering::Relaxed);
                    t
                }
                Err(e) => {
                    // Keep the last good value and try again on the next poll. One log line per run of failures, no contents.
                    if !self.read_failed.swap(true, Ordering::Relaxed) {
                        let code = if e.kind() == std::io::ErrorKind::InvalidData { "invalid_utf8".to_string() } else { format!("{:?}", e.kind()) };
                        eprintln!("robind: rules reload failed ({code}), keeping the previous version");
                    }
                    return false;
                }
            }
        } else {
            String::new()
        };
        *self.cur.write().unwrap() = Arc::new((self.parse)(&text));
        *self.stamp.write().unwrap() = now;
        true
    }

    /// Polls every `every` (2 s in the daemon) until the returned handle is aborted or dropped with the runtime.
    pub fn spawn_poller(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                me.poll_now();
            }
        })
    }
}

pub const POLL_EVERY: Duration = Duration::from_secs(2);

pub fn watch_rules(path: &Path) -> Arc<Live<Rules>> {
    Live::open(path, Rules::parse)
}

pub fn watch_me(path: &Path) -> Arc<Live<Me>> {
    Live::open(path, Me::parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Rules\n\n<!-- comment\nspanning lines -->\n## Never\n- send money\n- delete files outside Downloads\n\n## Ask first\n* email anyone\n1. post on Slack\n\n## Allowed\n- open apps\n\n## Quiet hours\n- 22:00-07:00\n- 1pm to 2:30pm\n\n## Ignore apps\n- 1Password\n- `Keychain Access`\n\n## When\n- when a meeting starts, open the notes doc\n- app opened Zoom -> mute Slack\n- at 09:00: open Mail\n";

    #[test]
    fn parses_sections() {
        let r = Rules::parse(SAMPLE);
        assert_eq!(r.never, vec!["send money", "delete files outside Downloads"]);
        assert_eq!(r.ask_first, vec!["email anyone", "post on Slack"]);
        assert_eq!(r.allowed, vec!["open apps"]);
        assert_eq!(r.quiet, vec![(22 * 60, 7 * 60), (13 * 60, 14 * 60 + 30)]);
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
    fn heading_is_case_insensitive_and_unknown_sections_are_ignored() {
        let r = Rules::parse("## NEVER\n- buy things\n## Notes\n- whatever\n");
        assert_eq!(r.never, vec!["buy things"]);
        assert!(r.allowed.is_empty());
    }

    #[test]
    fn tightens_refuse_beats_ask() {
        let r = Rules::parse(SAMPLE);
        assert_eq!(r.tightens("Send money to Dana"), Some(Decision::Refuse));
        // "anyone" is a stop word, so the line asks first before any email.
        assert_eq!(r.tightens("send an email to Dana"), Some(Decision::Ask));
        assert_eq!(r.tightens("email"), Some(Decision::Ask));
        assert_eq!(r.tightens("open Calculator"), None);
        assert_eq!(r.tightens("Post this on Slack"), Some(Decision::Ask));
        assert_eq!(r.tightens("delete the files outside Downloads"), Some(Decision::Refuse));
        assert_eq!(r.tightens("delete files in Downloads"), None);
        let both = Rules::parse("## Never\n- email boss\n## Ask first\n- email\n");
        assert_eq!(both.tightens("email boss"), Some(Decision::Refuse));
        assert_eq!(both.tightens("email Dana"), Some(Decision::Ask));
    }

    #[test]
    fn plural_and_empty_lines() {
        let r = Rules::parse("## Never\n- delete emails\n- the\n");
        assert_eq!(r.tightens("delete an email"), Some(Decision::Refuse));
        // A line of only stop words never matches everything.
        assert_eq!(r.tightens("anything at all"), None);
    }

    #[test]
    fn stems_and_synonyms_fail_safe() {
        let r = Rules::parse("## Ask first\n- Ask first before reading my mail\n## Never\n- paying anyone\n- deleting messages\n");
        assert_eq!(r.tightens("mail.unread"), Some(Decision::Ask));
        assert_eq!(r.tightens("read unread email"), Some(Decision::Ask));
        assert_eq!(r.tightens("purchase a ticket"), Some(Decision::Refuse));
        assert_eq!(r.tightens("buy shoes"), Some(Decision::Refuse));
        assert_eq!(r.tightens("remove the email"), Some(Decision::Refuse));
        assert_eq!(r.tightens("trash message"), Some(Decision::Refuse));
        assert_eq!(r.tightens("I deleted a message"), Some(Decision::Refuse));
        let s = Rules::parse("## Ask first\n- sending email\n");
        assert_eq!(s.tightens("send_message to Dana"), Some(Decision::Ask));
        assert_eq!(s.tightens("sent an email"), Some(Decision::Ask));
        assert_eq!(s.tightens("open Calendar"), None);
        assert_eq!(s.tightens("read the news"), None);
    }

    #[test]
    fn a_bad_read_keeps_the_last_good_rules() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rules.md");
        std::fs::write(&p, "## Never\n- buy things\n").unwrap();
        let live = watch_rules(&p);
        assert_eq!(live.get().never, vec!["buy things"]);
        std::fs::write(&p, [0xff, 0xfe, 0xfd, 0xfc, 0xfb, 0xfa, 0xf9, 0xf8, 0xf7, 0xf6, 0xf5, 0xf4, 0xf3]).unwrap();
        assert!(!live.poll_now(), "invalid UTF-8 is not applied");
        assert_eq!(live.get().never, vec!["buy things"]);
        assert!(!live.poll_now(), "and is retried, still failing");
        std::fs::write(&p, "## Never\n- sell things, then more text\n").unwrap();
        assert!(live.poll_now());
        assert_eq!(live.get().never, vec!["sell things, then more text"]);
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
        assert_eq!((r.quiet.clone(), r.problem()), (vec![(1320, 420), (780, 840), (720, 1440)], None));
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
        assert_eq!(live.get().never, vec!["buy things"]);
        assert!(!live.poll_now(), "unchanged file is not reparsed");
        // Same length, newer mtime.
        std::fs::write(&p, "## Never\n- sell things\n").unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        assert!(live.poll_now());
        assert_eq!(live.get().never, vec!["sell things"]);
        std::fs::remove_file(&p).unwrap();
        assert!(live.poll_now());
        assert!(live.get().never.is_empty());
    }

    #[tokio::test]
    async fn poller_picks_up_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("me.md");
        let live = watch_me(&p);
        let h = live.spawn_poller(Duration::from_millis(20));
        std::fs::write(&p, "Dana is my manager.\n").unwrap();
        for _ in 0..100 {
            if live.get().text.contains("Dana") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        h.abort();
        assert_eq!(live.get().text, "Dana is my manager.");
    }

    #[test]
    fn the_shipped_examples_parse() {
        let r = Rules::parse(include_str!("../../../docs/rules.example.md"));
        assert_eq!((r.never.len(), r.ask_first.len(), r.quiet.len(), r.ignore_apps.len(), r.when.len()), (2, 3, 2, 2, 2));
        assert_eq!(r.when[0], ("I open Zoom".to_string(), "mute Slack".to_string()));
        assert_eq!(r.problem(), None, "every shipped line does something");
        assert!(!Me::parse(include_str!("../../../docs/me.example.md")).text.is_empty());
    }
}
