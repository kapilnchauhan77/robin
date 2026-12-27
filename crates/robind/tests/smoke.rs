use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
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

fn send(s: &mut UnixStream, v: serde_json::Value) {
    let b = v.to_string().into_bytes();
    s.write_all(&(b.len() as u32).to_be_bytes()).unwrap();
    s.write_all(&b).unwrap();
}

fn recv(s: &mut UnixStream, timeout: Duration) -> Option<serde_json::Value> {
    s.set_read_timeout(Some(timeout)).unwrap();
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
    s.read_exact(&mut buf).ok()?;
    Some(serde_json::from_slice(&buf).unwrap())
}

/// robind with the empty `dir` as its home: it reads and writes nothing of the user's.
fn robind(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_robind"));
    c.arg("--socket").arg(dir.join("r.sock"))
        .env("HOME", dir)
        .env("ROBIN_SETTINGS", dir.join("settings.json"))
        // The fake Claude only: no Codex app-server in tests.
        .env("ROBIN_BRAIN", "claude")
        .env("ROBIN_CLAUDE", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.py"))
        // An open settings window asks both how they are signed in: never the user's own codex.
        .env("ROBIN_CODEX", dir.join("codex"))
        .env("ROBIN_LOOK_SPARES", "0")
        .stderr(std::process::Stdio::null());
    c
}

fn connect(sock: &Path) -> UnixStream {
    let t0 = Instant::now();
    loop {
        if let Ok(s) = UnixStream::connect(sock) { break s; }
        // macOS checks a freshly built program at its first start, which takes long on a busy Mac.
        assert!(t0.elapsed() < Duration::from_secs(30), "daemon did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn temp_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("robind-smoke-{}-{}-{n}", std::process::id(), now_ms() as u64));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start() -> (Daemon, UnixStream, PathBuf) {
    let dir = temp_dir();
    let audit = dir.join("audit.jsonl");
    let child = robind(&dir).arg("--audit").arg(&audit).spawn().unwrap();
    let d = Daemon { child, dir };
    let stream = connect(&d.dir.join("r.sock"));
    (d, stream, audit)
}

/// The next message of type `kind`, dropping others, within `ms`.
fn next(s: &mut UnixStream, kind: &str, ms: u64) -> Option<serde_json::Value> {
    let until = Instant::now() + Duration::from_millis(ms);
    while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        match recv(s, left) {
            Some(m) if m["type"] == kind => return Some(m),
            Some(_) => {}
            None => return None,
        }
    }
    None
}

fn transcript(u: i64, text: &str, fin: bool, se: Option<f64>) -> serde_json::Value {
    serde_json::json!({"type":"transcript","utterance":u,"text":text,"final":fin,"t_speech_end":se,"t_heard":now_ms()})
}

#[test]
fn held_transcript_is_one_spoken_order_on_bare_ipc() {
    use serde_json::json;
    let home = tempfile::Builder::new().prefix("ht").tempdir().unwrap();
    let dir = home.path();
    let socket = dir.join("r.sock");
    let child = Command::new(env!("CARGO_BIN_EXE_robind"))
        .args(["--socket", socket.to_str().unwrap(), "--audit", dir.join("audit").to_str().unwrap()])
        .env_clear()
        .env("HOME", dir)
        .env("CFFIXED_USER_HOME", dir)
        .env("ROBIN_SETTINGS", dir.join("settings.json"))
        .env("ROBIN_EVAL", "1")
        .env("ROBIN_CLAUDE", dir.join("no-claude"))
        .env("ROBIN_CODEX", dir.join("no-codex"))
        .env("ROBIN_SECURITY", dir.join("no-provider-store"))
        .env("ROBIN_LOOK_SPARES", "0")
        .stderr(std::process::Stdio::null())
        .spawn().unwrap();
    let _daemon = Daemon { child, dir: home.keep() };
    let mut stream = connect(&socket);
    send(&mut stream, json!({"type":"hello","version":"test"}));

    let held = |id, final_seen, endpoint| {
        let mut v = transcript(id, "open Wikipedia", final_seen, endpoint);
        v["type"] = json!("held_transcript");
        v
    };
    let command = |id| transcript(id, "open Wikipedia", true, Some(now_ms()));
    let mut round = |frames: Vec<serde_json::Value>, expected: usize| {
        for frame in frames {
            send(&mut stream, frame);
        }
        send(&mut stream, json!({"type":"rule_check","id":77,"text":""}));
        let mut actions = Vec::new();
        loop {
            let frame = recv(&mut stream, Duration::from_secs(3)).expect("IPC barrier");
            match frame["type"].as_str() {
                Some("rule_checked") => break,
                Some("action") => {
                    assert_eq!(frame["kind"], "open_url");
                    assert_eq!(frame["url"], "https://www.wikipedia.org");
                    actions.push(frame["id"].clone());
                    // The daemon sees an interrupted action. There is no client that can open the URL.
                    send(&mut stream, json!({"type":"action_result","id":frame["id"],"ok":false,"error":"interrupted","t_done":now_ms()}));
                }
                Some("capture_screen" | "act" | "choice_card") => panic!("unexpected effect during held IPC"),
                _ => {}
            }
        }
        assert_eq!(actions.len(), expected);
    };

    // Establish the connection before using its clock to stamp speech.
    round(vec![], 0);
    round(vec![held(1, false, Some(now_ms()))], 0);
    let final_frame = held(1, true, Some(now_ms()));
    round(vec![final_frame.clone()], 1);
    round(vec![json!({"type":"user_input","kind":"esc"}), final_frame, command(1), command(2)], 0);
    let mut speaking = held(5, true, Some(now_ms()));
    speaking["speaking"] = json!(true);
    let mut blank = held(6, true, Some(now_ms()));
    blank["text"] = json!("  ... ");
    round(vec![held(3, true, None), held(4, true, Some(now_ms() - 60_000.0)), speaking, blank,
        held(7, true, Some(now_ms() + 60_000.0)), command(8)], 0);
    round(vec![held(3, true, Some(now_ms())), held(8, true, Some(now_ms()))], 0);
    round(vec![json!({"type":"listen","on":true}), command(9)], 1);
    round(vec![json!({"type":"listen","on":false}), transcript(10, "Robin, open Wikipedia", true, Some(now_ms()))], 1);
}

#[test]
fn wake_word_opens_calculator_and_others_are_ignored() {
    assert!(Path::new("/System/Applications/Calculator.app").exists(), "needs Calculator.app");
    let (_d, mut s, audit) = start();
    send(&mut s, serde_json::json!({"type":"hello","version":"test","pid":1}));
    send(&mut s, serde_json::json!({"type":"future","x":1}));

    send(&mut s, transcript(1, "Robin", false, None));
    std::thread::sleep(Duration::from_millis(40));
    send(&mut s, transcript(1, "Robin, open", false, None));
    std::thread::sleep(Duration::from_millis(40));
    let se = now_ms();
    send(&mut s, transcript(1, "Robin, open Calculator", false, None));
    let last = Instant::now();
    // the speaker pauses after the command words: the recogniser text is unchanged, the speech end is known
    std::thread::sleep(Duration::from_millis(20));
    send(&mut s, transcript(1, "Robin, open Calculator", false, Some(se)));

    let mut got = None;
    while last.elapsed() < Duration::from_millis(1000) {
        let left = Duration::from_millis(1000).saturating_sub(last.elapsed()).max(Duration::from_millis(1));
        match recv(&mut s, left) {
            Some(m) if m["type"] == "action" => { got = Some((m, last.elapsed())); break; }
            Some(_) => continue,
            None => break,
        }
    }
    let (m, dt) = got.expect("no action arrived");
    assert_eq!(m["kind"], "open_app");
    assert!(m["path"].as_str().unwrap().ends_with("Calculator.app"));
    assert!(dt < Duration::from_millis(400), "action took {dt:?}");
    let id = m["id"].as_str().unwrap().to_string();
    send(&mut s, serde_json::json!({"type":"action_result","id":id,"ok":true,"error":null,"t_done":now_ms()}));

    // wait out the follow-up window, then speak without a wake word
    std::thread::sleep(Duration::from_millis(8300));
    send(&mut s, transcript(2, "open Calculator", true, Some(now_ms())));
    let mut saw_action = false;
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(600) {
        if let Some(m) = recv(&mut s, Duration::from_millis(100)) {
            if m["type"] == "action" { saw_action = true; }
        }
    }
    assert!(!saw_action, "action for utterance without wake word");

    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(log.contains("\"kind\":\"open_app\"") && log.contains("\"ignored\""), "{log}");
    assert!(!log.to_lowercase().contains("robin,"), "transcript leaked into audit");
}

#[test]
fn second_daemon_in_the_same_directory_exits_with_status_2() {
    let (d, mut s, _audit) = start();
    let out = robind(&d.dir).arg("--audit").arg(d.dir.join("audit2.jsonl")).stderr(std::process::Stdio::piped()).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already running"));
    // the first daemon still owns its socket and answers
    send(&mut s, transcript(1, "Robin, open Calculator", true, Some(now_ms())));
    let mut got = false;
    for _ in 0..10 {
        if let Some(m) = recv(&mut s, Duration::from_millis(300)) { if m["type"] == "action" { got = true; break; } } else { break; }
    }
    assert!(got, "live daemon lost its socket");
}

#[test]
fn settings_state_comes_on_connect_and_answers_a_reload_with_the_file_in_use() {
    let (d, mut s, audit) = start();
    let first = next(&mut s, "settings_state", 2000).expect("sent on connect");
    assert_eq!((&first["reply_to"], &first["settings_file"]["state"]), (&serde_json::Value::Null, &"missing".into()));
    assert_eq!(first["settings"]["speak_answers"], serde_json::json!({"value": true, "source": "default", "problem": null}));
    assert_eq!(first["settings"]["brain"]["source"], "env");
    assert_eq!(next(&mut s, "settings_state", 300), None, "one per connection");

    std::fs::write(d.dir.join("settings.json"), "{\"speak_answers\": false}\n").unwrap();
    std::fs::create_dir_all(d.dir.join("Robin")).unwrap();
    std::fs::write(d.dir.join("Robin/rules.md"), "## Never\n- send in `Mail`\n").unwrap();
    let t0 = Instant::now();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":7}));
    let m = next(&mut s, "settings_state", 2000).expect("an answer");
    assert!(t0.elapsed() < Duration::from_millis(300), "{:?}", t0.elapsed());
    assert_eq!(m["reply_to"], 7);
    // printf '{"speak_answers": false}\n' | shasum -a 256
    assert_eq!(m["settings_file"], serde_json::json!({"state": "ok", "in_use": "file", "rev": "75c874188874a4b7"}));
    assert_eq!(m["settings"]["speak_answers"], serde_json::json!({"value": false, "source": "file", "problem": null}));
    assert_eq!(m["rules"]["never"], serde_json::json!([{"text": "send in `Mail`", "words": ["send"], "app": "Mail"}]));

    send(&mut s, serde_json::json!({"type":"rule_check","id":8,"text":"write in `Notes`"}));
    let m = next(&mut s, "rule_checked", 1000).unwrap();
    assert_eq!((&m["id"], &m["words"], &m["app"]), (&8.into(), &serde_json::json!(["write"]), &"Notes".into()));

    let log = std::fs::read_to_string(&audit).unwrap();
    let settings: Vec<serde_json::Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|v: &serde_json::Value| v["kind"] == "settings").collect();
    assert_eq!(settings.len(), 1, "{log}");
    assert_eq!((&settings[0]["event"], &settings[0]["ok"]), (&"reload".into(), &true.into()));
    assert!(!log.contains("Mail") && !log.contains("Notes") && !log.contains("speak_answers"), "{log}");
}

/// A bar that comes before the part of robind that takes its words must not wait for an answer, and nothing it sends may
/// cost the connection.
#[test]
fn typed_words_are_answered_and_every_new_message_is_taken() {
    let (_d, mut s, audit) = start();
    let sent: serde_json::Value = serde_json::from_str(include_str!("fixtures/contracts.json")).unwrap();
    for m in sent["to_daemon"].as_object().unwrap().values() {
        send(&mut s, m.clone());
    }
    assert_eq!(next(&mut s, "typed_ok", 2000).expect("an answer"), serde_json::json!({"type": "typed_ok", "id": "t1", "as": "task"}));
    send(&mut s, serde_json::json!({"type": "settings_reload", "id": 5}));
    assert_eq!(state_when(&mut s, "the connection stays", |m| m["reply_to"] == 5)["v"], 1);
    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(!log.contains("Dana") && !log.contains("9f3a0c12") && !log.contains("Delete this note"), "{log}");
}

#[test]
fn voice_accuracy_better_frame_reaches_only_the_matching_literal_write() {
    use serde_json::json;
    let home = tempfile::Builder::new().prefix("va").tempdir().unwrap();
    let dir = home.path();
    let sock = dir.join("r.sock");
    let audit = dir.join("audit");
    let log = dir.join("daemon.log");
    let child = Command::new(env!("CARGO_BIN_EXE_robind"))
        .arg("--socket").arg(&sock).arg("--audit").arg(&audit)
        .env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/bin:/bin")
        .env("HOME", dir)
        .env("CFFIXED_USER_HOME", dir)
        .env("ROBIN_SETTINGS", dir.join("settings.json"))
        .env("ROBIN_EVAL", "1")
        .env("ROBIN_BRAIN", "claude")
        .env("ROBIN_CLAUDE", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.py"))
        .env("ROBIN_CODEX", dir.join("no-codex"))
        .env("ROBIN_SECURITY", dir.join("no-keychain"))
        .env("ROBIN_LOOK_SPARES", "0")
        .env("ROBIN_HANDS_FORMAT", "json")
        .env("FAKE_TASK", "the colur looks good")
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn().unwrap();
    let daemon = Daemon { child, dir: home.keep() };
    let mut stream = connect(&sock);
    let state = next(&mut stream, "settings_state", 2500).expect("connect state");
    assert_eq!(state["settings"]["voice_accuracy"]["value"], "apple");
    send(&mut stream, json!({"type":"hello","version":"test"}));
    send(&mut stream, json!({"type":"speech","lang":"en-IN","wanted":"en-IN"}));

    for (utterance, setting, expect) in [(47, "apple", "the colur looks good"), (53, "best", "the colour looks good")] {
        std::fs::write(daemon.dir.join("settings.json"), json!({"voice_accuracy":setting}).to_string()).unwrap();
        send(&mut stream, json!({"type":"settings_reload","id":utterance}));
        let state = next(&mut stream, "settings_state", 2500).expect("settings reload");
        assert_eq!(state["reply_to"], utterance);
        assert_eq!(state["settings"]["voice_accuracy"]["value"], setting);

        let mut first = transcript(utterance, "Robin, write to Dana that the colur looks good", true, Some(now_ms() - 100.0));
        first["refining"] = json!("en-IN");
        send(&mut stream, first.clone());
        // A candidate may arrive before the first model response. Neither an old raw ID nor an engine ID may match.
        send(&mut stream, json!({"type":"transcript_better","utterance":utterance - 1,
            "text":"Robin, stop","lang":"en-IN","t_heard":first["t_heard"]}));
        send(&mut stream, json!({"type":"transcript_better","utterance":utterance,
            "text":"Robin, write to Dana that the colour looks good","lang":"en-IN","t_heard":first["t_heard"]}));
        let capture = next(&mut stream, "capture_screen", 2500).expect("the first final starts the task");
        send(&mut stream, json!({"type":"screen","id":capture["id"],"task":capture["task"],
            "image_b64":"QUJDRA==","media_type":"image/jpeg","width":100,"height":100,"scale":1,
            "display":{"x":0,"y":0,"w":100,"h":100},"front_app":"Notes","window_title":"Untitled",
            "snapshot":"s1","t_captured":now_ms(),
            "elements":[{"id":"e1","role":"AXTextArea","label":"Body","frame":{"x":0,"y":0,"w":90,"h":90},"focused":true}]}));
        let act = next(&mut stream, "act", 5000).expect("one act sent to the fake app");
        assert_eq!(act["action"]["kind"], "type");
        assert_eq!(act["action"]["text"], expect);
        send(&mut stream, json!({"type":"task","do":"stop"}));
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let left = until.checked_duration_since(Instant::now()).expect("task stopped");
            let frame = recv(&mut stream, left).expect("stopped state");
            assert_ne!(frame["type"], "act");
            if frame["type"] == "task_state" && frame["phase"] == "stopped" { break; }
        }
    }
    for path in [audit, log] {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(!text.contains("colur") && !text.contains("colour") && !text.contains("Dana"), "private words reached a record");
    }
}

#[test]
fn explicit_english_reload_reaches_daemon_approvals() {
    use serde_json::json;

    let dir = tempfile::Builder::new().prefix("r-en-").tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Robin")).unwrap();
    std::fs::write(dir.path().join("Robin/rules.md"), "## Ask first\n- type hello\n").unwrap();
    let child = robind(dir.path())
        .arg("--audit").arg(dir.path().join("audit.jsonl"))
        .env("ROBIN_EVAL", "1")
        .env("ROBIN_HANDS_FORMAT", "json")
        .env("FAKE_TASK", "hello")
        .spawn().unwrap();
    let d = Daemon { child, dir: dir.keep() };
    let mut s = connect(&d.dir.join("r.sock"));
    let first = next(&mut s, "settings_state", 2000).expect("sent on connect");
    assert_eq!(first["english_locales"], json!(["en-US", "en-GB"]));
    assert_eq!(first["settings"]["voice_language"]["value"], json!(null));

    for (id, input, value, problem) in [
        (1, "en-AU", None, Some("value")),
        (2, "de-DE", None, Some("value")),
        (3, "EN_us", Some("en-US"), None),
        (4, "EN_gb", Some("en-GB"), None),
    ] {
        let state = set(&d, &mut s, id, json!({"voice_language": input}));
        let source = if problem.is_some() { "default" } else { "file" };
        assert_eq!(state["settings"]["voice_language"], json!({"value": value, "source": source, "problem": problem}));
    }

    send(&mut s, json!({"type":"speech","lang":"en-GB","wanted":"en-GB"}));
    let start_task = |s: &mut UnixStream, id: &str| {
        send(s, json!({"type":"typed","id":id,"text":"open Notes and write hello","pasted":[],"t":now_ms()}));
        let capture = next(s, "capture_screen", 5000).expect("task requests its screen");
        send(s, json!({"type":"screen","id":capture["id"],"task":capture["task"],"image_b64":"QUJDRA==",
            "media_type":"image/jpeg","width":100,"height":100,"scale":1,"display":{"x":0,"y":0,"w":100,"h":100},
            "front_app":"Notes","window_title":"Untitled","snapshot":"s1","t_captured":now_ms(),
            "elements":[{"id":"e1","role":"AXTextArea","label":"Body","frame":{"x":0,"y":0,"w":90,"h":90},"focused":true,"enabled":true}]}));
        next(s, "choice_card", 5000).expect("the action needs approval")
    };
    let say_yes = |s: &mut UnixStream, utterance, lang: Option<&str>| {
        let mut t = transcript(utterance, "Robin, yes", true, Some(now_ms()));
        if let Some(lang) = lang {
            t["lang"] = json!(lang);
        }
        send(s, t);
    };
    let refuse = |s: &mut UnixStream| {
        let card = next(s, "card", 2000).expect("the daemon asks for a click");
        assert!(card["text"].as_str().unwrap().contains("spoken yes"));
    };

    let card = start_task(&mut s, "t1");
    set(&d, &mut s, 5, json!({"voice_language":"en-US"}));
    set(&d, &mut s, 6, json!({"voice_language":"en-GB"}));
    say_yes(&mut s, 1, Some("en-GB"));
    refuse(&mut s);
    send(&mut s, json!({"type":"choice","id":card["id"],"ok":false}));
    play(&mut s, "the stale card can still be cancelled", |m| m["type"] == "task_state" && m["phase"] == "stopped");

    send(&mut s, json!({"type":"speech","lang":"en-US","wanted":"en-GB"}));
    let card = start_task(&mut s, "t2");
    say_yes(&mut s, 2, None);
    refuse(&mut s);
    send(&mut s, json!({"type":"choice","id":card["id"],"ok":false}));
    play(&mut s, "the fallback card can still be cancelled", |m| m["type"] == "task_state" && m["phase"] == "stopped");

    send(&mut s, json!({"type":"speech","lang":"en-GB","wanted":"en-GB"}));
    start_task(&mut s, "t3");
    say_yes(&mut s, 3, None);
    let act = next(&mut s, "act", 2000).expect("matching speech approves the new card");
    assert_eq!((act["action"]["kind"].as_str(), act["action"]["text"].as_str()), (Some("type"), Some("hello")));
}

/// A whole task that types "hello": `ask` starts it. Returns the states it told of, by phase.
fn typed_hello(ask: serde_json::Value) -> Vec<String> {
    let dir = temp_dir();
    let (audit, log) = (dir.join("audit.jsonl"), dir.join("log"));
    let child = robind(&dir).arg("--audit").arg(&audit).env("FAKE_TASK", "hello").stderr(std::fs::File::create(&log).unwrap()).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, ask);
    let (mut phases, mut typed) = (vec![], 0);
    let until = Instant::now() + Duration::from_secs(30);
    let end = loop {
        assert!(Instant::now() < until, "no end: {phases:?}, typed {typed}");
        let Some(m) = recv(&mut s, Duration::from_secs(10)) else { continue };
        match m["type"].as_str().unwrap() {
            "capture_screen" => send(&mut s, serde_json::json!({"type": "screen", "id": m["id"], "image_b64": "QUJDRA==", "media_type": "image/jpeg",
                "width": 100, "height": 100, "display": {"x": 0, "y": 0, "w": 100, "h": 100}, "scale": 1, "front_app": "Notes",
                "window_title": "Untitled", "snapshot": "s1", "t_captured": now_ms(),
                "elements": [{"id": "e1", "role": "AXTextArea", "label": "Body", "frame": {"x": 0, "y": 0, "w": 90, "h": 90}, "focused": true, "enabled": true}]})),
            "act" => {
                assert_eq!((m["action"]["kind"].as_str(), m["action"]["text"].as_str()), (Some("type"), Some("hello")));
                typed += 1;
                send(&mut s, serde_json::json!({"type": "act_result", "id": m["id"], "ok": true, "t_done": now_ms()}));
            }
            "task_state" => {
                phases.push(m["phase"].as_str().unwrap().to_string());
                if phases.last().is_some_and(|p| p != "working") {
                    break m;
                }
            }
            _ => {}
        }
    };
    assert_eq!((typed, end["say"].as_str(), end["actions"].as_u64()), (1, Some("Typed it."), Some(1)));
    for f in [&audit, &log] {
        let text = std::fs::read_to_string(f).unwrap();
        assert!(!text.is_empty() && !text.contains("hello") && !text.contains("Typed it"), "{text}");
    }
    phases.dedup();
    phases
}

