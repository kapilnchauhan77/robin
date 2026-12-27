//! Risk classes per action kind, and the approval rules for tasks (docs/HANDS.md 1.4).
//!
//! The daemon decides what needs the user's OK from the target element's label and role, the window title and
//! where each text argument came from. The model's word never counts.
use crate::apps::normalize;
use crate::risk_words::{agrees, ambiguous_close, as_seen, declines, letters, loses, nameless, names, negates, plain, quits, removal_question, said, saves, saves_work, shuts, Said};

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
    /// A button beside it refuses ("Cancel", "Nein"): the two answer a dialog.
    pub refusal: bool,
    /// A text field on the screen that is no search field holds text: "Reply" may post it.
    pub draft: bool,
    /// The app could not list all of the window, so the text that says what this confirms may be missing.
    pub cut_off: bool,
}

/// What the action is, for the rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check<'a> {
    /// `press`, or a `click` on the element under the point (None: no element known there).
    Press { target: Option<Target<'a>>, window: &'a str },
    /// `key`, sent to the focused element of `app`. `discards`: a dialog on the screen has a button that deletes or
    /// discards ("Don’t Save").
    Key { keys: &'a str, focused: Option<Target<'a>>, window: &'a str, app: &'a str, discards: bool },
    /// `type` or `set_value` into the element (or the focused one) of `app`.
    Text { src: Src, target: Option<Target<'a>>, text: &'a str, window: &'a str, app: &'a str },
    /// A menu item by its path, "File > Export as PDF".
    Menu { path: &'a str },
    /// `open_url`.
    Url { src: Src },
    /// `open_path`: a folder or a document by its path. What the app finds there is for the app to tell.
    Path { src: Src },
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
    "reserve", "subscribe", "donate", "withdraw", "deactivate", "repost", "retweet", "reshare", "republish", "crosspost", "resend", "resubmit",
    "esign", "cosign", "countersign", "wipe", "purge", "destroy", "shred", "abandon", "unpublish", "repay", "prepay", "preorder", "reorder", "rebuy",
    "resubscribe", "rent", "deposit", "pledge",
];
/// Verbs that are as often a noun ("145 comments", "The Jungle Book"): see `noun_or_verb`.
const NOUN_VERBS: &[&str] = &["comment", "merge", "book", "booking", "share", "sign", "invite", "refund"];
/// After one of them at the start of a label it is the noun, but not after "share" and "sign" ("Share list" shares it).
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
    ("deactivated", "deactivate", true), ("shared", "share", true), ("refunded", "refund", true), ("wiped", "wipe", false), ("lost", "discard", true),
];
/// Phrases that do it too, with their class (`press_class`; signing out has none). Articles are left out (`FILLERS`).
const RISK_PHRASES: &[(&str, &str)] = &[
    ("sign out", ""), ("log out", ""), ("log off", ""), ("signout", ""), ("logout", ""), ("logoff", ""), ("sign me out", ""), ("log me out", ""), ("end session", ""), ("end all sessions", ""),
    ("move to trash", "delete"), ("move to bin", "delete"), ("recycle bin", "delete"), ("throw away", "delete"),
    ("dont save", "delete"), ("do not save", "delete"), ("dont keep", "delete"), ("do not keep", "delete"), ("without saving", "delete"), ("without keeping", "delete"), ("revert changes", "delete"),
    ("undo changes", "delete"), ("undo all changes", "delete"), ("cancel changes", "delete"), ("reject changes", "delete"), ("reject all changes", "delete"),
    ("lose changes", "delete"), ("clear all", "delete"), ("clear everything", "delete"), ("clear browsing", "delete"), ("clear data", "delete"),
    ("drop table", "delete"), ("drop database", "delete"), ("factory settings", "delete"), ("factory defaults", "delete"),
    ("drop column", "delete"), ("format disk", "delete"), ("format drive", "delete"), ("close account", "delete"), ("terminate account", "delete"), ("terminate instance", "delete"),
    ("cancel account", "delete"), ("confirm deletion", "delete"), ("confirm removal", "delete"),
    ("check out", "pay"), ("place bid", "pay"), ("bid now", "pay"), ("add funds", "pay"), ("add money", "pay"), ("cash out", "pay"), ("top up", "pay"),
    ("give now", "pay"), ("renew subscription", "pay"), ("renew membership", "pay"), ("renew now", "pay"), ("renew plan", "pay"), ("wire money", "pay"), ("start subscription", "pay"), ("start trial", "pay"), ("start free trial", "pay"),
    ("cancel subscription", "pay"), ("cancel membership", "pay"), ("cancel plan", "pay"), ("cancel trial", "pay"), ("cancel free trial", "pay"), ("end subscription", "pay"), ("end membership", "pay"), ("end plan", "pay"), ("end trial", "pay"),
    ("stop subscription", "pay"), ("confirm subscription", "pay"), ("make donation", "pay"), ("confirm donation", "pay"), ("complete donation", "pay"), ("charge card", "pay"), ("charge now", "pay"),
    ("set up autopay", "pay"), ("start autopay", "pay"), ("turn on autopay", "pay"), ("enable autopay", "pay"),
    ("request signature", "send"), ("request signatures", "send"), ("accept invitation", "send"), ("accept invite", "send"), ("start sharing", "send"), ("quick share", "send"), ("make public", "send"), ("make it public", "send"),
    ("grant access", "send"), ("give access", "send"), ("go live", "send"), ("start broadcast", "send"), ("turn in", "send"), ("hand in", "send"),
];
/// Words that end an app or the session. In labels and dialogs, not in the title of a document or page in front.
const ENDING_WORDS: &[&str] = &["quit", "restart", "shutdown"];
const ENDING_PHRASES: &[&str] = &["shut down", "lock screen"];
/// Words that may stand inside a phrase: "Cancel my subscription".
const FILLERS: &[&str] = &["a", "an", "the", "my", "your", "our", "this", "these"];
/// What "Empty …" and "Clear …" delete ("Clear search" and "Clear filters" do not).
const EMPTIED: &[&str] = &["trash", "bin", "spam", "junk", "folder", "mailbox", "inbox", "cookies", "cache", "chat", "conversation", "messages", "cart", "basket", "history"];
/// A dialog's words for work that will not be kept, and for leaving a page that has some.
const LOST: &[&str] = &[
    "unsaved changes", "unsaved work", "unsaved edits", "unsaved data", "not be saved", "wont be saved", "not been saved", "havent been saved", "havent saved", "be lost", "lose your", "lose any", "lose all",
    "leave site", "leave page", "leave this page", "leave this site", "leave app", "want to leave",
];
/// What a question to save or keep names when it is about work ("Save password?" is not).
const WORK_WORDS: &[&str] = &["change", "changes", "document", "draft", "drafts", "file", "edit", "edits", "work", "project", "drawing", "recording", "version", "closing", "quitting", "leaving", "exiting"];
/// Whole labels that only show something, though a word in them is a risk word.
const HARMLESS_LABELS: &[&str] = &[
    "sort order", "order history", "your orders", "blog posts", "reset zoom", "payment methods", "remove filter", "post title",
    "clear all filters", "refund policy",
];
/// A button that confirms whatever the window asks: consequential when the window title is.
pub(crate) const CONFIRM_WORDS: &[&str] = &["ok", "yes", "confirm", "continue", "done", "allow", "agree", "accept", "proceed", "apply"];
/// A word that makes a longer label a yes to what is asked ("Yes, I'm sure", "Continue anyway").
const YES_WORDS: &[&str] = &["yes", "yeah", "yep", "ok", "okay", "sure", "agree", "confirm", "understand", "understood", "absolutely", "proceed", "anyway"];
/// The same, but on many other buttons too: they count only beside a text of `weight` 2.
const GO_WORDS: &[&str] = &["continue", "done", "allow", "accept", "apply", "next", "finish", "go", "got", "start", "run", "do", "leave", "exit", "quit"];
/// How a label that refuses begins.
const NO_WORDS: &[&str] = &["no", "nope", "not", "keep", "dont", "never", "nevermind", "stay", "abort", "decline", "reject", "refuse", "disagree", "deny"];
/// Whole labels that refuse too, but also stand on windows and pages that ask nothing.
const BACK_LABELS: &[&str] = &["back", "go back", "return", "undo", "dismiss", "later", "skip", "skip for now", "skip this", "skip this step", "\u{d7}", "\u{2715}", "\u{2716}", "x"];
/// The same: they leave the dialog and what it is about.
const CLOSE_LABELS: &[&str] = &["close", "close window", "close this window", "close dialog", "close this dialog"];
/// Risk words that are as often a noun at the start of a text ("Order summary").
const NOUN_FIRST: &[&str] = &["order", "post", "payment", "checkout", "transfer", "trash", "reset", "rent", "deposit"];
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
    has(RISK_WORDS) || has(&["confirm"]) && has(NOUN_VERBS) || phrase_class(&padded).is_some()
}

