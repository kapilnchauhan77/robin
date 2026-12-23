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
    let mut same = index.entries().iter().filter(|e| e.norm.split(' ').collect::<String>() == compact);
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

/// Damerau-Levenshtein distance (optimal string alignment) over chars.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let c = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + c);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

const FUZZY_MIN_LEN: usize = 5;

/// Last resort for `open`: a unique name within 2 edits (and 25% of the longer name). Never acts on a tie.
fn near_miss(target: &str, index: &AppIndex) -> Option<Resolved> {
    if target.chars().count() < FUZZY_MIN_LEN {
        return None;
    }
    // Installed apps first so that an app and a site with the same name count once, as an app.
    let mut cands: Vec<(String, Resolved)> = index
        .entries()
        .iter()
        .map(|e| (e.norm.clone(), Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact: false }))
        .collect();
    for (key, name, url) in sites::SITES {
        if !cands.iter().any(|c| c.0 == *key) {
            cands.push((key.to_string(), Resolved::OpenUrl { name: (*name).into(), url: (*url).into(), exact: false }));
        }
    }
    let mut scored: Vec<(usize, Resolved)> = cands
        .into_iter()
        .filter_map(|(norm, r)| {
            let d = distance(target, &norm);
            let longer = target.chars().count().max(norm.chars().count());
            (d <= 2 && d * 4 <= longer).then_some((d, r))
        })
        .collect();
    scored.sort_by_key(|s| s.0);
    let best = scored.first()?.0;
    if scored.get(1).is_some_and(|s| s.0 < best + 2) {
        return None;
    }
    Some(scored.swap_remove(0).1)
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
}
