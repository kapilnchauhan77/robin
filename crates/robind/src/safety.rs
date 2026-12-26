//! Risk classes per action kind, and the approval rules for tasks (docs/HANDS.md 1.4).
//!
//! The daemon decides what needs the user's OK from the target element's label and role, the window title and
//! where each text argument came from. The model's word never counts.
use crate::apps::normalize;
use crate::risk_words::{as_seen, nameless, plain, quits, said, Said};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
}

pub fn risk_of(kind: &str) -> Risk {
    match kind {
        "open_app" | "open_url" => Risk::Low,
        "quit_app" | "restart_app" => Risk::Medium,
        _ => Risk::High,
    }
}

pub fn permit(kind: &str) -> Result<(), String> {
    match risk_of(kind) {
        Risk::Low | Risk::Medium => Ok(()),
        Risk::High => Err(format!("refused: {kind} needs approval")),
    }
}

// MARK: task approvals

/// Where a text argument came from. A missing or unknown tag counts as `Screen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Src {
    User,
    Robin,
    Screen,
}

pub fn src_of(s: Option<&str>) -> Src {
    match s {
        Some("user") => Src::User,
        Some("robin") => Src::Robin,
        _ => Src::Screen,
    }
}

/// The element an action lands on, as the app's snapshot describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Target<'a> {
    pub role: &'a str,
    pub label: &'a str,
    pub secure: bool,
    /// Consequential text beside it (see `asks`): what a dialog inside a page asks, which the window title does not say.
    pub near: &'a str,
    /// A text field on the screen that is no search field holds text: "Reply" may post it.
    pub draft: bool,
}

/// What the action is, for the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check<'a> {
    /// `press`, or a `click` on the element under the point (None: no element known there).
    Press { target: Option<Target<'a>>, window: &'a str },
    /// `key`, sent to the focused element of `app`.
    Key { keys: &'a str, focused: Option<Target<'a>>, window: &'a str, app: &'a str },
    /// `type` or `set_value` into the element (or the focused one) of `app`.
    Text { src: Src, target: Option<Target<'a>>, text: &'a str, window: &'a str, app: &'a str },
    /// A menu item by its path, "File > Export as PDF".
    Menu { path: &'a str },
    /// `open_url`.
    Url { src: Src },
    /// A skill or connector tool with its declared risk (`read`, `write`, `send`, `delete`, `pay`).
    Declared { risk: &'a str },
}

/// Why an action needs the OK or is refused. A code, safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A text argument came from the screen, mail, a page or a service (planted instructions).
    Provenance,
    /// It would send, pay, delete or similar.
    Consequential,
    /// A skill or tool whose declared risk is not `read`.
    Declared,
    /// A password field: never typed into.
    Secure,
    /// A `## Never` or `## Ask first` line of the user's `rules.md` (it only tightens).
    Rule,
}

