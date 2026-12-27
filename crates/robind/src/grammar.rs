//! T0 command grammar. No model.
use crate::apps::{normalize, AppIndex};
use crate::sites;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Open,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub verb: Verb,
    /// Candidate target phrases (normalised), most specific first.
    pub targets: Vec<String>,
    /// "quick" or "quiz", taken for "quit": a command only when it names an app ([`command`]).
    pub misheard: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    OpenApp { name: String, path: PathBuf, exact: bool },
    QuitApp { name: String, path: PathBuf, exact: bool },
    OpenUrl { name: String, url: String, exact: bool },
}

impl Resolved {
    pub fn kind(&self) -> &'static str {
        match self {
            Resolved::OpenApp { .. } => "open_app",
            Resolved::QuitApp { .. } => "quit_app",
            Resolved::OpenUrl { .. } => "open_url",
        }
    }
    /// True when the target matched an app name or site exactly (not by prefix).
    pub fn is_exact(&self) -> bool {
        match self {
            Resolved::OpenApp { exact, .. } | Resolved::QuitApp { exact, .. } | Resolved::OpenUrl { exact, .. } => *exact,
        }
    }
    pub fn target(&self) -> &str {
        match self {
            Resolved::OpenApp { name, .. } | Resolved::QuitApp { name, .. } | Resolved::OpenUrl { name, .. } => name,
        }
    }
    pub fn label(&self) -> String {
        let verb = if matches!(self, Resolved::QuitApp { .. }) { "Quit" } else { "Open" };
        let s = format!("{verb} {}", self.target());
        s.chars().take(40).collect()
    }
}

/// `norm` is the normalised command text with the wake word removed.
pub fn parse(norm: &str) -> Option<Parsed> {
    let all: Vec<&str> = norm.split_whitespace().collect();
    let mut t: &[&str] = &all;
    // leading filler
    loop {
        let mut hit = false;
        for pre in [&["please"][..], &["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"]] {
            if t.starts_with(pre) {
                t = &t[pre.len()..];
                hit = true;
            }
        }
        if !hit {
            break;
        }
    }
    let (verb, rest) = match t.split_first() {
        Some((&"open" | &"launch" | &"start", r)) => (Verb::Open, r),
        // "quick" and "quiz" are what the recogniser writes for "quit" ("Robin quick Chess"); a wake word and an exact app name are still needed.
        Some((&"quit" | &"close" | &"quick" | &"quiz", r)) => (Verb::Quit, r),
        _ => return None,
    };
    let mut r: Vec<&str> = rest.to_vec();
    if r.first() == Some(&"the") {
        r.remove(0);
    }
    while r.last() == Some(&"please") {
        r.pop();
    }
    if r.ends_with(&["for", "me"]) {
        r.truncate(r.len() - 2);
    }
    while r.last() == Some(&"please") {
        r.pop();
    }
    if r.is_empty() {
        return None;
    }
    let full = r.join(" ");
    let mut targets = vec![full.clone()];
    if matches!(r.last(), Some(&"app" | &"application")) && r.len() > 1 {
        targets.push(r[..r.len() - 1].join(" "));
    }
    Some(Parsed { verb, targets, misheard: matches!(t[0], "quick" | "quiz") })
}

/// [`parse`], but "quick …" and "quiz …" count only when they name an app: "quick question, what's this?" is no
/// command.
pub fn command(norm: &str, index: &mut AppIndex) -> Option<Parsed> {
    parse(norm).filter(|p| !p.misheard || resolve(p, index).is_some())
}

/// Recogniser mishearings of app names seen in recordings, normalised, mapped to the normalised app name. Used only
/// when that app is installed.
const APP_ALIASES: &[(&str, &str)] = &[("chase", "chess"), ("note", "notes")];

/// Words that name a conversation, not an app: "open the Nori Kitchen chat", "open Siddarth's DM".
const CONVERSATION_WORDS: &[&str] = &[
    "chat", "chats", "channel", "channels", "dm", "dms", "conversation", "conversations", "thread", "threads", "group", "groups",
    "message", "messages", "inbox",
];

/// The target names a chat, channel, DM, thread or group: only an exact app or site name may take it.
pub fn names_conversation(target: &str) -> bool {
    normalize(target).split_whitespace().any(|w| CONVERSATION_WORDS.contains(&w) || w == "his" || w == "her" || w == "their")
}

fn entry_resolved(verb: Verb, e: &crate::apps::AppEntry, exact: bool) -> Resolved {
    match verb {
        Verb::Open => Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact },
        Verb::Quit => Resolved::QuitApp { name: e.name.clone(), path: e.path.clone(), exact },
    }
}

