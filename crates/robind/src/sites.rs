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
    ("wikipedia", "Wikipedia", "https://www.wikipedia.org"),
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

/// Endings that name a country or a kind of site and are not file types.
const ENDINGS: &[&str] = &[
    "com", "org", "net", "edu", "gov", "mil", "int", "io", "dev", "co", "uk", "de", "fr", "es", "it", "nl", "se", "no", "dk", "fi", "us", "ca", "au", "nz", "jp", "cn", "kr", "br",
    "mx", "ch", "at", "be", "ie", "ru", "ua", "za", "sg", "hk", "tw", "eu", "info", "biz", "xyz", "tech", "online", "site", "store", "shop", "blog", "cloud", "me", "tv", "fm", "gg", "ly",
    "is", "to", "id", "my", "ph", "vn", "th", "tr", "gr", "pt", "ro", "cz", "hu", "il", "ae", "sa", "ng", "ke", "ar", "cl", "pe",
];

/// Endings of countries and new domains that are also file types ("notes.md", "build.sh", "Safari.app", "logo.ai",
/// "configure.in"). They are an address only for a site Robin knows ([`SITES`]).
const FILE_ENDINGS: &[&str] = &["md", "sh", "py", "rs", "ai", "app", "in", "zip", "mov", "pl", "cc", "so", "ps", "pm", "ml"];

/// The user's own way of saying a symbol.
fn spoken_symbol(w: &str) -> Option<&'static str> {
    let lower;
    let word = if w.is_ascii() { w } else {
        lower = w.to_lowercase();
        &lower
    };
    if word.eq_ignore_ascii_case("dot") {
        Some(".")
    } else if word.eq_ignore_ascii_case("slash") {
        Some("/")
    } else if word.eq_ignore_ascii_case("colon") {
        Some(":")
    } else {
        None
    }
}

fn label_ok(l: &str) -> bool {
    !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && !l.starts_with("xn--") && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A web address said or typed as the whole of what follows "go to": a name with a known ending ("github.com", or
/// "github dot com" when spoken), `localhost` or an IP address, with an optional port and path. It opens with `https`,
/// or `http` for this Mac and private network addresses. `None` for everything else, which is then no instant command:
/// a word that can be a file name ("notes.md", "build.sh"), another scheme, a name that hides its owner, a doubtful
/// spelling. The planner and the safety check see those.
pub fn address(words: &str) -> Option<String> {
    use std::borrow::Cow;

    let w = words.trim().trim_end_matches(['.', ',', '!', '?', ';']);
    if w.is_empty() || w.len() > 2000 {
        return None;
    }
    // "github dot com slash newest": words and the symbols between them, nothing else.
    let mut tokens = w.split_whitespace();
    let first = tokens.next()?;
    if spoken_symbol(first).is_some() {
        return None;
    }
    let spelling = if tokens.clone().next().is_none() {
        Cow::Borrowed(first)
    } else {
        while let Some(symbol) = tokens.next() {
            if spoken_symbol(symbol).is_none() || spoken_symbol(tokens.next()?).is_some() {
                return None;
            }
        }
        Cow::Owned(w.split_whitespace().map(|t| spoken_symbol(t).unwrap_or(t)).collect::<String>())
    };
    if spelling.bytes().any(|b| !b.is_ascii_graphic() || matches!(b, b'\\' | b'<' | b'>' | b'"' | b'`' | b'{' | b'}' | b'|' | b'^')) {
        return None;
    }
    let (explicit_https, rest) = match spelling.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (true, rest),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (false, rest),
        Some(_) => return None,
        None => (false, spelling.as_ref()),
    };
    let cut = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(cut);
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port {
        if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) || !(1..=65535).contains(&p.parse::<u32>().ok()?) {
            return None;
        }
    }
    if host.len() > 253 {
        return None;
    }
    let port_suffix = &authority[host.len()..];
    let host = if host.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(host.to_ascii_lowercase())
    } else {
        Cow::Borrowed(host)
    };
    let mut labels = host.rsplit('.');
    let last = labels.next()?;
    if !label_ok(last) || !labels.clone().all(label_ok) {
        return None;
    }
    if last.bytes().all(|b| b.is_ascii_digit()) {
        // An IPv4 address: four numbers up to 255, written as people write them.
        host.parse::<std::net::Ipv4Addr>().ok()?;
    } else if host != "localhost" && !host.ends_with(".local") {
        if labels.next().is_none() || !(ENDINGS.contains(&last) || FILE_ENDINGS.contains(&last) && known_host(&host)) {
            return None;
        }
    }
    // Plain http only where it cannot be read on the way: this Mac and the private network.
    let scheme = if explicit_https || !crate::hands::private_host(&host) { "https" } else { "http" };
    Some(format!("{scheme}://{host}{port_suffix}{tail}"))
}