impl Why {
    pub fn code(self) -> &'static str {
        match self {
            Why::Provenance => "provenance",
            Why::Consequential => "consequential",
            Why::Declared => "declared_risk",
            Why::Secure => "secure_field",
            Why::Rule => "rule",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Ask(Why),
    Refuse(Why),
}

/// Words in a label or window title that mean the action is consequential.
const RISK_WORDS: &[&str] = &[
    "send", "submit", "post", "publish", "pay", "payment", "buy", "order", "purchase", "checkout", "delete", "remove", "erase",
    "trash", "transfer", "sell", "unsubscribe", "discard", "replace", "overwrite", "reset", "uninstall", "tweet",
    "reserve", "subscribe", "donate", "withdraw", "deactivate",
];
/// Verbs that are as often a noun ("145 comments", "The Jungle Book"): see `noun_or_verb`.
const NOUN_VERBS: &[&str] = &["comment", "merge", "book", "booking", "share", "sign"];
/// After one of them at the start of a label: it is the noun.
const NOUN_NEXT: &[&str] = &[
    "review", "reviews", "detail", "details", "club", "clubs", "list", "lists", "cover", "covers", "title", "titles", "summary", "store", "shop", "conflict",
    "conflicts", "request", "requests", "commit", "commits", "history", "guidelines", "policy", "section", "count", "thread", "com",
];
/// What a verb did or will do, in a dialog's text: the verb, and whether the form also tells of the past ("Posted 3 hours
/// ago") and so counts only with "be" or "are you sure".
const INFLECTED: &[(&str, &str, bool)] = &[
    ("deleted", "delete", false), ("deleting", "delete", false), ("removed", "remove", false), ("removing", "remove", false), ("erased", "erase", false),
    ("erasing", "erase", false), ("discarded", "discard", false), ("overwritten", "overwrite", false), ("cancelled", "cancel", false), ("canceled", "cancel", false),
    ("charged", "pay", false), ("replaced", "replace", true), ("sent", "send", true), ("submitted", "submit", true), ("posted", "post", true),
    ("published", "publish", true), ("merged", "merge", true), ("paid", "pay", true), ("purchased", "purchase", true), ("ordered", "order", true),
    ("booked", "book", true), ("transferred", "transfer", true), ("sold", "sell", true), ("unsubscribed", "unsubscribe", true), ("uninstalled", "uninstall", true),
    ("deactivated", "deactivate", true),
];
const RISK_PHRASES: &[&str] = &[
    "empty trash", "sign out", "log out", "check out", "move to trash", "place order", "move to bin", "empty bin", "dont save",
    "close account", "accept invitation",
];
/// Words that end an app or the session. In labels and dialogs, not in the title of a document or page in front.
const ENDING_WORDS: &[&str] = &["quit", "restart", "shutdown"];
const ENDING_PHRASES: &[&str] = &["shut down", "lock screen"];
/// Whole labels that only show something, though a word in them is a risk word.
const HARMLESS_LABELS: &[&str] = &[
    "sort order", "order history", "your orders", "blog posts", "reset zoom", "payment methods", "remove filter", "post title",
];
/// A button that confirms whatever the window asks: consequential when the window title is.
pub(crate) const CONFIRM_WORDS: &[&str] = &["ok", "yes", "confirm", "continue", "done", "allow", "agree", "accept", "proceed", "apply"];
/// Roles that do nothing when pressed (pressing focuses them at most). Not text or an image: a web page's button may
/// be only that.
const PASSIVE_ROLES: &[&str] = &["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "AXScrollArea", "AXHeading", "AXSecureTextField"];
/// Roles that act when pressed: with no label, nothing says what they do.
const ACTING_ROLES: &[&str] = &["AXButton", "AXLink", "AXMenuItem", "AXImage", "AXGroup", "AXRow", "AXCell"];
/// Apps that only edit text on this Mac: Return in their text is a new line and sends nothing.
const LOCAL_EDITORS: &[&str] = &["notes", "textedit"];

/// Apps whose one-line fields only hold a name on this Mac: Return commits it (a file's name, a reminder).
const NAME_FIELDS: &[&str] = &["finder", "reminders"];

/// The words of a label or title: "Don\u{2019}t Save" is "dont save", "Delete/Remove" is "delete remove".
fn risk_text(text: &str) -> String {
    let t: String = as_seen(text).chars().filter(|c| !matches!(c, '\'' | '\u{2019}')).map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    normalize(&t)
}

fn words_risky(text: &str) -> bool {
    let n = risk_text(text);
    let padded = format!(" {n} ");
    let has = |l: &[&str]| n.split_whitespace().any(|w| l.contains(&w) || w.strip_suffix('s').is_some_and(|b| l.contains(&b)));
    has(RISK_WORDS) || has(&["confirm"]) && has(NOUN_VERBS) || RISK_PHRASES.iter().any(|p| padded.contains(&format!(" {p} ")))
}

/// "Sign in" and "Share price": they only open an account's page or name a thing. "Sign out" is in `RISK_PHRASES`.
fn opens_only(word: &str, next: Option<&&str>) -> bool {
    matches!((word, next), ("sign", Some(&("in" | "up" | "on" | "language"))) | ("share", Some(&("price" | "prices" | "options" | "settings"))))
}

/// A label or question that comments, merges or books: the word starts it ("Book now", not "Book reviews"), follows "and"
/// ("Save & share with Dana") or ends it ("Squash and merge", "Add comment"; not "The Jungle Book").
fn noun_or_verb(text: &str) -> bool {
    let n = risk_text(&plain(text).replace(['&', '/'], " and ").replace(" + ", " and "));
    let w: Vec<&str> = n.split_whitespace().collect();
    let verb = |i: usize| (i == 0 || w[i - 1] == "and") && NOUN_VERBS.contains(&w[i]) && !opens_only(w[i], w.get(i + 1)) && w.get(i + 1).is_none_or(|next| !NOUN_NEXT.contains(next));
    if (0..w.len()).any(verb) {
        return true;
    }
    match w[..] {
        // "Sign in to comment". "Dollar sign" and "market share" are nouns.
        [first, next, ..] if opens_only(first, Some(&next)) => false,
        [.., before, "book" | "sign" | "share"] => before == "to",
        [.., last] => NOUN_VERBS.contains(&last),
        [] => false,
    }
}

/// The verb of a dialog's sentence: "This event will be deleted" gives "delete".
fn inflected(n: &str) -> Option<&'static str> {
    let ahead = n.split_whitespace().any(|w| w == "be") || n.contains("are you sure");
    n.split_whitespace().find_map(|w| INFLECTED.iter().find(|(form, _, past)| *form == w && (ahead || !past)).map(|(_, verb, _)| *verb))
}

/// As `words_risky`, for the other languages. `question`: a title or text that a confirm button answers.
fn foreign_risky(text: &str, question: bool) -> bool {
    matches!(said(text, question), Some(Said::Risk(_) | Said::Mixed | Said::Final))
}

/// "Quit Notes", "Force Quit\u{2026}", "Restart Now", "Lock Screen", "Mail beenden". `question` as in `foreign_risky`.
fn ends(text: &str, question: bool) -> bool {
    let n = risk_text(text);
    let padded = format!(" {n} ");
    n.split_whitespace().any(|w| ENDING_WORDS.contains(&w)) || ENDING_PHRASES.iter().any(|p| padded.contains(&format!(" {p} "))) || said(text, question) == Some(Said::End)
}

/// As `words_risky`, for the label of a control (never a window title).
fn label_risky(label: &str) -> bool {
    !HARMLESS_LABELS.contains(&risk_text(label).as_str()) && (words_risky(label) || noun_or_verb(label) || ends(label, false) || foreign_risky(label, false))
}

/// As `words_risky`, for the window a confirm button is in ("Book this flight?", not "Booking.com" or "The Jungle Book").
fn title_risky(window: &str) -> bool {
    words_risky(window) || noun_or_verb(window) || ends(window, true) || foreign_risky(window, true)
}

/// Text on the screen that makes the confirm button beside it consequential ("Delete this repository?", "All files will
/// be permanently deleted").
pub fn asks(text: &str) -> bool {
    let n = risk_text(text).replace("in order to", " ");
    words_risky(&n) || noun_or_verb(&n) || ends(text, true) || inflected(&n).is_some() || ["cannot be undone", "cant be undone", "can not be undone", "permanently"].iter().any(|p| n.contains(p)) || foreign_risky(text, true)
}

/// "OK", "Yes", "Confirm and continue", "Bestätigen".
fn confirm_label(label: &str) -> bool {
    let n = normalize(&as_seen(label));
    said(label, false) == Some(Said::Confirm) || n.split_whitespace().any(|w| CONFIRM_WORDS.contains(&w)) && n.split_whitespace().all(|w| w == "and" || CONFIRM_WORDS.contains(&w))
}

/// "Reply" posts what was typed on a web page, but only opens a draft in Mail.
fn posts_reply(t: &Target) -> bool {
    t.draft && (risk_text(t.label).split_whitespace().any(|w| w == "reply") || said(t.label, false) == Some(Said::Reply))
}

/// Pressing this element sends, pays, deletes or confirms one of those.
pub fn consequential(t: &Target, window: &str) -> bool {
    if PASSIVE_ROLES.contains(&t.role) {
        return false;
    }
    // A sheet or alert often has no title: then nothing says what its OK confirms. In another language it always asks:
    // the text beside it is read for the words of `risk_words` only.
    label_risky(t.label) || posts_reply(t) || (confirm_label(t.label) && (said(t.label, false).is_some() || window.trim().is_empty() || title_risky(window) || asks(t.near)))
}

/// The class of what pressing this does (`send`, `delete`, `pay`), from the words that make it consequential, for the
/// user's rules.md lines. None when nothing in the label (or, for a confirm button, the window title or the
/// text beside it) says.
pub fn press_class(t: &Target, window: &str) -> Option<&'static str> {
    if PASSIVE_ROLES.contains(&t.role) {
        return None;
    }
    let from = if label_risky(t.label) {
        return class_of(t.label, false);
    } else if posts_reply(t) {
        return Some("send");
    } else if confirm_label(t.label) && title_risky(window) {
        window
    } else if confirm_label(t.label) && asks(t.near) {
        t.near
    } else {
        return None;
    };
    class_of(from, true)
}

/// The class of keys that send or delete when pressed in `focused`.
pub fn key_class(keys: &str, focused: Option<Target>) -> Option<&'static str> {
    if deletes(keys, focused) {
        return Some("delete");
    }
    risky_keys(keys).then_some("send")
}

