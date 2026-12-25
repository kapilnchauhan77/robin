//! Measures the drawing model on fixed conversations: does each one draw something sensible.
//!
//! `diagram-eval --cases board/test/diagram-eval.json [--model haiku] [--only name]`. Each case is
//! `{name, turns: ["Heard: …" | "Request: …", …], expect: {min_nodes, max_nodes, min_edges, labels: [[alt, …], …],
//! edges: [[from_alt, to_alt], …], absent: [alt, …], title: [alt, …], rings: alt, ends: bool, elsewhere: bool}}`. Every turn goes to one
//! session with the real system prompt (`claude -p`, or with `--brain codex` the default Codex model), and its ops are
//! applied to the real graph. Prints one JSON line per case and a summary. `ends` is about the last turn, and counts
//! only when the drawing would take it (`asks_end`). `elsewhere`: the last turn asked for something outside the drawing. `diagram-requests.json` holds the cases for requests in talk.
//! The conversations are written test text, never anything a user said.
use robind::brain::Brain;
use robind::diagram::graph::{parse_line, Graph, Op};
use robind::diagram::phrase::{asks_end, asks_for, box_order, BoxOrder};
use robind::diagram::{END_WAITS, MAYBE};
use robind::diagram::session::{find_claude, Event, LineBuf, Session};
use serde_json::{json, Value};
use std::time::Instant;
use tokio::sync::mpsc;

fn has_label(g: &Graph, alts: &[Value]) -> bool {
    g.nodes.iter().any(|n| alts.iter().filter_map(Value::as_str).any(|a| n.label.to_lowercase().contains(&a.to_lowercase())))
}

fn ids_matching<'a>(g: &'a Graph, alt: &str) -> Vec<&'a str> {
    let alt = alt.to_lowercase();
    g.nodes.iter().filter(|n| alt.split('|').any(|a| n.label.to_lowercase().contains(a))).map(|n| n.id.as_str()).collect()
}

/// Begins a turn that was said while the model ended the drawing: it goes with the note robind puts there.
const ENDED: &str = "(ended)";

/// What the drawing would take of an `{"end":true}` in the answer to `turn`.
fn may_end(turn: &str) -> bool {
    if turn.starts_with(ENDED) {
        return true;
    }
    turn.lines().any(|l| {
        let (maybe, request) = (l.strip_prefix(MAYBE), l.strip_prefix("Request: "));
        maybe.or(request).is_some_and(|t| asks_end(t, maybe.is_some()))
    })
}

