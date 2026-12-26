//! Pointing on the board without a model turn: which shape the words name. "Robin, point at the gateway" answers at
//! once, and while someone explains, the ring follows the shape they are talking about.
use super::graph::Graph;
use crate::apps::normalize;

/// The names on the board, in the case they are written in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Names {
    /// The labels of the shapes, in the order of `Graph::nodes`.
    pub shapes: Vec<String>,
    /// Names that mean no single shape: the group labels and the title.
    pub others: Vec<String>,
}

impl Names {
    pub fn of(g: &Graph) -> Names {
        Names {
            shapes: g.nodes.iter().map(|n| n.label.clone()).collect(),
            others: g.groups.iter().map(|g| g.label.clone()).chain(g.title.clone()).filter(|l| !l.is_empty()).collect(),
        }
    }
}

/// The newest words looked at for the shape being talked about.
const TAIL_WORDS: usize = 10;
/// Everyday words: a label made of them, or one of them in a longer label, does not pull the ring.
const COMMON: &[&str] = &[
    "the", "and", "for", "our", "with", "from", "into", "this", "that", "then", "when", "what", "will", "have", "your", "their",
    "send", "sends", "make", "makes", "take", "takes", "goes", "need", "needs", "check", "checks", "create", "creates", "after",
    "before", "first", "second", "third", "next", "last", "each", "every", "some", "more", "start", "starts", "about", "there",
    "where", "which", "would", "could", "should", "other", "these", "those", "gets", "write", "writes", "read", "reads", "step",
    "fourth", "fifth", "one", "two", "three", "four", "five", "it", "its", "we", "us", "you", "he", "she", "they", "them", "me", "my",
    "in", "on", "at", "to", "of", "by", "as", "is", "be", "do", "so", "no", "or", "if", "up", "out", "off", "a", "an", "back", "end",
    "ends", "call", "calls", "work", "works", "time", "times", "people", "done", "again", "now", "way", "thing", "things", "new", "old",
    "good", "right", "left", "just", "also", "like", "look", "show", "go", "going", "want", "know", "think", "get", "keep", "put", "use",
    "all", "any", "can", "how", "why", "who", "day", "today", "here", "help", "open", "close", "stop", "wait", "over", "under",
];
/// Openings the recogniser wrote for "point at", "point to" and "highlight" in recordings.
const MISHEARD: &[&str] = &[
    "going at", "going to", "coins at", "coins to", "point of", "pointed at", "pointed to", "pointed", "find out", "find", "i like",
];
/// Openings of an order to point at a shape.
const VERBS: &[&str] = &[
    "point to", "point at", "point out", "put a ring around", "draw a ring around", "highlight", "circle", "select",
    "show me where", "show us where", "show where", "show me", "show us", "show", "which one is", "which is", "find", "where is", "where are", "wheres",
];
const LEADS: &[&str] = &["please ", "can you ", "could you ", "would you ", "will you ", "now ", "okay ", "ok ", "so ", "and ", "also "];
const ENDS: &[&str] = &[
    " please", " now", " for me", " for us", " on the board", " on the diagram", " in the diagram", " on the screen", " is", " box",
    " node", " shape", " step",
];

/// "databases" and "database" are the same word here.
fn stem(w: &str) -> &str {
    if w.len() > 3 && !w.ends_with("ss") { w.strip_suffix('s').unwrap_or(w) } else { w }
}

fn is_common(w: &str) -> bool {
    COMMON.iter().any(|c| stem(c) == w)
}

/// The words as they were written, and as they are compared.
fn written(s: &str) -> impl Iterator<Item = (&str, String)> {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| (w, stem(&normalize(w)).to_string())).filter(|(_, w)| !w.is_empty())
}

fn words(s: &str) -> Vec<String> {
    written(s).map(|(_, w)| w).collect()
}

/// A short name that is also an everyday word ("IT", "US"): it counts only when said, and written, in capitals.
fn acronym(label: &str) -> bool {
    label.len() >= 2 && label.chars().all(|c| c.is_uppercase())
}