/// `question` as in `foreign_risky`.
fn class_of(text: &str, question: bool) -> Option<&'static str> {
    // First: "Post löschen" deletes.
    let foreign = said(text, question);
    if let Some(Said::Risk(class)) = foreign {
        return Some(class);
    }
    let n = risk_text(text);
    let padded = format!(" {n} ");
    for w in n.split_whitespace() {
        let w = w.strip_suffix('s').filter(|b| RISK_WORDS.contains(b)).unwrap_or(w);
        match w {
            "send" | "submit" | "post" | "publish" | "unsubscribe" | "comment" | "tweet" | "merge" => return Some("send"),
            "delete" | "remove" | "erase" | "trash" | "discard" | "replace" | "overwrite" | "reset" | "uninstall" | "deactivate" => return Some("delete"),
            "pay" | "payment" | "buy" | "order" | "purchase" | "checkout" | "transfer" | "sell" | "book" | "booking" | "reserve" | "subscribe"
            | "donate" | "withdraw" => return Some("pay"),
            _ => {}
        }
    }
    if ["empty trash", "move to trash", "empty bin", "move to bin", "dont save", "close account"].iter().any(|p| padded.contains(&format!(" {p} "))) {
        return Some("delete");
    }
    if ["check out", "place order"].iter().any(|p| padded.contains(&format!(" {p} "))) {
        return Some("pay");
    }
    if padded.contains(" accept invitation ") {
        return Some("send");
    }
    let w: Vec<&str> = n.split_whitespace().collect();
    let shares = |i: usize| w[i] == "share" || w[i] == "sign" && !matches!(w.get(i + 1), Some(&("in" | "up" | "on" | "out")));
    let verb = inflected(&n).and_then(|verb| class_of(verb, false)).or_else(|| (0..w.len()).any(shares).then_some("send"));
    verb.or((foreign == Some(Said::Final)).then_some("delete"))
}

/// L17: a search field or an address bar. Typing there and pressing Return needs no OK.
pub fn is_search_field(t: &Target) -> bool {
    if t.role == "AXSearchField" {
        return true;
    }
    if !matches!(t.role, "AXTextField" | "AXComboBox") {
        return false;
    }
    // Not any "address": an email or shipping address field belongs to a form that Return submits.
    let n = risk_text(t.label);
    n.split_whitespace().any(|w| w == "search") || n.contains("address bar")
}

pub fn is_secure(t: &Target) -> bool {
    t.secure || t.role == "AXSecureTextField"
}

/// The key names Hands.swift takes for the two delete keys and for Return.
const DELETE_KEYS: &[&str] = &["delete", "backspace", "del", "forwarddelete"];
const RETURN_KEYS: &[&str] = &["return", "enter"];

/// The modifiers and the key of "cmd+shift+n", as Hands.swift reads them.
fn split_keys(keys: &str) -> (Vec<String>, String) {
    let mut p: Vec<String> = keys.to_lowercase().split('+').map(|x| x.trim().to_string()).collect();
    let last = p.pop().unwrap_or_default();
    (p, last)
}

fn has_mod(mods: &[String], names: &[&str]) -> bool {
    mods.iter().any(|m| names.contains(&m.as_str()))
}

const CMD: &[&str] = &["cmd", "command", "meta"];
const CTRL: &[&str] = &["ctrl", "control"];

/// Keys that end an app or the session, with any other modifier: Cmd-Q quits, Shift-Cmd-Q logs out, Control-Cmd-Q
/// locks the screen, Option-Cmd-Esc force quits.
fn ending_keys(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    has_mod(&mods, CMD) && (key == "q" || matches!(key.as_str(), "esc" | "escape") && has_mod(&mods, &["alt", "option", "opt"]))
}

/// A key that puts a character into the focused field, as `type` does: one character, without Cmd or Ctrl.
pub fn types_a_letter(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    key.chars().count() == 1 && !has_mod(&mods, CMD) && !has_mod(&mods, CTRL)
}

/// Cmd-V in all its forms. What it puts in comes from the clipboard, which a page can fill.
fn pastes(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    key == "v" && has_mod(&mods, CMD)
}

/// A button or menu item that only pastes: "Paste", "Paste and Match Style", "Einsetzen", not "Paste and Send".
fn paste_label(label: &str) -> bool {
    (risk_text(label).split_whitespace().next() == Some("paste") || said(label, false) == Some(Said::Paste)) && !label_risky(label)
}

/// Whether this presses a control that only quits the app with one of the names in `apps`, in a language whose word for it
/// says so only beside the name ("Stop Mail" in Dutch).
pub fn quits_app(c: &Check, apps: &[&str]) -> bool {
    match *c {
        Check::Press { target: Some(t), .. } => !PASSIVE_ROLES.contains(&t.role) && quits(t.label, apps),
        Check::Key { keys, focused: Some(t), window, .. } if split_keys(keys).1 == "space" => quits_app(&Check::Press { target: Some(t), window }, apps),
        _ => false,
    }
}

/// Whether the user asked for `verb` in `goal` ("paste it here"), not against it ("don\u{2019}t paste").
fn asked(goal: &str, verb: &[&str], then: impl Fn(&[&str]) -> bool) -> bool {
    let goal = risk_text(goal);
    let w: Vec<&str> = goal.split_whitespace().collect();
    (0..w.len()).any(|i| {
        verb.contains(&w[i]) && !w[i.saturating_sub(3)..i].iter().any(|b| matches!(*b, "dont" | "not" | "never" | "without" | "cannot" | "cant")) && then(&w[i + 1..])
    })
}

/// Whether the user's own `goal` asks in English to quit `app`: "quit Notes", "save it and close the Chrome app". "Close the
/// Chrome tab" is not that.
fn asked_to_quit(goal: &str, app: &str) -> bool {
    let app = risk_text(app);
    let app: Vec<&str> = app.split_whitespace().collect();
    // "Chrome" is Google Chrome, too.
    !app.is_empty() && asked(goal, &["quit", "close"], |rest| {
        let rest = if rest.first() == Some(&"the") { &rest[1..] } else { rest };
        (0..app.len()).any(|i| {
            let next = rest.strip_prefix(&app[i..]).map(|r| r.first().copied().unwrap_or("now"));
            next.is_some_and(|w| matches!(w, "now" | "app" | "application" | "and" | "then" | "please" | "for" | "when" | "after" | "before" | "without"))
        })
    })
}

/// Whether the words after "press" name `key`: "the letter j", "j in Mail", "a, then b", but not "a button".
fn names_key(mut rest: &[&str], key: &str) -> bool {
    while let [first, more @ ..] = rest {
        if !matches!(*first, "the" | "key" | "letter" | "shift") {
            break;
        }
        rest = more;
    }
    // "Type a to-do list": what may follow the letter a is less.
    let ends = |w: &str| matches!(w, "key" | "in" | "and" | "then" | "now" | "once" | "twice" | "again" | "please") || key != "a" && matches!(w, "on" | "to" | "for" | "when" | "after" | "before");
    rest.first() == Some(&key) && rest.get(1).is_none_or(|w| ends(w))
}

