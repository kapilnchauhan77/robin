//! Finds words that were already used again in a newer text of the same talk. The recogniser goes back over what it
//! wrote: "one thousand two hundred and fifty dollars" becomes "$1,250" and "a w s" becomes "AWS", so word counts and
//! whole words do not line up. What is compared is the letters, with the spaces left out.
use crate::apps::normalize;

/// How many of the last used words are compared.
const TAIL_WORDS: usize = 40;
/// This many words that are the same at the same place need no closer look.
const SURE_WORDS: usize = 12;
/// How far, in letters, the end of the used words may have moved: this, and a tenth of the text, up to the most.
const SLACK: usize = 60;
const SLACK_MAX: usize = 400;

/// The words of `text`, normalised.
pub fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(normalize).collect()
}

/// The letters of a word, a number up to ninety in digits: "three" and "3" are the same.
fn letters(w: &str) -> Vec<char> {
    const NUMBERS: &[&str] = &[
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen",
        "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    ];
    const TENS: &[&str] = &["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let n = NUMBERS.iter().position(|n| *n == w).or_else(|| TENS.iter().position(|n| *n == w).map(|i| i * 10 + 20));
    match n {
        Some(n) => n.to_string().chars().collect(),
        None => w.chars().filter(|c| !c.is_whitespace()).collect(),
    }
}

/// The value of a word as part of a number: "twenty", "third", "hundred", "23rd".
fn value(w: &str) -> Option<u64> {
    const ORDINALS: &[(&str, u64)] = &[
        ("first", 1), ("second", 2), ("third", 3), ("fifth", 5), ("eighth", 8), ("ninth", 9), ("twelfth", 12), ("twentieth", 20), ("thirtieth", 30),
        ("hundred", 100), ("thousand", 1000), ("million", 1_000_000),
    ];
    if let Some(o) = ORDINALS.iter().find(|o| o.0 == w) {
        return Some(o.1);
    }
    let digits = |w: &str| letters(w).iter().collect::<String>().parse().ok();
    digits(w).or_else(|| digits(["st", "nd", "rd", "th"].iter().find_map(|e| w.strip_suffix(e))?))
}

/// `words` with each number in digits as one word ("twenty third", "23rd": "23"), and after how many words each ends.
fn numbers(words: &[String]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let Some(mut sum) = value(&words[i]).filter(|_| !words[i].starts_with(|c: char| c.is_ascii_digit())) else {
            let own = value(&words[i]).map_or_else(|| words[i].clone(), |v| v.to_string());
            i += 1;
            out.push((own, i));
            continue;
        };
        // Whole thousands so far, and the part below them.
        let (mut whole, mut last) = (0, sum);
        i += 1;
        while i < words.len() {
            let and = words[i] == "and" && last >= 100;
            let Some(v) = words.get(i + and as usize).and_then(|w| value(w)) else { break };
            match v {
                1000 | 1_000_000 if !and => (whole, sum) = (whole + sum * v, 0),
                100 if !and && sum < 100 => sum *= 100,
                1..=99 if last >= 100 || last >= 20 && last % 10 == 0 && v < 10 => sum += v,
                _ => break,
            }
            last = v;
            i += 1 + and as usize;
        }
        out.push(((whole + sum).to_string(), i));
    }
    out
}

/// After how many words of `text` the `used` words end, and how many letters do not fit.
fn end_of(text: &[String], used: &[String]) -> (usize, usize) {
    let plain = end_as_written(text, used);
    if plain.1 == 0 {
        return plain;
    }
    let (t, u) = (numbers(text), numbers(used));
    let only = |x: &[(String, usize)]| x.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
    let (tw, uw) = (only(&t), only(&u));
    let (mut end, cost) = end_as_written(&tw, &uw);
    if cost >= plain.1 {
        return plain;
    }
    // "The twenty third of march" became "March 23rd": a number that moved behind the end was used too.
    let near = |w: &[String], to: usize| w[to.saturating_sub(6)..to].to_vec();
    if tw.get(end).is_some_and(|w| w.parse::<u64>().is_ok() && near(&uw, uw.len()).contains(w) && !near(&tw, end).contains(w)) {
        end += 1;
    }
    (end.checked_sub(1).map_or(0, |i| t[i].1), cost)
}

/// The letters in the last of the words, as many as are compared.
fn size(w: &[String]) -> usize {
    w[w.len().saturating_sub(TAIL_WORDS)..].iter().map(|w| letters(w).len()).sum()
}

/// The used words are in `text`, give or take a few letters.
pub fn found(text: &str, used: &[String]) -> bool {
    end_of(&words(text), used).1 * 4 <= size(used)
}

fn end_as_written(text: &[String], used: &[String]) -> (usize, usize) {
    let (end, cost) = end_by_letters(text, used);
    // The last word was heard as another one ("cue", "queue"): the word in its place is that word, not a new one.
    let Some((last, others)) = used.split_last() else { return (end, cost) };
    let place = text.get(end).filter(|w| cost >= letters(last).len() && alike(last, w));
    if place.is_some() && end_by_letters(text, others).0 == end { (end + 1, cost) } else { (end, cost) }
}

fn end_by_letters(text: &[String], used: &[String]) -> (usize, usize) {
    let n = used.len();
    if n == 0 || text.is_empty() {
        return (0, used.iter().map(|w| w.len()).sum());
    }
    let sure = n.min(SURE_WORDS);
    if text.len() >= n && text[n - sure..n] == used[n - sure..] {
        return (n, 0);
    }
    let before: usize = used[..n.saturating_sub(TAIL_WORDS)].iter().map(|w| letters(w).len()).sum();
    let tail: Vec<char> = used[n.saturating_sub(TAIL_WORDS)..].iter().flat_map(|w| letters(w)).collect();
    let slack = (SLACK + (before + tail.len()) / 10).min(SLACK_MAX);
    Some(near(text, &tail, before, slack)).filter(|x| x.1 * 2 <= tail.len()).unwrap_or_else(|| near(text, &tail, before, usize::MAX / 2))
}

/// Where `tail` ends in `text`, in words, and how many letters do not fit. It is looked for up to `slack` letters away
/// from where it was, after `before` letters.
fn near(text: &[String], tail: &[char], before: usize, slack: usize) -> (usize, usize) {
    // The part of `text` the end can be in, and the words that end in it: (letters so far, words so far).
    let (mut near, mut ends, mut at, mut from) = (Vec::<char>::new(), Vec::new(), 0, None);
    for (i, w) in text.iter().enumerate() {
        let l = letters(w);
        if at + l.len() + slack >= before && at <= before + tail.len() + slack {
            from.get_or_insert((at, i));
            near.extend(&l);
            ends.push((near.len(), i + 1));
        }
        at += l.len();
    }
    let (from, skipped) = from.unwrap_or((0, 0));
    // Letters added or dropped to turn the used words into the text up to each place. From the start of the text when
    // all used words are compared, else from about where they were.
    let start = |j: usize| if before == 0 { from + j } else { (from + j).abs_diff(before) / 32 };
    let mut row: Vec<usize> = (0..=near.len()).map(start).collect();
    for (i, c) in tail.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = start(0) + i + 1;
        for j in 1..row.len() {
            let same = if near[j - 1] == *c { diagonal } else { usize::MAX };
            diagonal = row[j];
            row[j] = same.min(row[j] + 1).min(row[j - 1] + 1);
        }
    }
    ends.iter().fold((skipped, row[0]), |best, &(j, w)| if row[j] <= best.1 { (w, row[j]) } else { best })
}

