//! Pointing on the board without a model turn: which shape the words name. "Robin, point at the gateway" answers at
//! once, and while someone explains, the ring follows the shape they are talking about.
use super::graph::Node;
use crate::apps::normalize;

/// The newest words looked at for the shape being talked about.
const TAIL_WORDS: usize = 10;
/// Words that name no shape: alone they never point.
const COMMON: &[&str] = &[
    "the", "and", "for", "our", "with", "from", "into", "this", "that", "then", "when", "what", "will", "have", "your", "their",
    "send", "sends", "make", "makes", "take", "takes", "goes", "need", "needs", "check", "checks", "create", "creates", "after",
    "before", "first", "second", "third", "next", "last", "each", "every", "some", "more", "start", "starts", "about", "there",
    "where", "which", "would", "could", "should", "other", "these", "those", "gets", "write", "writes", "read", "reads", "step",
];
/// Openings of an order to point at a shape.
const VERBS: &[&str] = &[
    "point to", "point at", "point out", "highlight", "circle", "select", "show me", "show", "find", "where is", "where are", "wheres",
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

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'').map(normalize).filter(|w| !w.is_empty()).map(|w| stem(&w).to_string()).collect()
}

/// The shape named last in the newest words of `text`: by its whole label, or by a word only its label has.
pub fn talked_about(text: &str, nodes: &[Node]) -> Option<String> {
    let said = words(text);
    let said = &said[said.len().saturating_sub(TAIL_WORDS)..];
    let labels: Vec<Vec<String>> = nodes.iter().map(|n| words(&n.label)).collect();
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
        let whole = l.len() > 1 || l[0].len() >= 2 && !COMMON.contains(&l[0].as_str());
        if let Some(p) = said.windows(l.len()).rposition(|w| whole && w == l) {
            see((p + l.len(), l.len()), i);
        }
        for w in l.iter().filter(|w| w.len() >= 4 && !COMMON.contains(&w.as_str())) {
            if labels.iter().filter(|x| x.contains(w)).count() == 1 {
                if let Some(p) = said.iter().rposition(|s| s == w) {
                    see((p + 1, 1), i);
                }
            }
        }
    }
    best.map(|(_, i)| nodes[i].id.clone())
}

/// The one shape `name` can mean.
fn named(name: &str, nodes: &[Node]) -> Option<String> {
    let n: Vec<String> = words(name).into_iter().filter(|w| !matches!(w.as_str(), "the" | "a" | "an" | "our" | "my")).collect();
    if n.is_empty() {
        return None;
    }
    let one = |f: &dyn Fn(&[String]) -> bool| {
        let mut hits = nodes.iter().filter(|x| f(&words(&x.label)));
        hits.next().filter(|_| hits.next().is_none()).map(|x| x.id.clone())
    };
    one(&|l| l == n).or_else(|| one(&|l| n.iter().all(|w| l.contains(w))))
}

/// The shapes an order asks to point at. `None`: it is no such order, or not every name in it is clear, so the model
/// answers it.
pub fn asked(text: &str, nodes: &[Node]) -> Option<Vec<String>> {
    let norm = normalize(text);
    let mut c = norm.as_str();
    while let Some(r) = LEADS.iter().find_map(|p| c.strip_prefix(p)) {
        c = r;
    }
    c = VERBS.iter().find_map(|v| c.strip_prefix(v)?.strip_prefix(' '))?;
    if let Some(id) = named(c, nodes) {
        return Some(vec![id]);
    }
    while let Some(r) = ENDS.iter().find_map(|p| c.strip_suffix(p)) {
        c = r;
    }
    named(c, nodes).map(|id| vec![id]).or_else(|| c.split(" and ").map(|p| named(p, nodes)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagram::graph::{parse_line, Graph};

    fn board(labels: &[&str]) -> Vec<Node> {
        let mut g = Graph::default();
        for (i, l) in labels.iter().enumerate() {
            let op = parse_line(&format!(r#"{{"node":{{"id":"n{i}","label":"{l}","kind":"box"}}}}"#)).unwrap().unwrap();
            g.apply(&op).unwrap();
        }
        assert_eq!(g.nodes.len(), labels.len());
        g.nodes
    }

    #[test]
    fn the_ring_follows_the_shape_named_last() {
        let b = board(&["Web App", "API Gateway", "Orders Database", "Orders Queue", "Send Email"]);
        let at = |t: &str| talked_about(t, &b);
        assert_eq!(at("so the web app calls"), Some("n0".into()));
        assert_eq!(at("so the web app calls the gateway"), Some("n1".into()));
        assert_eq!(at("the gateway writes to the orders database"), Some("n2".into()));
        assert_eq!(at("the databases are slow"), Some("n2".into()), "plural");
        // a word two labels share, or an everyday word of a label, points at nothing
        assert_eq!(at("then all the orders"), None);
        assert_eq!(at("then we send it over"), None);
        // said too long ago
        assert_eq!(at("the gateway is what we will look at in a bit but now let me say this"), None);
        assert_eq!(talked_about("anything", &[]), None);
    }

    #[test]
    fn an_order_to_point_names_its_shapes() {
        let b = board(&["Web App", "API Gateway", "Orders Database", "Orders Queue", "Research and Development"]);
        let ask = |t: &str| asked(t, &b);
        for t in ["point at the gateway", "Can you point to the API gateway please?", "where is the gateway", "highlight the gateway box", "show me the API gateway on the board"] {
            assert_eq!(ask(t), Some(vec!["n1".into()]), "{t}");
        }
        assert_eq!(ask("circle the web app and the orders queue"), Some(vec!["n0".into(), "n3".into()]));
        assert_eq!(ask("highlight research and development"), Some(vec!["n4".into()]));
        // two shapes fit, one name is unknown, or it asks for something else: the model's work
        for t in ["highlight the orders", "highlight the gateway and the cache", "highlight it", "highlight the gateway in red", "rename the gateway to proxy", "point at"] {
            assert_eq!(ask(t), None, "{t}");
        }
    }
}