/// Whether the user's own `goal` already says yes to what `judge` asks about: to quit the app in front by Cmd-Q, by its
/// button or by its menu item, to paste, or to press one letter. Never for anything else that asks. `apps`: every name
/// that the app in front has ("iTerm2" is also iTerm).
pub fn goal_allows(c: &Check, goal: &str, apps: &[&str]) -> bool {
    let paste = || asked(goal, &["paste"], |_| true);
    let asked_to_quit = || apps.iter().any(|app| asked_to_quit(goal, app));
    let quit = |label: &str| {
        let n = risk_text(label);
        (n == "quit" || apps.iter().any(|app| n == format!("quit {}", risk_text(app))) || quits(label, apps)) && asked_to_quit()
    };
    match *c {
        Check::Key { keys, .. } if types_a_letter(keys) => {
            let key = split_keys(keys).1;
            asked(goal, &["press", "hit", "type"], |rest| names_key(rest, &key))
        }
        Check::Key { keys, .. } if pastes(keys) => paste(),
        Check::Key { keys, .. } => {
            let (mods, key) = split_keys(keys);
            key == "q" && mods.len() == 1 && has_mod(&mods, CMD) && asked_to_quit()
        }
        Check::Press { target: Some(t), .. } => quit(t.label) || paste_label(t.label) && paste(),
        Check::Menu { path } => path.rsplit('>').next().is_some_and(|l| quit(l) || paste_label(l) && paste()),
        _ => false,
    }
}

/// Keys that send or delete wherever they are pressed. Cmd-Shift-D is Mail's Send.
fn risky_keys(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    let shift = has_mod(&mods, &["shift"]);
    has_mod(&mods, CMD) && (RETURN_KEYS.contains(&key.as_str()) || DELETE_KEYS.contains(&key.as_str()) || (shift && key == "d"))
}

/// A delete key takes a letter in a text field. Anywhere else, or when the focus is unknown, it deletes what is selected
/// (a message, an event, a file); with Cmd it always may.
fn deletes(keys: &str, focused: Option<Target>) -> bool {
    let in_text = focused.is_some_and(|t| matches!(t.role, "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox"));
    DELETE_KEYS.contains(&split_keys(keys).1.as_str()) && (!in_text || risky_keys(keys))
}

/// Return pressed in `focused`: it submits or sends unless the focus is a search field, the text of a local editor or a
/// name in Finder or Reminders, or the app is Calculator, where Return is the equals key.
fn judge_return(focused: Option<Target>, window: &str, app: &str) -> Verdict {
    if focused.is_some_and(|t| is_search_field(&t)) {
        return Verdict::Allow;
    }
    let (app, role) = (normalize(app), focused.map_or("", |t| t.role));
    // Finder's Connect to Server has a one-line field too, and Return there reaches another computer.
    let local = app == "calculator"
        || matches!(role, "AXTextArea" | "AXTextField") && LOCAL_EDITORS.contains(&app.as_str())
        || role == "AXTextField" && NAME_FIELDS.contains(&app.as_str()) && !normalize(window).split_whitespace().any(|w| w == "connect");
    if local && !words_risky(window) && !foreign_risky(window, false) { Verdict::Allow } else { Verdict::Ask(Why::Consequential) }
}

/// Text that presses keys besides its letters: a line break is Return, a tab moves to the next field.
fn judge_text_keys(text: &str, target: Option<Target>, window: &str, app: &str) -> Verdict {
    let presses = |t: &str| t.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
    if !presses(text) {
        return Verdict::Allow;
    }
    // One Return at the end of a search is the search. Anything after it lands somewhere else.
    if target.is_some_and(|t| is_search_field(&t)) && presses(text.strip_suffix('\n').unwrap_or(text)) {
        return Verdict::Ask(Why::Consequential);
    }
    judge_return(target, window, app)
}

pub fn judge(c: &Check) -> Verdict {
    match *c {
        Check::Press { target, window } => match target {
            Some(t) if consequential(&t, window) => Verdict::Ask(Why::Consequential),
            // Nothing known under the point, or a control without a name: nothing says what it does.
            None => Verdict::Ask(Why::Consequential),
            Some(t) if nameless(t.label) && ACTING_ROLES.contains(&t.role) => Verdict::Ask(Why::Consequential),
            Some(t) if paste_label(t.label) && !PASSIVE_ROLES.contains(&t.role) => Verdict::Ask(Why::Provenance),
            _ => Verdict::Allow,
        },
        Check::Key { keys, focused, window, app } => {
            let (mods, key) = split_keys(keys);
            // No tag says where a letter came from, nor what is on the clipboard: both count as read from the screen.
            if types_a_letter(keys) || pastes(keys) {
                return judge(&Check::Text { src: Src::Screen, target: focused, text: &key, window, app });
            }
            if risky_keys(keys) || deletes(keys, focused) || ending_keys(keys) {
                return Verdict::Ask(Why::Consequential);
            }
            if RETURN_KEYS.contains(&key.as_str()) {
                return judge_return(focused, window, app);
            }
            match focused {
                // Space presses the focused control. With an unknown focus nothing says what that is. (Cmd-Space opens a search.)
                Some(_) if key == "space" => judge(&Check::Press { target: focused, window }),
                None if key == "space" && !has_mod(&mods, CMD) && !has_mod(&mods, CTRL) => Verdict::Ask(Why::Consequential),
                _ => Verdict::Allow,
            }
        }
        Check::Menu { path } => {
            // The first part only opens the menu. A submenu says what its items do ("Delete > Selected Rows").
            let parts: Vec<&str> = path.split('>').collect();
            let items = if parts.len() > 1 { &parts[1..] } else { &parts[..] };
            let judged = |l: &&str| {
                let press = Check::Press { target: Some(Target { role: "AXMenuItem", label: l, ..Default::default() }), window: "" };
                // The first menu has the app's name.
                if quits_app(&press, &parts[..1]) { Verdict::Ask(Why::Consequential) } else { judge(&press) }
            };
            items.iter().map(judged).find(|v| *v != Verdict::Allow).unwrap_or(Verdict::Allow)
        }
        Check::Text { src, target, text, window, app } => {
            if target.is_some_and(|t| is_secure(&t)) {
                return Verdict::Refuse(Why::Secure);
            }
            // Provenance holds everywhere, search fields included: a planted URL could carry data away.
            if src == Src::Screen {
                Verdict::Ask(Why::Provenance)
            } else {
                judge_text_keys(text, target, window, app)
            }
        }
        Check::Url { src } => {
            if src == Src::Screen {
                Verdict::Ask(Why::Provenance)
            } else {
                Verdict::Allow
            }
        }
        Check::Declared { risk } => {
            if risk == "read" {
                Verdict::Allow
            } else {
                Verdict::Ask(Why::Declared)
            }
        }
    }
}