fn try_target(verb: Verb, target: &str, index: &AppIndex) -> Option<Resolved> {
    let target = normalize(target);
    if target.is_empty() {
        return None;
    }
    // Quitting Finder takes the desktop with it: "close Finder" is a task (its window), not a quit.
    if verb == Verb::Quit && target.replace(' ', "") == "finder" {
        return None;
    }
    if let Some(e) = index.exact(&target) {
        return Some(match verb {
            Verb::Open => Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact: true },
            Verb::Quit => Resolved::QuitApp { name: e.name.clone(), path: e.path.clone(), exact: true },
        });
    }
    // Same letters, different spacing ("text edit" for TextEdit, "photobooth" for Photo Booth): the same name.
    let compact: String = target.split(' ').collect();
    let mut same = index.entries().iter().filter(|e| e.norm.bytes().filter(|&b| b != b' ').eq(compact.bytes()));
    if let (Some(e), None) = (same.next(), same.next()) {
        return Some(entry_resolved(verb, e, true));
    }
    // Only an exact name may quit: quitting loses unsaved work, so no aliases, prefixes or near misses
    // ("Robin, quick note" must not quit Notes).
    if verb == Verb::Quit {
        return None;
    }
    // A chat, channel or message takes only an exact site name: never an alias, a prefix or a near miss of an app
    // ("open message" is not Messages, "open the Nori Kitchen chat" is a task).
    if names_conversation(&target) {
        return sites::lookup(&target).map(|(name, url)| Resolved::OpenUrl { name: name.into(), url: url.into(), exact: true });
    }
    // Words the recogniser returns for an installed app name. Never a run on a partial: not exact.
    if let Some(e) = APP_ALIASES.iter().find(|a| a.0 == target).and_then(|a| index.exact(a.1)) {
        return Some(entry_resolved(verb, e, false));
    }
    if verb == Verb::Open {
        if let Some((name, url)) = sites::lookup(&target) {
            return Some(Resolved::OpenUrl { name: name.into(), url: url.into(), exact: true });
        }
    }
    if verb == Verb::Open {
        if let Some((name, url)) = sites::alias(&target) {
            return Some(Resolved::OpenUrl { name: name.into(), url: url.into(), exact: false });
        }
    }
    if let Some(e) = index.loose(&target) {
        return Some(match verb {
            Verb::Open => Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact: false },
            Verb::Quit => Resolved::QuitApp { name: e.name.clone(), path: e.path.clone(), exact: false },
        });
    }
    if verb == Verb::Open {
        return near_miss(&target, index);
    }
    None
}

#[cfg(test)]
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    distance_with_rows(&a, b, &mut Vec::new(), usize::MAX)
}

/// Optimal string alignment needs only the current row and two preceding rows.
/// Distances above `limit` may be returned as `limit + 1`.
fn distance_with_rows(a: &[char], b: &str, rows: &mut Vec<usize>, limit: usize) -> usize {
    let width = a.len() + 1;
    rows.resize(3 * width, 0);
    let (mut previous, rest) = rows.split_at_mut(width);
    let (mut older, mut current) = rest.split_at_mut(width);
    for (j, cell) in previous.iter_mut().enumerate() {
        *cell = j;
    }

    let mut previous_char = None;
    for (i, b_char) in b.chars().enumerate() {
        current[0] = i + 1;
        for j in 1..width {
            let cost = usize::from(a[j - 1] != b_char);
            current[j] = (previous[j] + 1).min(current[j - 1] + 1).min(previous[j - 1] + cost);
            if j > 1 && a[j - 2] == b_char && previous_char == Some(a[j - 1]) {
                current[j] = current[j].min(older[j - 2] + 1);
            }
        }
        // A swap that skips this row costs one edit from the previous row.
        // Any such starting cell could also reach this row for one edit by inserting b_char.
        if current.iter().all(|&cell| cell > limit) {
            return limit + 1;
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut current);
        previous_char = Some(b_char);
    }
    previous[a.len()]
}

const FUZZY_MIN_LEN: usize = 5;

/// Last resort for `open`: a unique name within 2 edits (and 25% of the longer name). Never acts on a tie.
fn near_miss(target: &str, index: &AppIndex) -> Option<Resolved> {
    let target_len = target.chars().count();
    if target_len < FUZZY_MIN_LEN {
        return None;
    }
    enum Candidate<'a> {
        App(&'a crate::apps::AppEntry),
        Site { name: &'static str, url: &'static str },
    }

    let apps = index.entries().iter().map(|e| (e.norm.as_str(), Candidate::App(e)));
    let sites = sites::SITES.iter().map(|&(key, name, url)| (key, Candidate::Site { name, url }));
    let mut target_chars = None;
    let mut rows = Vec::new();
    let mut best = None;
    let mut runner_up = usize::MAX;
    for (key, candidate) in apps.chain(sites) {
        let name_len = key.chars().count();
        let limit = 2.min(target_len.max(name_len) / 4);
        // A single edit can change the length by at most one.
        if target_len.abs_diff(name_len) > limit {
            continue;
        }
        let target_chars = target_chars.get_or_insert_with(|| target.chars().collect::<Vec<_>>());
        let score = distance_with_rows(target_chars, key, &mut rows, limit);
        if score > limit {
            continue;
        }
        // Only check for overlap when the site could affect the result.
        if matches!(candidate, Candidate::Site { .. }) && index.exact(key).is_some() {
            continue;
        }
        if best.as_ref().is_none_or(|(best_score, _)| score < *best_score) {
            if let Some((previous_score, _)) = best.replace((score, candidate)) {
                runner_up = previous_score;
            }
        } else {
            runner_up = runner_up.min(score);
        }
    }

    let (best_score, winner) = best?;
    if runner_up < best_score + 2 {
        return None;
    }
    Some(match winner {
        Candidate::App(e) => entry_resolved(Verb::Open, e, false),
        Candidate::Site { name, url } => Resolved::OpenUrl { name: name.into(), url: url.into(), exact: false },
    })
}