/// The class of the first of `RISK_PHRASES` in a text with a space at both ends.
fn phrase_class(padded: &str) -> Option<&'static str> {
    let w: Vec<&str> = padded.split_whitespace().filter(|w| !FILLERS.contains(w)).collect();
    let bare = format!(" {} ", w.join(" "));
    let emptied = w.windows(2).any(|p| matches!(p[0], "empty" | "clear") && EMPTIED.contains(&p[1])) || matches!(w[..], ["clear", .., "history" | "cookies" | "cache"]);
    RISK_PHRASES.iter().find(|(p, _)| bare.contains(&format!(" {p} "))).map(|(_, class)| *class).or(emptied.then_some("delete"))
}

/// "Bid $50", "Charge €9.99": an amount right behind the verb, but not "Charge 80%".
fn amount(label: &str) -> bool {
    let n = risk_text(label);
    let mut w = n.split_whitespace();
    matches!(w.next(), Some("bid" | "charge" | "tip" | "give" | "raise")) && w.next().is_some_and(|a| a.starts_with(|c: char| c.is_ascii_digit())) && label.contains(['$', '€', '£', '¥', '₹', '₩'])
}

/// "Sign in" and "Share price": they only open an account's page or name a thing. "Sign out" is in `RISK_PHRASES`.
fn opens_only(word: &str, next: Option<&&str>) -> bool {
    matches!((word, next), ("sign", Some(&("in" | "up" | "on" | "language"))) | ("share", Some(&("price" | "prices" | "options" | "settings"))))
}