/// Half the letters of `old` are in `new`, in order, and `new` is not much longer.
fn alike(old: &str, new: &str) -> bool {
    let (old, new) = (letters(old), letters(new));
    let mut row = vec![0; new.len() + 1];
    for c in &old {
        let mut diagonal = 0;
        for j in 1..row.len() {
            let same = if new[j - 1] == *c { diagonal + 1 } else { 0 };
            diagonal = row[j];
            row[j] = same.max(row[j]).max(row[j - 1]);
        }
    }
    row[new.len()] * 2 >= old.len() && !old.is_empty() && new.len() <= old.len() * 2
}

/// Where the words after `used` start in `text`.
pub fn after(text: &str, used: &[String]) -> usize {
    match end_of(&words(text), used).0 {
        0 => 0,
        n => text.split_whitespace().nth(n - 1).map_or(text.len(), |w| w.as_ptr() as usize - text.as_ptr() as usize + w.len()),
    }
}

/// The used words that `text`, a newer text, no longer has at its end. They usually come again in the next utterance.
pub fn left_over(used: &[String], text: &str) -> Vec<String> {
    if !text[after(text, used)..].trim().is_empty() {
        return Vec::new();
    }
    let left = used[end_of(used, &words(text)).0..].to_vec();
    // A word or two is as likely the start of something new.
    if left.len() < 3 || size(&left) < 8 { Vec::new() } else { left }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Again {
    No,
    /// `text` is the first of the words so far.
    Part,
    /// `text` has all of them.
    All,
}

/// Whether `text` begins with words used before. `done`: its last word is whole.
pub fn again(text: &str, used: &[String], done: bool) -> Again {
    let w = words(text);
    let fits = |cost: usize, size: usize| cost * 4 <= size;
    if used.is_empty() || w.is_empty() {
        return Again::No;
    }
    if fits(end_of(&w, used).1, size(used)) {
        return Again::All;
    }
    let known = if done { &w[..] } else { &w[..w.len() - 1] };
    let first = known.is_empty() && used[0].starts_with(&w[0]);
    if first || !known.is_empty() && fits(end_of(used, known).1, size(known)) { Again::Part } else { Again::No }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_already_used_are_found_in_a_text_written_another_way() {
        for (used, text, rest) in [
            ("the plan costs one thousand two hundred and fifty dollars per month", "The plan costs $1,250 per month and the billing service charges the card with Stripe.", "and the billing service charges the card with Stripe."),
            ("the a p i runs on a w s and stores files in s three", "The API runs on AWS and stores files in S3 then Lambda resizes the images.", "then Lambda resizes the images."),
            ("the front end calls the back end and the data base", "The frontend calls the backend and the database, then a queue.", "then a queue."),
            // the last word was heard wrong, or cut
            ("orders go to the cue", "Orders go to the queue and then the worker.", "and then the worker."),
            ("orders go to the gate", "Orders go to the gateway first.", "first."),
            // a sound that was dropped is not the next word
            ("orders go to the queue um", "Orders go to the queue calls follow.", "calls follow."),
            // nothing of it was heard before
            ("orders go to the queue", "Billing", "Billing"),
        ] {
            assert_eq!(text[after(text, &words(used))..].trim(), rest, "{used}");
        }
        // far into a long text, with many numbers rewritten before it
        let say = |n: &str| (0..150).map(|i| format!("item{i} costs {n}")).collect::<Vec<_>>().join(" ");
        let text = format!("{} and more", say("$20"));
        assert_eq!(text[after(&text, &words(&say("twenty dollars")))..].trim(), "and more");
    }

    #[test]
    fn words_a_text_lost_are_known_when_they_come_again() {
        let used = words("the api calls stripe then the gateway checks the stock");
        let left = left_over(&used, "The API calls Stripe.");
        assert_eq!(left.join(" "), "then the gateway checks the stock");
        assert!(left_over(&used, "The API calls Stripe, then the gateway checks the stock. And more.").is_empty());
        assert_eq!(again("then the gate", &left, false), Again::Part);
        assert_eq!(again("Then the gateway checks the stock again", &left, false), Again::All);
        assert_eq!(again("then a new thing", &left, false), Again::No);
    }
}