/// Resolves a parsed command. On a miss, rescans the app index (throttled) and retries once.
pub fn resolve(p: &Parsed, index: &mut AppIndex) -> Option<Resolved> {
    for attempt in 0..2 {
        for t in &p.targets {
            if let Some(r) = try_target(p.verb, t, index) {
                return Some(r);
            }
        }
        if attempt == 0 && !index.maybe_rescan() {
            break;
        }
    }
    None
}

// MARK: instant commands

/// Where a keyboard command makes sense: the app in front when the user says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    Anywhere,
    Browser,
    /// Browsers, Finder, Terminal and iTerm: the apps with tabs.
    Tabbed,
    /// Back and forward: browsers and Finder.
    BrowserOrFinder,
}

impl Where {
    pub fn holds(self, app: &str) -> bool {
        let n = normalize(app);
        let finder = n == "finder";
        match self {
            Where::Anywhere => true,
            // A browser-only key must not go to an editor like Arc Studio or DB Browser for SQLite.
            Where::Browser => matches!(
                n.as_str(),
                "safari" | "safari technology preview" | "chrome" | "google chrome" | "google chrome beta" | "google chrome canary"
                    | "google chrome dev" | "chromium" | "firefox" | "firefox developer edition" | "firefox nightly" | "edge"
                    | "microsoft edge" | "microsoft edge beta" | "microsoft edge dev" | "microsoft edge canary" | "arc" | "brave"
                    | "brave browser" | "brave browser beta" | "brave browser nightly" | "opera" | "opera gx" | "vivaldi" | "orion"
                    | "zen" | "zen browser" | "dia" | "comet" | "atlas" | "chatgpt atlas" | "duckduckgo" | "duckduckgo browser"
            ),
            Where::BrowserOrFinder => crate::hands::is_browser(app) || finder,
            Where::Tabbed => crate::hands::is_browser(app) || finder || matches!(n.as_str(), "terminal" | "iterm" | "iterm2"),
        }
    }
}

/// A whole phrase that is done at once: no model, no plan. It still passes the daemon's check as an action does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instant {
    /// `asks`: paste and save can replace something, so they ask unless nothing can be lost ([`crate::hands`]).
    Key { keys: &'static str, at: Where, asks: bool },
    Scroll { dir: &'static str, lines: u32 },
    /// "again" and "more": only within [`REPEAT_MS`] of the last scroll. A direction or an amount left out is
    /// the last one's.
    Repeat { dir: Option<&'static str>, lines: Option<u32> },
    /// An address, or the search page.
    Url { url: String },
    /// "Remove the arrow": the newest arrow of the ink goes.
    ClearArrow,
}

/// How long after a scroll "again" and "more" still mean it.
pub const REPEAT_MS: f64 = 15_000.0;

const SCROLL_PLAIN: u32 = 5;
const SCROLL_PAGE: u32 = 25;

/// Phrases that press one key. Only a browser can handle `reload`.
const KEYS: &[(&[&str], &str, Where, bool)] = &[
    (&["undo", "undo that"], "cmd+z", Where::Anywhere, false),
    (&["redo", "redo that"], "cmd+shift+z", Where::Anywhere, false),
    (&["copy", "copy that"], "cmd+c", Where::Anywhere, false),
    (&["select all", "select everything"], "cmd+a", Where::Anywhere, false),
    (&["find"], "cmd+f", Where::Anywhere, false),
    (&["zoom in"], "cmd+=", Where::Anywhere, false),
    (&["zoom out"], "cmd+-", Where::Anywhere, false),
    (&["new window", "open a new window"], "cmd+n", Where::Anywhere, false),
    (&["paste", "paste it"], "cmd+v", Where::Anywhere, true),
    (&["save", "save it"], "cmd+s", Where::Anywhere, true),
    (&["new tab", "open a new tab", "open new tab"], "cmd+t", Where::Tabbed, false),
    (&["close tab", "close this tab", "close the tab"], "cmd+w", Where::Tabbed, false),
    // Cmd-Shift-T hides the tab bar in Finder: a closed tab comes back only in a browser.
    (&["reopen closed tab", "reopen the last tab", "reopen last tab"], "cmd+shift+t", Where::Browser, false),
    (&["next tab"], "cmd+shift+]", Where::Tabbed, false),
    (&["previous tab"], "cmd+shift+[", Where::Tabbed, false),
    (&["reload", "reload the page", "refresh", "refresh the page"], "cmd+r", Where::Browser, false),
    (&["go back"], "cmd+[", Where::BrowserOrFinder, false),
    (&["go forward"], "cmd+]", Where::BrowserOrFinder, false),
];

fn strip_courtesy(norm: &str) -> Vec<&str> {
    let mut t: Vec<&str> = norm.split_whitespace().collect();
    loop {
        let before = t.len();
        for pre in [&["please"][..], &["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"]] {
            if t.starts_with(pre) {
                t.drain(..pre.len());
            }
        }
        while t.last() == Some(&"please") {
            t.pop();
        }
        if t.len() == before {
            break;
        }
    }
    // "new tab for me": the user's manners, once, and only after something is left to ask for.
    if t.len() > 2 && t.ends_with(&["for", "me"]) {
        t.truncate(t.len() - 2);
        while t.last() == Some(&"please") {
            t.pop();
        }
    }
    t
}

/// The instant command that `raw` is the whole of, in the user's spelling. Whole phrase only: "undo the last paragraph"
/// and "scroll down and read it" are tasks. The caller checks [`Instant::at`] against the app in front, who said it
/// (the wake word, the microphone button, typed), and the 15 s of [`Instant::Repeat`].
pub fn instant(raw: &str) -> Option<Instant> {
    let norm = normalize(raw);
    let t = strip_courtesy(&norm);
    let phrase = t.join(" ");
    if let Some(k) = KEYS.iter().find(|k| k.0.contains(&phrase.as_str())) {
        return Some(Instant::Key { keys: k.1, at: k.2, asks: k.3 });
    }
    match phrase.as_str() {
        "again" => return Some(Instant::Repeat { dir: None, lines: None }),
        "more" => return Some(Instant::Repeat { dir: None, lines: Some(SCROLL_PLAIN) }),
        "a little more" | "a bit more" => return Some(Instant::Repeat { dir: None, lines: Some(2) }),
        "page up" => return Some(Instant::Scroll { dir: "up", lines: SCROLL_PAGE }),
        "page down" => return Some(Instant::Scroll { dir: "down", lines: SCROLL_PAGE }),
        "remove the arrow" | "remove arrow" | "clear the arrow" | "clear arrow" => return Some(Instant::ClearArrow),
        _ => {}
    }
    if let Some((&"scroll", rest)) = t.split_first() {
        let (dir, more) = rest.split_first()?;
        let dir = ["up", "down", "left", "right"].into_iter().find(|d| d == dir)?;
        let lines = match more.join(" ").as_str() {
            "" => SCROLL_PLAIN,
            "a bit" | "a little" | "a little bit" => 2,
            "a lot" => 15,
            "more" => SCROLL_PLAIN,
            "a page" => SCROLL_PAGE,
            _ => return None,
        };
        return Some(Instant::Scroll { dir, lines });
    }
    link(raw)
}

/// "go to X", "open X", "search the web for X", "google X": an address, or a search. An app or a site by its name is the
/// grammar's own ([`parse`], [`resolve`]).
fn link(raw: &str) -> Option<Instant> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    let low: Vec<String> = words.iter().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).collect();
    let starts = |p: &[&str], from: usize| low.len() > from + p.len() && low[from..].iter().zip(p).all(|(a, b)| a.as_str() == *b);
    // Courtesy words in front are the user's manners, not part of the address.
    let mut from = 0;
    for pre in [&["please"][..], &["can", "you"], &["could", "you"], &["would", "you"], &["will", "you"]] {
        if starts(pre, from) {
            from += pre.len();
        }
    }
    let mut end = words.len();
    if low[..end].last().is_some_and(|w| w == "please") {
        end -= 1;
    }
    let rest = |n: usize| words[from + n..end].join(" ");
    for p in [&["search", "the", "web", "for"][..], &["search", "web", "for"], &["google"]] {
        if starts(p, from) {
            return crate::sites::search_url(&rest(p.len())).map(|url| Instant::Url { url });
        }
    }
    for p in [&["go", "to"][..], &["open", "up"], &["switch", "to"], &["open"], &["launch"], &["start"]] {
        if starts(p, from) {
            // "go to github.com for me": courtesy, once, never the whole of what follows. Not for a search: its words are the query's.
            let first = from + p.len();
            let mut stop = end;
            if stop > first + 2 && low[stop - 2] == "for" && low[stop - 1] == "me" {
                stop -= 2;
                if stop > first + 1 && low[stop - 1] == "please" {
                    stop -= 1;
                }
            }
            let target = words[first..stop].join(" ");
            return crate::sites::address(target.strip_prefix("the ").unwrap_or(&target)).map(|url| Instant::Url { url });
        }
    }
    None
}

