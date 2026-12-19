//! Wake words and the follow-up window.
use crate::apps::normalize;

pub const FOLLOW_MS: f64 = 8000.0;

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

/// The wake word counts at the start of the utterance or at the start of its LAST sentence only: the recogniser
/// sometimes joins the tail of room talk ("By the way.") onto a command. Returns everything after the wake word.
pub fn find_wake(text: &str) -> Option<String> {
    // The wake word must sit inside the first sentence: "Okay. Robin said ..." is not "okay Robin".
    let first = text.split(['.', '?', '!']).next().unwrap_or("");
    if strip_wake_raw(first).is_some() {
        return strip_wake_raw(text);
    }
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
    strip_wake_raw(&text[last..])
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
    fn follow_window() {
        let mut f = Follow::default();
        assert!(!f.is_open(0.0));
        f.touch(1000.0);
        assert!(f.is_open(9000.0));
        assert!(!f.is_open(9000.1));
    }
}