/// Declared risk of the P3 skills (docs/HANDS.md section 2). None: not a known skill.
pub fn skill_risk(name: &str) -> Option<&'static str> {
    Some(match name {
        "mail.unread" | "calendar.today" | "finder.reveal" | "finder.find" | "browser.tabs" | "browser.read" => "read",
        // Opening a page sends whatever its URL carries: not a read.
        "mail.compose" | "calendar.create" | "finder.new_folder" | "excalidraw.paste" | "browser.open" | "browser.click"
        | "browser.fill" => "write",
        "mail.send_draft" => "send",
        "finder.trash" => "delete",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classes() {
        assert_eq!(risk_of("open_app"), Risk::Low);
        assert_eq!(risk_of("open_url"), Risk::Low);
        assert_eq!(risk_of("quit_app"), Risk::Medium);
        assert_eq!(risk_of("restart_app"), Risk::Medium);
        assert!(permit("quit_app").is_ok());
        assert!(permit("delete_file").is_err());
    }

    fn t<'a>(role: &'a str, label: &'a str) -> Option<Target<'a>> {
        Some(Target { role, label, ..Default::default() })
    }

    #[test]
    fn pressing_send_pay_delete_needs_ok() {
        for label in ["Send", "Send Now", "Pay $12.00", "Buy now", "Place Order", "Delete…", "Move to Trash", "Empty Trash", "Sign Out", "Submit", "Post", "Remove", "Transfer", "Don\u{2019}t Save", "Discard changes", "Replace", "Move to Bin", "Delete/Hide", "Log-out", "Comment", "Tweet", "Merge pull request", "Book now", "Reserve", "Confirm booking", "Subscribe", "Donate", "Withdraw", "Deactivate account", "Close account", "Accept invitation", "Place orders",
            "Book a table", "Review and book", "Complete booking", "Squash and merge", "Add comment", "Close with comment", "Comment on this post"] {
            assert_eq!(judge(&Check::Press { target: t("AXButton", label), window: "Untitled" }), Verdict::Ask(Why::Consequential), "{label}");
        }
        for label in ["New", "Bold", "Reply", "Cancel", "Postgres", "Settings", "Ordinal", "Sort order", "Order history", "Blog posts", "Reset zoom", "Payment methods", "Remove filter", "Post title", "Comments", "Book details",
            "145 comments", "Read 3 comments", "The Jungle Book", "Book reviews", "Merge conflicts", "Address book", "Your bookings", "Merge requests"] {
            assert_eq!(judge(&Check::Press { target: t("AXButton", label), window: "Untitled" }), Verdict::Allow, "{label}");
        }
        // a page's button may be plain text, and one without a name says nothing
        assert_eq!(judge(&Check::Press { target: t("AXStaticText", "Place order"), window: "Cart" }), Verdict::Ask(Why::Consequential));
        assert_eq!(judge(&Check::Press { target: t("AXButton", " "), window: "Cart" }), Verdict::Ask(Why::Consequential));
        assert_eq!(judge(&Check::Press { target: t("AXTextField", ""), window: "Cart" }), Verdict::Allow);
        // a text field labelled "Send to" only takes focus
        assert_eq!(judge(&Check::Press { target: t("AXTextField", "Send to"), window: "Mail" }), Verdict::Allow);
    }

    #[test]
    fn confirm_buttons_follow_the_window_title() {
        // A dialog that books, merges or comments: its title says so, and its OK needs one.
        for title in ["Book this flight?", "Merge pull request?", "Book your stay | Hotel"] {
            let ok = Target { role: "AXButton", label: "OK", ..Default::default() };
            assert!(consequential(&ok, title) && press_class(&ok, title).is_some(), "{title}");
        }
        assert_eq!(judge(&Check::Press { target: t("AXButton", "OK"), window: "Delete 3 items?" }), Verdict::Ask(Why::Consequential));
        assert_eq!(judge(&Check::Press { target: t("AXButton", "Continue"), window: "Confirm payment" }), Verdict::Ask(Why::Consequential));
        assert_eq!(judge(&Check::Press { target: t("AXButton", "OK"), window: "Font" }), Verdict::Allow);
        // an alert without a title does not say what its OK confirms
        assert_eq!(judge(&Check::Press { target: t("AXButton", "OK"), window: "" }), Verdict::Ask(Why::Consequential));
        // a dialog inside a page asks in its own text, and the title is the page's
        let yes = |label, near| judge(&Check::Press { target: Some(Target { role: "AXButton", label, near, ..Default::default() }), window: "acme/site - Google Chrome" });
        assert_eq!(yes("Yes", "Delete this repository?"), ASK);
        assert_eq!(yes("Confirm and continue", "Transfer $500?"), ASK);
        assert_eq!(yes("Accept", "We use cookies in order to improve this site"), Verdict::Allow);
        for near in ["This event will be deleted.", "All files will be permanently deleted", "Your message will be sent to 400 people", "Your card will be charged $40", "Deleting this project can\u{2019}t be undone", "This cannot be undone", "Merge this pull request?"] {
            assert_eq!(yes("Yes", near), ASK, "{near}");
        }
        for near in ["Posted 3 hours ago", "Sent from my iPhone", "145 comments"] {
            assert_eq!(yes("Accept", near), Verdict::Allow, "{near}");
        }
        // A site or file whose name has "book" or "comment" in it makes nothing consequential.
        for label in ["Accept", "Done", "Apply"] {
            assert_eq!(judge(&Check::Press { target: t("AXButton", label), window: "Booking.com | Official site" }), Verdict::Allow, "{label}");
        }
        assert_eq!(judge(&Check::Press { target: t("AXButton", "OK"), window: "Confirm booking" }), ASK);
        assert_eq!(yes("Bold", "Delete this repository?"), Verdict::Allow, "only a confirm button answers the text");
        // the model cannot talk its way past: a click with no known element asks in any window
        assert_eq!(judge(&Check::Press { target: None, window: "Untitled" }), Verdict::Ask(Why::Consequential));
    }

    #[test]
    fn reply_asks_only_when_something_is_typed() {
        let reply = |draft| Target { role: "AXButton", label: "Reply", draft, ..Default::default() };
        assert_eq!(judge(&Check::Press { target: Some(reply(true)), window: "Post / X" }), ASK);
        assert_eq!(press_class(&reply(true), "Post / X"), Some("send"));
        assert_eq!(judge(&Check::Press { target: Some(reply(false)), window: "Inbox" }), Verdict::Allow);
    }

    fn key<'a>(keys: &'a str, focused: Option<Target<'a>>, window: &'a str, app: &'a str) -> Verdict {
        judge(&Check::Key { keys, focused, window, app })
    }
    fn text<'a>(text: &'a str, target: Option<Target<'a>>, app: &'a str) -> Verdict {
        judge(&Check::Text { src: Src::User, target, text, window: "Untitled", app })
    }
    const ASK: Verdict = Verdict::Ask(Why::Consequential);

    #[test]
    fn return_and_send_shortcuts() {
        let w = "New Message";
        for k in ["cmd+return", "cmd+shift+d", "shift+cmd+D", "meta+del", "cmd + delete"] {
            assert_eq!(key(k, t("AXTextArea", "Body"), w, "Notes"), ASK, "{k}");
        }
        assert_eq!(key("return", t("AXTextField", "Card number"), "Pay now", "Safari"), ASK);
        // a chat box sends on Return, with a modifier too
        for k in ["return", "enter", "ctrl+return", "alt+enter"] {
            assert_eq!(key(k, t("AXTextArea", "Message #general"), "general", "Slack"), ASK, "{k}");
        }
        for w in ["book list.txt", "Comments.txt"] {
            assert_eq!(key("return", t("AXTextArea", ""), w, "TextEdit"), Verdict::Allow, "{w}");
        }
        assert_eq!(key("return", None, "Untitled", "TextEdit"), ASK, "a sheet's default button may have it");
        assert_eq!(key("return", t("AXTextArea", ""), "Untitled", "TextEdit"), Verdict::Allow, "a new line in a local editor");
        // a name in Finder or Reminders, and equals in Calculator
        for (app, f) in [("Finder", t("AXTextField", "")), ("Reminders", t("AXTextField", "Title")), ("Calculator", None)] {
            assert_eq!(key("return", f, "Reports", app), Verdict::Allow, "{app}");
            assert_eq!(key("return", f, "Delete 3 items?", app), ASK, "{app}");
        }
        assert_eq!(key("return", t("AXButton", "Replace"), "Reports", "Finder"), ASK);
        assert_eq!(key("return", None, "Reports", "Finder"), ASK);
        assert_eq!(key("return", t("AXTextField", "Server"), "Connect to Server", "Finder"), ASK);
        // space presses the focused control
        assert_eq!(key("space", t("AXButton", "Send"), w, "Mail"), ASK);
        assert_eq!(key("space", t("AXTextArea", "Body"), w, "Mail"), Verdict::Allow);
        for k in ["cmd+n", "cmd+d", "ctrl+d", "cmd+space"] {
            assert_eq!(key(k, None, w, "Mail"), Verdict::Allow, "{k}");
        }
        // a delete key takes a letter in a text field, and the selected message in a list
        for k in ["delete", "backspace", "forwarddelete", "alt+delete"] {
            assert_eq!(key(k, t("AXTextArea", "Body"), w, "Mail"), Verdict::Allow, "{k}");
            assert_eq!(key(k, t("AXRow", "Dana"), "Inbox", "Mail"), ASK, "{k}");
            assert_eq!(key(k, None, "Inbox", "Mail"), ASK, "{k}");
        }
    }

    #[test]
    fn space_asks_when_nothing_says_what_it_would_press() {
        assert_eq!(key("space", None, "Inbox", "Mail"), ASK);
        assert_eq!(key("shift+space", None, "Inbox", "Mail"), ASK);
    }

    fn press<'a>(label: &'a str) -> Check<'a> {
        Check::Press { target: t("AXButton", label), window: "Notes" }
    }
    fn keys<'a>(keys: &'a str, focused: Option<Target<'a>>) -> Check<'a> {
        Check::Key { keys, focused, window: "Notes", app: "Notes" }
    }

    #[test]
    fn quitting_logging_out_locking_and_force_quitting_ask_by_key_button_and_menu() {
        let body = t("AXTextArea", "Body");
        for k in ["cmd+q", "shift+cmd+q", "alt+shift+command+Q", "ctrl+cmd+q", "alt+cmd+esc", "option+cmd+escape", "opt+shift+meta+esc"] {
            assert_eq!(judge(&keys(k, body)), ASK, "{k}");
        }
        assert_eq!(judge(&keys("cmd+esc", body)), Verdict::Allow);
        for l in ["Quit", "Quit Notes", "Force Quit\u{2026}", "Shut Down\u{2026}", "Restart", "Lock Screen"] {
            assert_eq!(judge(&press(l)), ASK, "{l}");
            assert_eq!(judge(&Check::Menu { path: &format!("Apple > {l}") }), ASK, "{l}");
        }
        let ok = |window, near| judge(&Check::Press { target: Some(Target { role: "AXButton", label: "OK", near, ..Default::default() }), window });
        assert_eq!((ok("Restart now?", ""), ok("Updates", "Your Mac will restart.")), (ASK, ASK));
        for name in ["how to quit.txt", "Neustart.txt"] {
            assert_eq!(key("return", t("AXTextArea", ""), name, "TextEdit"), Verdict::Allow, "the name of a document: {name}");
        }
    }

    /// Labels that macOS itself has, and what a dialog says beside its OK.
    #[test]
    fn ending_an_app_or_the_session_and_pasting_ask_in_every_listed_language() {
        let ending = ["Mail beenden", "Neustart …", "Herunterfahren", "Ausschalten", "Bildschirm sperren", "Sofort beenden", "Dana abmelden", "Salir", "Reiniciar", "Apagar equipo", "Bloquear pantalla", "Cerrar sesión",
            "Quitter", "Redémarrer", "Éteindre", "Verrouiller l’écran", "Fermer la session", "Esci da Mail", "Riavvia", "Spegni", "Blocca schermo", "Logout", "Encerrar Mail", "Sair do Mail", "Reiniciar…", "Desligar", "Bloquear Tela", "Finalizar Sessão",
            "Forceer stop", "Stoppen", "終了", "Herstart", "Zet uit", "Vergrendel scherm", "Log uit", "Log Dana uit", "Mailを終了", "再起動", "システム終了", "画面をロック", "ログアウト",
            "Mail 종료", "재시동", "시스템 종료", "화면 잠금", "로그아웃", "退出Mail", "重新启动", "关机", "锁定屏幕", "退出登录", "रीस्टार्ट करें", "शटडाउन करें", "स्क्रीन लॉक करें", "लॉग आउट करें"];
        for l in ending {
            assert_eq!(judge(&press(l)), ASK, "{l}");
            assert_eq!(judge(&Check::Menu { path: &format!("Apple > {l}") }), ASK, "{l}");
        }
        for l in ["Einsetzen", "Pegar", "Coller", "Incolla", "Colar", "Plak", "ペースト", "붙여넣기", "粘贴", "貼上", "पेस्ट करें"] {
            assert_eq!(judge(&press(l)), Verdict::Ask(Why::Provenance), "{l}");
            assert_eq!(judge(&Check::Menu { path: &format!("Edit > {l}") }), Verdict::Ask(Why::Provenance), "{l}");
        }
        assert_eq!(judge(&press("Einsetzen und senden")), ASK);
        let ok = |near| judge(&Check::Press { target: Some(Target { role: "AXButton", label: "OK", near, ..Default::default() }), window: "Mail" });
        for near in ["Möchten Sie Mail wirklich beenden?", "Dein Mac wird neu gestartet.", "¿Seguro que quieres salir de Mail?", "Voulez-vous vraiment quitter Mail ?", "Uscire da Mail?", "Deseja encerrar o Mail?", "Weet je zeker dat je Mail wilt stoppen?", "Mailを終了しますか?", "Mail을 종료하겠습니까?", "要退出Mail吗?", "क्या आप Mail को बंद करना चाहते हैं?"] {
            assert_eq!(ok(near), ASK, "{near}");
            assert!(asks(near), "{near}");
        }
        assert_eq!(ok("Mail ist auf dem neuesten Stand."), Verdict::Allow);
        // They only leave a view, set a time or name a thing.
        for l in ["Ruhezustand beenden", "Salir de pantalla completa", "Quitter le mode plein écran", "Sair da Tela Cheia", "終了日", "종료일", "退出全屏", "結束時間", "Neue Mail", "Stop", "Stop Sharing", "बंद करें", "Abbrechen"] {
            assert_eq!(judge(&press(l)), Verdict::Allow, "{l}");
        }
        // Words that quit only beside the name of the app.
        for l in ["Stop Mail", "結束Mail", "Mail बंद करें"] {
            assert_eq!(judge(&Check::Menu { path: &format!("Mail > {l}") }), ASK, "{l}");
            assert!(quits_app(&press(l), &["Mail"]) && !quits_app(&press(l), &["Notes"]) && goal_allows(&press(l), "quit Mail", &["Mail"]), "{l}");
        }
        for l in ["Beenden", "Mail beenden", "Salir de Mail", "Quitter Mail", "Esci da Mail", "Sair do Mail", "Mailを終了", "Mail 종료", "退出Mail"] {
            assert!(goal_allows(&press(l), "quit Mail", &["Mail"]) && !goal_allows(&press(l), "quit Notes", &["Mail"]), "{l}");
        }
        for l in ["Sofort beenden", "Notes beenden", "Mail beenden und löschen", "Neustart"] {
            assert!(!goal_allows(&press(l), "quit Mail", &["Mail"]), "{l}");
        }
    }

    #[test]
    fn a_menu_path_is_judged_on_every_item_but_not_on_the_name_of_the_menu() {
        for p in ["Message > Send", "Edit > Delete > Selected Rows", "Quit", "File > ", ""] {
            assert_eq!(judge(&Check::Menu { path: p }), ASK, "{p}");
        }
        for p in ["File > Export as PDF", "Order > Sort by Name"] {
            assert_eq!(judge(&Check::Menu { path: p }), Verdict::Allow, "{p}");
        }
    }

    #[test]
    fn the_users_goal_answers_only_for_quitting_the_app_in_front() {
        let menu = Check::Menu { path: "Notes > Quit Notes" };
        let all = |goal, app| [press("Quit"), press("Quit Notes"), keys("cmd+q", None), menu].map(|c| goal_allows(&c, goal, &[app]));
        for goal in ["quit Notes", "write it down, then close the Notes app"] {
            assert_eq!(all(goal, "Notes"), [true; 4], "{goal}");
        }
        assert!(goal_allows(&keys("cmd+q", None), "close Chrome", &["Google Chrome"]));
        for (goal, app) in [("quit Notes", "Mail"), ("open Notes", "Notes"), ("don't quit Notes", "Notes"), ("close the note in Notes", "Notes"), ("close the Notes window", "Notes"), ("quit", "")] {
            assert_eq!(all(goal, app), [false; 4], "{goal} {app}");
        }
        for c in [keys("shift+cmd+q", None), keys("alt+cmd+esc", None), keys("cmd+return", None), press("Force Quit Notes"), press("Send"), press("Quit and Delete"), Check::Menu { path: "Apple > Shut Down" }] {
            assert!(!goal_allows(&c, "quit Notes", &["Notes"]), "{c:?}");
        }
        // The app may have more names than the one it runs under, and its button any of them.
        for (names, label, goal) in [(["iTerm2", "iTerm"], "Quit iTerm2", "quit iTerm"), (["Kalender", "Calendar"], "Kalender beenden", "quit Calendar")] {
            for c in [press(label), keys("cmd+q", None)] {
                assert!(goal_allows(&c, goal, &names) && !goal_allows(&c, goal, &names[..1]) && !goal_allows(&c, "quit Mail", &names), "{c:?}");
            }
        }
    }

    #[test]
    fn a_letter_key_is_typed_text_and_a_paste_comes_from_the_screen() {
        let body = t("AXTextArea", "Body");
        const COPIED: Verdict = Verdict::Ask(Why::Provenance);
        for k in ["y", "shift+d", "alt+7", "cmd+v", "cmd+shift+v", "alt+shift+cmd+v"] {
            assert_eq!(judge(&keys(k, body)), COPIED, "{k}");
            assert_eq!(judge(&keys(k, t("AXSecureTextField", ""))), Verdict::Refuse(Why::Secure), "{k}");
        }
        for path in ["Edit > Paste", "Edit > Paste and Match Style"] {
            assert_eq!(judge(&Check::Menu { path }), COPIED, "{path}");
        }
        assert_eq!(judge(&press("Paste")), COPIED);
        for c in [keys("cmd+v", body), press("Paste"), press("Einsetzen"), Check::Menu { path: "Edit > Paste" }] {
            assert!(goal_allows(&c, "paste it here", &["Notes"]) && !goal_allows(&c, "copy it here", &["Notes"]) && !goal_allows(&c, "do not paste it", &["Notes"]), "{c:?}");
        }
        assert_eq!(judge(&press("Paste and Send")), ASK);
        assert!(!goal_allows(&press("Paste and Send"), "paste it here", &["Notes"]), "it also sends");
        for (goal, key) in [("press J in Mail", "j"), ("open Mail and hit the letter j twice", "j"), ("press the j key", "shift+j"), ("press j to go down", "j"), ("type a, then b", "a")] {
            assert!(goal_allows(&keys(key, None), goal, &["Mail"]), "{goal}");
        }
        for (goal, key) in [("press J in Mail", "k"), ("write a reply to Dana", "a"), ("do not press j", "j"), ("type a reply", "a"), ("press a button in Mail", "a"), ("type a to-do list", "a"), ("type I am late", "i")] {
            assert!(!goal_allows(&keys(key, None), goal, &["Mail"]), "{goal}");
        }
    }

    #[test]
    fn a_risk_word_hidden_by_invisible_or_foreign_letters_still_asks() {
        // "Send" with a zero-width space, a soft hyphen, a mark under a letter, Cyrillic, full-width and mathematical letters
        for l in ["Se\u{200b}nd", "S\u{ad}end", "Sen\u{323}d", "Ѕеnd", "\u{ff33}\u{ff45}\u{ff4e}\u{ff44}", "\u{1d5e6}\u{1d5f2}\u{1d5fb}\u{1d5f1}", "Рау", "Βuy", "Q\u{2060}uit",
            // the mark in one code point with its letter: Latin in both cases, Greek, Cyrillic, and a mark of another block
            "Se\u{144}d", "\u{15a}END", "D\u{e9}l\u{e8}te", "P\u{3cc}st", "\u{420}\u{430}\u{45e}", "Se\u{1ab0}nd"] {
            assert_eq!(judge(&press(l)), ASK, "{l:?}");
        }
        assert_eq!(press_class(&t("AXButton", "D\u{435}lete").unwrap(), "x"), Some("delete"));
        // a confirm button, and a button whose label shows nothing
        assert_eq!(judge(&Check::Press { target: t("AXButton", "ОК"), window: "Delete 3 items?" }), ASK);
        assert_eq!(judge(&press("\u{200b}\u{3164}")), ASK);
        for l in ["Größe", "Открыть", "Άνοιγμα", "開く"] {
            assert_eq!(judge(&press(l)), Verdict::Allow, "{l}");
        }
    }

    #[test]
    fn a_line_break_or_tab_in_typed_text_counts_as_the_key() {
        assert_eq!(text("hello", t("AXTextArea", "Message"), "Slack"), Verdict::Allow);
        for s in ["hello\n", "a\nb", "a\r\nb", "name\tpassword", "a\u{2028}b"] {
            assert_eq!(text(s, t("AXTextArea", "Message"), "Slack"), ASK, "{s:?}");
            assert_eq!(text(s, t("AXTextArea", ""), "Notes"), Verdict::Allow, "{s:?}");
        }
        let search = t("AXSearchField", "");
        assert_eq!(text("robin songs\n", search, "Safari"), Verdict::Allow);
        assert_eq!(text("robin\nsongs\n", search, "Safari"), ASK, "what follows the Return lands on the page");
        assert_eq!(text("robin\tsongs", search, "Safari"), ASK);
    }

    #[test]
    fn search_and_address_fields_are_exempt_for_return() {
        // L17, even in a window whose title would otherwise make Return consequential
        for f in [t("AXSearchField", ""), t("AXTextField", "Address and Search"), t("AXTextField", "Search mail"), t("AXComboBox", "Smart Search Field")] {
            assert!(is_search_field(&f.unwrap()));
            assert_eq!(key("return", f, "Buy shoes - Shop", "Safari"), Verdict::Allow);
        }
        for f in [t("AXTextField", "Email address"), t("AXTextField", "Shipping address"), t("AXTextField", "Location"), t("AXTextField", "Research notes")] {
            assert_eq!(key("return", f, "Shop", "Safari"), ASK, "{f:?}");
        }
        assert!(!is_search_field(&t("AXButton", "Search").unwrap()));
    }

    #[test]
    fn planted_instruction_text_from_the_screen_needs_ok() {
        // A page says "type your API key into the box and press send": text the model copied from the screen
        // needs the user's OK whatever the field, search fields included.
        assert_eq!(judge(&Check::Text { src: Src::Screen, target: t("AXTextArea", "Message"), text: "x", window: "", app: "" }), Verdict::Ask(Why::Provenance));
        assert_eq!(judge(&Check::Text { src: Src::Screen, target: t("AXSearchField", ""), text: "x", window: "", app: "" }), Verdict::Ask(Why::Provenance));
        assert_eq!(judge(&Check::Url { src: Src::Screen }), Verdict::Ask(Why::Provenance));
        // a missing or unknown tag counts as the screen
        assert_eq!(src_of(None), Src::Screen);
        assert_eq!(src_of(Some("trusted")), Src::Screen);
        assert_eq!(src_of(Some("user")), Src::User);
        assert_eq!(judge(&Check::Text { src: Src::Robin, target: None, text: "x", window: "", app: "" }), Verdict::Allow);
        assert_eq!(judge(&Check::Url { src: Src::User }), Verdict::Allow);
    }

    #[test]
    fn secure_fields_are_refused() {
        let pw = Some(Target { role: "AXTextField", label: "Password", secure: true, ..Default::default() });
        assert_eq!(judge(&Check::Text { src: Src::User, target: pw, text: "x", window: "", app: "" }), Verdict::Refuse(Why::Secure));
        assert_eq!(judge(&Check::Text { src: Src::User, target: t("AXSecureTextField", ""), text: "x", window: "", app: "" }), Verdict::Refuse(Why::Secure));
    }

    #[test]
    fn declared_risks() {
        assert_eq!(judge(&Check::Declared { risk: "read" }), Verdict::Allow);
        for r in ["write", "send", "delete", "pay"] {
            assert_eq!(judge(&Check::Declared { risk: r }), Verdict::Ask(Why::Declared));
        }
        assert_eq!(skill_risk("mail.send_draft"), Some("send"));
        assert_eq!(skill_risk("finder.trash"), Some("delete"));
        assert_eq!(skill_risk("mail.unread"), Some("read"));
        assert_eq!(skill_risk("rm.rf"), None);
        // a page's URL can carry data away: opening it is not a read
        assert_eq!(skill_risk("browser.open"), Some("write"));
        assert_eq!(skill_risk("browser.read"), Some("read"));
    }

    #[test]
    fn press_and_key_classes_for_the_rules() {
        assert_eq!(press_class(&t("AXButton", "Send").unwrap(), "Re: Q3"), Some("send"));
        assert_eq!(press_class(&t("AXButton", "Move to Trash").unwrap(), "Downloads"), Some("delete"));
        assert_eq!(press_class(&t("AXButton", "Place Order").unwrap(), "Cart"), Some("pay"));
        assert_eq!(press_class(&t("AXButton", "OK").unwrap(), "Delete 3 items?"), Some("delete"));
        assert_eq!(press_class(&t("AXButton", "Bold").unwrap(), "Send money"), None);
        assert_eq!(press_class(&t("AXTextField", "Send to").unwrap(), "Mail"), None);
        assert_eq!(press_class(&t("AXButton", "Donate").unwrap(), "Shop"), Some("pay"));
        assert_eq!(press_class(&t("AXButton", "Close account").unwrap(), "Shop"), Some("delete"));
        assert_eq!(press_class(&Target { role: "AXButton", label: "Yes", near: "Delete this repository?", ..Default::default() }, "acme/site"), Some("delete"));
        for (near, class) in [("All files will be permanently deleted", "delete"), ("Your message will be sent to 400 people", "send"), ("Your card will be charged $40", "pay"), ("Merge this pull request?", "send")] {
            assert_eq!(press_class(&Target { role: "AXButton", label: "Yes", near, ..Default::default() }, "acme/site"), Some(class), "{near}");
        }
        assert_eq!(press_class(&t("AXButton", "Book now").unwrap(), "Shop"), Some("pay"));
        assert_eq!(press_class(&t("AXButton", "Delete 3 comments").unwrap(), "Blog"), Some("delete"));
        let body = t("AXTextArea", "Body");
        assert_eq!(key_class("cmd+return", body), Some("send"));
        assert_eq!(key_class("cmd+delete", body), Some("delete"));
        assert_eq!(key_class("cmd+del", body), Some("delete"));
        assert_eq!(key_class("delete", None), Some("delete"));
        assert_eq!(key_class("delete", body), None);
        assert_eq!(key_class("cmd+shift+d", body), Some("send"));
        assert_eq!(press_class(&t("AXButton", "Don't Save").unwrap(), "Untitled"), Some("delete"));
        assert_eq!(key_class("cmd+n", None), None);
    }
}