/// "go to Safari", "switch to Safari", "open up Safari": the same as "open Safari", when the rest names an app or site
/// exactly. Anything else after those words ("go to the next slide and click Send") stays as the user said it.
pub fn open_word(cmd: String, index: &mut AppIndex) -> String {
    for lead in ["go to ", "switch to ", "open up "] {
        if let Some(rest) = cmd.strip_prefix(lead) {
            let open = format!("open {rest}");
            if parse(&open).and_then(|p| resolve(&p, index)).is_some_and(|r| r.is_exact()) {
                return open;
            }
        }
    }
    cmd
}

impl Instant {
    pub fn at(&self) -> Where {
        match self {
            Instant::Key { at, .. } => *at,
            _ => Where::Anywhere,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::AppEntry;

    fn idx() -> AppIndex {
        AppIndex::from_entries(vec![
            AppEntry::new("/System/Applications/Calculator.app".into(), Some("com.apple.calculator")),
            AppEntry::new("/System/Applications/App Store.app".into(), Some("com.apple.AppStore")),
            AppEntry::new("/Applications/Linear.app".into(), None),
            AppEntry::new("/Applications/Google Chrome.app".into(), None),
        ])
    }

    fn run(s: &str) -> Option<Resolved> {
        let mut i = idx();
        parse(&normalize(s)).and_then(|p| resolve(&p, &mut i))
    }

    #[test]
    fn variants() {
        assert!(matches!(run("open calculator"), Some(Resolved::OpenApp { .. })));
        assert!(matches!(run("launch the calculator app please"), Some(Resolved::OpenApp { .. })));
        assert!(matches!(run("can you start calculator"), Some(Resolved::OpenApp { .. })));
        assert!(matches!(run("please open calculator for me"), Some(Resolved::OpenApp { .. })));
        assert!(matches!(run("quit calculator"), Some(Resolved::QuitApp { .. })));
        assert!(matches!(run("close the calculator"), Some(Resolved::QuitApp { .. })));
        assert!(matches!(run("quick calculator"), Some(Resolved::QuitApp { .. })));
        assert!(run("quick calculation").is_none());
        // the last words of a name open the app, but never on a partial and never for quit
        assert!(matches!(run("open chrome"), Some(Resolved::OpenApp { name, exact: false, .. }) if name == "Google Chrome"));
        assert!(run("quit chrome").is_none());
        assert!(matches!(run("open google"), Some(Resolved::OpenApp { .. })));
    }

    #[test]
    fn finder_opens_but_is_never_quit() {
        let mut i = AppIndex::from_entries(vec![AppEntry::new("/System/Library/CoreServices/Finder.app".into(), None)]);
        let mut r = |s: &str| parse(s).and_then(|p| resolve(&p, &mut i));
        assert!(r("open finder").is_some());
        assert!(r("close finder").is_none() && r("quit finder").is_none());
        assert!(r("quit find er").is_none(), "nor a split spelling of it");
    }

    #[test]
    fn a_chat_or_channel_is_never_a_loose_app_match() {
        let mut i = idx();
        i = AppIndex::from_entries(i.entries().iter().cloned().chain([AppEntry::new("/System/Applications/Messages.app".into(), None)]).collect());
        let mut r = |s: &str| parse(&normalize(s)).and_then(|p| resolve(&p, &mut i));
        assert!(matches!(r("open messag"), Some(Resolved::OpenApp { exact: false, .. })), "a near miss still opens an app");
        assert!(r("open message").is_none(), "not a near miss of Messages");
        assert!(r("open calculator chat").is_none());
        assert!(r("open the nori kitchen group chat").is_none());
        assert!(matches!(r("open messages"), Some(Resolved::OpenApp { exact: true, .. })));
        assert!(names_conversation("siddarth chat") && names_conversation("his chat") && !names_conversation("calculator"));
        // an exact app name still opens
        assert!(matches!(run("open calculator"), Some(Resolved::OpenApp { .. })));
    }

    #[test]
    fn app_with_app_in_name() {
        match run("open app store") {
            Some(Resolved::OpenApp { name, .. }) => assert_eq!(name, "App Store"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn site_vs_app() {
        match run("open excalidraw") {
            Some(Resolved::OpenUrl { url, .. }) => assert_eq!(url, "https://excalidraw.com"),
            o => panic!("{o:?}"),
        }
        // exact installed app wins over the site
        assert!(matches!(run("open linear"), Some(Resolved::OpenApp { .. })));
        // site wins over loose app match ("google docs" vs "google chrome" prefix "google")
        assert!(matches!(run("open google docs"), Some(Resolved::OpenUrl { .. })));
        // sites cannot be quit
        assert!(run("quit excalidraw").is_none());
    }

    #[test]
    fn near_misses() {
        let site = |s: &str| matches!(run(s), Some(Resolved::OpenUrl { ref url, .. }) if url == "https://excalidraw.com");
        assert!(site("open excalidra"));
        assert!(site("open excalibur"));
        assert!(site("open excali draw"));
        assert!(!run("open excalidra").unwrap().is_exact());
        assert!(matches!(run("open calculater"), Some(Resolved::OpenApp { .. })));
        assert!(run("quit calculater").is_none());
        assert!(run("quit excalibur").is_none());
        assert!(run("open note").is_none()); // under 5 chars
        assert!(run("open mirror").is_none());
        assert_eq!(run("open lineer").unwrap().target(), "Linear");
    }

    #[test]
    fn near_miss_ambiguous() {
        let mut i = AppIndex::from_entries(vec![
            AppEntry::new("/A/Notes.app".into(), None),
            AppEntry::new("/A/Notez.app".into(), None),
        ]);
        let p = parse("open notey").unwrap();
        assert!(resolve(&p, &mut i).is_none());
    }

    #[test]
    fn instant_speed_preserves_normalization_at_the_command_boundary() {
        let command = " \tPa!ge\x0bDOWN\u{0} ";
        assert_eq!(normalize(command), "page down");
        assert_eq!(normalize("Viewer.APP"), "viewer");
        assert_eq!(normalize("Viewer.APP!"), "viewerapp");
        assert_eq!(normalize("CAFE\u{301}\u{2003}ΟΣ"), "café ος");
        assert_eq!(instant(command), Some(Instant::Scroll { dir: "down", lines: 25 }));
        assert_eq!(instant("Google CAFÉ\tau lait!"), Some(Instant::Url { url: "https://www.google.com/search?q=CAF%C3%89%20au%20lait%21".into() }));
        assert_eq!(instant("Open ./Viewer.APP"), None);
        assert_eq!(instant("Page down and read it"), None);
    }

    #[test]
    fn instant_speed_preserves_fuzzy_guards_and_whole_results() {
        let name = "Axéptumix";
        let path = PathBuf::from("/Fake/Axéptumix.app");
        let mut index = AppIndex::from_entries(vec![crate::apps::AppEntry::new(path.clone(), None)]);
        let mut open = |words| parse(&normalize(words)).and_then(|p| resolve(&p, &mut index));

        // Both ends are missing, at the two-edit limit. Byte lengths differ by three for the second case.
        assert_eq!(open("open xéptumi"), Some(Resolved::OpenApp { name: name.into(), path: path.clone(), exact: false }));
        assert_eq!(open("open axptumi"), Some(Resolved::OpenApp { name: name.into(), path: path.clone(), exact: false }));
        assert_eq!(open("open axéptu"), None);
        assert_eq!(open("quit xéptumi"), None);
        assert_eq!(open("open xéptumi chat"), None);
        assert_eq!(open("open AXÉP TU MIX"), Some(Resolved::OpenApp { name: name.into(), path: path.clone(), exact: true }));
        assert_eq!(open("open AXE\u{301}PTUMIX"), Some(Resolved::OpenApp { name: name.into(), path, exact: true }));
    }

    #[test]
    fn name_cost_preserves_fuzzy_winners_and_refusals() {
        let resolve_with = |words: &str, paths: &[&str]| {
            let mut index = AppIndex::from_entries(
                paths.iter().map(|&path| AppEntry::new(path.into(), None)).collect(),
            );
            let parsed = command(&normalize(words), &mut index).unwrap();
            resolve(&parsed, &mut index)
        };

        let github = "/Fake/GitHub.app";
        assert_eq!(
            resolve_with("open gituhb", &[]),
            Some(Resolved::OpenUrl { name: "GitHub".into(), url: "https://github.com".into(), exact: false })
        );
        assert_eq!(
            resolve_with("open gituhb", &[github]),
            Some(Resolved::OpenApp { name: "GitHub".into(), path: github.into(), exact: false })
        );
        assert_eq!(resolve_with("open githzz", &[github]), None);

        let zephyros = "/Fake/Zéphyros.app";
        assert_eq!(
            resolve_with("open ze\u{301}phryos", &["/Fake/Zéphryxyz.app", zephyros]),
            Some(Resolved::OpenApp { name: "Zéphyros".into(), path: zephyros.into(), exact: false })
        );
        // The runner-up is two edits away and appears before the one-edit winner.
        assert_eq!(resolve_with("open zéphryos", &["/Fake/Zéphryzz.app", zephyros]), None);
    }

    #[test]
    fn lookup_cost_fuzzy_applies_each_candidates_limit_after_a_miss() {
        let short = "/Fake/Féldrux.app";
        let long = "/Fake/Véldraqx.app";
        let distractor = "/Fake/Zzzzzzzz.app";
        let open_app = |name: &str, path: &str| Some(Resolved::OpenApp { name: name.into(), path: path.into(), exact: false });

        // Exercise scratch reuse with misses on both sides of the two-edit match.
        for paths in [[distractor, short, long], [long, short, distractor]] {
            let mut index = AppIndex::from_entries(paths.into_iter().map(|path| AppEntry::new(path.into(), None)).collect());
            for (words, expected) in [
                ("open féldrxu", open_app("Féldrux", short)), // One swap, seven scalars.
                ("open féldxru", None), // Two edits exceed the proportional limit.
                ("open wéldraxq", open_app("Véldraqx", long)), // One substitution and a final swap.
                ("open wéldroxq", None), // A second substitution exceeds the absolute limit.
            ] {
                let parsed = parse(words).unwrap();
                assert_eq!(resolve(&parsed, &mut index), expected, "{words}");
            }
        }
    }

    #[test]
    fn distance_basics() {
        assert_eq!(distance("notes", "notez"), 1);
        assert_eq!(distance("notse", "notes"), 1);
        assert_eq!(distance("excalidra", "excalidraw"), 1);
    }

    #[test]
    fn spacing_and_mishearings() {
        let mut i = AppIndex::from_entries(vec![
            AppEntry::new("/A/TextEdit.app".into(), None),
            AppEntry::new("/A/Photo Booth.app".into(), None),
            AppEntry::new("/A/Chess.app".into(), None),
            AppEntry::new("/A/Notes.app".into(), None),
        ]);
        let mut go = |s: &str| parse(&normalize(s)).and_then(|p| resolve(&p, &mut i));
        assert!(go("open text edit").unwrap().is_exact());
        assert!(go("quit photobooth").unwrap().is_exact());
        assert_eq!(go("open chase").unwrap().target(), "Chess");
        assert!(!go("open chase").unwrap().is_exact());
        // aliases are for open only: "Robin, quick note" must not quit Notes
        assert_eq!(go("open note").unwrap().target(), "Notes");
        assert!(go("quit note").is_none());
        assert!(go("quick note").is_none());
        assert!(go("quit notes").unwrap().is_exact());
        assert!(go("open chasing").is_none());
    }

    #[test]
    fn no_match() {
        assert!(run("open calculatorcul").is_none());
        assert!(run("open").is_none());
        assert!(run("open the").is_none());
        assert!(run("hello there").is_none());
        assert!(run("opened calculator").is_none());
    }

    // MARK: instant commands

    fn key(s: &str) -> Option<(&'static str, Where, bool)> {
        match instant(s) {
            Some(Instant::Key { keys, at, asks }) => Some((keys, at, asks)),
            _ => None,
        }
    }

    #[test]
    fn the_whole_phrase_is_a_key_and_nothing_longer_is() {
        assert_eq!(key("undo"), Some(("cmd+z", Where::Anywhere, false)));
        assert_eq!(key("Redo."), Some(("cmd+shift+z", Where::Anywhere, false)));
        assert_eq!(key("copy that"), Some(("cmd+c", Where::Anywhere, false)));
        assert_eq!(key("please select all"), Some(("cmd+a", Where::Anywhere, false)));
        assert_eq!(key("can you zoom in please"), Some(("cmd+=", Where::Anywhere, false)));
        assert_eq!(key("zoom out"), Some(("cmd+-", Where::Anywhere, false)));
        assert_eq!(key("open a new window"), Some(("cmd+n", Where::Anywhere, false)));
        assert_eq!(key("find"), Some(("cmd+f", Where::Anywhere, false)));
        assert_eq!(key("paste it"), Some(("cmd+v", Where::Anywhere, true)));
        assert_eq!(key("save"), Some(("cmd+s", Where::Anywhere, true)));
        assert_eq!(key("open new tab"), Some(("cmd+t", Where::Tabbed, false)));
        assert_eq!(key("close this tab"), Some(("cmd+w", Where::Tabbed, false)));
        assert_eq!(key("reopen closed tab"), Some(("cmd+shift+t", Where::Browser, false)));
        assert_eq!(key("next tab"), Some(("cmd+shift+]", Where::Tabbed, false)));
        assert_eq!(key("previous tab"), Some(("cmd+shift+[", Where::Tabbed, false)));
        assert_eq!(key("refresh the page"), Some(("cmd+r", Where::Browser, false)));
        assert_eq!(key("go back"), Some(("cmd+[", Where::BrowserOrFinder, false)));
        assert_eq!(key("go forward"), Some(("cmd+]", Where::BrowserOrFinder, false)));
        // Anything more is a task for the planner: the whole phrase or nothing.
        for longer in [
            "undo the last paragraph", "copy that to Slack", "paste it into the notes and send", "save it as report", "find the invoice from March", "new tab with github", "close tab and quit",
            "reload the build", "go back to the start of the document", "zoom in on the chart", "select all the rows with errors", "undo undo",
        ] {
            assert_eq!(instant(longer), None, "{longer}");
        }
    }

    #[test]
    fn where_a_key_command_holds_is_the_app_in_front() {
        let apps = ["Safari", "Google Chrome", "Arc", "Finder", "Terminal", "iTerm2", "Slack", "Notes", ""];
        let at = |w: Where| apps.iter().filter(|a| w.holds(a)).copied().collect::<Vec<_>>();
        assert_eq!(at(Where::Anywhere).len(), apps.len());
        assert_eq!(at(Where::Browser), ["Safari", "Google Chrome", "Arc"]);
        assert!(Where::Browser.holds("Safari Technology Preview.app"));
        assert!(Where::Browser.holds("Brave Browser"));
        assert!(!Where::Browser.holds("Browser"));
        assert!(!Where::Browser.holds("Arc Studio"));
        assert_eq!(at(Where::BrowserOrFinder), ["Safari", "Google Chrome", "Arc", "Finder"]);
        assert_eq!(at(Where::Tabbed), ["Safari", "Google Chrome", "Arc", "Finder", "Terminal", "iTerm2"]);
    }

    #[test]
    fn scroll_has_a_direction_and_an_amount_of_lines() {
        let s = |t: &str| match instant(t) {
            Some(Instant::Scroll { dir, lines }) => Some((dir, lines)),
            _ => None,
        };
        assert_eq!(s("scroll down"), Some(("down", 5)));
        assert_eq!(s("Scroll up."), Some(("up", 5)));
        assert_eq!(s("scroll left"), Some(("left", 5)));
        assert_eq!(s("scroll right"), Some(("right", 5)));
        assert_eq!(s("scroll down a bit"), Some(("down", 2)));
        assert_eq!(s("scroll down a little"), Some(("down", 2)));
        assert_eq!(s("scroll up a lot"), Some(("up", 15)));
        assert_eq!(s("scroll down more"), Some(("down", 5)));
        assert_eq!(s("scroll down a page"), Some(("down", 25)));
        assert_eq!(s("page up"), Some(("up", 25)));
        assert_eq!(s("page down"), Some(("down", 25)));
        for no in ["scroll", "scroll sideways", "scroll down to the pricing section", "scroll down and click buy", "scroll down a few times", "scrolling down"] {
            assert_eq!(s(no), None, "{no}");
        }
    }

    #[test]
    fn again_and_more_are_only_a_repeat_for_the_engine_to_time() {
        let r = |t: &str| match instant(t) {
            Some(Instant::Repeat { dir, lines }) => Some((dir, lines)),
            _ => None,
        };
        assert_eq!(r("again"), Some((None, None)));
        assert_eq!(r("more"), Some((None, Some(5))));
        assert_eq!(r("a little more"), Some((None, Some(2))));
        assert_eq!(r("a bit more"), Some((None, Some(2))));
        assert_eq!(r("again and again"), None);
        assert_eq!(r("more coffee"), None);
    }

    #[test]
    fn addresses_and_searches_are_links_and_names_are_not() {
        let u = |t: &str| match instant(t) {
            Some(Instant::Url { url }) => Some(url),
            _ => None,
        };
        assert_eq!(u("go to github.com").as_deref(), Some("https://github.com"));
        assert_eq!(u("go to github dot com").as_deref(), Some("https://github.com"));
        assert_eq!(u("open up example.org").as_deref(), Some("https://example.org"));
        assert_eq!(u("switch to localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(u("open 192.168.1.1").as_deref(), Some("http://192.168.1.1"));
        assert_eq!(u("please go to docs.rs"), None, "an ending that is a file type");
        assert_eq!(u("search the web for weather in Paris").as_deref(), Some("https://www.google.com/search?q=weather%20in%20Paris"));
        assert_eq!(u("google rust lifetimes").as_deref(), Some("https://www.google.com/search?q=rust%20lifetimes"));
        // Not an address: the grammar's app and site names, files, other schemes, a sentence.
        for no in ["go to github", "open notes.md", "open build.sh", "go to sleep", "open file:///etc/passwd", "open javascript:alert(1)", "go to github.com and star the repo", "search the web for", "google", "open ~/Desktop", "go to Dana's chat"] {
            assert_eq!(u(no), None, "{no}");
        }
    }

    #[test]
    fn for_me_after_a_whole_shortcut_is_courtesy_and_nothing_else_is() {
        let u = |t: &str| match instant(t) {
            Some(Instant::Url { url }) => Some(url),
            _ => None,
        };
        let s = |t: &str| match instant(t) {
            Some(Instant::Scroll { dir, lines }) => Some((dir, lines)),
            _ => None,
        };
        // The same phrase, the same key, the same place and the same ask as without the courtesy.
        assert_eq!(key("new tab for me"), Some(("cmd+t", Where::Tabbed, false)));
        assert_eq!(key("refresh the page for me"), Some(("cmd+r", Where::Browser, false)));
        assert_eq!(key("Can you reload for me, please?"), Some(("cmd+r", Where::Browser, false)));
        assert_eq!(key("please go back for me please"), Some(("cmd+[", Where::BrowserOrFinder, false)));
        assert_eq!(key("new tab please for me"), Some(("cmd+t", Where::Tabbed, false)));
        assert_eq!(key("save it for me"), Some(("cmd+s", Where::Anywhere, true)));
        assert_eq!(key("paste for me"), Some(("cmd+v", Where::Anywhere, true)));
        assert_eq!(s("scroll up a bit for me"), Some(("up", 2)));
        assert_eq!(s("scroll down for me"), Some(("down", 5)));
        assert_eq!(s("page down for me"), Some(("down", 25)));
        assert_eq!(instant("again for me"), Some(Instant::Repeat { dir: None, lines: None }));
        assert_eq!(u("go to github.com for me").as_deref(), Some("https://github.com"));
        assert_eq!(u("could you open up example.org/docs?page=2 for me please").as_deref(), Some("https://example.org/docs?page=2"));
        assert_eq!(u("go to github dot com slash newest for me").as_deref(), Some("https://github.com/newest"));
        assert_eq!(u("go to localhost:3000 for me.").as_deref(), Some("http://localhost:3000"));
        // Once only, and only at the end of the whole phrase.
        for no in [
            "new tab for me for me", "undo for for me", "for me", "for me new tab", "new tab for me and open github", "undo and redo for me", "undo the last paragraph for me", "reload the build for me",
            "new tab with github for me", "scroll for me", "scroll down to the pricing section for me", "scroll down and click buy for me", "do undo for me and copy that",
        ] {
            assert_eq!(instant(no), None, "{no}");
        }
        // No new address, no partial one, no other scheme, no name that is an app or a site.
        for no in [
            "go to for me", "go to github for me", "go to github.com and star the repo for me", "go to github dot com slash for me", "go to github dot com for me for me", "open notes.md for me",
            "open file:///etc/passwd for me", "open javascript:alert(1) for me", "go to sleep for me", "open ~/Desktop for me", "go to Dana's chat for me",
        ] {
            assert_eq!(u(no), None, "{no}");
        }
        // A search keeps every word it was given.
        assert_eq!(u("google rust lifetimes for me").as_deref(), Some("https://www.google.com/search?q=rust%20lifetimes%20for%20me"));
        assert_eq!(u("search the web for weather in Paris for me please").as_deref(), Some("https://www.google.com/search?q=weather%20in%20Paris%20for%20me"));
        assert_eq!(u("google for me").as_deref(), Some("https://www.google.com/search?q=for%20me"));
    }

    #[test]
    fn go_to_a_name_for_me_is_open_for_me_when_the_name_is_exact() {
        let mut i = idx();
        assert_eq!(open_word("go to calculator for me".into(), &mut i), "open calculator for me");
        assert_eq!(open_word("go to github for me".into(), &mut i), "open github for me");
        for said in ["go to the next slide and click send for me", "go to calc for me", "switch to dark mode for me"] {
            assert_eq!(open_word(said.into(), &mut i), said, "{said}");
        }
        let p = parse("open calculator for me").unwrap();
        assert_eq!(p.targets, ["calculator"]);
    }

    #[test]
    fn remove_the_arrow_is_for_the_ink() {
        assert_eq!(instant("remove the arrow"), Some(Instant::ClearArrow));
        assert_eq!(instant("remove the arrows and the box"), None);
    }

    #[test]
    fn go_to_switch_to_and_open_up_are_open_for_a_name_that_is_exact() {
        let mut i = idx();
        for (said, want) in [("go to calculator", "open calculator"), ("switch to calculator", "open calculator"), ("open up calculator", "open calculator"), ("go to github", "open github")] {
            assert_eq!(open_word(said.into(), &mut i), want, "{said}");
        }
        // Not exact, or not a name: left as said, and the task keeps the user's own words.
        for said in ["go to the next slide and click send", "switch to dark mode", "go to sleep", "go to calc", "open calculator", "go to"] {
            assert_eq!(open_word(said.into(), &mut i), said, "{said}");
        }
    }
}
