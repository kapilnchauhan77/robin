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

    send(&mut s, serde_json::json!({"type":"rule_check","id":8,"text":"post in `Slack`"}));
    let m = next(&mut s, "rule_checked", 1000).unwrap();
    assert_eq!((&m["id"], &m["words"], &m["app"]), (&8.into(), &serde_json::json!(["post"]), &"Slack".into()));

    let log = std::fs::read_to_string(&audit).unwrap();
    let settings: Vec<serde_json::Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|v: &serde_json::Value| v["kind"] == "settings").collect();
    assert_eq!(settings.len(), 1, "{log}");
    assert_eq!((&settings[0]["event"], &settings[0]["ok"]), (&"reload".into(), &true.into()));
    assert!(!log.contains("Mail") && !log.contains("Slack") && !log.contains("speak_answers"), "{log}");
}

#[test]
fn an_open_settings_window_hears_of_a_change_until_it_closes() {
    let (d, mut s, _audit) = start();
    next(&mut s, "settings_state", 2000).expect("sent on connect");
    send(&mut s, serde_json::json!({"type":"settings_watch","id":1,"on":true}));
    assert_eq!(next(&mut s, "settings_state", 2000).unwrap()["reply_to"], 1);
    std::fs::write(d.dir.join("settings.json"), "{\"ambient_help\": true}").unwrap();
    let m = next(&mut s, "settings_state", 5000).expect("told of an edit by hand");
    assert_eq!((&m["reply_to"], &m["settings"]["ambient_help"]["value"]), (&serde_json::Value::Null, &true.into()));
    send(&mut s, serde_json::json!({"type":"settings_watch","id":2,"on":false}));
    std::thread::sleep(Duration::from_millis(100));
    std::fs::write(d.dir.join("settings.json"), "{}").unwrap();
    assert_eq!(next(&mut s, "settings_state", 3500), None);
}

/// Asks about the screen and returns whether the answer on the card was also said.
fn answer_is_spoken(s: &mut UnixStream, utterance: i64) -> bool {
    send(s, transcript(utterance, "Robin, what does this window say?", true, Some(now_ms() - 50.0)));
    let id = next(s, "capture_screen", 5000).expect("a look")["id"].clone();
    send(s, serde_json::json!({"type":"screen","id":id,"image_b64":"QUJDRA==","media_type":"image/jpeg","width":100,"height":100,
        "display":{"x":0,"y":0,"w":100,"h":100},"scale":1,"pointer":{"x":1,"y":1},"front_app":"Notes","t_captured":now_ms()}));
    let mut spoken = false;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        match recv(s, Duration::from_secs(1)) {
            // `an.` speech is sent just before its card.
            Some(m) if m["type"] == "speak" => spoken |= m["id"].as_str().unwrap().starts_with("an."),
            Some(m) if m["type"] == "card" => {
                assert_eq!(m["text"], "A shopping list.");
                return spoken;
            }
            _ => {}
        }
    }
    panic!("no answer");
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