#[test]
fn a_typed_task_and_a_spoken_one_run_to_their_end_and_no_log_has_their_words() {
    // An app that knows `typed`, and one from before it, which sends speech and drops `task_state`.
    for ask in [serde_json::json!({"type": "typed", "id": "t1", "text": "open Notes and write hello", "pasted": [], "t": now_ms()}),
        transcript(1, "Robin, write hello", true, Some(now_ms()))] {
        assert_eq!(typed_hello(ask), ["working", "done"]);
    }
}

/// Hands in lines mode through the real daemon, a fake `claude` and a fake app: the first line of a turn runs while the model
/// still writes the rest, the next turn goes to the same conversation and hears only what changed, and no log has a word
/// of the task.
#[test]
fn a_lines_task_runs_a_line_while_the_model_still_writes_and_its_next_turn_hears_only_what_changed() {
    let dir = temp_dir();
    let (audit, log, model) = (dir.join("audit.jsonl"), dir.join("log"), dir.join("model.log"));
    let turns = serde_json::json!([["click e1\n", "look\n"], ["done \"Made it bold.\"\n"]]);
    let child = robind(&dir)
        .arg("--audit").arg(&audit)
        .env("ROBIN_HANDS_FORMAT", "lines")
        .env("FAKE_LINES", turns.to_string())
        .env("FAKE_HOLD", "1.5")
        .env("FAKE_LINES_LOG", &model)
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, serde_json::json!({"type": "typed", "id": "t1", "text": "press the Bold button", "pasted": [], "t": now_ms()}));
    let (mut looks, mut acts, mut phases) = (0, vec![], vec![]);
    let began = Instant::now();
    let until = began + Duration::from_secs(40);
    let end = loop {
        assert!(Instant::now() < until, "no end: looks {looks}, acts {acts:?}, phases {phases:?}");
        let Some(m) = recv(&mut s, Duration::from_secs(10)) else { continue };
        match m["type"].as_str().unwrap() {
            "capture_screen" => {
                looks += 1;
                // The second look shows the button pressed.
                let state = if looks > 1 { serde_json::json!("on") } else { serde_json::Value::Null };
                send(&mut s, serde_json::json!({"type": "screen", "id": m["id"], "task": m["task"], "image_b64": "QUJDRA==", "media_type": "image/jpeg",
                    "width": 100, "height": 100, "display": {"x": 0, "y": 0, "w": 100, "h": 100}, "scale": 1, "front_app": "Notes", "pid": 1, "window": 1,
                    "window_title": "Untitled", "snapshot": format!("s{looks}"), "hash": format!("h{looks}"), "t_captured": now_ms(),
                    "elements": [{"id": "e1", "role": "AXButton", "label": "Bold", "state": state, "frame": {"x": 10, "y": 10, "w": 30, "h": 10}, "enabled": true},
                        {"id": "e2", "role": "AXButton", "label": "Italic", "frame": {"x": 50, "y": 10, "w": 30, "h": 10}, "enabled": true}]}));
            }
            "act" => {
                acts.push(m["action"]["kind"].as_str().unwrap().to_string());
                assert_eq!((m["action"]["kind"].as_str(), m["action"]["el"].as_str()), (Some("press"), Some("e1")));
                let written = std::fs::read_to_string(&model).unwrap_or_default();
                assert!(written.contains("turn 0") && !written.contains("end 0"), "the line ran while the model still wrote, {:?} after the ask: {written}", began.elapsed());
                send(&mut s, serde_json::json!({"type": "act_result", "id": m["id"], "ok": true, "t_done": now_ms(),
                    "after": {"pid": 1, "app": "Notes", "window": 1, "title": "Untitled"}}));
            }
            "task_state" => {
                phases.push(m["phase"].as_str().unwrap().to_string());
                if phases.last().is_some_and(|p| p != "working") {
                    break m;
                }
            }
            _ => {}
        }
    };
    assert_eq!((acts.len(), looks, end["phase"].as_str(), end["say"].as_str()), (1, 2, Some("done"), Some("Made it bold.")), "{phases:?}");
    let written: Vec<String> = std::fs::read_to_string(&model).unwrap().lines().map(String::from).collect();
    let first = |what: &str| written.iter().find(|l| l.starts_with(what)).unwrap_or_else(|| panic!("{what} in {written:?}")).clone();
    let (t0, t1) = (first("turn 0"), first("turn 1"));
    let pid = |l: &str| l.split_whitespace().nth(3).unwrap().to_string();
    assert_eq!(pid(&t0), pid(&t1), "the task kept its conversation: {written:?}");
    assert!(t0.ends_with("goal True changes False"), "{t0}");
    assert!(t1.ends_with("goal False changes True"), "the next turn hears only what changed: {t1}");
    for f in [&audit, &log] {
        let text = std::fs::read_to_string(f).unwrap().to_lowercase();
        assert!(!text.is_empty() && !text.contains("bold") && !text.contains("made it"), "{text}");
    }
}

#[test]
fn an_open_settings_window_hears_of_a_change_until_it_closes() {
    let (d, mut s, _audit) = start();
    next(&mut s, "settings_state", 2000).expect("sent on connect");
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    assert_eq!(next(&mut s, "settings_state", 2000).unwrap()["reply_to"], 1);
    std::fs::write(d.dir.join("settings.json"), "{\"ambient_help\": true}").unwrap();
    let m = state_when(&mut s, "an edit by hand is in use", |m| m["settings"]["ambient_help"]["value"] == true);
    assert_eq!(m["reply_to"], serde_json::Value::Null);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":false}));
    std::thread::sleep(Duration::from_millis(100));
    std::fs::write(d.dir.join("settings.json"), "{}").unwrap();
    assert_eq!(next(&mut s, "settings_state", 3500), None);
}

/// Asks about the screen and returns whether the answer on the card was also said.
fn answer_is_spoken(s: &mut UnixStream, utterance: i64) -> bool {
    answer(s, utterance).1
}

/// Asks about the screen, which the app sends.
fn ask(s: &mut UnixStream, utterance: i64, words: &str) {
    send(s, transcript(utterance, words, true, Some(now_ms() - 50.0)));
    let id = next(s, "capture_screen", 5000).expect("a look")["id"].clone();
    send(s, serde_json::json!({"type":"screen","id":id,"image_b64":"QUJDRA==","media_type":"image/jpeg","width":100,"height":100,
        "display":{"x":0,"y":0,"w":100,"h":100},"scale":1,"pointer":{"x":1,"y":1},"front_app":"Notes","t_captured":now_ms()}));
}

/// Asks what the window says. The answer's id, and whether it was sent to be said.
fn answer(s: &mut UnixStream, utterance: i64) -> (String, bool) {
    ask(s, utterance, "Robin, what does this window say?");
    let mut spoken = false;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        match recv(s, Duration::from_secs(1)) {
            // `an.` speech is sent just before its card.
            Some(m) if m["type"] == "speak" => spoken |= m["id"].as_str().unwrap().starts_with("an."),
            Some(m) if m["type"] == "card" => {
                assert_eq!(m["text"], "A shopping list.");
                return (m["id"].as_str().expect("the answer has an id to close").to_string(), spoken);
            }
            _ => {}
        }
    }
    panic!("no answer");
}

