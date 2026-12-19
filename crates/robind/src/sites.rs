//! Fixed site map.
pub const SITES: &[(&str, &str, &str)] = &[
    ("excalidraw", "Excalidraw", "https://excalidraw.com"),
    ("canva", "Canva", "https://www.canva.com"),
    ("miro", "Miro", "https://miro.com/app/"),
    ("tldraw", "tldraw", "https://www.tldraw.com"),
    ("linear", "Linear", "https://linear.app"),
    ("youtube", "YouTube", "https://www.youtube.com"),
    ("gmail", "Gmail", "https://mail.google.com"),
    ("google docs", "Google Docs", "https://docs.google.com"),
    ("github", "GitHub", "https://github.com"),
    ("perplexity", "Perplexity", "https://www.perplexity.ai"),
    ("gemini", "Gemini", "https://gemini.google.com"),
    ("trello", "Trello", "https://trello.com"),
    ("google slides", "Google Slides", "https://slides.google.com"),
];

/// `norm` is already normalised. Returns (display name, url).
pub fn lookup(norm: &str) -> Option<(&'static str, &'static str)> {
    SITES.iter().find(|s| s.0 == norm).map(|s| (s.1, s.2))
}

/// Conservative recogniser mishearings, normalised, mapped to a site key. Only used when nothing matched exactly.
const ALIASES: &[(&str, &str)] = &[
    ("excalidra", "excalidraw"),
    ("excalibur", "excalidraw"),
    ("excali draw", "excalidraw"),
    ("excel draw", "excalidraw"),
    ("tl draw", "tldraw"),
    ("teal draw", "tldraw"),
    ("canvas", "canva"),
];

/// `norm` is already normalised. Returns (display name, url) of the aliased site.
pub fn alias(norm: &str) -> Option<(&'static str, &'static str)> {
    ALIASES.iter().find(|a| a.0 == norm).and_then(|a| lookup(a.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases() {
        assert_eq!(alias("excalibur").unwrap().0, "Excalidraw");
        assert_eq!(alias("teal draw").unwrap().0, "tldraw");
        assert!(alias("mirror").is_none());
    }
    #[test]
    fn finds() {
        assert_eq!(lookup("excalidraw").unwrap().1, "https://excalidraw.com");
        assert!(lookup("nope").is_none());
    }
}