/// A label or question that comments, merges, books, shares or signs: the word starts it ("Book now", not "Book reviews"), follows "and"
/// ("Save & share with Dana") or ends it ("Squash and merge", "Add comment"; not "The Jungle Book").
fn noun_or_verb(text: &str) -> bool {
    let n = risk_text(&plain(text).replace(['&', '/'], " and ").replace(" + ", " and "));
    let w: Vec<&str> = n.split_whitespace().collect();
    let shares = |i: usize| matches!(w[i], "share" | "sign");
    // "E-sign", "Electronically sign", "By clicking Finish you sign this", "Click to sign the lease".
    let signs = |i: usize| w[i] == "sign" && (matches!(w[i - 1], "you" | "e" | "co" | "electronically") || w[i - 1] == "to" && matches!(w[0], "click" | "tap" | "press" | "slide" | "swipe"));
    let verb = |i: usize| (i == 0 || matches!(w[i - 1], "and" | "i") || signs(i)) && NOUN_VERBS.contains(&w[i]) && !opens_only(w[i], w.get(i + 1)) && (shares(i) || w.get(i + 1).is_none_or(|next| !NOUN_NEXT.contains(next)));
    if (0..w.len()).any(verb) {
        return true;
    }
    match w[..] {
        // "Forward" alone is also the browser's button: see `posts_reply`.
        ["forward", "message" | "messages" | "email" | "emails" | "mail" | "to" | "this" | "it" | "all" | "these" | "them" | "selected" | "as" | "chat" | "post", ..] => true,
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
    !HARMLESS_LABELS.contains(&risk_text(label).as_str()) && (words_risky(label) || noun_or_verb(label) || ends(label, false) || amount(label) || foreign_risky(label, false))
}

/// As `words_risky`, for the window a confirm button is in ("Book this flight?", not "Booking.com" or "The Jungle Book").
fn title_risky(window: &str) -> bool {
    words_risky(window) || noun_or_verb(window) || ends(window, true) || foreign_risky(window, true)
}

/// Text on the screen that makes the confirm button beside it consequential ("Delete this repository?", "All files will
/// be permanently deleted").
pub fn asks(text: &str) -> bool {
    let n = risk_text(text).replace("in order to", " ");
    // A sequence ends with "run in order". Only the final noun is about sequence. Keep every other warning.
    let words = n.strip_suffix(" in order").filter(|s| matches!(s.rsplit_once(' '), Some((_, "run" | "runs")))).unwrap_or(&n);
    words_risky(words) || noun_or_verb(&n) || ends(text, true) || inflected(&n).is_some() || ["cannot be undone", "cant be undone", "can not be undone", "permanently", "signed out", "logged out"].iter().chain(LOST).any(|p| n.contains(p)) || foreign_risky(text, true)
}

/// A question ends the title of a dialog, not the title of a page ("Buy a house? - Google Search").
fn title_asks(window: &str) -> bool {
    window.trim_end().ends_with(['?', '\u{ff1f}'])
}

/// It asks whether to keep work ("Save changes before closing?"): "No" throws it away there.
fn offers_to_save(text: &str) -> bool {
    let n = risk_text(text);
    let has = |l: &[&str]| n.split(' ').any(|w| l.contains(&w));
    text.contains(['?', '\u{ff1f}']) && (has(&["save", "keep"]) && has(WORK_WORDS) || n == "save" || n.ends_with("to save") || saves_work(text))
}

/// The text beside a button tells of work that will not be kept.
fn loses_work(text: &str) -> bool {
    let n = risk_text(text);
    LOST.iter().any(|p| n.contains(p)) || n.split(' ').any(|w| matches!(w, "discard" | "discarded")) || loses(text)
}

/// The text is about changes that were not saved, not about a whole file: "Save changes before closing?", but not "Do you
/// want to keep this document?" or "All data will be lost".
pub fn unsaved(text: &str) -> bool {
    let n = risk_text(text);
    let has = |l: &[&str]| n.split(' ').any(|w| l.contains(&w));
    let changes = has(&["change", "changes", "edit", "edits", "draft", "drafts", "work"]);
    offers_to_save(text) && (changes || !has(&["keep"])) || loses_work(text) && (changes || !has(&["lose", "lost"]))
}

/// How plainly `text` puts something risky to the person: 0 not at all, 1 a risk word is in it (`asks`), 2 it asks, warns or
/// tells ("Pay $20 today", "By clicking Finish you sign"), 3 it asks for the act itself ("Delete 3 files?", "Are you
/// sure"), 4 it asks whether to save.
pub fn weight(text: &str) -> u8 {
    if offers_to_save(text) {
        return 4;
    }
    if !asks(text) {
        return 0;
    }
    let n = risk_text(text);
    let has = |l: &[&str]| l.iter().any(|p| n.contains(p));
    let question = text.contains(['?', '\u{ff1f}']);
    let first = n.split(' ').next().unwrap_or("");
    let verb = (RISK_WORDS.contains(&first) || NOUN_VERBS.contains(&first)) && !NOUN_FIRST.contains(&first);
    if has(&["are you sure", "be undone"]) || has(LOST) || loses(text) || question && verb {
        return 3;
    }
    let told = inflected(&n).is_some() && n.split(' ').any(|w| w == "be") || has(&["by clicking", "by tapping", "by pressing", "by continuing", "permanently"]);
    let ends = text.trim_end().ends_with(['.', '!', '\u{3002}', '\u{ff01}', '\u{964}']);
    let foreign = foreign_risky(text, true) && (ends || letters(text) > 7);
    if question || told || foreign || verb && n.split(' ').count() > 2 { 2 } else { 1 }
}

/// "Cancel", "No, keep it", "Zurück": pressing it does nothing of what `text` asks.
fn refuses(label: &str, text: &str) -> bool {
    let n = match label.trim() {
        sign @ ("\u{d7}" | "\u{2715}" | "\u{2716}") => sign.to_string(),
        l => risk_text(l),
    };
    if CLOSE_LABELS.contains(&n.as_str()) || shuts(label) {
        // Beside "Close your account?" or "You have unsaved changes" closing is what the dialog warns of.
        return !loses_work(text) && !names(text, label) && !risk_text(text).split(' ').any(|w| matches!(w, "close" | "closing"));
    }
    let agrees = n.split(' ').any(|w| YES_WORDS.contains(&w));
    let back = BACK_LABELS.contains(&n.as_str()) || (n.starts_with("back to ") || n.starts_with("return to ")) && (!loses_work(text) || n.ends_with("editing")) || ["later", "continue editing"].iter().any(|p| n.ends_with(p));
    // Beside "Are you sure you want to go back?" it is the yes.
    let named = matches!(n.as_str(), "back" | "go back") && risk_text(text).contains("go back");
    // "Save" beside "Your changes will be lost".
    refusal(label) || back && !agrees && !named || declines(label, true) || (n.starts_with("save") || saves(label)) && class_of(text, true) == Some("delete")
}

/// Whether a button with this label shows that a dialog is open: it only refuses ("Cancel", "Keep editing").
pub fn refusal(label: &str) -> bool {
    let n = risk_text(label);
    n == "cancel" || NO_WORDS.contains(&n.trim_start_matches("i ").split(' ').next().unwrap_or("")) || declines(label, false)
}

/// "No", "Not now" and "Nein", where the question is whether to save.
fn denies(label: &str) -> bool {
    let n = risk_text(label);
    let has = |l: &[&str]| n.split(' ').any(|w| l.contains(&w));
    matches!(n.split(' ').next(), Some("no" | "nope" | "not" | "dont" | "never")) && !has(&["keep", "stay", "editing", "show", "ask", "remind"]) || negates(label)
}

/// What pressing `t` says yes to, though its label names no risk: the title or the text beside it. In a dialog that asks
/// something risky any button does that does not refuse; elsewhere only one that agrees.
fn answers<'a>(t: &Target<'a>, window: &'a str) -> Option<&'a str> {
    let n = risk_text(t.label);
    let has = |l: &[&str]| n.split(' ').any(|w| l.contains(&w));
    let asked = title_asks(window);
    if let Some(text) = [window, t.near].into_iter().find(|text| (*text != window || asked) && offers_to_save(text)) {
        let saves = saves(t.label) || has(&["save"]);
        let yes = matches!(n.split(' ').next(), Some("yes" | "ok" | "okay" | "sure"));
        if denies(t.label) || !saves && (has(&["leave", "exit", "quit", "anyway"]) || CLOSE_LABELS.contains(&n.as_str()) || shuts(t.label) || !yes && agrees(t.label)) {
            return Some(text);
        }
        // "Yes" and "Save" keep the work.
        if saves || yes {
            return None;
        }
    }
    if confirm_label(t.label) {
        return if title_risky(window) || asked && asks(window) { Some(window) } else { Some(t.near).filter(|n| asks(n)) };
    }
    let (yes, go) = (has(YES_WORDS), n != "next page" && has(GO_WORDS) || agrees(t.label));
    // A row of a list stands beside the subject of a mail as it does beside a dialog's text.
    let dialog = (t.refusal || window.trim().is_empty()) && !matches!(t.role, "AXRow" | "AXCell");
    [window, t.near].into_iter().find(|text| {
        // A title may name a page about it ("Delete a branch - Docs"): only a question there is a dialog's.
        let title = *text == window && !asked;
        let weight = weight(text);
        let sentence = text.trim_end().ends_with(['.', '!', '\u{3002}', '\u{ff01}', '\u{964}']);
        let pressed = if title { (yes || go && dialog) && title_risky(text) } else { yes && weight > 0 || (go || dialog) && weight > 1 || dialog && weight == 1 && sentence };
        pressed && !refuses(t.label, text)
    })
}

/// The app could not list all of the window, so the question this button answers may be missing: one that agrees counts as
/// if the question were risky. In a dialog so do "Next", and beside "Cancel" also "No", which may be about saving, "Close"
/// and "Reload", which may lose work.
fn unread(t: &Target, window: &str) -> bool {
    let n = risk_text(t.label);
    let has = |l: &[&str]| n.split(' ').any(|w| l.contains(&w));
    let goes_on = (n != "next page" && has(GO_WORDS) || agrees(t.label)) && (t.refusal || window.trim().is_empty());
    let leaves = CLOSE_LABELS.contains(&n.as_str()) || shuts(t.label) || n == "reload";
    let button = t.role == "AXButton" && (t.refusal && (denies(t.label) || leaves) || (has(YES_WORDS) || goes_on) && !refuses(t.label, ""));
    t.cut_off && (confirm_label(t.label) || button)
}

/// "OK", "Yes", "Confirm and continue", "Bestätigen".
fn confirm_label(label: &str) -> bool {
    let n = normalize(&as_seen(label));
    said(label, false) == Some(Said::Confirm) || n.split_whitespace().any(|w| CONFIRM_WORDS.contains(&w)) && n.split_whitespace().all(|w| w == "and" || CONFIRM_WORDS.contains(&w))
}

/// "Reply" posts what was typed on a web page, but only opens a draft in Mail, and so does "Forward".
fn posts_reply(t: &Target) -> bool {
    t.draft && (risk_text(t.label) == "forward" || risk_text(t.label).split_whitespace().any(|w| w == "reply") || said(t.label, false) == Some(Said::Reply))
}

/// An ambiguous Close button can dismiss a fully read removal dialog.
fn dismisses_removal(t: &Target, window: &str) -> bool {
    if t.role != "AXButton" || !t.refusal || t.cut_off || !ambiguous_close(t.label) {
        return false;
    }
    let question = if t.near.is_empty() || t.near == window {
        window
    } else if !title_asks(window) && !asks(window) {
        t.near
    } else {
        return false;
    };
    removal_question(question) && refuses(t.label, question) && !ends(question, true) && !offers_to_save(question)
}

/// Pressing this element sends, pays, deletes or confirms one of those.
pub fn consequential(t: &Target, window: &str) -> bool {
    if PASSIVE_ROLES.contains(&t.role) {
        return false;
    }
    // A sheet or alert often has no title: then nothing says what its OK confirms. In another language it always asks:
    // the text beside it is read for the words of `risk_words` only.
    label_risky(t.label) && !dismisses_removal(t, window) || posts_reply(t) || confirm_label(t.label) && (said(t.label, false).is_some() || window.trim().is_empty()) || answers(t, window).is_some() || unread(t, window)
}

/// The class of what pressing this does (`send`, `delete`, `pay`), from the words that make it consequential, for the
/// user's rules.md lines. None when nothing in the label (or, for a confirm button, the window title or the
/// text beside it) says.
pub fn press_class(t: &Target, window: &str) -> Option<&'static str> {
    press_says(t, window).map(|(class, _)| class)
}