/// The host of [`search_url`].
const SEARCH_HOST: &str = "www.google.com";

/// Whether the safety check knows `host` (lower case, without "www." or with it): a site of the map, or the search page.
pub fn known_host(host: &str) -> bool {
    let h = host.trim_start_matches("www.");
    h == SEARCH_HOST.trim_start_matches("www.") || SITES.iter().any(|x| x.2.trim_start_matches("https://").trim_start_matches("www.").split('/').next() == Some(h))
}

/// The search page for `query` in the default browser, or None for words that search for nothing.
pub fn search_url(query: &str) -> Option<String> {
    let q = query.trim();
    if q.is_empty() || q.chars().count() > 300 || q.chars().any(char::is_control) {
        return None;
    }
    let mut out = format!("https://{SEARCH_HOST}/search?q=");
    for b in q.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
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

    #[test]
    fn known_names_are_addresses_and_open_with_https() {
        assert_eq!(address("github.com").as_deref(), Some("https://github.com"));
        assert_eq!(address("GitHub.com").as_deref(), Some("https://github.com"));
        assert_eq!(address("github dot com").as_deref(), Some("https://github.com"));
        assert_eq!(address("news dot ycombinator dot com slash newest").as_deref(), Some("https://news.ycombinator.com/newest"));
        assert_eq!(address("example.co.uk/a/b?x=1").as_deref(), Some("https://example.co.uk/a/b?x=1"));
        assert_eq!(address("github.com.").as_deref(), Some("https://github.com"), "the full stop of a sentence is not the address");
        assert_eq!(address("https://example.org/x").as_deref(), Some("https://example.org/x"));
        // The user's "http" for a public name is not honoured: the address opens with https.
        assert_eq!(address("http://example.org").as_deref(), Some("https://example.org"));
        assert_eq!(address("8.8.8.8").as_deref(), Some("https://8.8.8.8"));
    }

    #[test]
    fn this_mac_and_private_addresses_open_with_http_and_a_port() {
        assert_eq!(address("localhost").as_deref(), Some("http://localhost"));
        assert_eq!(address("localhost:3000/admin").as_deref(), Some("http://localhost:3000/admin"));
        assert_eq!(address("localhost colon 3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(address("127.0.0.1:8080").as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(address("192.168.1.20").as_deref(), Some("http://192.168.1.20"));
        assert_eq!(address("10.0.0.5:9000/status").as_deref(), Some("http://10.0.0.5:9000/status"));
        assert_eq!(address("172.16.0.1").as_deref(), Some("http://172.16.0.1"));
        assert_eq!(address("printer.local").as_deref(), Some("http://printer.local"));
        // 172.32 is public, and an address that is no address is none.
        assert_eq!(address("172.32.0.1").as_deref(), Some("https://172.32.0.1"));
        for bad in ["999.1.1.1", "192.168.1", "192.168.1.1.1", "localhost:0", "localhost:70000", "localhost:abc", "1.2"] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_word_that_can_be_a_file_name_is_for_the_planner() {
        for file in ["notes.md", "build.sh", "main.rs", "script.py", "Safari.app", "logo.ai", "configure.in", "archive.zip", "index.html", "report.pdf", "a.out", "Makefile.in", "module.pm", "lib.so"] {
            assert_eq!(address(file), None, "{file}");
        }
        // A known site keeps its own ending.
        assert_eq!(address("perplexity.ai").as_deref(), Some("https://perplexity.ai"));
        // A name with a path is still a file when its ending is.
        assert_eq!(address("docs/readme.md"), None);
    }

    #[test]
    fn schemes_that_open_local_files_or_run_code_are_refused() {
        for bad in [
            "file:///etc/passwd", "file://localhost/Users/me/Desktop", "javascript:alert(1)", "javascript:window.open(1)", "data:text/html,hi", "ftp://example.com", "smb://nas/share",
            "ssh://example.com", "vnc://10.0.0.2", "x-apple.systempreferences:com.apple.preference.security", "tel:+123456", "sms:123", "mailto:a@b.com", "/Users/me/notes.txt", "~/Desktop", "../x.com",
            "C:\\Windows", "\\\\host\\share",
        ] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_name_that_hides_its_owner_or_its_spelling_is_refused() {
        for bad in [
            "github.com@evil.example", "user:pass@example.com", "exa mple.com", "example..com", "-bad.com", "bad-.com", ".com", "example.c", "exämple.com", "gіthub.com", "github.com\\evil.com", "github.com/a b",
            "example.com/\u{7}", "http://localhost@evil.com", "xn--github-3ve.com",
        ] {
            assert_eq!(address(bad), None, "{bad:?}");
        }
        // More words than the address: a sentence, not a link.
        for words in ["github.com and read the issues", "the github.com website please now", "github dot com for me", "open github.com"] {
            assert_eq!(address(words), None, "{words}");
        }
    }

    #[test]
    fn words_cost_address_preserves_authority_and_tail_rules() {
        let cases = [
            ("WWW.WWW.Linear.APP:00443/Board?View=Ab#Top", Some("https://www.www.linear.app:00443/Board?View=Ab#Top")),
            ("hTtPs://Printer.LOCAL#Top", Some("https://printer.local#Top")),
            ("HtTp://LOCALHOST?View=Ab", Some("http://localhost?View=Ab")),
            ("192.168.001.2", None),
            ("XN--demo.org", None),
            ("sub.perplexity.ai/Board", None),
            ("linear.app:65536", None),
        ];
        for (id, (words, expected)) in cases.into_iter().enumerate() {
            assert!(address(words).as_deref() == expected, "case {id}");
        }
    }

    #[test]
    fn words_cost_instant_link_checks_spoken_symbol_positions() {
        use crate::grammar::{Instant, instant};

        let cases = [
            ("go to Linear\u{a0}DOT app sLaSh Board?View=Ab#Top", Some("https://linear.app/Board?View=Ab#Top")),
            ("go to linear dot app slash DOT", None),
            ("go to linear dot app slash", None),
            ("go to linear dot app ſlash Board", None),
        ];
        for (id, (words, expected)) in cases.into_iter().enumerate() {
            let action = instant(words);
            let matched = match (action, expected) {
                (Some(Instant::Url { url }), Some(expected)) => url == expected,
                (None, None) => true,
                _ => false,
            };
            assert!(matched, "case {id}");
        }
    }

    #[test]
    fn a_site_is_found_by_the_name_the_user_says_and_wikipedia_is_one() {
        assert_eq!(lookup("wikipedia").map(|s| s.1), Some("https://www.wikipedia.org"));
        // "open google" stays the app of that name when there is one: the search page is no site of the map.
        assert!(lookup("google").is_none());
        assert!(known_host("www.google.com") && known_host("github.com") && !known_host("evil.example"));
    }

    #[test]
    fn a_search_carries_the_words_and_nothing_else() {
        assert_eq!(search_url("weather in Paris").as_deref(), Some("https://www.google.com/search?q=weather%20in%20Paris"));
        assert_eq!(search_url("a&b=c d#e").as_deref(), Some("https://www.google.com/search?q=a%26b%3Dc%20d%23e"));
        assert_eq!(search_url("  "), None);
        assert_eq!(search_url(""), None);
        let long = "x ".repeat(400);
        assert_eq!(search_url(&long), None, "a request that long is not a search");
    }
}