/// The shape named last in the newest words of `text`: by its whole label, or by a word only its label has.
pub fn talked_about(text: &str, names: &Names) -> Option<usize> {
    let said: Vec<(&str, String)> = written(text).collect();
    let said = &said[said.len().saturating_sub(TAIL_WORDS)..];
    let labels: Vec<Vec<String>> = names.shapes.iter().map(|l| words(l)).collect();
    // (where the name ends, how many words it has): the latest name wins, then the longest.
    let mut best: Option<((usize, usize), usize)> = None;
    let mut see = |at: (usize, usize), i: usize| {
        if best.is_none_or(|(b, _)| at > b) {
            best = Some((at, i));
        }
    };
    for (i, l) in labels.iter().enumerate() {
        if l.is_empty() || labels.iter().filter(|x| *x == l).count() > 1 {
            continue;
        }
        let raw = names.shapes[i].trim();
        let telling = l.iter().any(|w| !is_common(w)) && (l.len() > 1 || l[0].len() >= 2);
        let same = |w: &[(&str, String)]| w.iter().map(|x| &x.1).eq(l) && (telling || acronym(raw) && w[0].0 == raw);
        if let Some(p) = said.windows(l.len()).rposition(same) {
            see((p + l.len(), l.len()), i);
        }
        for w in l.iter().filter(|w| w.len() >= 4 && !is_common(w)) {
            if labels.iter().filter(|x| x.contains(w)).count() == 1 {
                if let Some(p) = said.iter().rposition(|s| s.1 == *w) {
                    see((p + 1, 1), i);
                }
            }
        }
    }
    best.map(|(_, i)| i)
}

/// `name` is a label on the board, or words of one.
pub fn on_board(name: &str, shapes: &[String]) -> bool {
    let name = words(name);
    shapes.iter().map(|l| words(l)).any(|l| name.iter().all(|w| l.contains(w)))
}

/// The one shape `name` can mean, and whether that is its whole label.
fn named(name: &str, names: &Names) -> Option<(usize, bool)> {
    let bare = |s: &str| -> Vec<String> { words(s).into_iter().filter(|w| !matches!(w.as_str(), "the" | "a" | "an" | "our" | "my")).collect() };
    let n = bare(name);
    // "It" is what was just talked about, not a shape called IT.
    if n.iter().all(|w| matches!(w.as_str(), "it" | "that" | "thi" | "them" | "those" | "these")) {
        return None;
    }
    let one = |f: &dyn Fn(&[String]) -> bool| {
        let mut hits = (0..names.shapes.len()).filter(|&i| f(&bare(&names.shapes[i])));
        hits.next().filter(|_| hits.next().is_none())
    };
    if let Some(i) = one(&|l| l == n) {
        return Some((i, true));
    }
    // A group or the title: not one shape. "The first" is a place in the flow, not the shape "First Approval".
    if names.others.iter().any(|o| bare(o) == n) || n.iter().all(|w| is_common(w)) {
        return None;
    }
    one(&|l| n.iter().all(|w| l.contains(w))).map(|i| (i, false))
}

/// The shapes an order asks to point at, each with whether its whole label was said.
fn targets(text: &str, names: &Names) -> Option<Vec<(usize, bool)>> {
    let norm = normalize(text);
    let mut c = norm.as_str();
    while let Some(r) = LEADS.iter().find_map(|p| c.strip_prefix(p)) {
        c = r;
    }
    c = VERBS.iter().find_map(|v| c.strip_prefix(v)?.strip_prefix(' '))?;
    if let Some(hit) = named(c, names) {
        return Some(vec![hit]);
    }
    while let Some(r) = ENDS.iter().find_map(|p| c.strip_suffix(p)) {
        c = r;
    }
    named(c, names).map(|hit| vec![hit]).or_else(|| c.split(" and ").map(|p| named(p, names)).collect())
}

/// The shapes an order asks to point at. `None`: it is no such order, or not every name in it is clear, so the model
/// answers it.
pub fn asked(text: &str, names: &Names) -> Option<Vec<usize>> {
    Some(targets(text, names)?.into_iter().map(|(i, _)| i).collect())
}

/// Every shape the order points at was named by its whole label ("point at the login page").
pub fn asked_whole(text: &str, names: &Names) -> bool {
    targets(text, names).is_some_and(|t| t.iter().all(|(_, whole)| *whole))
}

/// Words that may follow the shapes of an order ("for me", "on the board").
pub fn is_end(rest: &str) -> bool {
    ENDS.iter().any(|e| e.trim_start() == rest)
}