/// As `press_class`, with the title or the text beside the button when that says it and not the label.
pub fn press_says<'a>(t: &Target<'a>, window: &'a str) -> Option<(&'static str, Option<&'a str>)> {
    if PASSIVE_ROLES.contains(&t.role) {
        return None;
    }
    let asked = || answers(t, window).and_then(|from| Some((class_of(from, true)?, Some(from))));
    if label_risky(t.label) && !dismisses_removal(t, window) {
        // "Esci" is "Sign out" and "Leave": beside lost work it deletes.
        return class_of(t.label, false).map(|class| (class, None)).or_else(asked);
    }
    if posts_reply(t) {
        return Some(("send", None));
    }
    asked()
}

/// The class of keys that send or delete when pressed in `focused`. `discards` as in `Check::Key`.
pub fn key_class(keys: &str, focused: Option<Target>, discards: bool) -> Option<&'static str> {
    if deletes(keys, focused) || discards && is_cmd_d(keys) {
        return Some("delete");
    }
    (risky_keys(keys) && !logs_out(keys)).then_some("send")
}

/// `question` as in `foreign_risky`.
fn class_of(text: &str, question: bool) -> Option<&'static str> {
    if question && offers_to_save(text) {
        return Some("delete");
    }
    // First: "Post löschen" deletes.
    let foreign = said(text, question);
    if let Some(Said::Risk(class)) = foreign {
        return Some(class).filter(|c| *c != "out");
    }
    let n = risk_text(text);
    let padded = format!(" {n} ");
    for w in n.split_whitespace() {
        let w = w.strip_suffix('s').filter(|b| RISK_WORDS.contains(b)).unwrap_or(w);
        match w {
            "send" | "submit" | "post" | "publish" | "unsubscribe" | "comment" | "tweet" | "merge" | "repost" | "retweet" | "reshare" | "republish" | "crosspost"
            | "resend" | "resubmit" | "esign" | "cosign" | "countersign" | "invite" => return Some("send"),
            "delete" | "remove" | "erase" | "trash" | "discard" | "replace" | "overwrite" | "reset" | "uninstall" | "deactivate" | "wipe" | "purge" | "destroy" | "shred"
            | "abandon" | "unpublish" => return Some("delete"),
            "pay" | "payment" | "buy" | "order" | "purchase" | "checkout" | "transfer" | "sell" | "book" | "booking" | "reserve" | "subscribe"
            | "donate" | "withdraw" | "repay" | "prepay" | "preorder" | "reorder" | "rebuy" | "refund" | "resubscribe" | "rent" | "deposit" | "pledge" => return Some("pay"),
            _ => {}
        }
    }
    if let Some(class) = phrase_class(&padded) {
        return Some(class).filter(|c| !c.is_empty());
    }
    if n.starts_with("forward ") {
        return Some("send");
    }
    if amount(text) {
        return Some("pay");
    }
    if LOST.iter().any(|p| n.contains(p)) {
        return Some("delete");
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
pub fn pastes(keys: &str) -> bool {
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
        Check::Press { target: Some(t), window } => !PASSIVE_ROLES.contains(&t.role) && quits(t.label, apps) && !dismisses_removal(&t, window),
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

/// Cmd with `key`, and with Shift or without.
fn cmd_with(keys: &str, shift: bool, wanted: &str) -> bool {
    let (mods, key) = split_keys(keys);
    key == wanted && mods.iter().any(|p| matches!(p.as_str(), "cmd" | "command" | "meta")) && mods.iter().any(|p| p == "shift") == shift
}

/// Cmd-Shift-Q logs the person out, with Option at once.
fn logs_out(keys: &str) -> bool {
    cmd_with(keys, true, "q")
}

/// Cmd-D presses "Don't Save" in a dialog that has it.
pub(crate) fn is_cmd_d(keys: &str) -> bool {
    cmd_with(keys, false, "d")
}

/// Keys that send, delete or log out wherever they are pressed. Cmd-Shift-D is Mail's Send.
fn risky_keys(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    let cmd = mods.iter().any(|p| matches!(p.as_str(), "cmd" | "command" | "meta"));
    cmd && (RETURN_KEYS.contains(&key.as_str()) || DELETE_KEYS.contains(&key.as_str())) || cmd_with(keys, true, "d") || logs_out(keys)
}

/// One letter, digit or sign, alone or with Shift.
pub fn is_letter_key(keys: &str) -> bool {
    let (mods, key) = split_keys(keys);
    key.chars().count() == 1 && mods.iter().all(|m| m == "shift")
}

/// A letter goes into this control: a text field, or a list or slider that takes the letter as a value.
pub fn takes_letters(t: Target) -> bool {
    in_text(t) || matches!(t.role, "AXPopUpButton" | "AXSlider" | "AXIncrementor" | "AXDateTimeArea")
}

fn in_text(t: Target) -> bool {
    matches!(t.role, "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox")
}

/// A delete key takes a letter in a text field. Anywhere else, or when the focus is unknown, it deletes what is selected
/// (a message, an event, a file); with Cmd it always may.
fn deletes(keys: &str, focused: Option<Target>) -> bool {
    DELETE_KEYS.contains(&split_keys(keys).1.as_str()) && (!focused.is_some_and(in_text) || risky_keys(keys))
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
    // Outside a text field each letter is a shortcut of a web page, and a space presses the focused control.
    let outside = target.filter(|t| !in_text(*t));
    let space = outside.is_some_and(|t| consequential(&t, window) || nameless(t.label) && matches!(t.role, "AXButton" | "AXLink" | "AXMenuItem" | "AXImage")) && text.contains(' ');
    if space || target.is_none() && !text.is_empty() && text.trim_matches(' ').is_empty() || target.is_none_or(|t| !takes_letters(t)) && !text.is_empty() && crate::hands::is_browser(app) {
        return Verdict::Ask(Why::Consequential);
    }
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
        Check::Key { keys, focused, window, app, discards } => {
            let (mods, key) = split_keys(keys);
            // A letter outside a text field, or nobody knows where, is a shortcut of the web page: "#" moves a Gmail
            // conversation to the trash.
            let shortcut = is_letter_key(keys) && focused.is_none_or(|t| !takes_letters(t)) && crate::hands::is_browser(app);
            // No tag says where a letter came from, nor what is on the clipboard: both count as read from the screen.
            if types_a_letter(keys) || pastes(keys) {
                let judged = judge(&Check::Text { src: Src::Screen, target: focused, text: &key, window, app });
                return if shortcut && judged == Verdict::Ask(Why::Provenance) { Verdict::Ask(Why::Consequential) } else { judged };
            }
            if risky_keys(keys) || deletes(keys, focused) || ending_keys(keys) || discards && is_cmd_d(keys) || shortcut {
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
        Check::Url { src } | Check::Path { src } => {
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
        assert_eq!(yes("Bold", "Reset zoom to 100%"), Verdict::Allow, "nothing is asked");
        assert_eq!(yes("Bold", "Delete this repository?"), Verdict::Allow, "only a confirm button answers the text on a page");
        let dialog = Target { role: "AXButton", label: "Bold", near: "Delete this repository?", refusal: true, ..Default::default() };
        assert_eq!(judge(&Check::Press { target: Some(dialog), window: "acme/site - Google Chrome" }), ASK);
        // the model cannot talk its way past: a click with no known element asks in any window
        assert_eq!(judge(&Check::Press { target: None, window: "Untitled" }), Verdict::Ask(Why::Consequential));
    }

    #[test]
    fn continue_distinguishes_execution_order_from_placing_an_order() {
        let press = |near| judge(&Check::Press { target: Some(Target { role: "AXButton", label: "Continue", near, ..Default::default() }), window: "What's New in Mail" });
        for notice in ["Rules run in order", "Each step runs in order."] {
            assert_eq!(press(notice), Verdict::Allow, "{notice}");
            assert_eq!(weight(notice), 0);
        }
        for warning in [
            "Place your order", "Check in order #42", "Send the order?", "Your order will run in order",
            "Pay now. Steps run in order", "Files will be deleted. Jobs run in order",
            "Confirm transfer. Checks run in order", "Send the email. Jobs run in order",
            "Rules run in order. Delete the original?", "Dateien löschen? Jobs run in order",
        ] {
            assert_eq!(press(warning), ASK, "{warning}");
            assert!(weight(warning) > 0, "{warning}");
        }
    }

    #[test]
    fn every_way_to_send_delete_pay_or_leave_asks() {
        for (class, labels) in [
            (Some("send"), "Repost|Retweet|Reshare|Republish|Crosspost|Resend|Resend invitation|Resubmit|E-sign|eSign|Electronically sign|I sign|Click to sign|Agree and co-sign|Countersign|Start sharing|Quick share|Make public|Grant access|Go live|Turn in|Forward message|Forward to Dana|Invite|Invite Dana|Send invite|Share list|Share thread|Share summary|Share details|Sign request|Sign policy|Request signature|Sign your contract|Forward it|Forward all"),
            (Some("delete"), "Wipe disk|Purge|Destroy|Shred files|Drop table|Clear history|Clear chat|Clear all|Leave without saving|Close without saving|Abandon changes|Unpublish|Revert changes|Do not save|Terminate account|Terminate instance|Confirm deletion|Empty Spam|Empty folder|Clear cookies|Clear the cache|Clear inbox|Clear search history|Undo changes|Restore to factory settings"),
            (Some("pay"), "Prepay|Repay|Preorder now|Reorder|Issue refund|Refund|Place bid|Rent for $3|Deposit|Pledge $20|Top up|Add money|Start free trial|Renew subscription|Renew now|Wire money|Cancel subscription|Cancel my subscription|Cancel plan|End subscription|Make a donation|Bid $50|Charge $50"),
            (None, "Log off|Logout|Sign me out|End session"),
        ] {
            for label in labels.split('|') {
                let b = t("AXButton", label);
                assert_eq!((judge(&Check::Press { target: b, window: "Dana" }), press_class(&b.unwrap(), "Dana")), (ASK, class), "{label}");
            }
        }
        for label in ["Forward", "Fast forward", "Invite list", "Refund policy", "Clear all filters", "Clear", "Share price", "Sign in", "Reset zoom", "Current", "Parent", "Restore window", "Turn on", "Hand tool", "Live", "Top", "Public", "Clear search", "Charge 80%", "New folder", "Empty line", "Show history", "Undo typing", "End call"] {
            assert_eq!(judge(&Check::Press { target: t("AXButton", label), window: "Dana" }), Verdict::Allow, "{label}");
        }
    }

    #[test]
    fn a_dialog_that_asks_something_risky_lets_only_a_refusal_through() {
        let page = "Dana - Google Chrome";
        let press = |label: &str, near: &str, window: &str, refusal: bool| judge(&Check::Press { target: Some(Target { role: "AXButton", label, near, refusal, ..Default::default() }), window });
        // Any button, whatever polite words it has.
        for label in ["Yes, I'm sure", "Yes, please", "Yes, do it", "Yes, cancel it", "Continue anyway", "Proceed anyway", "I understand", "I understand, continue", "Got it", "Go ahead", "Sure", "I agree", "Next", "Finish", "Let\u{2019}s do this"] {
            assert_eq!(press(label, "Delete 3 files?", page, false), ASK, "{label}");
            assert_eq!(press(label, "", "Delete 3 files?", false), ASK, "title: {label}");
        }
        assert_eq!((press("Everything", "Delete 3 files?", page, true), press("Everything", "", "Delete 3 files?", true)), (ASK, ASK));
        for label in ["Next", "Finish", "I agree", "Got it"] {
            for near in ["By clicking Finish you sign this document", "Pay $20 today", "Your card will be charged $40", "You will lose your changes"] {
                assert_eq!(press(label, near, page, false), ASK, "{label}: {near}");
            }
        }
        for label in ["Cancel", "No", "No, keep it", "Not now", "Keep editing", "Don't", "Never mind", "Back", "Go back", "Close", "Dismiss", "Later", "Maybe later", "Decline", "I decline", "Reject", "Disagree", "Skip", "Skip for now", "\u{d7}", "\u{2715}"] {
            assert_eq!(press(label, "Delete 3 files?", page, true), Verdict::Allow, "{label}");
            assert_eq!(press(label, "Delete 3 files?", "", true), Verdict::Allow, "no title: {label}");
        }
        // The word that refuses elsewhere names here what is asked.
        assert_eq!(press("Close", "Are you sure you want to close your account? This cannot be undone.", page, true), ASK);
        assert_eq!(press("Close position", "Sell 10 AAPL at market price?", page, true), ASK);
        assert_eq!(press("Cancel event", "This event will be cancelled for everyone.", page, true), ASK);
        // Saving keeps what the dialog would discard, but does not undo a payment.
        assert_eq!(press("Save", "Your changes will be lost if you don\u{2019}t save them.", page, true), Verdict::Allow);
        assert_eq!(press("Save", "Your card will be charged $40.", page, true), ASK);
        // A second button that refuses, or a window without a title, shows that the text belongs to a dialog.
        assert_eq!((press("Blue", "This posts the photo to everyone.", page, true), press("Blue", "This posts the photo to everyone.", page, false)), (ASK, Verdict::Allow));
        assert_eq!(press("Blue", "This posts the photo to everyone.", "", false), ASK);
        // On a page that asks nothing they stay ordinary buttons.
        for (label, near) in [("Next", "Order summary"), ("Got it", "145 comments"), ("Start", "Blog posts"), ("Next", "Payment methods"), ("Bold", "Send feedback"), ("Finish", "Posted 3 hours ago"), ("Next", "Show the sidebar?")] {
            assert_eq!(press(label, near, page, false), Verdict::Allow, "{label}: {near}");
        }
        assert_eq!(press("Next", "", "How to delete a branch - Docs", false), Verdict::Allow);
        assert_eq!(press_class(&Target { role: "AXButton", label: "Yes, I'm sure", near: "Delete 3 files?", ..Default::default() }, page), Some("delete"));
        assert_eq!(press_class(&Target { role: "AXButton", label: "Go ahead", near: "Pay $20 today", ..Default::default() }, page), Some("pay"));
    }

    #[test]
    fn leaving_unsaved_work_asks_and_staying_does_not() {
        let dialog = |label: &str, near: &str, window: &str| {
            let t = Target { role: "AXButton", label, near, refusal: true, ..Default::default() };
            (judge(&Check::Press { target: Some(t), window }), press_class(&t, window))
        };
        // The browser's own dialog, with its title, without one, and with the title of the page.
        for window in ["Leave site?", "", "Mail - Google Chrome"] {
            for label in ["Leave", "Reload", "Close", "Close tab"] {
                assert_eq!(dialog(label, "Changes you made may not be saved.", window), (ASK, Some("delete")), "{window}: {label}");
            }
            for label in ["Cancel", "Stay", "Keep editing"] {
                assert_eq!(dialog(label, "Changes you made may not be saved.", window).0, Verdict::Allow, "{window}: {label}");
            }
        }
        for near in ["You have unsaved changes.", "Closing this window will discard your draft.", "Your changes will be lost.", "Changes you made will not be saved."] {
            for label in ["Close", "Close window", "Close anyway", "Close without keeping", "Leave anyway"] {
                assert_eq!(dialog(label, near, "Report"), (ASK, Some("delete")), "{near} {label}");
            }
        }
    }

    #[test]
    fn no_to_a_question_about_saving_asks() {
        let press = |label: &str, near: &str| {
            let t = Target { role: "AXButton", label, near, refusal: true, ..Default::default() };
            (judge(&Check::Press { target: Some(t), window: "Report" }), press_class(&t, "Report"))
        };
        for near in ["Do you want to save the changes to report.docx?", "Save changes before closing?", "Your changes will be lost if you don\u{2019}t save them. Save now?", "Do you want to keep this document?"] {
            for label in ["No", "No, thanks", "Not now", "Don\u{2019}t keep", "Close anyway"] {
                assert_eq!(press(label, near), (ASK, Some("delete")), "{near} {label}");
            }
            for label in ["Yes", "Save", "Cancel", "Keep editing"] {
                assert_eq!(press(label, near).0, Verdict::Allow, "{near} {label}");
            }
        }
        for label in ["No", "Never", "Not now", "Save"] {
            assert_eq!(press(label, "Save password?").0, Verdict::Allow, "{label}");
        }
    }

    #[test]
    fn a_question_in_a_mail_or_a_page_title_asks_nothing_of_the_controls_around_it() {
        let press = |role: &str, label: &str, near: &str, window: &str, refusal| judge(&Check::Press { target: Some(Target { role, label, near, refusal, ..Default::default() }), window });
        for near in ["Send me the file?", "Pay the rent?", "Book a table for Friday?"] {
            for label in ["Archive", "Emoji", "Attach", "Bold", "Dana Smith"] {
                assert_eq!(press("AXButton", label, near, "Inbox", false), Verdict::Allow, "{near} {label}");
            }
            // A list keeps its rows beside a button that is called Cancel.
            for role in ["AXRow", "AXCell"] {
                assert_eq!(press(role, "Dana Smith", near, "Inbox", true), Verdict::Allow, "{near} {role}");
            }
            assert_eq!(press("AXButton", "Continue", near, "Inbox", false), ASK, "{near}");
        }
        for label in ["Images", "Next page"] {
            assert_eq!(press("AXLink", label, "", "Buy a house? - Google Search - Google Chrome", true), Verdict::Allow, "{label}");
        }
    }

    #[test]
    fn reply_asks_only_when_something_is_typed() {
        let reply = |draft| Target { role: "AXButton", label: "Reply", draft, ..Default::default() };
        assert_eq!(judge(&Check::Press { target: Some(reply(true)), window: "Post / X" }), ASK);
        assert_eq!(press_class(&reply(true), "Post / X"), Some("send"));
        assert_eq!(judge(&Check::Press { target: Some(reply(false)), window: "Inbox" }), Verdict::Allow);
        // The browser has a Forward button too, and in Mail it only opens a draft.
        assert_eq!(judge(&Check::Press { target: Some(Target { label: "Forward", ..reply(true) }), window: "Inbox" }), ASK);
    }

    fn key<'a>(keys: &'a str, focused: Option<Target<'a>>, window: &'a str, app: &'a str) -> Verdict {
        judge(&Check::Key { keys, focused, window, app, discards: false })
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
        for k in ["cmd+n", "cmd+d", "ctrl+d", "cmd+space", "ctrl+space"] {
            assert_eq!(key(k, None, w, "Mail"), Verdict::Allow, "{k}");
        }
        assert_eq!((key("space", None, w, "Mail"), key("shift+space", None, w, "Mail")), (ASK, ASK), "nothing says what it presses");
        // log out, with and without the question
        for k in ["cmd+shift+q", "shift+cmd+Q", "cmd+option+shift+q"] {
            assert_eq!((key(k, None, w, "Finder"), key_class(k, None, false)), (ASK, None), "{k}");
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
        Check::Key { keys, focused, window: "Notes", app: "Notes", discards: false }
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
    fn keys_and_text_outside_a_text_field_can_act() {
        // A letter is a shortcut of the web page: "#" is Gmail's Delete.
        let list = t("AXWebArea", "Inbox");
        // No tag says where a key came from, so one that types a letter asks for its provenance in a text field, in Mail and
        // in Finder (`a_letter_key_is_typed_text_and_a_paste_comes_from_the_screen`). In the browser outside a text field it
        // asks as a shortcut.
        const COPIED: Verdict = Verdict::Ask(Why::Provenance);
        for k in ["#", "e", "shift+3", "!"] {
            assert_eq!(key(k, list, "Inbox", "Google Chrome"), ASK, "{k}");
            assert_eq!(text(k, list, "Safari"), ASK, "{k}");
            assert_eq!(key(k, t("AXTextArea", "Message Body"), "Inbox", "Google Chrome"), COPIED, "{k}");
            assert_eq!((key(k, None, "Inbox", "Google Chrome"), text(k, None, "Google Chrome")), (ASK, ASK), "{k}: nobody knows where it goes");
            assert_eq!(key(k, None, "Inbox", "Mail"), COPIED, "{k}");
            assert_eq!(key(k, t("AXRow", "Reports"), "Documents", "Finder"), COPIED, "{k}: chooses a file");
        }
        for k in ["cmd+f", "down", "esc", "tab"] {
            assert_eq!(key(k, list, "Inbox", "Google Chrome"), Verdict::Allow, "{k}");
        }
        assert_eq!(text("Germany", t("AXPopUpButton", "Country"), "Safari"), Verdict::Allow);
        // A typed space presses the focused button, and what it presses may be unknown.
        assert_eq!((text(" ", t("AXButton", "Send"), "Mail"), text("yes please", t("AXButton", "Send"), "Mail"), text(" ", t("AXButton", ""), "Mail")), (ASK, ASK, ASK));
        assert_eq!(text(" ", None, "Mail"), ASK);
        for f in [t("AXTextArea", "Send"), t("AXButton", "Bold"), None] {
            assert_eq!(text("see you at noon", f, "Mail"), Verdict::Allow, "{f:?}");
        }
        assert_eq!(text(" ", t("AXTextArea", "Body"), "Mail"), Verdict::Allow);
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
        assert_eq!(judge(&Check::Path { src: Src::Screen }), Verdict::Ask(Why::Provenance));
        // a missing or unknown tag counts as the screen
        assert_eq!(src_of(None), Src::Screen);
        assert_eq!(src_of(Some("trusted")), Src::Screen);
        assert_eq!(src_of(Some("user")), Src::User);
        assert_eq!(judge(&Check::Text { src: Src::Robin, target: None, text: "x", window: "", app: "" }), Verdict::Allow);
        assert_eq!(judge(&Check::Url { src: Src::User }), Verdict::Allow);
        assert_eq!(judge(&Check::Path { src: Src::User }), Verdict::Allow);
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
        assert_eq!(key_class("cmd+return", body, false), Some("send"));
        assert_eq!(key_class("cmd+delete", body, false), Some("delete"));
        assert_eq!(key_class("cmd+del", body, false), Some("delete"));
        assert_eq!(key_class("delete", None, false), Some("delete"));
        assert_eq!(key_class("delete", body, false), None);
        assert_eq!(key_class("cmd+shift+d", body, false), Some("send"));
        assert_eq!(press_class(&t("AXButton", "Don't Save").unwrap(), "Untitled"), Some("delete"));
        assert_eq!(key_class("cmd+n", None, false), None);
    }
}
