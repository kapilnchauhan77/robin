//! robind as a process: it never outlives its app, and the drawing survives the app reconnecting and "stop drawing".
//! Drawing uses tests/fake_claude.py instead of the real CLI.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Daemon {
    child: Child,
    dir: PathBuf,
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

fn send(s: &mut UnixStream, v: Value) {
    let b = v.to_string().into_bytes();
    s.write_all(&(b.len() as u32).to_be_bytes()).unwrap();
    s.write_all(&b).unwrap();
}

fn recv(s: &mut UnixStream, timeout: Duration) -> Option<Value> {
    s.set_read_timeout(Some(timeout)).unwrap();
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    s.read_exact(&mut buf).ok()?;
    Some(serde_json::from_slice(&buf).unwrap())
}

fn said(u: i64, text: &str) -> Value {
    let se = now_ms() - 50.0;
    json!({"type":"transcript","utterance":u,"text":text,"final":true,"t_speech_end":se,"t_heard":now_ms()})
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("robind-{name}-{}-{}", std::process::id(), now_ms() as u64));
    std::fs::create_dir_all(d.join("assets")).unwrap();
    std::fs::write(d.join("assets/index.html"), "<!doctype html>").unwrap();
    d
}

fn start(d: PathBuf, delay: f64) -> Daemon {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.py");
    let child = Command::new(env!("CARGO_BIN_EXE_robind"))
        .arg("--socket").arg(d.join("r.sock")).arg("--audit").arg(d.join("audit.jsonl"))
        // An empty home: the user's own rules, notes and settings stay out of it.
        .env("HOME", &d)
        .env("ROBIN_CLAUDE", fake)
        .env("ROBIN_CODEX", d.join("no-codex"))
        // The fake Claude only: no Codex app-server in tests.
        .env("ROBIN_BRAIN", "claude")
        .env("FAKE_LOG", d.join("fake.log"))
        .env("FAKE_DELAY", delay.to_string())
        .env("ROBIN_BOARD_NO_OPEN", "1")
        .env("ROBIN_BOARD_DIR", d.join("assets"))
        .env("ROBIN_BOARDS_DIR", d.join("boards"))
        .env("ROBIN_LOOK_SPARES", "0")
        .stderr(if std::env::var_os("ROBIN_TEST_STDERR").is_some() { Stdio::inherit() } else { Stdio::null() })
        .spawn()
        .unwrap();
    Daemon { child, dir: d }
}