/// The app reports Esc after robind sent the whole answer, the order in which the conversation used to open.
#[test]
fn after_esc_on_an_answer_talk_in_the_room_is_not_for_robin() {
    let dir = temp_dir();
    let child = robind(&dir).arg("--audit").arg(dir.join("audit.jsonl")).env("FAKE_SAY", "A shopping list.").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let closed_then_spoke = |s: &mut UnixStream, closed: &str, said: &str, ok: bool| {
        send(s, serde_json::json!({"type":"card_closed","id":closed}));
        send(s, serde_json::json!({"type":"spoke","id":format!("an.{said}"),"ok":ok}));
    };
    let causes = |s: &mut UnixStream, utterance: i64, words: &str, what: &str| {
        send(s, transcript(utterance, words, true, Some(now_ms() - 50.0)));
        next(s, what, 1500).is_some()
    };
    let (first, spoken) = answer(&mut s, 1);
    assert!(spoken);
    closed_then_spoke(&mut s, &first, &first, false);
    assert!(!causes(&mut s, 2, "What is in the second line?", "capture_screen"), "no question is asked");
    assert!(!causes(&mut s, 3, "open Calculator", "action"), "no app opens");
    let (second, _) = answer(&mut s, 4);
    closed_then_spoke(&mut s, &first, &second, true);
    assert!(causes(&mut s, 5, "What is in the second line?", "capture_screen"), "Esc on an older answer leaves the newer one its conversation");
}

/// Esc while the text still arrives, on the first question and on a follow-up in an open conversation.
#[test]
fn after_esc_on_a_growing_answer_talk_in_the_room_is_not_for_robin() {
    let dir = temp_dir();
    let child = robind(&dir).arg("--audit").arg(dir.join("audit.jsonl")).env("FAKE_SAY", "A shopping list.").env("FAKE_HOLD", "2").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let opens_an_app_after_esc = |s: &mut UnixStream, utterance: i64| {
        let id = next(s, "card_text", 10_000).expect("the text grows")["id"].clone();
        send(s, serde_json::json!({"type":"card_closed","id":id}));
        send(s, transcript(utterance, "open Calculator", true, Some(now_ms() - 50.0)));
        next(s, "action", 1500).is_some()
    };
    ask(&mut s, 1, "Robin, what does this window say?");
    assert!(!opens_an_app_after_esc(&mut s, 2), "the first question");
    answer(&mut s, 3);
    ask(&mut s, 4, "What is in the second line?");
    assert!(!opens_an_app_after_esc(&mut s, 5), "a follow-up");
}

#[test]
fn robin_quiet_mutes_answers_and_stays_after_a_restart_once_the_app_wrote_it() {
    let run = |dir: &Path| {
        robind(dir).arg("--audit").arg(dir.join("audit.jsonl")).env("FAKE_SAY", "A shopping list.").spawn().unwrap()
    };
    let dir = temp_dir();
    let mut d = Daemon { child: run(&dir), dir };
    let sock = d.dir.join("r.sock");
    let mut s = connect(&sock);
    assert!(answer_is_spoken(&mut s, 1), "answers are said by default");

    send(&mut s, transcript(2, "Robin, quiet.", true, Some(now_ms() - 50.0)));
    let m = next(&mut s, "settings_set", 2000).expect("the app is asked to keep it");
    assert_eq!(m, serde_json::json!({"type": "settings_set", "key": "speak_answers", "value": false}));
    assert!(!answer_is_spoken(&mut s, 3), "muted at once");

    // What the app does with it.
    std::fs::write(d.dir.join("settings.json"), "{\"speak_answers\": false}").unwrap();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":1}));
    assert_eq!(next(&mut s, "settings_state", 2000).unwrap()["settings"]["speak_answers"]["value"], false);
    drop(s);
    d.child.kill().unwrap();
    d.child.wait().unwrap();
    d.child = run(&d.dir);
    let mut s = connect(&sock);
    assert!(!answer_is_spoken(&mut s, 1), "still muted after a restart");
}

#[test]
fn robin_quiet_shows_while_the_app_cannot_write_it_and_a_repaired_file_ends_it() {
    let dir = temp_dir();
    let file = dir.join("settings.json");
    const GOOD: &str = "{\"speak_answers\": true}";
    std::fs::write(&file, GOOD).unwrap();
    let child = robind(&dir).arg("--audit").arg(dir.join("audit.jsonl")).env("FAKE_SAY", "A shopping list.").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    std::fs::write(&file, "{\"speak_answers\": ").unwrap();
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, "the file is broken", |m| m["settings_file"]["state"] == "not_json" && m["settings"]["speak_answers"]["value"] == true);

    send(&mut s, transcript(1, "Robin, quiet.", true, Some(now_ms() - 50.0)));
    assert_eq!(next(&mut s, "settings_set", 2000).expect("the app is asked to keep it")["value"], false);
    state_when(&mut s, "Robin is quiet", |m| m["settings"]["speak_answers"]["value"] == false);
    // Nothing was written: reading the same files again is no reason to speak.
    send(&mut s, serde_json::json!({"type":"settings_reload","id":2}));
    assert_eq!(state_when(&mut s, "the reload is answered", |m| m["reply_to"] == 2)["settings"]["speak_answers"]["value"], false);

    std::fs::write(&file, GOOD).unwrap();
    state_when(&mut s, "the file counts again", |m| m["settings_file"]["state"] == "ok" && m["settings"]["speak_answers"]["value"] == true);
    assert!(answer_is_spoken(&mut s, 2));

    // The app can't write a good file either. The user then writes it again as it was.
    send(&mut s, transcript(3, "Robin, quiet.", true, Some(now_ms() - 50.0)));
    state_when(&mut s, "Robin is quiet again", |m| m["settings"]["speak_answers"]["value"] == false);
    std::fs::write(&file, GOOD).unwrap();
    state_when(&mut s, "the file counts once more", |m| m["settings"]["speak_answers"]["value"] == true);
}

