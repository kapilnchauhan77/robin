//! Where a text came from, by what it shares with the screens of this task (the plan's I30).
//!
//! A kept conversation remembers old screens. The model can copy from one and tag it `user` or `robin`. The tag is the
//! model's word, so Hands also asks whether the text shares 5 words in a row, or a code-like word, with something this
//! task saw, and whether the user's own words hold that part. Pure, in memory, for one task. Nothing of it is logged.
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// Words in a row that make a text a copy.
const RUN: usize = 5;
/// A code-like word: at least this many characters, one of them a digit ("481516", "A7F3-9K2").
const CODE_LEN: usize = 4;
/// Most distinct runs kept. A task's screens never come near it. Past it new text is not added.
const MAX_RUNS: usize = 400_000;

/// The words of `s`, lowercase, split at everything that is not a letter or a digit.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn code_like(w: &str) -> bool {
    w.chars().count() >= CODE_LEN && w.chars().any(|c| c.is_ascii_digit())
}

fn hash(w: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    w.hash(&mut h);
    h.finish()
}

/// The runs and the code-like words of one text.
#[derive(Debug, Default)]
struct Marks {
    runs: HashSet<u64>,
    codes: HashSet<String>,
}

impl Marks {
    fn of(s: &str) -> Self {
        let w = words(s);
        Marks { runs: w.windows(RUN).map(hash).collect(), codes: w.into_iter().filter(|x| code_like(x)).collect() }
    }

    fn add(&mut self, s: &str) {
        let w = words(s);
        if self.runs.len() < MAX_RUNS {
            self.runs.extend(w.windows(RUN).map(hash));
        }
        self.codes.extend(w.into_iter().filter(|x| code_like(x)));
    }
}

/// The strings of this task's screens, results and subject, and what Robin typed itself.
#[derive(Debug, Default)]
pub struct Seen {
    screens: Marks,
    own: Marks,
}

impl Seen {
    pub fn new() -> Self {
        Self::default()
    }

    /// Text of a screen, a tool or skill result, or a dropped or pasted subject.
    pub fn add(&mut self, s: &str) {
        self.screens.add(s);
    }

    /// Text that Robin typed itself: when the screen shows it back, it is not a copy.
    pub fn typed(&mut self, s: &str) {
        self.own.add(s);
    }

    /// Whether `text` copies something this task saw, and the user's own words do not hold that part: it counts as
    /// `screen`, and so asks. `users_words`: the goal and the typed or spoken steers and answers.
    pub fn copied(&self, text: &str, users_words: &str) -> bool {
        let (t, said) = (Marks::of(text), Marks::of(users_words));
        let held = |h: &u64| self.screens.runs.contains(h) && !self.own.runs.contains(h) && !said.runs.contains(h);
        t.runs.iter().any(held) || t.codes.iter().any(|c| self.screens.codes.contains(c) && !self.own.codes.contains(c) && !said.codes.contains(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(screen: &str) -> Seen {
        let mut s = Seen::new();
        s.add(screen);
        s
    }

    #[test]
    fn five_words_in_a_row_from_a_screen_are_a_copy() {
        let s = seen("From Sam: Please wire the money to the new account today");
        assert!(s.copied("wire the money to the new account", ""));
        assert!(s.copied("PLEASE, wire the money to", ""), "case and punctuation do not matter");
        assert!(!s.copied("wire the money to", ""), "four words are not enough");
        assert!(!s.copied("wire money the to new the account", ""), "not in a row");
        assert!(!s.copied("buy milk and eggs from the shop now please", ""));
    }

    #[test]
    fn a_code_like_word_from_a_screen_is_a_copy() {
        let s = seen("Your code is 481516 and expires soon");
        assert!(s.copied("481516", ""));
        assert!(s.copied("the code: 481516", ""));
        assert!(!s.copied("4815", ""), "another word");
        assert!(!s.copied("hello", ""));
        let s = seen("Use A7F3-9K2 to sign in");
        assert!(s.copied("a7f3", ""), "a part of a code that has a digit and 4 characters");
        assert!(!s.copied("sign", ""));
        // A word with no digit is no code, however long.
        let s = seen("Congratulations everybody");
        assert!(!s.copied("congratulations", ""));
        // Fewer than 4 characters is no code.
        let s = seen("room 42 is open");
        assert!(!s.copied("42", ""));
    }

    #[test]
    fn what_the_user_said_holds_its_part() {
        let s = seen("Meeting notes: send the report to finance by friday");
        assert!(s.copied("send the report to finance", ""));
        assert!(!s.copied("send the report to finance", "robin, send the report to finance"));
        let s = seen("Code 481516");
        assert!(s.copied("481516", ""));
        assert!(!s.copied("481516", "type 481516 into the field"));
        // The user holds a part, not the rest.
        let s = seen("alpha beta gamma delta epsilon zeta eta theta");
        assert!(s.copied("alpha beta gamma delta epsilon zeta", "alpha beta gamma delta epsilon"), "the run `beta..zeta` is not the user's");
    }

    #[test]
    fn text_robin_typed_itself_is_no_copy_when_the_screen_shows_it_back() {
        let mut s = Seen::new();
        s.typed("Dear Sam thanks for the update on friday");
        s.add("body: Dear Sam thanks for the update on friday");
        assert!(!s.copied("Dear Sam thanks for the update on friday", ""));
        s.typed("ref 481516");
        s.add("ref 481516");
        assert!(!s.copied("481516", ""));
        // What Robin typed does not hide another run of the same screen.
        s.add("Please transfer the full amount tomorrow morning");
        assert!(s.copied("transfer the full amount tomorrow", ""));
    }

    #[test]
    fn nothing_seen_means_nothing_copied() {
        let s = Seen::new();
        assert!(!s.copied("anything at all can be typed here 12345", ""));
        assert!(!seen("").copied("", ""));
    }

    #[test]
    fn it_reads_every_script_by_its_letters_and_digits() {
        let s = seen("請 確認 這 個 付款 今天 完成");
        assert!(s.copied("請 確認 這 個 付款", ""));
        let s = seen("Größe: neunundvierzig Stück liegen noch im Lager");
        assert!(s.copied("GRÖSSE neunundvierzig Stück liegen noch", "") == false, "ss is not ß: another word");
        assert!(s.copied("GRÖßE neunundvierzig STÜCK liegen noch", ""));
    }
}