fn connect(d: &Daemon, pid: u32) -> UnixStream {
    let t0 = Instant::now();
    let mut s = loop {
        if let Ok(s) = UnixStream::connect(d.dir.join("r.sock")) {
            break s;
        }
        // macOS checks a freshly built program at its first start, which takes long on a busy Mac.
        assert!(t0.elapsed() < Duration::from_secs(30), "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    send(&mut s, json!({"type":"hello","version":"test","pid":pid}));
    s
}

/// Waits until `f` holds, reading (and keeping) what the daemon sends.
fn wait_for(s: &mut UnixStream, got: &mut Vec<Value>, secs: f64, f: impl Fn(&[Value]) -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f64() < secs {
        if f(got) {
            return true;
        }
        if let Some(m) = recv(s, Duration::from_millis(100)) {
            got.push(m);
        }
    }
    f(got)
}

fn model_saw(d: &Daemon) -> Vec<String> {
    std::fs::read_to_string(d.dir.join("fake.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<String>(l).ok())
        .collect()
}

fn wait_model(d: &Daemon, secs: f64, f: impl Fn(&[String]) -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f64() < secs {
        if f(&model_saw(d)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The mark once a drawing has ended here. No page shows the board in these tests, so the file has no shapes, and Robin says so.
const ENDED: &str = "Saved without the last changes";

fn labels(p: &[Value]) -> Vec<String> {
    p.iter().filter(|m| m["type"] == "presence").filter_map(|m| m["label"].as_str().map(str::to_string)).collect()
}

/// Starts drawing and waits for the session's warm-up turns.
fn start_drawing(d: &Daemon, s: &mut UnixStream, got: &mut Vec<Value>) {
    send(s, said(1, "Robin, start a diagram."));
    assert!(wait_for(s, got, 5.0, |g| labels(g).iter().any(|l| l == "Drawing… (say “stop drawing” to end)")), "{got:?}");
    assert!(wait_model(d, 10.0, |m| m.iter().any(|t| t.starts_with("(Warm-up"))), "no warm-up");
    std::thread::sleep(Duration::from_millis(300));
}

/// The labels on each saved board.
fn saved_boards(d: &Daemon) -> Vec<Vec<String>> {
    let files = std::fs::read_dir(d.dir.join("boards")).unwrap().filter_map(|e| e.ok()).map(|e| e.path());
    let labels = |f: PathBuf| {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        v["robin"]["graph"]["nodes"].as_array().unwrap().iter().map(|n| n["label"].as_str().unwrap().to_string()).collect()
    };
    files.filter(|p| p.extension().is_some_and(|x| x == "excalidraw")).map(labels).collect()
}

fn saved_labels(d: &Daemon) -> Vec<String> {
    saved_boards(d).remove(0)
}

#[test]
fn stop_drawing_finishes_the_turn_in_flight_and_talk_before_the_wake_word_is_drawn() {
    let d = start(dir("stop"), 1.5);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    start_drawing(&d, &mut s, &mut got);
    // talk before the wake word goes as talk, the rest as the request, in one turn
    send(&mut s, said(2, "The API writes to Postgres. Robin, add a box called Cache."));
    assert!(wait_model(&d, 3.0, |m| m.iter().any(|t| t.contains("Heard: The API writes to Postgres.\nRequest: add a box called cache"))), "{:?}", model_saw(&d));
    // while that turn runs: one more sentence, then "stop drawing"
    send(&mut s, said(3, "The cache feeds the workers."));
    std::thread::sleep(Duration::from_millis(100));
    send(&mut s, said(4, "Robin, stop drawing."));
    // a request while it finishes is not drawn, and says so
    std::thread::sleep(Duration::from_millis(100));
    send(&mut s, said(5, "Robin, connect late things."));
    assert!(wait_for(&mut s, &mut got, 8.0, |g| labels(g).iter().any(|l| l == ENDED)), "{:?}", labels(&got));
    assert!(labels(&got).iter().any(|l| l == "Drawing stopped"), "{:?}", labels(&got));
    let saw = model_saw(&d);
    assert!(saw.iter().any(|t| t.contains("Heard: The cache feeds the workers.")), "{saw:?}");
    std::thread::sleep(Duration::from_millis(500));
    let nodes = saved_labels(&d);
    for want in ["The Api Writes To", "Add A Box Called", "The Cache Feeds The"] {
        assert!(nodes.iter().any(|n| n == want), "{want} missing from {nodes:?}");
    }
    assert!(!nodes.iter().any(|n| n.starts_with("Connect")), "{nodes:?}");
}

#[test]
fn the_rest_of_an_order_that_was_cut_reaches_the_model_with_its_start() {
    let d = start(dir("cut"), 0.1);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    start_drawing(&d, &mut s, &mut got);
    let order = "Robin please add a box called returns and a box called refunds and a box called complaints and connect all of them to the ledger and to the mailer for the evening report";
    let mut partial = said(2, order);
    partial["final"] = json!(false);
    send(&mut s, partial);
    assert!(wait_model(&d, 5.0, |m| m.iter().any(|t| t.contains("Request: ") && t.contains("called refunds"))), "{:?}", model_saw(&d));
    send(&mut s, said(2, order));
    assert!(wait_model(&d, 8.0, |m| m.iter().any(|t| t.contains(&format!("Heard, may hold a request to you: {order}")))), "{:?}", model_saw(&d));
}

#[test]
fn an_end_in_other_words_saves_the_drawing_and_a_new_one_can_start() {
    let d = start(dir("model-end"), 0.3);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    start_drawing(&d, &mut s, &mut got);
    send(&mut s, said(2, "The warehouse ships the orders. I believe we are finished with this one Robin so thank you."));
    assert!(wait_for(&mut s, &mut got, 8.0, |g| labels(g).iter().any(|l| l == ENDED)), "{:?}", labels(&got));
    assert!(saved_labels(&d).iter().any(|n| n == "The Warehouse Ships The"), "{:?}", saved_labels(&d));
    let before = got.len();
    send(&mut s, said(3, "Robin, start a diagram of payroll. Payroll reads the timesheets."));
    assert!(wait_model(&d, 10.0, |m| m.iter().any(|t| t.contains("Payroll reads the timesheets."))), "{:?}", model_saw(&d));
    send(&mut s, said(4, "Robin, stop drawing."));
    assert!(wait_for(&mut s, &mut got, 8.0, |g| labels(&g[before..]).iter().any(|l| l == ENDED)), "{:?}", labels(&got));
    assert_eq!(saved_boards(&d).len(), 2);
}

#[test]
fn a_new_drawing_waits_until_the_last_one_has_its_last_turn() {
    let d = start(dir("again"), 1.0);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    start_drawing(&d, &mut s, &mut got);
    send(&mut s, said(2, "The warehouse ships the orders. Robin, stop drawing. Robin, start a diagram of payroll. Payroll reads the timesheets."));
    // said while the first drawing still finishes: talk for the second one, not a command
    std::thread::sleep(Duration::from_millis(200));
    send(&mut s, said(3, "Robin, add a box called Wages."));
    assert!(wait_model(&d, 12.0, |m| m.iter().any(|t| t.contains("add a box called wages"))), "{:?}", model_saw(&d));
    std::thread::sleep(Duration::from_millis(1500));
    send(&mut s, said(4, "Robin, stop drawing."));
    assert!(wait_for(&mut s, &mut got, 8.0, |g| labels(g).iter().any(|l| l == ENDED)), "{:?}", labels(&got));
    let mut boards = saved_boards(&d);
    boards.sort_by_key(|b| b.len());
    assert_eq!(boards.len(), 2, "{boards:?}");
    assert_eq!(boards[0], ["The Warehouse Ships The"]);
    for want in ["Start A Diagram Of", "Payroll Reads The Timesheets", "Add A Box Called"] {
        assert!(boards[1].iter().any(|n| n == want), "{want} missing from {boards:?}");
    }
}

#[test]
fn a_request_right_after_start_is_queued() {
    let d = start(dir("early"), 0.0);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    // no pause: the request comes while the account is checked and the session warms up
    send(&mut s, said(1, "Robin, start a diagram."));
    send(&mut s, said(2, "Robin, add a box called Payments."));
    assert!(wait_model(&d, 10.0, |m| m.iter().any(|t| t.contains("Request: add a box called payments"))), "{:?}", model_saw(&d));
    wait_for(&mut s, &mut got, 0.5, |_| false);
    assert!(!labels(&got).iter().any(|l| l.starts_with("Try open")), "{:?}", labels(&got));
}

#[test]
fn utterances_after_the_app_reconnects_are_heard() {
    let d = start(dir("reconnect"), 0.0);
    let mut s = connect(&d, std::process::id());
    let mut got = Vec::new();
    start_drawing(&d, &mut s, &mut got);
    send(&mut s, said(7, "The web app calls the API."));
    assert!(wait_model(&d, 4.0, |m| m.iter().any(|t| t.contains("The web app calls the API."))));
    // talk still waiting when the app goes away is not lost
    send(&mut s, said(8, "and the API calls"));
    drop(s);
    let mut s = connect(&d, std::process::id());
    assert!(wait_model(&d, 4.0, |m| m.iter().any(|t| t.contains("and the API calls"))), "{:?}", model_saw(&d));
    // the new app numbers its utterances from 1 again
    send(&mut s, said(1, "The gateway sends uploads to storage."));
    assert!(wait_model(&d, 4.0, |m| m.iter().any(|t| t.contains("The gateway sends uploads to storage."))), "{:?}", model_saw(&d));
    // talk about Robin is talk that the model looks at, even when its first partial was only "Robin"
    send(&mut s, json!({"type":"transcript","utterance":2,"text":"Robin","final":false,"t_speech_end":null,"t_heard":now_ms()}));
    std::thread::sleep(Duration::from_millis(100));
    send(&mut s, said(2, "Robin said the API is slow."));
    assert!(wait_model(&d, 4.0, |m| m.iter().any(|t| t.contains("Heard, may hold a request to you: Robin said the API is slow."))), "{:?}", model_saw(&d));
    assert!(!model_saw(&d).iter().any(|t| t.contains("Request: said")));
}

fn exits_within(d: &mut Daemon, secs: f64) -> Option<std::process::ExitStatus> {
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f64() < secs {
        if let Some(st) = d.child.try_wait().unwrap() {
            return Some(st);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
fn robind_never_outlives_its_app() {
    // it writes its pid into the lock file
    let mut d = start(dir("alone"), 0.0);
    let s = connect(&d, std::process::id());
    std::thread::sleep(Duration::from_millis(200));
    let pid = std::fs::read_to_string(d.dir.join("robind.lock")).unwrap();
    assert_eq!(pid.trim(), d.child.id().to_string());
    // the app goes away and nothing reconnects: gone in about 5 s
    drop(s);
    let t0 = Instant::now();
    assert!(exits_within(&mut d, 7.0).is_some_and(|st| st.success()), "still running");
    assert!(t0.elapsed() > Duration::from_secs(4), "exited too early: {:?}", t0.elapsed());

    // the app's process dies while its connection stays open (here: held by the test)
    let mut d = start(dir("pid"), 0.0);
    let mut app = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let _s = connect(&d, app.id());
    std::thread::sleep(Duration::from_millis(300));
    assert!(d.child.try_wait().unwrap().is_none());
    app.kill().unwrap();
    app.wait().unwrap();
    assert!(exits_within(&mut d, 3.0).is_some(), "did not notice the app died");

    // a reconnect within the grace time keeps it running
    let mut d = start(dir("again"), 0.0);
    let s = connect(&d, std::process::id());
    drop(s);
    std::thread::sleep(Duration::from_millis(2000));
    let _s = connect(&d, std::process::id());
    assert!(exits_within(&mut d, 6.0).is_none(), "exited with an app connected");
}

#[test]
fn orders_inside_one_long_utterance_run_once_and_the_talk_around_them_is_drawn_once() {
    let d = start(dir("long"), 0.0);
    let mut s = connect(&d, std::process::id());
    let mut got = vec![];
    // One utterance all along: every message has the whole text so far and only the last is final.
    let mut text = String::new();
    let mut say = |s: &mut UnixStream, more: &str, quiet: bool, fin: bool| {
        for w in more.split_whitespace() {
            text = format!("{text} {w}").trim().to_string();
            send(s, json!({"type":"transcript","utterance":1,"text":text,"final":false,"t_speech_end":null,"t_heard":now_ms()}));
            std::thread::sleep(Duration::from_millis(10));
        }
        if quiet || fin {
            send(s, json!({"type":"transcript","utterance":1,"text":text,"final":fin,"t_speech_end":now_ms(),"t_heard":now_ms()}));
        }
    };
    say(&mut s, "Robin, start a diagram. Payments use the gateway for every single card order.", true, false);
    let drew = |g: &[Value], n: usize| labels(g).iter().filter(|l| l.starts_with("Drew ")).count() >= n;
    assert!(wait_for(&mut s, &mut got, 15.0, |g| drew(g, 1)), "{:?} {:?}", labels(&got), model_saw(&d));
    // The order is the last thing said: a pause ends it.
    say(&mut s, "Robin, point at the gateway.", true, false);
    std::thread::sleep(Duration::from_millis(1600));
    say(&mut s, "Yes. Robin, open Calculator. Invoices land in the ledger every single night.", true, false);
    assert!(wait_for(&mut s, &mut got, 10.0, |g| drew(g, 2)), "{:?} {:?}", labels(&got), model_saw(&d));
    // The connection drops while words after "robin" wait to see whether they are an order: they are drawn all the same.
    say(&mut s, "We also sold robin show tickets", false, false);
    std::thread::sleep(Duration::from_millis(200));
    drop(s);
    let mut s = connect(&d, std::process::id());
    say(&mut s, "Robin, stop drawing. Lunch is at noon today.", false, true);
    assert!(wait_for(&mut s, &mut got, 10.0, |g| labels(g).iter().any(|l| l == ENDED)), "{:?}", labels(&got));

    let saw = model_saw(&d).join("\n");
    for (words, times) in [("card order", 1), ("Invoices land in the ledger", 1), ("robin show tickets", 1), ("Lunch", 0), ("Calculator", 0), ("start a diagram", 0)] {
        assert_eq!(saw.matches(words).count(), times, "{words}: {saw}");
    }
    assert!(!got.iter().any(|m| m["type"] == "action"), "{got:?}");
    let audit = std::fs::read_to_string(d.dir.join("audit.jsonl")).unwrap();
    let ends: Vec<Value> = audit.lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|v: &Value| v["kind"] == "diagram_end").collect();
    assert_eq!(ends.len(), 1, "{audit}");
    assert_eq!(ends[0]["pointed"], 1, "{}", ends[0]);
    assert!(!audit.contains("gateway") && !audit.contains("Invoices"), "what was said is in the audit");
}

#[test]
fn the_settings_window_hears_what_a_restart_would_stop() {
    let d = start(dir("busy"), 0.0);
    let mut s = connect(&d, 1);
    let mut id = 0;
    let mut hears = |s: &mut UnixStream, want: Value| {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            id += 1;
            send(s, json!({"type":"settings_reload","id":id}));
            let mut got = Vec::new();
            assert!(wait_for(s, &mut got, 5.0, |g| g.iter().any(|m| m["reply_to"] == id)), "no answer");
            let busy = &got.iter().find(|m| m["reply_to"] == id).unwrap()["busy"];
            if *busy == want {
                return;
            }
            assert!(Instant::now() < until, "{busy}, not {want}");
        }
    };
    hears(&mut s, json!([]));
    start_drawing(&d, &mut s, &mut Vec::new());
    hears(&mut s, json!(["drawing"]));
    send(&mut s, said(2, "Robin, stop drawing."));
    hears(&mut s, json!([]));
    // A question that waits for its screenshot.
    send(&mut s, said(3, "Robin, what does this window say?"));
    hears(&mut s, json!(["task"]));
}