/// What failed, or empty when the case passed.
fn check(g: &Graph, e: &Value) -> Vec<String> {
    let mut bad = Vec::new();
    let n = g.nodes.len();
    if let Some(m) = e["min_nodes"].as_u64() {
        if (n as u64) < m {
            bad.push(format!("nodes {n} < {m}"));
        }
    }
    if let Some(m) = e["max_nodes"].as_u64() {
        if (n as u64) > m {
            bad.push(format!("nodes {n} > {m}"));
        }
    }
    if let Some(m) = e["min_edges"].as_u64() {
        if (g.edges.len() as u64) < m {
            bad.push(format!("edges {} < {m}", g.edges.len()));
        }
    }
    for alts in e["labels"].as_array().into_iter().flatten() {
        if !has_label(g, alts.as_array().map(Vec::as_slice).unwrap_or(&[])) {
            bad.push(format!("no node like {alts}"));
        }
    }
    for pair in e["edges"].as_array().into_iter().flatten() {
        let (a, b) = (pair[0].as_str().unwrap_or(""), pair[1].as_str().unwrap_or(""));
        let (fa, fb) = (ids_matching(g, a), ids_matching(g, b));
        if !g.edges.iter().any(|x| fa.contains(&x.from.as_str()) && fb.contains(&x.to.as_str())) {
            bad.push(format!("no arrow {a} -> {b}"));
        }
    }
    for a in e["absent"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !ids_matching(g, a).is_empty() {
            bad.push(format!("{a} still there"));
        }
    }
    if let Some(l) = e["rings"].as_str() {
        let lit: Vec<&str> = g.nodes.iter().filter(|n| n.highlight).map(|n| n.label.as_str()).collect();
        if lit.is_empty() || !lit.iter().all(|x| x.to_lowercase().contains(l)) {
            bad.push(format!("rings {lit:?}, not {l}"));
        }
    }
    if let Some(alts) = e["title"].as_array() {
        let t = g.title.clone().unwrap_or_default().to_lowercase();
        if !alts.iter().filter_map(Value::as_str).any(|a| t.contains(&a.to_lowercase())) {
            bad.push(format!("title {t:?}"));
        }
    }
    bad
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let model = get("--model").unwrap_or_else(|| "haiku".into());
    let only = get("--only");
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(get("--cases").expect("--cases")).unwrap()).unwrap();
    let claude = find_claude().expect("claude CLI not found");
    let codex = (get("--brain").as_deref() == Some("codex")).then(|| Brain::from_env(robind::settings::Ai::Codex).codex().expect("codex not found"));
    let model = codex.as_ref().map_or(model, |c| c.model().to_string());
    for _ in 0..100 {
        if codex.as_ref().is_none_or(|c| c.is_up()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let cwd = std::env::temp_dir().join("robin-diagram-eval");
    std::fs::create_dir_all(&cwd).unwrap();
    let (mut passed, mut total, mut firsts) = (0, 0, Vec::new());
    for (ci, c) in cases.iter().enumerate() {
        let name = c["name"].as_str().unwrap_or("?");
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        total += 1;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut s = match &codex {
            Some(c) => Session::spawn_codex(ci as u64, c.clone(), "", "low", tx),
            None => Session::spawn(ci as u64, &claude, &model, "low", &cwd, tx).expect("spawn claude"),
        };
        s.initialize().await.unwrap();
        // The account answer comes first; nothing is billed before it.
        loop {
            match rx.recv().await {
                Some((_, Event::Account(a))) => {
                    a.check().expect("must be signed in to a subscription, without an API key");
                    break;
                }
                Some(_) => {}
                None => panic!("the session ended"),
            }
        }
        let mut g = Graph::default();
        let (mut skips, mut ops) = (0, 0);
        let (mut asked, mut ended, mut elsewhere) = (false, false, false);
        for turn in c["turns"].as_array().unwrap() {
            let text = turn.as_str().unwrap();
            let order = text.strip_prefix(MAYBE).or(text.strip_prefix("Request: "));
            let (opens, request) = (g.is_blank(), !text.starts_with(MAYBE));
            g.begin_turn(order.filter(|o| box_order(o, opens) == BoxOrder::Yes));
            let t0 = Instant::now();
            s.send(&text.replacen(ENDED, &format!("({END_WAITS})"), 1)).await.unwrap();
            let mut lines = LineBuf::default();
            let mut first = None;
            let mut changed = 0;
            (asked, elsewhere) = (false, false);
            let mut apply = |l: &str, g: &mut Graph, changed: &mut u32, ops: &mut u32| {
                if let Some(Ok(op)) = parse_line(l) {
                    asked |= op == Op::End;
                    elsewhere |= op == Op::Elsewhere;
                    if op != Op::Skip {
                        *ops += 1;
                        let done = match order {
                            Some(o) => g.apply_asked(&op, |label| asks_for(o, opens, request, label)),
                            None => g.apply(&op),
                        };
                        if done == Ok(true) {
                            *changed += 1;
                        }
                    }
                }
            };
            loop {
                match rx.recv().await {
                    Some((_, Event::Delta(d))) => {
                        first.get_or_insert(t0.elapsed().as_secs_f64() * 1000.0);
                        for l in lines.push(&d) {
                            apply(&l, &mut g, &mut changed, &mut ops);
                        }
                    }
                    Some((_, Event::Result { is_error, .. })) => {
                        assert!(!is_error, "model error in {name}");
                        if let Some(l) = lines.finish() {
                            apply(&l, &mut g, &mut changed, &mut ops);
                        }
                        break;
                    }
                    Some(_) => {}
                    None => panic!("the session ended in {name}"),
                }
            }
            // What was said since took the end back, or not: the answer to it counts.
            ended = ended && !text.starts_with(ENDED) || asked && may_end(text);
            skips += u32::from(changed == 0);
            if let Some(f) = first {
                firsts.push(f);
            }
        }
        s.kill();
        let mut bad = check(&g, &c["expect"]);
        if c["expect"]["ends"].as_bool().is_some_and(|e| e != ended) {
            bad.push(format!("ended {ended}, the model said {asked}"));
        }
        if c["expect"]["elsewhere"].as_bool().is_some_and(|e| e != elsewhere) {
            bad.push(format!("elsewhere {elsewhere}"));
        }
        passed += usize::from(bad.is_empty());
        let labels: Vec<&str> = g.nodes.iter().map(|n| n.label.as_str()).collect();
        println!(
            "{}",
            json!({"name": name, "pass": bad.is_empty(), "fails": bad, "turns": c["turns"].as_array().unwrap().len(),
                   "skipped_turns": skips, "said_end": asked, "ended": ended, "ops": ops, "nodes": g.nodes.len(), "edges": g.edges.iter().map(|e| format!("{} -> {}", e.from, e.to)).collect::<Vec<_>>(), "title": g.title, "labels": labels})
        );
    }
    firsts.sort_by(f64::total_cmp);
    let p = |q: f64| firsts.get(((q * firsts.len() as f64).ceil() as usize).saturating_sub(1)).copied().unwrap_or(f64::NAN).round();
    println!("{}", json!({"summary": format!("{passed}/{total} cases drew what was expected"), "model": model, "first_token_ms": {"p50": p(0.5), "p95": p(0.95)}}));
}
