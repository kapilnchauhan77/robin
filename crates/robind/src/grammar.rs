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
        Some((&"quit" | &"close", r)) => (Verb::Quit, r),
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
    Some(Parsed { verb, targets })
}

fn try_target(verb: Verb, target: &str, index: &AppIndex) -> Option<Resolved> {
    let target = normalize(target);
    if target.is_empty() {
        return None;
    }
    if let Some(e) = index.exact(&target) {
        return Some(match verb {
            Verb::Open => Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact: true },
            Verb::Quit => Resolved::QuitApp { name: e.name.clone(), path: e.path.clone(), exact: true },
        });
    }
    if verb == Verb::Open {
        if let Some((name, url)) = sites::lookup(&target) {
            return Some(Resolved::OpenUrl { name: name.into(), url: url.into(), exact: true });
        }
    }
    index.loose(&target).map(|e| match verb {
        Verb::Open => Resolved::OpenApp { name: e.name.clone(), path: e.path.clone(), exact: false },
        Verb::Quit => Resolved::QuitApp { name: e.name.clone(), path: e.path.clone(), exact: false },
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
        assert!(run("open chrome").is_none()); // not a whole-name prefix: "google chrome"
        assert!(matches!(run("open google"), Some(Resolved::OpenApp { .. })));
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
    fn no_match() {
        assert!(run("open calculatorcul").is_none());
        assert!(run("open").is_none());
        assert!(run("open the").is_none());
        assert!(run("hello there").is_none());
        assert!(run("opened calculator").is_none());
    }
}
