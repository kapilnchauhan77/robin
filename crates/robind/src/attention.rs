//! Wake words and the follow-up window.
use crate::apps::normalize;

pub const FOLLOW_MS: f64 = 8000.0;

/// `norm` is normalised text. If it starts with a wake word, returns the remainder.
pub fn strip_wake(norm: &str) -> Option<String> {
    let t: Vec<&str> = norm.split(' ').filter(|s| !s.is_empty()).collect();
    let n = match t.as_slice() {
        ["robin", ..] => 1,
        ["hey" | "ok" | "okay", "robin", ..] => 2,
        _ => return None,
    };
    Some(t[n..].join(" "))
}

pub fn strip_wake_raw(text: &str) -> Option<String> {
    strip_wake(&normalize(text))
}

/// Like `strip_wake_raw`, but the wake word may also open a later sentence: the recogniser sometimes joins the
/// tail of room talk ("By the way.") onto a command. Returns everything after the first wake word that starts a
/// sentence.
pub fn find_wake(text: &str) -> Option<String> {
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if matches!(c, '.' | '?' | '!') {
            if let Some(rest) = strip_wake_raw(&text[start..]) {
                return Some(rest);
            }
            start = i + c.len_utf8();
        }
    }
    strip_wake_raw(&text[start..]).or_else(|| strip_wake_raw(text))
}

/// Tracks the end of the last utterance that was for Robin and ran a command.
#[derive(Debug, Default)]
pub struct Follow {
    last_end: Option<f64>,
}

impl Follow {
    pub fn touch(&mut self, now: f64) {
        self.last_end = Some(now);
    }
    pub fn is_open(&self, now: f64) -> bool {
        self.last_end.is_some_and(|e| now - e <= FOLLOW_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wake_words() {
        assert_eq!(strip_wake_raw("Robin, open Calculator."), Some("open calculator".into()));
        assert_eq!(strip_wake_raw("Hey Robin launch x"), Some("launch x".into()));
        assert_eq!(strip_wake_raw("OK, Robin! open x"), Some("open x".into()));
        assert_eq!(strip_wake_raw("okay robin quit x"), Some("quit x".into()));
        assert_eq!(strip_wake_raw("Robin"), Some("".into()));
        assert_eq!(strip_wake_raw("open calculator"), None);
        assert_eq!(strip_wake_raw("tell robin to open x"), None);
        assert_eq!(strip_wake_raw("robinson open x"), None);
        assert_eq!(find_wake("By the way. Okay, Robin, open calculator."), Some("open calculator".into()));
        assert_eq!(find_wake("Robin, open calculator."), Some("open calculator".into()));
        assert_eq!(find_wake("I said robin. open calculator."), None);
        assert_eq!(find_wake("Did you ask Robin? No."), None);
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
