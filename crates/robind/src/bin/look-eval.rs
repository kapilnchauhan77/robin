//! Measures Look's model on fixed screenshots: does the first mark land on the right element, and how fast.
//!
//! `look-eval --model haiku --cases cases.json` where cases.json is a list of
//! `{name, app, question, image, img_w, img_h, points:{w,h}, target:{x,y,w,h}}` (target in screen points).
//! Prints one JSON line per case and a summary. The screenshots are test images, never the user's screen.
use robind::brain::{Brain, TurnEv, LOOK_WARM};
use robind::look::{self, Pt, Rect, Screen};
use serde_json::{json, Value};
use std::time::Instant;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let model = get("--model").unwrap_or_else(|| "haiku".into());
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(get("--cases").expect("--cases")).unwrap()).unwrap();
    let slack = get("--slack").and_then(|s| s.parse().ok()).unwrap_or(6.0f64);
    // ROBIN_BRAIN=claude measures a Claude model; the default measures the Codex model (ROBIN_CODEX_MODEL).
    let brain = Brain::from_env(robind::settings::without_file().brain.value);
    let (mut hits, mut firsts, mut totals) = (0, vec![], vec![]);
    for c in &cases {
        let img = std::fs::read(c["image"].as_str().unwrap()).unwrap();
        let (iw, ih) = (c["img_w"].as_f64().unwrap(), c["img_h"].as_f64().unwrap());
        let d = Rect { x: 0.0, y: 0.0, w: c["points"]["w"].as_f64().unwrap(), h: c["points"]["h"].as_f64().unwrap() };
        let s = Screen {
            id: "eval".into(), image_b64: Some(look::b64(&img)), width: iw, height: ih, display: Some(d), scale: 2.0,
            pointer: Some(Pt { x: d.w / 2.0, y: d.h / 2.0 }), front_app: c["app"].as_str().map(String::from), ..Default::default()
        };
        let mut sess = brain.open(&model, look::SYSTEM, "low", Some(LOOK_WARM)).await.expect("warm-up");
        let t0 = Instant::now();
        let mut first = None;
        let mut marks_at = None;
        let text = sess
            .turn(look::user_content(&s, c["question"].as_str().unwrap()), |e| match e {
                TurnEv::FirstToken => first = Some(t0.elapsed().as_secs_f64() * 1000.0),
                TurnEv::Text(t) => {
                    if marks_at.is_none() && look::early_marks(t).is_some() {
                        marks_at = Some(t0.elapsed().as_secs_f64() * 1000.0);
                    }
                }
            })
            .await;
        let total = t0.elapsed().as_secs_f64() * 1000.0;
        let t = &c["target"];
        let (tx, ty, tw, th) = (t["x"].as_f64().unwrap(), t["y"].as_f64().unwrap(), t["w"].as_f64().unwrap(), t["h"].as_f64().unwrap());
        let (hit, mark) = match text.and_then(|t| look::parse_answer(&t, iw, ih)) {
            Ok(a) => match a.marks.first().map(|m| look::to_points(m, iw, ih, d)) {
                Some(m) => {
                    let (cx, cy) = (m.x + m.w / 2.0, m.y + m.h / 2.0);
                    let hit = cx >= tx - slack && cx <= tx + tw + slack && cy >= ty - slack && cy <= ty + th + slack;
                    (hit, json!({"kind": m.kind, "x": m.x, "y": m.y, "w": m.w, "h": m.h, "say": a.say}))
                }
                None => (false, json!({"say": a.say})),
            },
            Err(e) => (false, json!({"error": e})),
        };
        hits += hit as usize;
        firsts.push(first.unwrap_or(f64::NAN));
        totals.push(marks_at.unwrap_or(total));
        println!("{}", json!({"name": c["name"], "hit": hit, "first_token_ms": first.map(|f| f.round()), "marks_ms": marks_at.map(|f| f.round()), "done_ms": total.round(), "target": t, "mark": mark}));
    }
    let pct = |v: &mut Vec<f64>, p: f64| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[((v.len() as f64 - 1.0) * p).round() as usize].round()
    };
    println!(
        "{}",
        json!({"model": model, "hits": hits, "n": cases.len(), "first_token_p50": pct(&mut firsts, 0.5), "first_token_p95": pct(&mut firsts, 0.95), "marks_p50": pct(&mut totals, 0.5), "marks_p95": pct(&mut totals, 0.95)})
    );
}