/// An order to point said another way than it is known by, as it was meant: misheard ("coins at the gateway", "I like the
/// gateway") when the rest of it names exactly one shape, or with a word before it ("just point at the gateway").
pub fn misheard(cmd: &str, names: &Names) -> Option<String> {
    let mut c = cmd;
    while let Some(r) = ["just ", "kindly ", "then ", "next "].iter().find_map(|p| c.strip_prefix(p)) {
        c = r;
    }
    if c.len() < cmd.len() && asked(c, names).is_some() {
        return Some(c.to_string());
    }
    // "Going to have the payment gateway", in a recording. These are common words, so only with the whole name.
    let whole = c.strip_prefix("going to have ").filter(|r| r.starts_with("the "));
    let rest = whole.or_else(|| MISHEARD.iter().find_map(|m| c.strip_prefix(m)?.strip_prefix(' ')))?;
    let order = format!("point at {rest}");
    asked(&order, names).filter(|t| t.len() == 1 && (whole.is_none() || asked_whole(&order, names))).map(|_| order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(labels: &[&str]) -> Names {
        Names { shapes: labels.iter().map(|l| l.to_string()).collect(), others: vec![] }
    }

    #[test]
    fn clearing_a_group_label_releases_its_name_for_pointing() {
        use crate::diagram::{board::parse_edit, graph::parse_op};
        use serde_json::json;

        let mut g = Graph::default();
        for op in [json!({"title":"Shop"}), json!({"group":{"id":"pay","label":"Payments"}}),
                   json!({"node":{"id":"cart","label":"Checkout"}}),
                   json!({"node":{"id":"api","label":"Payments API","group":"pay"}})] {
            g.apply(&parse_op(&op).unwrap()).unwrap();
        }
        let order = "point at payments";
        assert_eq!(asked(order, &Names::of(&g)), None, "the frame has that name");
        let edit = |label: &str| parse_edit(&json!({"type":"edit","group":"pay","label":label})).unwrap();
        g.user_edit(&edit("")).unwrap();
        let names = Names::of(&g);
        assert_eq!(asked(order, &names), Some(vec![1]), "the second shape is the only match");
        assert_eq!(asked("point at checkout", &names), Some(vec![0]));
        assert_eq!(names.others, ["Shop"], "only the title remains beside the shapes");
        g.user_edit(&edit("Payments")).unwrap();
        assert_eq!(asked("point at checkout", &Names::of(&g)), Some(vec![0]));
        assert_eq!(asked(order, &Names::of(&g)), None, "the group has its name back");
    }

    #[test]
    fn the_ring_follows_the_shape_named_last() {
        let b = board(&["Web App", "API Gateway", "Orders Database", "Orders Queue", "Send Email"]);
        let at = |t: &str| talked_about(t, &b);
        assert_eq!(at("so the web app calls"), Some(0));
        assert_eq!(at("so the web app calls the gateway"), Some(1));
        assert_eq!(at("the gateway writes to the orders database"), Some(2));
        assert_eq!(at("the databases are slow"), Some(2), "plural");
        // a word two labels share, or an everyday word of a label, points at nothing
        assert_eq!(at("then all the orders"), None);
        assert_eq!(at("then we send it over"), None);
        // said too long ago
        assert_eq!(at("the gateway is what we will look at in a bit but now let me say this"), None);
        assert_eq!(talked_about("anything", &Names::default()), None);
    }

    #[test]
    fn an_order_to_point_names_its_shapes() {
        let b = board(&["Web App", "API Gateway", "Orders Database", "Orders Queue", "Research and Development"]);
        let ask = |t: &str| asked(t, &b);
        for t in ["point at the gateway", "Can you point to the API gateway please?", "where is the gateway", "highlight the gateway box", "show me the API gateway on the board"] {
            assert_eq!(ask(t), Some(vec![1]), "{t}");
        }
        assert_eq!(ask("circle the web app and the orders queue"), Some(vec![0, 3]));
        assert_eq!(ask("highlight research and development"), Some(vec![4]));
        // two shapes fit, one name is unknown, or it asks for something else: the model's work
        for t in ["highlight the orders", "highlight the gateway and the cache", "highlight it", "highlight the gateway in red", "rename the gateway to proxy", "point at"] {
            assert_eq!(ask(t), None, "{t}");
        }
    }

    #[test]
    fn everyday_words_do_not_pull_the_ring() {
        let b = board(&["IT", "API Gateway", "Ledger", "Back Office", "End", "Call Center"]);
        let at = |t: &str| talked_about(t, &b);
        for t in ["the gateway checks the token and so it", "so the gateway and then we go back to that", "the gateway and in the end we", "the gateway will call it"] {
            assert_eq!(at(t), Some(1), "{t}");
        }
        assert_eq!(at("the gateway asks IT"), Some(0), "said in capitals");
        assert_eq!(at("the gateway asks the back office"), Some(3));
        // "it" in an order is what was just talked about
        assert_eq!(asked("highlight it", &b), None);
    }

    #[test]
    fn a_group_or_an_ordinal_is_not_one_shape() {
        let mut b = board(&["Payments API", "Ledger", "First Approval", "Checkout"]);
        b.others = vec!["Payments".into(), "Checkout".into()];
        for t in ["highlight payments", "highlight the first step", "point at the first one"] {
            assert_eq!(asked(t, &b), None, "{t}");
        }
        assert_eq!(asked("highlight the payments API", &b), Some(vec![0]));
        assert_eq!(asked("highlight the first approval", &b), Some(vec![2]));
        assert_eq!(asked("highlight checkout", &b), Some(vec![3]), "a shape with exactly the title's name");
    }
}