#[test]
fn what_did_i_miss_says_when_notification_summaries_are_off() {
    let (d, mut s, _) = start();
    let mut ask = |u: i64| {
        send(&mut s, transcript(u, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        next(&mut s, "card", 5000).expect("an answer")["text"].as_str().unwrap().to_string()
    };
    assert_eq!(ask(1), "Notification summaries are off, so I can\u{2019}t tell. Turn them on in Settings, Privacy.");
    std::fs::write(d.dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    let t0 = Instant::now();
    let mut u = 2;
    // What came while they were off was not read, so not "Nothing needs you".
    while ask(u) != "No notifications since you turned summaries on. I can\u{2019}t tell what came before." {
        assert!(t0.elapsed() < Duration::from_secs(10), "the setting is on now");
        std::thread::sleep(Duration::from_millis(200));
        u += 1;
    }
}

/// The next plain card's text, and when it came.
fn card(s: &mut UnixStream, ms: u64) -> Option<(String, Instant)> {
    next(s, "card", ms).map(|m| (m["text"].as_str().unwrap().to_string(), Instant::now()))
}

/// The next card of any kind.
fn recv_card(s: &mut UnixStream, ms: u64) -> Option<serde_json::Value> {
    let until = Instant::now() + Duration::from_millis(ms);
    while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        let m = recv(s, left)?;
        if ["card", "choice_card", "ambient_card"].iter().any(|k| m["type"] == *k) {
            return Some(m);
        }
    }
    None
}

/// "A shopping list." is on screen for 8 s.
const ANSWER_UP: Duration = Duration::from_millis(7500);

#[test]
fn a_card_nobody_asked_for_waits_until_the_answer_has_gone() {
    let dir = temp_dir();
    let child = robind(&dir).env("FAKE_SAY", "A shopping list.").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    answer(&mut s, 1);
    let shown = Instant::now();
    std::fs::create_dir_all(d.dir.join("Robin")).unwrap();
    std::fs::write(d.dir.join("Robin/rules.md"), "## Quiet hours\n- when I sleep\n").unwrap();
    // The rules are read within 2 s. A message then wakes the daemon, which still waits, and after it nothing does.
    std::thread::sleep(Duration::from_secs(3));
    send(&mut s, serde_json::json!({"type":"settings_reload","id":2}));
    let (text, at) = card(&mut s, 20_000).expect("it comes later");
    assert_eq!(text, "I can\u{2019}t follow 1 line under Quiet hours in rules.md.");
    assert!(at - shown > ANSWER_UP, "{:?}", at - shown);
    assert_eq!(card(&mut s, 3000), None, "once");
}

#[test]
fn an_agents_card_waits_until_the_error_of_a_question_that_ran_out_of_time_was_read() {
    let (d, mut s, _) = start();
    send(&mut s, transcript(1, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
    next(&mut s, "capture_screen", 5000).expect("a look");
    // The screen never comes. An agent asks for the user meanwhile.
    let mut hook = UnixStream::connect(d.dir.join("agents.sock")).unwrap();
    send(&mut hook, serde_json::json!({"type":"agent_event","agent":"codex","session":"s1","cwd":"/work/api","kind":"needs_input"}));
    let error = recv_card(&mut s, 10_000).expect("the question ends");
    let shown = Instant::now();
    assert_eq!((&error["type"], &error["error"]), (&"card".into(), &true.into()), "{error}");
    let agent = recv_card(&mut s, 20_000).expect("the agent's card comes later");
    assert_eq!(agent["text"], "Codex in api is waiting for you.");
    let up = Duration::from_millis(error["ttl_ms"].as_u64().unwrap() - 500);
    assert!(shown.elapsed() > up, "{:?}", shown.elapsed());
    assert_eq!(recv_card(&mut s, 3000), None, "once");
}

#[test]
fn a_question_that_waits_for_its_answer_is_told_when_summaries_are_turned_off() {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    let child = robind(&dir).env("FAKE_DELAY", "60").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, serde_json::json!({"type":"notification","app":"Mail","title":"Dana","body":"The slides, please.","t":now_ms()}));
    send(&mut s, transcript(1, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
    while next(&mut s, "presence", 5000).expect("it checks")["label"] != "Checking your notifications\u{2026}" {}
    std::fs::write(d.dir.join("settings.json"), "{\"notification_summaries\": false}").unwrap();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":2}));
    assert_eq!(next(&mut s, "presence", 5000).expect("the mark ends")["state"], "idle");
    let (text, _) = card(&mut s, 5000).expect("an answer");
    assert_eq!(text, "Notification summaries are off, so I can\u{2019}t tell. Turn them on in Settings, Privacy.");
}

#[test]
fn a_notification_is_forgotten_when_its_app_comes_onto_the_ignore_list() {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    let child = robind(&dir).env("FAKE_DELAY", "1").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let mut u = 0;
    let mut miss = |s: &mut UnixStream| {
        u += 1;
        send(s, transcript(u, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        card(s, 20_000).expect("an answer").0
    };
    send(&mut s, serde_json::json!({"type":"notification","app":"Signal","title":"Dana","body":"See you at 8.","t":now_ms()}));
    assert!(miss(&mut s).ends_with("\nSignal: Dana"));
    std::fs::create_dir_all(d.dir.join("Robin")).unwrap();
    std::fs::write(d.dir.join("Robin/rules.md"), "## Ignore apps\n- Signal\n").unwrap();
    let t0 = Instant::now();
    while miss(&mut s) != "Nothing needs you. No notifications since Robin started." {
        assert!(t0.elapsed() < Duration::from_secs(20), "the rules are read within 2 s");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
fn a_notification_is_also_forgotten_when_the_list_has_an_everyday_name_of_its_app() {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    let child = robind(&dir).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, serde_json::json!({"type":"notification","app":"Mail","title":"Dana","body":"The slides, please.","t":now_ms()}));
    std::fs::create_dir_all(d.dir.join("Robin")).unwrap();
    std::fs::write(d.dir.join("Robin/rules.md"), "## Ignore apps\n- the Mail app\n").unwrap();
    // The rules are read within 2 s, while nothing else wakes the daemon.
    std::thread::sleep(Duration::from_secs(3));
    send(&mut s, transcript(1, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
    assert_eq!(card(&mut s, 20_000).expect("an answer").0, "Nothing needs you. No notifications since Robin started.");
}

#[test]
fn an_everyday_name_on_the_ignore_list_still_counts_after_another_line_changed() {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    std::fs::create_dir_all(dir.join("Robin")).unwrap();
    std::fs::write(dir.join("Robin/rules.md"), "## Ignore apps\n- the Mail app\n").unwrap();
    let child = robind(&dir).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let ask = |s: &mut UnixStream, u: i64| {
        send(s, transcript(u, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        card(s, 20_000).expect("an answer").0
    };
    // The answer shows that the rules of the start are in use.
    assert_eq!(ask(&mut s, 1), "Nothing needs you. No notifications since Robin started.");
    std::fs::write(d.dir.join("Robin/rules.md"), "## Ignore apps\n- the Mail app\n\n## Never\n- pay\n").unwrap();
    // The rules are read within 2 s, and the banner is the first to wake the daemon after that.
    std::thread::sleep(Duration::from_secs(3));
    send(&mut s, serde_json::json!({"type":"notification","app":"Mail","title":"Dana","body":"The slides, please.","t":now_ms()}));
    assert_eq!(ask(&mut s, 2), "Nothing needs you. No notifications since Robin started.");
}

#[test]
fn a_notification_is_also_forgotten_while_the_rules_cannot_be_read() {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), "{\"notification_summaries\": true}").unwrap();
    let child = robind(&dir).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let ask = |s: &mut UnixStream, u: i64| {
        send(s, transcript(u, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        // Not the card about the file, which comes by itself.
        std::iter::from_fn(|| card(s, 20_000)).map(|c| c.0).find(|t| !t.contains("Until you fix it")).expect("an answer")
    };
    send(&mut s, serde_json::json!({"type":"notification","app":"Signal","title":"Dana","body":"See you at 8.","t":now_ms()}));
    assert!(ask(&mut s, 1).ends_with("\nSignal: Dana"));
    // A folder in the file's place: a read error, also for root.
    let rules = d.dir.join("Robin/rules.md");
    std::fs::create_dir_all(&rules).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(ask(&mut s, 2), "I can\u{2019}t read rules.md, so I skip notifications and can\u{2019}t tell.");
    std::fs::remove_dir(&rules).unwrap();
    std::fs::write(&rules, "## Never\n- pay\n").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(ask(&mut s, 3), "Nothing needs you. No notifications since Robin started.");
}

#[test]
fn turning_spoken_answers_off_stops_the_one_being_said() {
    let dir = temp_dir();
    let child = robind(&dir).env("FAKE_SAY", "A shopping list.").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    assert!(answer_is_spoken(&mut s, 1));
    std::fs::write(d.dir.join("settings.json"), "{\"speak_answers\": false}").unwrap();
    send(&mut s, serde_json::json!({"type":"settings_reload","id":2}));
    next(&mut s, "speak_stop", 5000).expect("the voice stops");
}

#[test]
fn a_paused_task_still_says_so_after_another_command() {
    let (_d, mut s, _) = start();
    let mut say = |u: i64, text: &str| send(&mut s, transcript(u, text, true, Some(now_ms() - 50.0)));
    say(1, "Robin, type hello");
    say(2, "Robin, wait");
    say(3, "Robin, open Calculator");
    let id = next(&mut s, "action", 5000).expect("the app opens")["id"].clone();
    send(&mut s, serde_json::json!({"type":"action_result","id":id,"ok":true,"error":null,"t_done":now_ms()}));
    let mut marks = vec![];
    while let Some(m) = next(&mut s, "presence", 2500) {
        marks.push((m["state"].as_str().unwrap().to_string(), m["label"].as_str().unwrap_or("").to_string()));
    }
    let paused = ("heard".to_string(), "Paused. Say \u{201C}go on\u{201D}".to_string());
    assert!(marks.len() > 1 && marks.last() == Some(&paused), "{marks:?}");
}

/// The next `settings_state` that `want` holds for: an open settings window gets each change within a second.
fn state_when(s: &mut UnixStream, what: &str, want: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        match next(s, "settings_state", 1000) {
            Some(m) if want(&m) => return m,
            _ => {}
        }
    }
    panic!("no settings_state where {what}");
}

/// The answer to request `id`: its `ok` and `code`.
fn done(s: &mut UnixStream, id: i64) -> (bool, Option<String>) {
    let m = next(s, "settings_done", 20_000).expect("an answer");
    assert_eq!(m["id"], id, "{m}");
    (m["ok"].as_bool().unwrap(), m["code"].as_str().map(String::from))
}

fn code(c: &str) -> (bool, Option<String>) {
    (false, Some(c.into()))
}

const DONE: (bool, Option<String>) = (true, None);

/// The `kind: settings` records of the audit file, as event and result.
fn settings_audit(audit: &Path) -> Vec<(String, bool)> {
    std::fs::read_to_string(audit)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["kind"] == "settings")
        .map(|v| {
            assert_eq!(v.as_object().unwrap().len(), 4, "only t, kind, event and ok: {v}");
            (v["event"].as_str().unwrap().into(), v["ok"].as_bool().unwrap())
        })
        .collect()
}

fn program(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A codex whose sign-in works once the file `finish` is there. Until then a child does the waiting, as in the real one,
/// and the file `pids` has both process ids.
const FAKE_CODEX: &str = r#"case "$*" in
"login status") if [ -e "$HOME/account" ]; then echo "Logged in using ChatGPT" >&2; else echo "Not logged in" >&2; exit 1; fi ;;
login) if [ -e "$HOME/finish" ]; then touch "$HOME/account"; exit 0; fi
  sleep 300 & echo $$ $! > "$HOME/pids.tmp"; mv "$HOME/pids.tmp" "$HOME/pids"; wait ;;
*) exit 9 ;;
esac"#;

/// The process ids of the fake sign-in that runs. They are read once.
fn pids(dir: &Path) -> Vec<i32> {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if let Ok(t) = std::fs::read_to_string(dir.join("pids")) {
            std::fs::remove_file(dir.join("pids")).unwrap();
            return t.split_whitespace().map(|p| p.parse().unwrap()).collect();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the sign-in did not start");
}

fn up(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn gone(pids: &[i32]) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if !pids.iter().any(|p| up(*p)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn an_open_settings_window_hears_how_each_ai_is_signed_in() {
    let dir = temp_dir();
    program(&dir.join("codex"), "echo 'Logged in using an API key - sk-xx***xx' >&2");
    program(&dir.join("claude"), r#"echo '{"loggedIn": false, "authMethod": "none"}'; exit 1"#);
    let child = robind(&dir).env("ROBIN_CLAUDE", dir.join("claude")).arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let ai = |m: &serde_json::Value| (m["ai"]["codex"]["state"].clone(), m["ai"]["claude"]["state"].clone());
    let checking = ("checking".into(), "checking".into());
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), checking);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), checking, "the answer does not wait for the checks");
    let known = ("api_key".into(), "signed_out".into());
    state_when(&mut s, "both checks answered", |m| ai(m) == known);
    // A window that opens again shows what is known, not `checking`.
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
    assert_eq!(ai(&next(&mut s, "settings_state", 2000).unwrap()), known);
}

#[test]
fn a_sign_in_ends_with_its_child_on_cancel_and_when_the_app_goes() {
    let dir = temp_dir();
    program(&dir.join("codex"), FAKE_CODEX);
    let audit = dir.join("audit.jsonl");
    let child = robind(&dir).arg("--audit").arg(&audit).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let codex = |m: &serde_json::Value, state: &str| m["ai"]["codex"]["state"] == state;
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, "Codex is signed out", |m| codex(m, "signed_out"));

    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":2,"ai":"codex"}));
    let kids = pids(&d.dir);
    assert!(kids.len() == 2 && kids.iter().all(|k| up(*k)));
    state_when(&mut s, "the sign-in runs", |m| codex(m, "signing_in"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":3,"ai":"claude"}));
    assert_eq!(done(&mut s, 3), code("busy"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in_cancel","id":4}));
    assert_eq!(done(&mut s, 4), DONE);
    assert_eq!(done(&mut s, 2), code("cancelled"));
    assert!(gone(&kids), "still runs after Cancel");
    state_when(&mut s, "Codex is signed out again", |m| codex(m, "signed_out"));

    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":5,"ai":"codex"}));
    let kids = pids(&d.dir);
    drop(s);
    assert!(gone(&kids), "still runs without the app");

    let mut s = connect(&d.dir.join("r.sock"));
    // The lost one is over once its check answered. Its answer never reaches the new connection.
    let until = Instant::now() + Duration::from_secs(20);
    while settings_audit(&audit).len() < 3 {
        assert!(Instant::now() < until, "the lost sign-in never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut s, serde_json::json!({"type":"ai_sign_in_cancel","id":6}));
    assert_eq!(done(&mut s, 6), DONE, "also when nothing runs");
    std::fs::write(d.dir.join("finish"), "").unwrap();
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":7,"ai":"codex"}));
    assert_eq!(done(&mut s, 7), DONE);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":8,"on":true}));
    assert!(codex(&next(&mut s, "settings_state", 2000).unwrap(), "ready"));
    let want = [false, false, false, true].map(|ok| ("sign_in".to_string(), ok));
    assert_eq!(settings_audit(&audit), want, "busy, cancelled, lost, signed in");
}

/// A codex that has an account once `~/.codex/auth.json` is there, which works when the file says "new". Its app-server
/// looks in its own CODEX_HOME, so only through Robin's link.
const CODEX_WITH_SERVER: &str = r#"#!/usr/bin/env python3
import json, os, sys
own = os.path.join(os.environ["HOME"], ".codex", "auth.json")
args = " ".join(sys.argv[1:])
if args == "login status":
    print("Logged in using ChatGPT" if os.path.exists(own) else "Not logged in", file=sys.stderr)
elif args == "login":
    os.makedirs(os.path.dirname(own), exist_ok=True)
    with open(own + ".new", "w") as f:
        f.write("new")
    os.replace(own + ".new", own)
elif args == "app-server":
    for line in sys.stdin:
        m = json.loads(line)
        if "id" not in m:
            continue
        link = os.path.join(os.environ["CODEX_HOME"], "auth.json")
        works = os.path.exists(link) and open(link).read() == "new"
        account = {"account": {"type": "chatgpt"} if works else None}
        if m["method"] == "account/read" and not works:
            open(os.path.join(os.environ["HOME"], "refused"), "w").close()
        print(json.dumps({"id": m["id"], "result": account if m["method"] == "account/read" else {}}), flush=True)
"#;

fn codex_is(m: &serde_json::Value, state: &str) -> bool {
    m["ai"]["codex"]["state"] == state
}

/// robind on that codex, with `files` written in this order.
fn with_codex(files: &[(&str, &str)]) -> (Daemon, UnixStream) {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    for (name, text) in files {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }
    std::fs::write(dir.join("codex"), CODEX_WITH_SERVER).unwrap();
    std::fs::set_permissions(dir.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = robind(&dir).env("ROBIN_BRAIN", "codex").env_remove("CODEX_HOME").arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let s = connect(&d.dir.join("r.sock"));
    (d, s)
}

/// Opens the window, waits for Codex to be in the state `first`, runs `sign_in` and waits for Codex to be ready without a
/// question asked.
fn codex_is_ready_after(files: &[(&str, &str)], first: &str, sign_in: impl FnOnce(&mut UnixStream, &Path)) {
    let (d, mut s) = with_codex(files);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, first, |m| codex_is(m, first));
    sign_in(&mut s, &d.dir);
    state_when(&mut s, "Codex is ready", |m| codex_is(m, "ready"));
}

/// `script` as the program `name`, there all at once.
fn install(dir: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let new = dir.join(format!("{name}.new"));
    std::fs::write(&new, script).unwrap();
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(new, dir.join(name)).unwrap();
}

#[test]
fn an_ai_installed_while_robin_runs_answers_without_a_restart() {
    let dir = temp_dir();
    std::fs::create_dir(dir.join("assets")).unwrap();
    std::fs::write(dir.join("assets/index.html"), "<!doctype html>").unwrap();
    let child = robind(&dir)
        .env("ROBIN_BRAIN", "codex")
        .env("ROBIN_CLAUDE", dir.join("claude"))
        .env("ROBIN_BOARD_NO_OPEN", "1")
        .env("ROBIN_BOARD_DIR", dir.join("assets"))
        .env("ROBIN_BOARDS_DIR", dir.join("boards"))
        .env_remove("CODEX_HOME")
        .env("FAKE_SAY", "A shopping list.")
        .arg("--audit").arg(dir.join("audit.jsonl"))
        .spawn()
        .unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    let ai = |m: &serde_json::Value| ["codex", "claude"].map(|a| m["ai"][a]["state"].as_str().unwrap().to_string());
    let answers = |m: &serde_json::Value| (m["ai"]["answering"].as_str().unwrap().to_string(), m["ai"]["fallback"].as_bool().unwrap());
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    let m = state_when(&mut s, "no AI is there", |m| ai(m) == ["not_installed", "not_installed"]);
    assert_eq!(answers(&m), ("none".into(), false));

    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude.py");
    let signed_in = r#"{"loggedIn": true, "authMethod": "claude.ai"}"#;
    install(&d.dir, "claude", &format!("#!/bin/sh\nif [ \"$1\" = auth ]; then echo '{signed_in}'; else exec '{}' \"$@\"; fi\n", fake.display()));
    let m = state_when(&mut s, "Claude is ready", |m| ai(m) == ["not_installed", "ready"]);
    assert_eq!(answers(&m), ("claude".into(), true));
    assert!(answer_is_spoken(&mut s, 1), "Claude answers");
    send(&mut s, transcript(2, "Robin, start a diagram.", true, Some(now_ms() - 50.0)));
    let drawing = std::iter::from_fn(|| next(&mut s, "presence", 5000)).find(|m| m["state"] == "drawing" || m["state"] == "error");
    assert_eq!(drawing.expect("an answer")["state"], "drawing", "Claude draws");

    std::fs::create_dir(d.dir.join(".codex")).unwrap();
    std::fs::write(d.dir.join(".codex/auth.json"), "new").unwrap();
    install(&d.dir, "codex", CODEX_WITH_SERVER);
    let m = state_when(&mut s, "Codex is ready", |m| ai(m) == ["ready", "ready"]);
    assert_eq!(answers(&m), ("codex".into(), true), "the picked one takes over");
}

/// The file `name` once it is there and `want` holds for it.
fn file_when(path: &Path, want: impl Fn(&str) -> bool) -> String {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if let Some(t) = std::fs::read_to_string(path).ok().filter(|t| want(t)) {
            return t;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{path:?}: {:?}", std::fs::read_to_string(path));
}

#[test]
fn codex_moved_to_another_folder_while_robin_runs_starts_from_there() {
    let dir = temp_dir();
    std::fs::create_dir(dir.join(".codex")).unwrap();
    std::fs::write(dir.join(".codex/auth.json"), "new").unwrap();
    // The app-server says its process id and where it is.
    let script = CODEX_WITH_SERVER.replace("elif args == \"app-server\":\n", "elif args == \"app-server\":\n    with open(os.path.join(os.environ[\"HOME\"], \"servers\"), \"a\") as f:\n        f.write(f\"{os.getpid()} {sys.argv[0]}\\n\")\n");
    let folders = ["a", "b"].map(|f| dir.join(f));
    for f in &folders {
        std::fs::create_dir(f).unwrap();
    }
    install(&folders[0], "codex", &script);
    let path = std::env::join_paths(folders.iter().cloned().chain(["/usr/bin".into(), "/bin".into()])).unwrap();
    let child = robind(&dir).env("ROBIN_BRAIN", "codex").env_remove("ROBIN_CODEX").env_remove("CODEX_HOME").env("PATH", path).arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let _s = connect(&d.dir.join("r.sock"));
    let first = file_when(&d.dir.join("servers"), |t| t.ends_with('\n'));
    let (pid, from) = first.trim().split_once(' ').unwrap();
    assert_eq!(Path::new(from), folders[0].join("codex"));

    // The new one is there first, so that Robin never looks further, for the user's own.
    install(&folders[1], "codex", &script);
    std::fs::remove_file(folders[0].join("codex")).unwrap();
    // SAFETY: the fake app-server of this test.
    unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) };
    let all = file_when(&d.dir.join("servers"), |t| t.lines().count() > 1 && t.ends_with('\n'));
    assert!(all.lines().nth(1).unwrap().ends_with("/b/codex"), "{all}");
}

#[test]
fn a_robind_that_was_killed_leaves_no_agent_at_work_once_the_next_one_runs() {
    let dir = temp_dir();
    std::fs::create_dir_all(dir.join("Robin/docs")).unwrap();
    std::fs::write(dir.join("Robin/docs/travel-guide.md"), "Book early.\n").unwrap();
    program(&dir.join("codex"), &FAKE_CODEX.replace("\n*) exit 9", "\nexec*) sleep 300 & echo $$ $! > \"$HOME/pids.tmp\"; mv \"$HOME/pids.tmp\" \"$HOME/pids\"; wait ;;\n*) exit 9"));
    let run = |dir: &Path| robind(dir).env_remove("CODEX_HOME").arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let child = run(&dir);
    let mut d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, transcript(1, "Robin, what does the travel guide say about booking?", true, Some(now_ms() - 50.0)));
    let kids = pids(&d.dir);
    let notes = d.dir.join("runs");
    assert_eq!(std::fs::read_dir(&notes).unwrap().count(), 1);
    // As the app does with one that is slow to go. Nothing in robind runs any more.
    d.child.kill().unwrap();
    d.child.wait().unwrap();
    assert!(kids.len() == 2 && kids.iter().all(|k| up(*k)), "the test needs a run that robind could not end");

    d.child = run(&d.dir);
    assert!(gone(&kids), "still works in the project");
    let _s = connect(&d.dir.join("r.sock"));
    assert_eq!(std::fs::read_dir(&notes).unwrap().count(), 0);
}

#[test]
fn a_sign_in_that_a_slow_check_confirms_worked() {
    let dir = temp_dir();
    // The check is quick until the sign-in made an account.
    program(&dir.join("codex"), &FAKE_CODEX.replace("if [ -e \"$HOME/account\" ]; then echo", "if [ -e \"$HOME/account\" ]; then sleep 13; echo"));
    std::fs::write(dir.join("finish"), "").unwrap();
    let child = robind(&dir).arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":1,"ai":"codex"}));
    // The window opens again during that check, later than it uses a check for.
    std::thread::sleep(Duration::from_millis(10_800));
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
    assert_eq!(done(&mut s, 1), DONE);
    state_when(&mut s, "Codex is ready", |m| codex_is(m, "ready"));
}

#[test]
fn a_sign_in_that_no_check_can_judge_ends_the_old_fault() {
    let dir = temp_dir();
    std::fs::create_dir(dir.join(".codex")).unwrap();
    std::fs::write(dir.join(".codex/auth.json"), "old").unwrap();
    install(&dir, "codex", &CODEX_WITH_SERVER.replace("Logged in using ChatGPT", "Signed in with something new"));
    let child = robind(&dir).env("ROBIN_BRAIN", "codex").env_remove("CODEX_HOME").arg("--audit").arg(dir.join("audit.jsonl")).spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    // The app-server found no account.
    state_when(&mut s, "Codex is signed out", |m| codex_is(m, "signed_out"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":2,"ai":"codex"}));
    assert_eq!(done(&mut s, 2), code("unknown"));
    state_when(&mut s, "nothing says signed out any more", |m| codex_is(m, "unknown"));
}

fn sign_in_in_terminal(dir: &Path) {
    assert!(Command::new(dir.join("codex")).arg("login").env("HOME", dir).status().unwrap().success());
}

/// An account that no longer works, and a copy that Codex left in Robin's own folder after it.
const SPLIT: [(&str, &str); 2] = [(".codex/auth.json", "old"), ("Library/Caches/Robin/codex/auth.json", "copy")];

#[test]
fn after_a_sign_in_codex_answers_at_once() {
    for (files, first) in [(&SPLIT[..1], "signed_out"), (&SPLIT, "out_of_sync")] {
        codex_is_ready_after(files, first, |s, _| {
            send(s, serde_json::json!({"type":"ai_sign_in","id":2,"ai":"codex"}));
            assert_eq!(done(s, 2), DONE);
        });
    }
}

#[test]
fn a_sign_in_in_terminal_counts_once_the_window_asks_again() {
    codex_is_ready_after(&[], "signed_out", sign_in_and_ask_again);
}

#[test]
fn a_sign_in_in_terminal_ends_a_split_once_the_window_asks_again() {
    codex_is_ready_after(&SPLIT, "out_of_sync", sign_in_and_ask_again);
}

fn sign_in_and_ask_again(s: &mut UnixStream, dir: &Path) {
    sign_in_in_terminal(dir);
    // The window uses a check of the last ten seconds.
    std::thread::sleep(Duration::from_millis(10_100));
    send(s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
}

#[test]
fn a_sign_in_in_terminal_counts_when_the_window_opens_for_the_first_time() {
    let (d, mut s) = with_codex(&SPLIT[..1]);
    // robind's own start of Codex found no account. No window was open, so no check ever said so.
    let until = Instant::now() + Duration::from_secs(20);
    while !d.dir.join("refused").exists() {
        assert!(Instant::now() < until, "Codex never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    sign_in_in_terminal(&d.dir);
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    state_when(&mut s, "Codex is ready", |m| codex_is(m, "ready"));
}

#[test]
fn news_that_comes_while_an_answer_is_on_its_way_waits_until_it_was_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir();
    for (name, text) in SPLIT {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }
    // Codex finds its sign-in out of sync only once the question is there. Claude answers instead.
    let wait = "elif args == \"app-server\":\n    import time\n    while not os.path.exists(os.path.join(os.environ[\"HOME\"], \"asked\")):\n        time.sleep(0.02)\n";
    std::fs::write(dir.join("codex"), CODEX_WITH_SERVER.replace("elif args == \"app-server\":\n", wait)).unwrap();
    std::fs::set_permissions(dir.join("codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = robind(&dir).env("ROBIN_BRAIN", "codex").env_remove("CODEX_HOME").env("FAKE_SAY", "A shopping list.").env("FAKE_DELAY", "2").spawn().unwrap();
    let d = Daemon { child, dir };
    let mut s = connect(&d.dir.join("r.sock"));
    ask(&mut s, 1, "Robin, what does this window say?");
    std::fs::write(d.dir.join("asked"), "").unwrap();
    let (text, shown) = card(&mut s, 30_000).expect("the answer first");
    assert_eq!(text, "A shopping list.");
    let (text, at) = card(&mut s, 20_000).expect("then the news");
    assert_eq!(text, "Robin\u{2019}s ChatGPT sign-in is out of sync. Run codex login, then ask again.");
    assert!(at - shown > ANSWER_UP, "{:?}", at - shown);
    assert_eq!(card(&mut s, 3000), None, "once");
}

#[test]
fn a_run_without_the_users_stores_says_so() {
    let (_d, mut s, audit) = start();
    send(&mut s, serde_json::json!({"type":"people_list","id":1}));
    assert_eq!(next(&mut s, "people_names", 2000).unwrap(), serde_json::json!({"type":"people_names","id":1,"names":[],"more":0}));
    send(&mut s, serde_json::json!({"type":"people_forget","id":2,"name":"Jonas Berg"}));
    assert_eq!(done(&mut s, 2), code("off"));
    send(&mut s, serde_json::json!({"type":"people_clear","id":3}));
    assert_eq!(done(&mut s, 3), code("off"));
    send(&mut s, serde_json::json!({"type":"activity_erase","id":4}));
    assert_eq!(done(&mut s, 4), code("off"));
    send(&mut s, serde_json::json!({"type":"ai_sign_in","id":5,"ai":"codex"}));
    assert_eq!(done(&mut s, 5), code("not_installed"));
    let want = ["people_forget", "people_clear", "activity_erase", "sign_in"].map(|e| (e.to_string(), false));
    assert_eq!(settings_audit(&audit), want);
}

// robind on its default socket under a made-up home: only there it opens connectors, names and memory. A fake answers
// for the Keychain, which only a debug build takes (`memory::run_security`).
#[cfg(debug_assertions)]
mod home {
    use super::*;

    struct Home {
        d: Daemon,
        s: UnixStream,
        audit: PathBuf,
        out: PathBuf,
        err: PathBuf,
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A new home with `files` in it, and robind on it.
    fn start(files: &[(&str, &str)]) -> Home {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // Under /tmp: a socket path has room for 103 bytes, and the usual temporary folder takes half of them.
        let dir = PathBuf::from(format!("/tmp/rb{}.{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            write(&dir.join(name), text);
        }
        program(&dir.join("security"), &format!("echo {}", "0123456789abcdef".repeat(4)));
        program(&dir.join("codex"), FAKE_CODEX);
        program(&dir.join("pbcopy"), &format!("cat > '{}'", dir.join("copied").display()));
        let app = dir.join("Library/Application Support/Robin");
        std::fs::create_dir_all(&app).unwrap();
        let (sock, audit, out, err) = (app.join("s"), dir.join("audit.jsonl"), dir.join("out"), dir.join("err"));
        // Not `robind(&dir)`: its socket argument stands already.
        let child = Command::new(env!("CARGO_BIN_EXE_robind"))
            .arg("--socket").arg(&sock).arg("--audit").arg(&audit)
            .env("HOME", &dir)
            .env_remove("ROBIN_SETTINGS")
            .env("ROBIN_BRAIN", "claude")
            .env("ROBIN_CLAUDE", dir.join("no-claude"))
            .env("ROBIN_CODEX", dir.join("codex"))
            .env("ROBIN_SECURITY", dir.join("security"))
            .env("ROBIN_PBCOPY", dir.join("pbcopy"))
            .env("ROBIN_LOOK_SPARES", "0")
            .stdout(std::fs::File::create(&out).unwrap())
            .stderr(std::fs::File::create(&err).unwrap())
            .spawn()
            .unwrap();
        let d = Daemon { child, dir };
        let s = connect(&sock);
        Home { d, s, audit, out, err }
    }

    fn seen(names: &[&str]) -> String {
        names.iter().enumerate().map(|(i, n)| serde_json::json!({"t": 1000 + i, "name": n, "kind": "person", "app": "Slack"}).to_string() + "\n").collect()
    }

    fn state(s: &mut UnixStream, id: i64) -> serde_json::Value {
        send(s, serde_json::json!({"type":"settings_reload","id":id}));
        let m = next(s, "settings_state", 5000).unwrap();
        if m["reply_to"] == id { m } else { next(s, "settings_state", 5000).unwrap() }
    }

    fn names(s: &mut UnixStream, id: i64) -> (Vec<String>, i64) {
        send(s, serde_json::json!({"type":"people_list","id":id}));
        let m = next(s, "people_names", 5000).unwrap();
        assert_eq!(m["id"], id);
        (m["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().into()).collect(), m["more"].as_i64().unwrap())
    }

    #[test]
    fn people_are_listed_forgotten_and_cleared() {
        // Mira was seen in two apps and is one person.
        let rows = seen(&["Mira Holt", "Jonas Berg", "Ada Quill"]) + &seen(&["Mira Holt"]).replace("Slack", "Messages");
        let mut h = start(&[("Robin/history/interactions.jsonl", &rows)]);
        let (s, history) = (&mut h.s, h.d.dir.join("Robin/history"));
        assert_eq!(state(s, 1)["people"], serde_json::json!({"state": "on", "count": 3}));
        assert_eq!(names(s, 2), (vec!["Ada Quill".into(), "Jonas Berg".into(), "Mira Holt".into()], 0));

        send(s, serde_json::json!({"type":"people_forget","id":3,"name":"Nobody Here"}));
        assert_eq!(done(s, 3), code("not_found"));
        send(s, serde_json::json!({"type":"people_forget","id":4,"name":"Jonas Berg"}));
        assert_eq!(done(s, 4), DONE);
        assert_eq!(names(s, 5).0, ["Ada Quill", "Mira Holt"]);
        let forgotten = std::fs::read_to_string(history.join("forgotten.json")).unwrap();
        assert_eq!(forgotten, "[\"chat:jonas berg\"]");
        assert!(!std::fs::read_to_string(history.join("interactions.jsonl")).unwrap().contains("Jonas"));

        send(s, serde_json::json!({"type":"people_clear","id":6}));
        assert_eq!(done(s, 6), DONE);
        assert_eq!(names(s, 7), (vec![], 0));
        assert_eq!(state(s, 8)["people"]["count"], 0);
        assert_eq!(std::fs::read_to_string(history.join("forgotten.json")).unwrap(), forgotten, "a cleared name can return");

        // Nobody is forgotten while the list of forgotten names cannot be read.
        std::fs::write(history.join("forgotten.json"), "[\"jonas berg\",").unwrap();
        send(s, serde_json::json!({"type":"people_forget","id":9,"name":"Mira Holt"}));
        assert_eq!(done(s, 9), code("io"));
        let got: Vec<_> = settings_audit(&h.audit).into_iter().filter(|(e, _)| e != "reload").collect();
        assert_eq!(got, [("people_forget", false), ("people_forget", true), ("people_clear", true), ("people_forget", false)].map(|(e, ok)| (e.to_string(), ok)));
    }

    #[test]
    fn names_go_also_while_robin_remembers_no_new_ones() {
        let known = |names: &[&str]| {
            let rows: Vec<_> = names.iter().map(|n| serde_json::json!({"properties": {"name": n, "app": "Slack", "last_seen_unix": 1000}})).collect();
            serde_json::json!({"relations": rows}).to_string()
        };
        let all = ["Mira Holt", "Jonas Berg", "Ada Quill"];
        let mut h = start(&[
            ("Robin/settings.json", r#"{"remember_people": false}"#),
            ("Robin/history/interactions.jsonl", &seen(&all)),
            ("Robin/history/contacts.json", &known(&all)),
        ]);
        let (s, history) = (&mut h.s, h.d.dir.join("Robin/history"));
        let on_disk = |name: &str| ["interactions.jsonl", "contacts.json"].map(|f| std::fs::read_to_string(history.join(f)).unwrap().contains(name));
        assert_eq!(state(s, 1)["people"], serde_json::json!({"state": "off", "count": 3}));
        assert_eq!(names(s, 5).0, ["Ada Quill", "Jonas Berg", "Mira Holt"]);

        send(s, transcript(1, "Robin, forget Jonas Berg.", true, Some(now_ms() - 50.0)));
        let card = next(s, "choice_card", 5000).expect("Jonas is found");
        assert!(card["text"].as_str().unwrap().starts_with("Forget Jonas Berg ("), "{card}");
        assert_eq!(on_disk("Jonas"), [true, true], "not before the click");
        send(s, serde_json::json!({"type":"choice","id":card["id"],"ok":true}));
        assert_eq!(next(s, "card", 5000).unwrap()["text"], "Forgot Jonas Berg.");
        assert_eq!(on_disk("Jonas"), [false, false]);

        send(s, serde_json::json!({"type":"people_forget","id":2,"name":"Ada Quill"}));
        assert_eq!(done(s, 2), DONE);
        assert_eq!(state(s, 6)["people"]["count"], 1);
        assert_eq!((on_disk("Ada"), on_disk("Mira")), ([false, false], [true, true]));
        send(s, serde_json::json!({"type":"people_clear","id":3}));
        assert_eq!(done(s, 3), DONE);
        assert_eq!(on_disk("Mira"), [false, false]);
        assert_eq!(state(s, 4)["people"], serde_json::json!({"state": "off", "count": 0}), "still off");
    }

    #[test]
    fn names_that_cannot_be_read_are_not_taken_for_none() {
        const GRAPH: &str = r#"{"relations": [{"properties": {"name": "Dana Holt", "app": "Slack", "last_seen_unix": 1000}}]}"#;
        // A folder in the file's place: a read error, also for root.
        let mut h = start(&[("Robin/history/interactions.jsonl/x", ""), ("Robin/history/contacts.json", GRAPH)]);
        let (s, history) = (&mut h.s, h.d.dir.join("Robin/history"));
        assert_eq!(state(s, 1)["people"]["state"], "damaged");
        send(s, serde_json::json!({"type":"people_forget","id":2,"name":"Dana Holt"}));
        assert_eq!(done(s, 2), code("io"));
        send(s, transcript(1, "Robin, forget Dana Holt.", true, Some(now_ms() - 50.0)));
        let card = next(s, "card", 5000).unwrap();
        assert!(card["text"].as_str().unwrap().contains("Robin/history/interactions.jsonl"), "{card}");
        assert_eq!(std::fs::read_to_string(history.join("contacts.json")).unwrap(), GRAPH);

        std::fs::remove_dir_all(history.join("interactions.jsonl")).unwrap();
        write(&history.join("interactions.jsonl"), &seen(&["Dana Holt"]));
        assert_eq!(state(s, 3)["people"], serde_json::json!({"state": "on", "count": 1}), "repaired");
        send(s, serde_json::json!({"type":"people_forget","id":4,"name":"Dana Holt"}));
        assert_eq!(done(s, 4), DONE);
    }

    #[test]
    fn files_that_cannot_be_read_at_start_are_told_once_and_nobody_is_remembered_meanwhile() {
        const BROKEN: &str = r#"{"remember_people": false, "#;
        let mut h = start(&[("Robin/settings.json", BROKEN), ("Robin/rules.md/x", "")]);
        let s = &mut h.s;
        let settings = h.d.dir.join("Robin/settings.json");
        let card = next(s, "card", 5000).expect("a card says so");
        let text = card["text"].as_str().unwrap();
        assert!(text.contains("can\u{2019}t read settings.json") && text.contains("can\u{2019}t read rules.md"), "{text}");
        let m = state(s, 1);
        assert_eq!((&m["settings_file"]["in_use"], &m["rules"]["file"]["in_use"]), (&"none".into(), &"none".into()));
        assert_eq!((&m["settings"]["remember_people"]["value"], &m["people"]["state"]), (&false.into(), &"off".into()));
        // Damaged in another way: the user knows already.
        write(&settings, "\u{0}");
        state(s, 2);
        assert_eq!(next(s, "card", 1000), None, "told once");
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "\u{0}", "left as it is");

        write(&settings, "{}");
        let m = state(s, 3);
        assert_eq!((&m["settings"]["remember_people"]["value"], &m["people"]["state"]), (&true.into(), &"on".into()), "repaired");
    }

    /// Any app may be one that the user told Robin to ignore.
    #[test]
    fn while_the_rules_cannot_be_read_no_app_is_read_unasked() {
        let mut h = start(&[("Robin/rules.md/x", ""), ("Robin/settings.json", r#"{"ambient_help": true, "notification_summaries": true}"#)]);
        let (s, home) = (&mut h.s, h.d.dir.join("Robin"));
        let chat = |id: &str| serde_json::json!({"type":"screen","id":id,"front_app":"Slack","window_title":"Dana Holt (DM) - Acme - Slack"});
        assert!(next(s, "card", 5000).unwrap()["text"].as_str().unwrap().contains("save no names, skip notifications"));
        send(s, serde_json::json!({"type":"front_app","name":"Slack","bundle_id":null}));
        send(s, transcript(1, "we could look at the new plan tomorrow", true, Some(now_ms() - 50.0)));
        for title in ["Dana", "Mira"] {
            send(s, serde_json::json!({"type":"notification","app":"Slack","title":title,"body":"hi","t":now_ms()}));
        }
        send(s, chat("x"));
        // Ambient help looks every 5 s at most.
        assert_eq!(next(s, "capture_screen", 7000), None);
        assert_eq!(state(s, 1)["activity"]["app_switches"], 0);
        assert!(!home.join("history/interactions.jsonl").exists(), "no name is saved");
        let log = std::fs::read_to_string(&h.err).unwrap();
        assert_eq!(log.matches("robind: notification (buffered 0)").count(), 2, "both dropped");
        send(s, transcript(2, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        assert!(next(s, "card", 5000).unwrap()["text"].as_str().unwrap().contains("can\u{2019}t read rules.md"));

        std::fs::remove_dir_all(home.join("rules.md")).unwrap();
        write(&home.join("rules.md"), "## Ignore apps\n- Notes\n");
        let look = next(s, "capture_screen", 10_000).expect("repaired: Slack is not on the list");
        send(s, chat(look["id"].as_str().unwrap()));
        file_when(&home.join("history/interactions.jsonl"), |t| t.contains("Dana Holt"));
    }

    #[test]
    fn a_long_list_of_people_says_how_many_it_left_out() {
        let many: Vec<String> = (0..503).map(|i| format!("Person {i:03}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut h = start(&[("Robin/history/interactions.jsonl", &seen(&many))]);
        let (list, more) = names(&mut h.s, 1);
        assert_eq!((list.len(), list.last().map(String::as_str), more), (500, Some("Person 499"), 3));
    }

    #[test]
    fn connectors_show_their_tools_and_activity_can_be_erased() {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp.py");
        let config = serde_json::json!({"mcpServers": {
            "notes": {"command": "/usr/bin/env", "args": ["python3", fake]},
            "broken": {"command": "/no/such/program"},
            "web": {"url": "https://example.com"},
        }});
        let mut h = start(&[("Robin/mcp.json", &config.to_string()), ("Robin/rules.md", "## When\n- when I open Calendar, mute Slack\n")]);
        let s = &mut h.s;
        let first = state(s, 1);
        assert_eq!(first["connectors"]["skipped"], 1);
        assert_eq!(first["connectors"]["servers"], serde_json::json!([
            {"name": "broken", "state": "not_started", "tools": 0}, {"name": "notes", "state": "not_started", "tools": 0}]));
        assert_eq!(first["activity"], serde_json::json!({"state": "on", "app_switches": 0, "facts": 0, "lesson_concepts": 0}));

        send(s, serde_json::json!({"type":"settings_watch","id":2,"on":true}));
        // Ambient help asks the connectors for their tools.
        send(s, serde_json::json!({"type":"ambient","on":true}));
        let known = serde_json::json!([{"name": "broken", "state": "failed", "tools": 0}, {"name": "notes", "state": "ok", "tools": 5}]);
        state_when(s, "the connectors were asked", |m| m["connectors"]["servers"] == known);

        send(s, serde_json::json!({"type":"front_app","name":"Notes","bundle_id":"com.example.notes"}));
        send(s, serde_json::json!({"type":"front_app","name":"Calendar","bundle_id":"com.example.calendar"}));
        let card = next(s, "choice_card", 5000).expect("the rule's card")["id"].clone();
        // The timeline has the rule's own row too, which is no switch.
        state_when(s, "two switches are kept", |m| m["activity"]["app_switches"] == 2);
        send(s, serde_json::json!({"type":"activity_erase","id":3}));
        assert_eq!(next(s, "dismiss_choice", 2000).unwrap()["id"], card);
        assert_eq!(done(s, 3), DONE);
        state_when(s, "nothing is kept", |m| m["activity"]["app_switches"] == 0);
        assert_eq!(settings_audit(&h.audit).last(), Some(&("activity_erase".to_string(), true)));
    }

    /// rules.md has the app under the name of its file. It runs under another one, and no window is open to say so.
    #[test]
    fn an_ignored_app_stays_unread_under_each_of_its_names() {
        const IGNORED: &str = "## Ignore apps\n- iTerm\n";
        let mut h = start(&[("Robin/rules.md", IGNORED), ("Robin/settings.json", r#"{"notification_summaries": true}"#)]);
        let rules = h.d.dir.join("Robin/rules.md");
        let s = &mut h.s;
        let app = |name: &str, names: &[&str]| serde_json::json!({"type":"front_app","name":name,"names":names,"bundle_id":null});
        // Whether a question about the window in front gets a look, or the card that says why not.
        let looked = |s: &mut UnixStream, utt: i64| {
            send(s, transcript(utt, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
            let m = std::iter::from_fn(|| recv(s, Duration::from_secs(5))).find(|m| m["type"] == "capture_screen" || m["type"] == "card").unwrap();
            assert!(m["type"] == "capture_screen" || m["text"].as_str().unwrap().contains("ignore list"), "{m}");
            m["type"] == "capture_screen"
        };
        let iterm = app("iTerm2", &["iTerm2", "iTerm"]);
        send(s, iterm.clone());
        assert!(!looked(s, 1));
        send(s, serde_json::json!({"type":"notification","app":"iTerm2","names":["iTerm2","iTerm"],"title":"Dana","body":"hi","t":now_ms()}));
        assert_eq!(state(s, 1)["activity"]["app_switches"], 0, "no row in the timeline");
        send(s, transcript(2, "Robin, what did I miss?", true, Some(now_ms() - 50.0)));
        assert_eq!(next(s, "card", 5000).unwrap()["text"], "Nothing needs you. No notifications since Robin started.");

        // The list changes while the app stays in front.
        write(&rules, "## Ignore apps\n");
        assert_eq!(state(s, 2)["rules"]["ignore_apps"], serde_json::json!([]));
        assert!(looked(s, 3));
        write(&rules, IGNORED);
        assert_eq!(state(s, 3)["rules"]["ignore_apps"], serde_json::json!(["iTerm"]));
        assert!(!looked(s, 4));
        send(s, app("Notes", &["Notes"]));
        assert_eq!(state(s, 4)["activity"]["app_switches"], 1);
    }

    #[test]
    fn nothing_the_user_wrote_reaches_a_log_or_the_audit_file() {
        const MARK: &str = "zebrafinch";
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_mcp.py");
        let config = serde_json::json!({"mcpServers": {"notes": {"command": "/usr/bin/env", "args": ["python3", fake], "env": {"TOKEN": MARK}}}});
        let name = format!("{MARK} Holt");
        let settings = format!(r#"{{"ambient_help": "{MARK}", "{MARK}": "{MARK}", "speak_answers": false}}"#);
        let mut h = start(&[
            ("Robin/settings.json", &settings),
            ("Robin/rules.md", &format!("## Never\n- send {MARK} in `{MARK}`\n\n## Quiet hours\n- {MARK}\n")),
            ("Robin/me.md", &format!("I am {MARK}.\n")),
            ("Robin/mcp.json", &config.to_string()),
            ("Robin/history/interactions.jsonl", &seen(&[&name, "Mira Holt"])),
        ]);
        program(&h.d.dir.join("codex"), &format!("echo {MARK}; echo {MARK} >&2"));
        let s = &mut h.s;
        send(s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
        let m = state_when(s, "the check answered", |m| m["ai"]["codex"]["state"] == "unknown");
        assert!(m["settings"]["speak_answers"]["value"] == false && m["rules"]["never"].to_string().contains(MARK), "the files are read: {m}");
        send(s, serde_json::json!({"type":"ambient","on":true}));
        state_when(s, "the connector runs", |m| m["connectors"]["servers"][0]["state"] == "ok");
        send(s, serde_json::json!({"type":"rule_check","id":2,"text":format!("send {MARK}")}));
        next(s, "rule_checked", 2000).unwrap();
        assert_eq!(names(s, 3).0.len(), 2);
        send(s, serde_json::json!({"type":"ai_sign_in","id":4,"ai":"codex"}));
        assert_eq!(done(s, 4), code("unknown"));
        send(s, serde_json::json!({"type":"people_forget","id":5,"name":name}));
        assert_eq!(done(s, 5), DONE);
        send(s, serde_json::json!({"type":"people_forget","id":6,"name":MARK}));
        assert_eq!(done(s, 6), code("not_found"));
        // A file that breaks says so in the log.
        for f in ["settings.json", "mcp.json"] {
            std::fs::write(h.d.dir.join("Robin").join(f), format!("{{\"{MARK}\": ")).unwrap();
        }
        state(s, 7);
        send(s, serde_json::json!({"type":"people_clear","id":8}));
        assert_eq!(done(s, 8), DONE);
        // Shut down as launchd does: what is said on the way out counts too.
        // SAFETY: the pid is this test's own child, not yet waited for.
        unsafe { libc::kill(h.d.child.id() as i32, libc::SIGTERM) };
        h.d.child.wait().unwrap();

        let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap()).to_lowercase();
        let (out, err, audit) = (read(&h.out), read(&h.err), read(&h.audit));
        assert!(err.contains("sign-in codex ended") && audit.contains("people_forget"), "both are written: {err}");
        for (file, text) in [("stdout", out), ("stderr", err), ("audit", audit)] {
            assert!(!text.contains(MARK), "{file}: {text}");
        }
    }

    /// A request in the outbox, as robind writes it.
    fn outbox(words: &str) -> String {
        serde_json::json!({"ref": "R-7K2Q", "words": words, "channel": "link", "rule": 1, "state": "waiting_for_ok", "t_created": now_ms(), "t_sent": null}).to_string()
    }

    /// Clicks the button with this label.
    fn click(s: &mut UnixStream, card: &serde_json::Value, label: &str) {
        let i = card["options"].as_array().unwrap().iter().position(|o| o == label).unwrap_or_else(|| panic!("no {label}: {card}"));
        send(s, serde_json::json!({"type":"choice","id":card["id"],"ok":true,"option":i}));
    }

    #[test]
    fn a_request_for_the_dot_opens_one_link_also_when_robind_dies_after_it() {
        const FILE: &str = "Robin/outbox/R-7K2Q.json";
        let mut h = start(&[(FILE, &outbox("book a table for four"))]);
        let card = next(&mut h.s, "choice_card", 8000).expect("it waited for an answer before the restart");
        assert!(card["text"].as_str().unwrap().contains("book a table for four") && card["click_only"] == true, "{card}");
        click(&mut h.s, &card, "Open in ChatGPT");
        let draft = next(&mut h.s, "dot_draft", 5000).unwrap();
        assert_eq!(draft, serde_json::json!({"type": "dot_draft", "ref": "R-7K2Q", "text": "book a table for four\n\nReply in this thread. [R-7K2Q]"}));
        h.d.child.kill().unwrap();
        let left = std::fs::read_to_string(h.d.dir.join(FILE)).unwrap();

        let mut h = start(&[(FILE, &left)]);
        let card = next(&mut h.s, "choice_card", 8000).unwrap();
        assert_eq!(card["text"], "I\u{2019}m not sure ChatGPT opened.");
        assert!(next(&mut h.s, "dot_draft", 2000).is_none(), "no second link");
        // The answer of the first one was only late.
        send(&mut h.s, serde_json::json!({"type":"dot_drafted","ref":"R-7K2Q","ok":true}));
        let card = next(&mut h.s, "choice_card", 5000).unwrap();
        click(&mut h.s, &card, "It\u{2019}s there");
        assert_eq!(next(&mut h.s, "settings_set", 5000).unwrap()["key"], "dot_confirmed");
        assert!(!std::fs::read_to_string(h.d.dir.join(FILE)).unwrap().contains("table"), "the words left the disk");
    }

    #[test]
    fn a_dot_card_that_comes_by_itself_leaves_the_card_the_user_is_reading() {
        let mut h = start(&[("Robin/outbox/R-7K2Q.json", &outbox("book a table for four"))]);
        let card = next(&mut h.s, "choice_card", 8000).unwrap();
        click(&mut h.s, &card, "Open in ChatGPT");
        next(&mut h.s, "dot_draft", 5000).unwrap();
        // The app does not say whether the link opened. Shortly before robind gives up on that, the user says something.
        std::thread::sleep(Duration::from_millis(8000));
        send(&mut h.s, transcript(1, "Robin, quiet.", true, Some(now_ms() - 50.0)));
        let ttl = next(&mut h.s, "card", 1800).expect("what the user reads")["ttl_ms"].as_u64().unwrap();
        let up = Instant::now();
        let card = next(&mut h.s, "choice_card", 15_000).unwrap();
        assert_eq!(card["text"], "I\u{2019}m not sure ChatGPT opened.");
        assert!(up.elapsed() + Duration::from_millis(200) >= Duration::from_millis(ttl), "after {:?} of {ttl} ms", up.elapsed());
    }

    #[test]
    fn no_word_for_the_dot_reaches_a_log_the_audit_file_or_an_address() {
        const MARK: &str = "zebrafinch";
        let mut h = start(&[("Robin/outbox/R-7K2Q.json", &outbox(&format!("book {MARK} for four")))]);
        let card = next(&mut h.s, "choice_card", 8000).unwrap();
        click(&mut h.s, &card, "Open in ChatGPT");
        next(&mut h.s, "dot_draft", 5000).unwrap();
        send(&mut h.s, serde_json::json!({"type":"dot_drafted","ref":"R-7K2Q","ok":false,"code":"no_app"}));
        let open = next(&mut h.s, "action", 5000).expect("the page to paste into");
        assert!(open.to_string().contains("https://chatgpt.com/dots\""), "{open}");
        assert_eq!(std::fs::read_to_string(h.d.dir.join("copied")).unwrap(), format!("book {MARK} for four\n\nReply in this thread. [R-7K2Q]"));
        let card = next(&mut h.s, "choice_card", 5000).unwrap();
        // Codex takes it from here.
        click(&mut h.s, &card, "Ask Codex");
        let started = next(&mut h.s, "choice_card", 15_000).expect("the job says that it started");
        assert!(started["text"].as_str().unwrap().contains("It can read and answer. It can\u{2019}t send or book anything."), "{started}");
        // This Codex always fails. The card with its error stays until the user closes it.
        let error = next(&mut h.s, "choice_card", 15_000).expect("what went wrong");
        send(&mut h.s, serde_json::json!({"type":"choice","id":error["id"],"ok":false}));
        let kept = next(&mut h.s, "choice_card", 15_000).expect("a card about the failed run");
        assert_eq!((kept["text"].as_str(), &kept["options"]), (Some("Codex gave no answer. I kept your request."), &serde_json::json!(["Try again", "Copy text"])));
        // SAFETY: the pid is this test's own child, not yet waited for.
        unsafe { libc::kill(h.d.child.id() as i32, libc::SIGTERM) };
        h.d.child.wait().unwrap();
        for p in [&h.out, &h.err, &h.audit] {
            assert!(!std::fs::read_to_string(p).unwrap().contains(MARK), "{}", p.display());
        }
        assert!(std::fs::read_to_string(&h.audit).unwrap().contains("R-7K2Q"), "the records name the request");
    }
}

/// A `claude` that writes what it runs to `log` in the home folder: "start look haiku" for a process and "turn look haiku"
/// for a question or a step of a task, each followed by "pid" and its process. A step only waits, so its task goes on.
/// It does not know the model "gone".
const CLAUDE_THAT_TELLS: &str = r##"#!/usr/bin/env python3
import json, os, sys
if "--model" not in sys.argv:
    sys.exit(1)
model = sys.argv[sys.argv.index("--model") + 1]
role = "hands" if any("Robin's hands" in a for a in sys.argv) else "look"
def log(what):
    with open(os.path.join(os.environ["HOME"], "log"), "a") as f:
        f.write(f"{what} {role} {model}\npid {what} {role} {os.getpid()}\n")
def out(o):
    print(json.dumps(o), flush=True)
log("start")
for line in sys.stdin:
    m = json.loads(line)
    if m["type"] == "control_request":
        out({"type": "control_response", "response": {"subtype": "success", "request_id": m["request_id"], "response": {"account": {"subscriptionType": "Max", "apiProvider": "firstParty"}}}})
        continue
    text = json.dumps(m)
    say = "{}"
    asked = "Warm-up" not in text and "(Nobody" not in text
    if asked:
        log("turn")
    if model == "gone":
        out({"type": "assistant", "error": "model_not_found", "message": {}})
        out({"type": "result", "is_error": True, "result": "It may not exist or you may not have access to it"})
        continue
    if asked:
        say = json.dumps({"say": "Waiting", "action": {"kind": "wait", "ms": 100}, "done": False} if role == "hands" else {"marks": [], "say": "A shopping list."})
    out({"type": "system", "subtype": "init", "apiKeySource": "none"})
    out({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": say}}})
    out({"type": "result", "is_error": False, "result": say})
"##;

/// robind on that `claude`, with this settings.json and the models it names.
fn with_models(settings: serde_json::Value, codex: &str) -> (Daemon, UnixStream) {
    let dir = temp_dir();
    for (name, text) in [("claude", CLAUDE_THAT_TELLS), ("codex", codex), ("settings.json", &settings.to_string())] {
        use std::os::unix::fs::PermissionsExt;
        if !text.is_empty() {
            std::fs::write(dir.join(name), text).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let child = robind(&dir)
        .arg("--audit").arg(dir.join("audit.jsonl"))
        .env_remove("ROBIN_BRAIN")
        .env("ROBIN_CLAUDE", dir.join("claude"))
        .env("ROBIN_LOOK_SPARES", "1")
        .spawn()
        .unwrap();
    let d = Daemon { child, dir };
    let s = connect(&d.dir.join("r.sock"));
    (d, s)
}

/// The lines of `log` that begin with `what`.
fn told(d: &Daemon, what: &str) -> Vec<String> {
    std::fs::read_to_string(d.dir.join("log")).unwrap_or_default().lines().filter_map(|l| l.strip_prefix(what)).map(|l| l.trim().to_string()).collect()
}

/// Reads messages and sends the screen for each look, until `want` holds for one of them.
fn play(s: &mut UnixStream, what: &str, mut want: impl FnMut(&serde_json::Value) -> bool) -> serde_json::Value {
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        let Some(m) = recv(s, Duration::from_secs(1)) else { continue };
        if m["type"] == "capture_screen" {
            send(s, serde_json::json!({"type":"screen","id":m["id"],"image_b64":"QUJDRA==","media_type":"image/jpeg","width":100,"height":100,
                "display":{"x":0,"y":0,"w":100,"h":100},"scale":1,"pointer":{"x":1,"y":1},"front_app":"Notes","t_captured":now_ms()}));
        }
        if want(&m) {
            return m;
        }
    }
    panic!("never: {what}");
}

/// The app writes settings.json and asks robind to read it. Returns the state that answers.
fn set(d: &Daemon, s: &mut UnixStream, id: i64, settings: serde_json::Value) -> serde_json::Value {
    std::fs::write(d.dir.join("settings.json"), settings.to_string()).unwrap();
    send(s, serde_json::json!({"type":"settings_reload","id":id}));
    play(s, "the reload is answered", |m| m["type"] == "settings_state" && m["reply_to"] == id)
}

fn until_true(what: &str, yes: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !yes() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_picked_model_answers_the_next_question_and_costs_no_other_role_its_warm_session() {
    let (d, mut s) = with_models(serde_json::json!({}), "");
    until_true("the first session is warm", || !told(&d, "start").is_empty());
    let m = set(&d, &mut s, 1, serde_json::json!({"model_hands": "claude/opus", "model_drawing": "claude/sonnet"}));
    assert_eq!((&m["models"]["hands"]["active"], &m["models"]["drawing"]["active"]), (&"claude/opus".into(), &"claude/sonnet".into()));
    assert_eq!(m["models"]["answers"], serde_json::json!({"value": null, "source": "default", "problem": null, "active": "claude/haiku"}));
    answer(&mut s, 1);
    assert_eq!(told(&d, "turn"), ["look haiku"]);
    assert_eq!(told(&d, "pid turn look"), [told(&d, "pid start look")[0].as_str()], "the session that was warm before the change answered");

    let m = set(&d, &mut s, 2, serde_json::json!({"model_answers": "claude/sonnet"}));
    assert_eq!(m["models"]["answers"], serde_json::json!({"value": "claude/sonnet", "source": "file", "problem": null, "active": "claude/sonnet"}));
    assert_eq!(m["restart_needed"], serde_json::json!([]));
    assert!(m["choices"].as_array().unwrap().iter().any(|c| c["value"] == "claude/sonnet" && c["name"] == "Sonnet"));
    answer(&mut s, 2);
    assert_eq!(told(&d, "turn"), ["look haiku", "look sonnet"]);
}

/// Exercise the same messages as the app, with a local fake that logs the model it was actually asked to use.
fn model_phrase(s: &mut UnixStream, id: i64, phrase: &str) -> Vec<String> {
    send(s, transcript(id, phrase, true, Some(now_ms() - 50.0)));
    let mut saved = vec![];
    let m = play(s, "acknowledge the choice", |m| {
        assert_ne!(m["type"], "capture_screen", "choosing a model must not ask it a question");
        if m["type"] == "settings_set" {
            saved.push(m["key"].as_str().unwrap().to_owned());
        }
        m["type"] == "card"
    });
    assert_ne!(m["error"], true);
    saved
}

#[test]
fn spoken_pick_keeps_drawing_separate_and_automatic_cancels_the_next_answer() {
    let (d, mut s) = with_models(serde_json::json!({"model_drawing": "claude/opus"}), "");
    assert_eq!(model_phrase(&mut s, 1, "Robin, use Sonnet"), ["model_hands", "model_answers"]);
    set(&d, &mut s, 1, serde_json::json!({"model_hands": "claude/sonnet", "model_answers": "claude/sonnet", "model_drawing": "claude/opus"}));
    assert!(model_phrase(&mut s, 2, "Robin, use Opus for answers this time").is_empty());
    assert_eq!(model_phrase(&mut s, 3, "Robin, go back to automatic"), ["model_hands", "model_answers", "model_drawing"]);
    set(&d, &mut s, 2, serde_json::json!({}));
    answer(&mut s, 4);
    assert_eq!(told(&d, "turn"), ["look haiku"], "the cancelled one-time choice cannot run");
}

#[test]
fn spoken_pick_waits_for_a_task_across_a_question_and_expires_when_the_task_stops() {
    let (d, mut s) = with_models(serde_json::json!({}), "");
    assert!(model_phrase(&mut s, 1, "Robin, use Sonnet this time").is_empty());
    answer(&mut s, 2);
    assert_eq!(told(&d, "turn"), ["look haiku"], "a question cannot consume the next task's choice");
    assert!(model_phrase(&mut s, 3, "Robin, use Opus for answers this time").is_empty());
    answer(&mut s, 4);
    assert_eq!(told(&d, "turn look"), ["haiku", "opus"]);
    send(&mut s, transcript(5, "Robin, type hello", true, Some(now_ms() - 50.0)));
    play(&mut s, "the first task starts", |_| !told(&d, "turn hands").is_empty());
    assert_eq!(told(&d, "turn hands")[0], "sonnet", "another role cannot replace the pending task model");
    send(&mut s, transcript(6, "Robin, stop", true, Some(now_ms() - 50.0)));
    play(&mut s, "the first task stops", |m| m["type"] == "task_state" && m["phase"] == "stopped");
    let count = told(&d, "turn hands").len();
    send(&mut s, transcript(7, "Robin, type goodbye", true, Some(now_ms() - 50.0)));
    play(&mut s, "the next task starts", |_| told(&d, "turn hands").len() > count);
    assert_eq!(told(&d, "turn hands")[count], "haiku", "no one-time model is saved");
    assert_eq!(std::fs::read_to_string(d.dir.join("settings.json")).unwrap(), "{}");
}

#[test]
fn a_running_task_keeps_its_model_and_the_next_task_has_the_new_one() {
    let (d, mut s) = with_models(serde_json::json!({}), "");
    let steps = |d: &Daemon| told(d, "turn hands");
    send(&mut s, transcript(1, "Robin, type hello", true, Some(now_ms() - 50.0)));
    play(&mut s, "the task has its first step", |_| !steps(&d).is_empty());
    let m = set(&d, &mut s, 1, serde_json::json!({"model_hands": "claude/opus"}));
    assert_eq!((&m["models"]["hands"]["value"], &m["models"]["hands"]["active"]), (&"claude/opus".into(), &"claude/haiku".into()), "picked, and not running yet");
    let n = steps(&d).len();
    play(&mut s, "the task goes on", |_| steps(&d).len() >= n + 2);
    assert!(steps(&d).iter().all(|m| m == "haiku"), "{:?}", steps(&d));
    // A new request replaces the task: it starts on the new model.
    let n = steps(&d).len();
    send(&mut s, transcript(2, "Robin, stop", true, Some(now_ms() - 50.0)));
    std::thread::sleep(Duration::from_millis(300));
    send(&mut s, transcript(3, "Robin, type goodbye", true, Some(now_ms() - 50.0)));
    play(&mut s, "the next task has a step", |_| steps(&d).iter().skip(n).any(|m| m != "haiku"));
    assert_eq!(steps(&d).last().unwrap(), "opus");
}

/// A signed-in codex that writes its process id when its app-server starts and never says a word in a turn.
const CODEX_THAT_TELLS: &str = r#"#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:] != ["app-server"]:
    sys.exit(1)
own = os.path.join(os.environ["HOME"], "pids")
with open(own + ".new", "w") as f:
    f.write(str(os.getpid()))
os.rename(own + ".new", own)
for line in sys.stdin:
    m = json.loads(line)
    if "id" in m:
        print(json.dumps({"id": m["id"], "result": {"account": {"type": "chatgpt"}, "thread": {"id": "t"}, "turn": {"id": "u"}}}), flush=True)
"#;

#[test]
fn codex_runs_only_while_a_role_asks_it() {
    let (d, mut s) = with_models(serde_json::json!({"brain": "claude"}), CODEX_THAT_TELLS);
    set(&d, &mut s, 1, serde_json::json!({"brain": "claude", "model_answers": "claude/sonnet"}));
    until_true("the new model is warm", || told(&d, "start").iter().any(|m| m == "look sonnet"));
    assert!(!d.dir.join("pids").exists(), "nobody asks Codex");
    let m = set(&d, &mut s, 2, serde_json::json!({"brain": "claude", "model_drawing": "codex/sol"}));
    assert_eq!(m["models"]["drawing"]["active"], "codex/sol");
    let codex = pids(&d.dir);
    assert!(up(codex[0]));
    set(&d, &mut s, 3, serde_json::json!({"brain": "claude"}));
    assert!(gone(&codex), "the app-server of an AI that no role asks ends");
}

/// A signed-in codex at its usage limit. It writes "open codex" to `log` for each conversation and "turn codex" for each
/// turn.
const CODEX_AT_ITS_LIMIT: &str = r#"#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:] != ["app-server"]:
    sys.exit(1)
def out(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    m = json.loads(line)
    if "id" in m:
        out({"id": m["id"], "result": {"account": {"type": "chatgpt"}, "thread": {"id": "t%s" % m["id"]}, "turn": {"id": "u"}}})
    said = {"thread/start": "open codex\n", "turn/start": "turn codex\n"}.get(m.get("method"))
    if said:
        with open(os.path.join(os.environ["HOME"], "log"), "a") as f:
            f.write(said)
    if m.get("method") == "turn/start":
        out({"method": "turn/completed", "params": {"threadId": m["params"]["threadId"], "turn": {"id": "u", "status": "failed", "error": {"message": "x", "codexErrorInfo": "usageLimitExceeded"}}}})
"#;

/// The card with a button that ends a request: its id, text and button.
fn button(s: &mut UnixStream) -> (serde_json::Value, String, String) {
    let m = play(s, "a card with a button", |m| m["type"] == "choice_card");
    assert_eq!(m["click_only"], true, "neither Return nor a spoken yes sends the screen to another company");
    (m["id"].clone(), m["text"].as_str().unwrap().into(), m["yes"].as_str().unwrap().into())
}

/// For 1.5 s Robin asks for no picture of the screen: no question starts.
fn no_screen(s: &mut UnixStream) {
    let end = Instant::now() + Duration::from_millis(1500);
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        let Some(m) = recv(s, left) else { return };
        assert_ne!(m["type"], "capture_screen", "a question started");
    }
}

/// The records of this kind in the audit file: whether it went well or how it ended, and who was asked.
fn asked(d: &Daemon, kind: &str) -> Vec<String> {
    let records = std::fs::read_to_string(d.dir.join("audit.jsonl")).unwrap_or_default();
    let records = records.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).filter(|r| r["kind"] == kind);
    records.map(|r| format!("{} {}", r["ok"].as_bool().map_or(r["ended"].to_string(), |ok| ok.to_string()), r["backend"].as_str().unwrap_or("nobody"))).collect()
}

/// A picked AI at its limit: Robin says so, and the other AI gets the question only when the user clicks.
#[test]
fn a_question_goes_to_claude_after_the_click_and_only_this_one() {
    let (d, mut s) = with_models(serde_json::json!({"model_answers": "codex/sol"}), CODEX_AT_ITS_LIMIT);
    until_true("Codex is warm", || !told(&d, "open codex").is_empty());
    let question = |s: &mut UnixStream, n: i64| send(s, transcript(n, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
    let says = |c: &(serde_json::Value, String, String)| (c.1.clone(), c.2.clone());
    let limit = ("Codex is at its limit.".to_string(), "Use Claude this time".to_string());
    question(&mut s, 1);
    let card = button(&mut s);
    assert_eq!(says(&card), limit);
    // "Robin, yes" is no click.
    send(&mut s, transcript(2, "Yes.", true, Some(now_ms() - 50.0)));
    no_screen(&mut s);
    assert_eq!(told(&d, "turn look"), [""; 0], "nothing reached Claude before the click");

    send(&mut s, serde_json::json!({"type":"choice","id":card.0,"ok":true}));
    play(&mut s, "the answer of Claude", |m| {
        assert_ne!(m["type"], "settings_set", "the pick stays");
        m["type"] == "card" && m["text"] == "A shopping list."
    });
    assert_eq!(told(&d, "turn look").len(), 1);

    // The next question is for the picked AI again. Cancel sends it nowhere, and so does a late click.
    question(&mut s, 3);
    let card = button(&mut s);
    assert_eq!(says(&card), limit);
    send(&mut s, serde_json::json!({"type":"choice","id":card.0,"ok":false,"why":"click"}));
    send(&mut s, serde_json::json!({"type":"choice","id":card.0,"ok":true}));
    no_screen(&mut s);
    assert_eq!(told(&d, "turn look").len(), 1);
    until_true("three records", || asked(&d, "look").len() >= 3);
    assert_eq!(asked(&d, "look"), ["false codex", "true claude", "false codex"]);
}

/// The audit file is how the user checks where their screen went.
#[test]
fn an_answer_after_a_fallback_is_recorded_with_the_ai_that_gave_it() {
    let (d, mut s) = with_models(serde_json::json!({}), CODEX_AT_ITS_LIMIT);
    until_true("Codex is warm", || !told(&d, "open codex").is_empty());
    answer(&mut s, 1);
    assert!(!told(&d, "turn codex").is_empty(), "Codex was asked first");
    until_true("a record", || !asked(&d, "look").is_empty());
    assert_eq!(asked(&d, "look"), ["true claude"]);
}

#[test]
fn a_task_for_a_missing_codex_ends_at_once_and_claude_does_it_after_the_click() {
    let (d, mut s) = with_models(serde_json::json!({"model_hands": "codex/sol"}), "");
    send(&mut s, transcript(1, "Robin, type hello", true, Some(now_ms() - 50.0)));
    let (id, text, yes) = button(&mut s);
    assert_eq!((text.as_str(), yes.as_str()), ("Codex isn\u{2019}t installed.", "Use Claude this time"));
    assert_eq!(told(&d, "turn hands"), [""; 0]);
    send(&mut s, serde_json::json!({"type":"choice","id":id,"ok":true}));
    play(&mut s, "Claude does the task", |_| told(&d, "turn hands").len() >= 2);
    assert_eq!(told(&d, "turn hands")[0], "haiku");
    send(&mut s, transcript(2, "Robin, stop", true, Some(now_ms() - 50.0)));
    until_true("two records", || asked(&d, "task").len() == 2);
    assert_eq!(asked(&d, "task")[1], "\"stopped\" claude");
}

/// The same model cannot do the next step either: the task used to ask it four times and then say "Try again".
#[test]
fn a_task_on_a_model_that_is_gone_ends_at_once_and_goes_on_with_the_model_the_user_picks() {
    let (d, mut s) = with_models(serde_json::json!({"model_hands": "claude/gone"}), "");
    send(&mut s, transcript(1, "Robin, type hello", true, Some(now_ms() - 50.0)));
    let (id, text, yes) = button(&mut s);
    assert_eq!((text.as_str(), yes.as_str()), ("Claude doesn\u{2019}t know that model.", "Pick a model"));
    assert!(told(&d, "turn hands").len() <= 1, "{:?}", told(&d, "turn hands"));
    send(&mut s, serde_json::json!({"type":"choice","id":id,"ok":true}));
    let m = play(&mut s, "the models", |m| m["type"] == "choice_card");
    let models: Vec<&str> = m["options"].as_array().unwrap().iter().map(|o| o.as_str().unwrap()).collect();
    let sonnet = models.iter().position(|m| *m == "Sonnet").expect("Sonnet is ready");
    send(&mut s, serde_json::json!({"type":"choice","id":m["id"],"ok":true,"option":sonnet}));
    let m = play(&mut s, "the pick is saved", |m| m["type"] == "settings_set");
    assert_eq!((&m["key"], &m["value"]), (&"model_hands".into(), &"claude/sonnet".into()));
    play(&mut s, "Sonnet does the task", |_| told(&d, "turn hands").iter().any(|m| m == "sonnet"));
}

/// The model they pick gets everything they asked for, also the words that came while the task ran.
#[test]
fn a_task_that_goes_on_with_another_model_has_the_words_that_were_added_to_it() {
    let (d, mut s) = with_models(serde_json::json!({"model_hands": "claude/gone"}), "");
    // "gone" does its steps until it hears of the milk, and the log says who heard of it.
    let late = CLAUDE_THAT_TELLS.replace("if model == \"gone\":", "if model == \"gone\" and \"milk\" in text:").replace("log(\"turn\")", "log(\"milk\" if \"milk\" in text else \"turn\")");
    std::fs::write(d.dir.join("new"), late).unwrap();
    std::fs::set_permissions(d.dir.join("new"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::rename(d.dir.join("new"), d.dir.join("claude")).unwrap();
    send(&mut s, transcript(1, "Robin, type hello", true, Some(now_ms() - 50.0)));
    play(&mut s, "the task has its first step", |_| !told(&d, "turn hands").is_empty());
    send(&mut s, serde_json::json!({"type":"typed","id":"t2","text":"add milk too","pasted":[],"t":now_ms()}));
    let (id, text, _) = button(&mut s);
    assert_eq!(text, "Claude doesn\u{2019}t know that model.");
    send(&mut s, serde_json::json!({"type":"choice","id":id,"ok":true}));
    let m = play(&mut s, "the models", |m| m["type"] == "choice_card");
    let sonnet = m["options"].as_array().unwrap().iter().position(|o| o == "Sonnet").expect("Sonnet is ready");
    send(&mut s, serde_json::json!({"type":"choice","id":m["id"],"ok":true,"option":sonnet}));
    play(&mut s, "Sonnet does the task", |_| told(&d, "milk hands").iter().any(|m| m == "sonnet"));
    assert_eq!(told(&d, "turn hands sonnet"), [""; 0], "it knew of the milk from its first step");
}

// MARK: providers over HTTP (docs/BRAINS.md, "Providers")

type SeenRequest = (String, Vec<u8>);

/// A provider on this Mac: the answer for each path, and the head and body of every request.
struct Loopback {
    port: u16,
    seen: std::sync::Arc<std::sync::Mutex<Vec<SeenRequest>>>,
}

fn loopback(answers: Vec<(&'static str, String)>) -> Loopback {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let (answers, log) = (answers.clone(), log.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let end = loop {
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    match conn.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let want = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                while buf.len() < end + want {
                    match conn.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                log.lock().unwrap().push((head.lines().next().unwrap_or("").to_string(), buf[end..end + want].to_vec()));
                let path = head.split_whitespace().nth(1).unwrap_or("");
                let body = answers.iter().find(|(p, _)| *p == path).map(|(_, b)| b.clone());
                let reply = match body {
                    Some(b) => format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()),
                    None => "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_string(),
                };
                let _ = conn.write_all(reply.as_bytes());
            });
        }
    });
    Loopback { port, seen }
}

impl Loopback {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The bodies of the requests that went to `path`.
    fn bodies(&self, path: &str) -> Vec<serde_json::Value> {
        let all = self.seen.lock().unwrap();
        all.iter().filter(|(head, _)| head.split_whitespace().nth(1) == Some(path)).map(|(_, b)| serde_json::from_slice(b).unwrap_or(serde_json::Value::Null)).collect()
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

/// robind with this settings.json, no Codex, a `security` that holds the user's consent for the address of each
/// provider in `allowed` (as `ollama http://127.0.0.1:1234`), and its log in the file `err`.
fn with_providers(settings: serde_json::Value, allowed: &[String]) -> (Daemon, UnixStream) {
    let dir = temp_dir();
    std::fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    program(&dir.join("claude"), "exit 1");
    let items: String = allowed.iter().map(|a| format!("*\"{a} -w\"*) echo none;; ")).collect();
    program(&dir.join("security"), &format!("case \"$*\" in {items}*\"Robin provider\"*) exit 44;; *) echo {};; esac", "0123456789abcdef".repeat(4)));
    let child = robind(&dir)
        .arg("--audit").arg(dir.join("audit.jsonl"))
        .env_remove("ROBIN_BRAIN")
        .env("ROBIN_CLAUDE", dir.join("claude"))
        .env("ROBIN_SECURITY", dir.join("security"))
        .env("ROBIN_LOOK_SPARES", "0")
        .stderr(std::fs::File::create(dir.join("err")).unwrap())
        .spawn()
        .unwrap();
    let d = Daemon { child, dir };
    let s = connect(&d.dir.join("r.sock"));
    (d, s)
}

fn ollama_says(text: &str) -> String {
    format!("{}\n{}\n", serde_json::json!({"message": {"role": "assistant", "content": text}, "done": false}), r#"{"done":true,"done_reason":"stop","prompt_eval_count":40,"eval_count":9}"#)
}

#[test]
fn a_question_goes_to_the_provider_the_user_set_up_and_its_list_and_test_reach_it() {
    let said = ollama_says("{\"marks\":[],\"say\":\"A shopping list.\"}");
    let fake = loopback(vec![("/api/chat", said), ("/api/tags", r#"{"models":[{"name":"gemma4"},{"name":"qwen3-vl:8b"}]}"#.to_string())]);
    let settings = serde_json::json!({"model_answers": "ollama/gemma4", "providers": {"ollama": {"base_url": fake.url(), "images": "on"}}});
    let (d, mut s) = with_providers(settings, &[format!("ollama {}", fake.url())]);

    // The settings window: the provider is ready for the address the user allowed, and its model is on the picker.
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    let state = play(&mut s, "the Keychain was read", |m| m["type"] == "settings_state" && m["providers"].as_array().is_some_and(|p| !p.is_empty()));
    let row = |id: &str| state["providers"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap().clone();
    assert_eq!(row("ollama"), serde_json::json!({"id":"ollama","state":"ready","has_key":false,"origin":fake.url(),"approved":true,"where":"this_mac","tested":false}));
    assert_eq!(row("gemini")["state"], "no_key");
    assert_eq!(row("custom")["origin"], serde_json::Value::Null, "an address nobody set is not guessed");
    let pick = state["choices"].as_array().unwrap().iter().find(|c| c["value"] == "ollama/gemma4").expect("the model is on the picker").clone();
    assert_eq!(pick["ready"], true);
    assert!(pick["roles"].as_array().unwrap().contains(&"answers".into()), "a model that reads the screen can answer questions");
    assert_eq!(state["models"]["answers"]["active"], "ollama/gemma4");

    // A question about the screen is answered by it, with the screen as the one picture of the request.
    answer(&mut s, 1);
    let chat = fake.bodies("/api/chat");
    assert_eq!(chat.len(), 1);
    assert_eq!((chat[0]["model"].as_str(), chat[0]["stream"].as_bool(), chat[0]["think"].as_bool()), (Some("gemma4"), Some(true), Some(false)));
    let last = chat[0]["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["role"].as_str(), last["images"].clone()), (Some("user"), serde_json::json!(["QUJDRA=="])));
    until_true("a record", || !asked(&d, "look").is_empty());
    assert_eq!(asked(&d, "look"), ["true ollama"]);

    // The model list and the test reach the daemon, and each answers with its own id.
    send(&mut s, serde_json::json!({"type":"provider_models","id":7,"provider":"ollama"}));
    let m = play(&mut s, "the list", |m| m["type"] == "provider_done" && m["id"] == 7);
    assert_eq!((&m["ok"], &m["code"], &m["models"]), (&true.into(), &serde_json::Value::Null, &serde_json::json!(["gemma4", "qwen3-vl:8b"])));
    send(&mut s, serde_json::json!({"type":"provider_test","id":8,"provider":"ollama","model":"gemma4"}));
    let t = play(&mut s, "the test", |m| m["type"] == "provider_done" && m["id"] == 8);
    assert_eq!((&t["ok"], t["first_ms"].is_u64()), (&true.into(), true));
    let test = fake.bodies("/api/chat").pop().unwrap();
    assert!(!test.to_string().contains("window") && !test.to_string().contains("QUJDRA"), "the test holds nothing of the user's");
    send(&mut s, serde_json::json!({"type":"provider_models","id":9,"provider":"nobody"}));
    let n = play(&mut s, "an unknown provider", |m| m["type"] == "provider_done" && m["id"] == 9);
    assert_eq!((&n["ok"], &n["code"]), (&false.into(), &"no_model".into()));

    // The log holds no word of the question or of the answer.
    let log = std::fs::read_to_string(d.dir.join("err")).unwrap();
    for word in ["shopping", "window say", "QUJDRA"] {
        assert!(!log.contains(word), "{word} is in the log");
    }
}

#[test]
fn an_address_nobody_allowed_gets_no_request_and_the_card_says_where_to_mend_it() {
    let said = ollama_says("{\"marks\":[],\"say\":\"A shopping list.\"}");
    let (old, new) = (loopback(vec![("/api/chat", said.clone())]), loopback(vec![("/api/chat", said)]));
    let at = |f: &Loopback| serde_json::json!({"model_answers": "ollama/gemma4", "providers": {"ollama": {"base_url": f.url(), "images": "on"}}});
    let (d, mut s) = with_providers(at(&old), &[format!("ollama {}", old.url())]);
    answer(&mut s, 1);
    assert_eq!(old.requests(), 1);

    // settings.json names another address. The consent belongs to the old one.
    let state = set(&d, &mut s, 2, at(&new));
    assert_eq!(state["models"]["answers"]["value"], "ollama/gemma4");
    send(&mut s, transcript(3, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
    let card = play(&mut s, "the card", |m| m["type"] == "card" && m["error"] == true);
    assert_eq!(card["text"], "You haven\u{2019}t allowed Robin to send your screen to that address. Review it in Robin\u{2019}s settings.");
    assert_eq!((old.requests(), new.requests()), (1, 0), "the new host got nothing at all");
}
